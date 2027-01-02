#[cfg(test)]
fn build(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
) -> Result<(), String> {
    build_with_link_mode(
        input,
        output,
        extra_links,
        bridge_dts,
        ffi_metadata,
        registry_dir,
        use_packages,
        false,
    )
}

/// `build` with install off and no extras, for tests that only need the default build of one program.
#[cfg(test)]
fn build_on_thaw_js(input: &Path, output: &Path, registry_dir: &Path) -> Result<(), String> {
    build_with_thaw_js_routing(
        input, output, &[], &[], &[], registry_dir, &[], false, None, true, false, false,
    )
}

thread_local! {
    static PHASE_MARK: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// `THAW_TIMINGS=1`: print the wall-clock ms since the previous mark (the first mark starts the clock).
fn phase_mark(name: &str) {
    progress::mark(name);
    if std::env::var_os("THAW_TIMINGS").is_none() {
        return;
    }
    let now = std::time::Instant::now();
    if let Some(prev) = PHASE_MARK.with(|m| m.replace(Some(now))) {
        eprintln!(
            "thaw-timing {name}: {} ms",
            now.duration_since(prev).as_millis()
        );
    }
}

/// Content-addressed object cache: LLVM's `default<O2>` + codegen is the dominant build cost and is a pure
/// function of the module text, the pipeline selection and the compiler source hash, so an identical module
/// (a rebuild with nothing relevant changed) reuses the stored object. `THAW_BUILD_CACHE=0` disables it,
/// `THAW_BUILD_CACHE=<dir>` relocates it (default `$XDG_CACHE_HOME|~/.cache` + `/thaw/objects`).
fn write_object_cached(
    compiler: &HirCompiler,
    obj_path: &Path,
    lib_mode: bool,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let dir = match std::env::var_os("THAW_BUILD_CACHE") {
        Some(value) if value == "0" => None,
        Some(value) => Some(PathBuf::from(value)),
        None => std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cache")))
            .map(|base| base.join("thaw/objects")),
    };
    let key = dir.as_ref().map(|_| {
        let mut hasher = Sha256::new();
        hasher.update(compiler.print_to_string());
        for name in ["THAW_CODEGEN_MIDEND", "THAW_CODEGEN_OPT", "THAW_KEEP_SYMBOLS"] {
            hasher.update(std::env::var(name).unwrap_or_default());
            hasher.update([0u8]);
        }
        hasher.update(format!(
            "{:?}|{}|{}|{lib_mode}",
            codegen_opt_level().ok(),
            // source-hash build id (compiler crates) + runtime fingerprint, from build.rs
            env!("THAW_COMPILER_ID"),
            env!("THAW_RUNTIME_FINGERPRINT"),
        ));
        // baseline and `THAW_TARGET_CPU=native` objects must never mix
        hasher.update(format!("{:?}", thaw_llvm::target_cpu()));
        format!("{:x}.o", hasher.finalize())
    });
    if let (Some(dir), Some(key)) = (&dir, &key) {
        if std::fs::copy(dir.join(key), obj_path).is_ok() {
            // Recently used entries survive `prune_object_cache`, which drops the oldest first.
            if let Ok(file) = std::fs::File::options().write(true).open(dir.join(key)) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
            phase_mark("object-cache-hit");
            return Ok(());
        }
    }
    compiler.write_object_file(obj_path)?;
    if let (Some(dir), Some(key)) = (&dir, &key) {
        // Best effort: a failed store only costs the next build its reuse. Rename keeps readers whole.
        let tmp = dir.join(format!("{key}.{}.tmp", std::process::id()));
        if std::fs::create_dir_all(dir).is_ok()
            && std::fs::copy(obj_path, &tmp).is_ok()
            && std::fs::rename(&tmp, dir.join(key)).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
        prune_object_cache_if_due(dir);
    }
    Ok(())
}

/// Size cap of the object cache in MiB: `THAW_BUILD_CACHE_MAX_MB`, default 4096, `0` = unlimited.
fn object_cache_cap_bytes() -> u64 {
    std::env::var("THAW_BUILD_CACHE_MAX_MB")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(4096)
        .saturating_mul(1 << 20)
}

/// Prunes at most once an hour (a `.pruned` marker's mtime), so the directory scan is not paid per build.
fn prune_object_cache_if_due(dir: &Path) {
    let cap = object_cache_cap_bytes();
    let marker = dir.join(".pruned");
    let due = std::fs::metadata(&marker)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_none_or(|age| age >= std::time::Duration::from_secs(3600));
    if cap != 0 && due {
        let _ = std::fs::write(&marker, b"");
        prune_object_cache(dir, cap);
    }
}

/// Removes the least recently used `.o` files (oldest mtime first) until the total is at most `cap` bytes.
/// Stale `.tmp` files from interrupted stores go first. Errors are ignored: another process may be pruning too.
fn prune_object_cache(dir: &Path, cap: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !meta.is_file() || !(name.ends_with(".o") || name.ends_with(".tmp")) {
            continue;
        }
        total += meta.len();
        let stale_tmp = name.ends_with(".tmp");
        files.push((!stale_tmp, meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len(), entry.path()));
    }
    // `.tmp` (false) sorts before `.o` (true), then oldest first.
    files.sort();
    for (_, _, len, path) in files {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[test]
fn object_cache_pruning_drops_the_least_recently_used_files_first() {
    let dir = std::env::temp_dir().join(format!("thaw-cache-prune-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now();
    for (name, age_secs) in [("old.o", 300u64), ("mid.o", 200), ("new.o", 100)] {
        let path = dir.join(name);
        std::fs::write(&path, [0u8; 10]).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(now - std::time::Duration::from_secs(age_secs)).unwrap();
    }
    std::fs::write(dir.join("notes.txt"), [0u8; 100]).unwrap();
    prune_object_cache(&dir, 20);
    assert!(!dir.join("old.o").exists());
    assert!(dir.join("mid.o").exists() && dir.join("new.o").exists());
    assert!(dir.join("notes.txt").exists(), "only cache objects are removed");
    prune_object_cache(&dir, 0);
    assert!(!dir.join("mid.o").exists() && !dir.join("new.o").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

thread_local! {
    /// Backend optimisation level forced for builds on this thread (`thaw build --fast-compile`,
    /// node-compat cases). `None` defers to `THAW_CODEGEN_OPT`.
    static CODEGEN_OPT_OVERRIDE: std::cell::Cell<Option<inkwell::OptimizationLevel>> =
        const { std::cell::Cell::new(None) };
}

/// The two shared runtime images: `base` carries no CLDR data; `intl` adds thaw-intl + the baked
/// ICU data (the part that dwarfs the rest of the runtime). Each has its own soname and ABI hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtVariant {
    Base,
    Intl,
}

impl RtVariant {
    pub(crate) fn soname(self) -> &'static str {
        match self {
            RtVariant::Base if cfg!(target_vendor = "apple") => "libthaw_rt.1.dylib",
            RtVariant::Intl if cfg!(target_vendor = "apple") => "libthaw_rt_intl.1.dylib",
            RtVariant::Base => "libthaw_rt.so.1",
            RtVariant::Intl => "libthaw_rt_intl.so.1",
        }
    }

    pub(crate) fn from_soname(soname: &str) -> Option<Self> {
        [RtVariant::Base, RtVariant::Intl].into_iter().find(|v| v.soname() == soname)
    }

    /// `auto` is `None`.
    pub(crate) fn parse(text: &str) -> Result<Option<Self>, String> {
        match text {
            "auto" => Ok(None),
            "base" => Ok(Some(RtVariant::Base)),
            "intl" => Ok(Some(RtVariant::Intl)),
            other => Err(format!("unknown --rt-variant `{other}` (expected auto, base or intl)")),
        }
    }
}

thread_local! {
    static RT_VARIANT_OVERRIDE: std::cell::Cell<Option<RtVariant>> = const { std::cell::Cell::new(None) };
}

/// `--rt-variant` / `THAW_RT_VARIANT`: force the `--shared-rt` image (default: pick by use).
fn set_rt_variant_override(variant: Option<RtVariant>) {
    RT_VARIANT_OVERRIDE.with(|cell| cell.set(variant));
}

/// Conservative detector: a program needs the intl image when the source markers (`Intl`,
/// `toLocale*`, ...) or the generated code (`thaw_intl_*` calls) say so. Other runtime features
/// (tls, wasm, brotli, sqlite, zstd, icu4c) have no shared image and keep `--shared-rt` off.
fn shared_rt_variant(
    needs_intl: bool,
    other_features: bool,
    forced: Option<RtVariant>,
) -> Result<Option<RtVariant>, String> {
    if other_features {
        return Ok(None);
    }
    match (forced, needs_intl) {
        (Some(RtVariant::Base), true) => Err(
            "--rt-variant base: the program uses Intl / locale APIs; use --rt-variant intl or auto".into(),
        ),
        (Some(variant), _) => Ok(Some(variant)),
        (None, true) => Ok(Some(RtVariant::Intl)),
        (None, false) => Ok(Some(RtVariant::Base)),
    }
}

fn set_codegen_opt_override(level: Option<inkwell::OptimizationLevel>) {
    CODEGEN_OPT_OVERRIDE.with(|cell| cell.set(level));
}

/// Backend optimisation level for the object file: the thread override, else
/// `THAW_CODEGEN_OPT` (`none|less|default|aggressive`, default `default`).
fn codegen_opt_level() -> Result<inkwell::OptimizationLevel, String> {
    use inkwell::OptimizationLevel;
    if let Some(level) = CODEGEN_OPT_OVERRIDE.with(std::cell::Cell::get) {
        return Ok(level);
    }
    match std::env::var("THAW_CODEGEN_OPT").as_deref() {
        Err(_) | Ok("default") => Ok(OptimizationLevel::Default),
        Ok("none") => Ok(OptimizationLevel::None),
        Ok("less") => Ok(OptimizationLevel::Less),
        Ok("aggressive") => Ok(OptimizationLevel::Aggressive),
        Ok(other) => Err(format!(
            "THAW_CODEGEN_OPT must be none, less, default or aggressive, not `{other}`"
        )),
    }
}

fn path_builtin_name(name: &str) -> Option<&'static str> {
    match name {
        "path" | "node:path" => Some("node:path"),
        "path/posix" | "node:path/posix" => Some("node:path/posix"),
        "path/win32" | "node:path/win32" => Some("node:path/win32"),
        _ => None,
    }
}

fn registry_import_meta_resolutions(
    registry_dir: &Path,
    packages: &[String],
) -> std::collections::HashMap<String, String> {
    let mut resolutions = std::collections::HashMap::new();
    for specifier in packages {
        if let Some(builtin) = path_builtin_name(specifier) {
            resolutions.insert(specifier.clone(), builtin.to_string());
            continue;
        }
        if specifier.starts_with("node:") {
            resolutions.insert(specifier.clone(), specifier.clone());
            continue;
        }
        let parts = specifier.split('/').collect::<Vec<_>>();
        let package_parts = usize::from(specifier.starts_with('@')) + 1;
        if parts.len() < package_parts {
            continue;
        }
        let package = parts[..package_parts].join("/");
        let mut directory = registry_dir.join(package);
        if parts.len() > package_parts {
            directory = directory
                .join("subpaths")
                .join(parts[package_parts..].join("/"));
        }
        let artifact = ["native.node", "bundle.js", "bundle.js.gz", "native.a"]
            .into_iter()
            .map(|name| directory.join(name))
            .find(|path| path.is_file());
        if let Some(artifact) = artifact {
            let artifact = artifact.canonicalize().unwrap_or(artifact);
            resolutions.insert(specifier.clone(), module_graph::file_url(&artifact));
        }
    }
    resolutions
}

fn external_package_name(specifier: &str) -> Option<String> {
    let parts = specifier.split('/').collect::<Vec<_>>();
    let package_parts = usize::from(specifier.starts_with('@')) + 1;
    Some(parts.get(..package_parts)?.join("/"))
}

/// Whether `package` is genuinely absent from the registry (no directory at
/// all), as opposed to present but unresolvable. A directory that exists but
/// is broken (`package.d.ts` missing, an unexported subpath, malformed
/// metadata) is *not* missing -- it must surface its real error rather than
/// being replaced by a fresh npm fetch; see the auto-fetch call site's own
/// comment.
fn missing_from_registry(registry_dir: &Path, package: &str) -> bool {
    !registry_dir.join(package).exists()
}

fn installed_node_modules(input: &Path, package: &str) -> Option<PathBuf> {
    input.parent()?.ancestors().find_map(|directory| {
        let node_modules = directory.join("node_modules");
        node_modules
            .join(package)
            .join("package.json")
            .is_file()
            .then_some(node_modules)
    })
}

fn nearest_package_directory(input: &Path) -> Option<&Path> {
    input
        .parent()?
        .ancestors()
        .find(|directory| directory.join("package.json").is_file())
}

fn generate_asset_shim(directory: &Path) -> Result<String, String> {
    if !directory.is_dir() {
        return Err(format!(
            "--assets expects a directory, got `{}`",
            directory.display()
        ));
    }

    fn collect(
        root: &Path,
        canonical_root: &Path,
        directory: &Path,
        files: &mut Vec<(String, String, &'static str)>,
    ) -> Result<(), String> {
        let entries = std::fs::read_dir(directory).map_err(|error| {
            format!(
                "failed to read asset directory `{}`: {error}",
                directory.display()
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                format!(
                    "failed to read asset entry in `{}`: {error}",
                    directory.display()
                )
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| {
                format!("failed to inspect asset `{}`: {error}", path.display())
            })?;
            if file_type.is_dir() {
                collect(root, canonical_root, &path, files)?;
                continue;
            }
            if file_type.is_symlink() {
                // Followed only when it resolves to a regular file inside the
                // asset root; anything else is an error, never a silent skip.
                let target = std::fs::canonicalize(&path).map_err(|error| {
                    format!("failed to inspect asset `{}`: {error}", path.display())
                })?;
                if !target.starts_with(canonical_root) {
                    return Err(format!(
                        "asset `{}` is a symlink that points outside the asset directory",
                        path.display()
                    ));
                }
                if !target.is_file() {
                    return Err(format!(
                        "asset `{}` is a symlink to something other than a regular file",
                        path.display()
                    ));
                }
            } else if !file_type.is_file() {
                continue;
            }
            {
                let relative = path.strip_prefix(root).unwrap();
                let url = format!("/{}", relative.to_string_lossy().replace('\\', "/"));
                let bytes = std::fs::read(&path).map_err(|error| {
                    format!("failed to read asset `{}`: {error}", path.display())
                })?;
                let (content, encoding) = match String::from_utf8(bytes.clone()) {
                    Ok(content) => (content, "utf8"),
                    Err(_) => (
                        bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
                        "hex",
                    ),
                };
                files.push((url, content, encoding));
            }
        }
        Ok(())
    }

    let canonical_root = std::fs::canonicalize(directory).map_err(|error| {
        format!(
            "failed to read asset directory `{}`: {error}",
            directory.display()
        )
    })?;
    let mut files = Vec::new();
    collect(directory, &canonical_root, directory, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    if files.is_empty() {
        return Err(format!(
            "asset directory `{}` is empty",
            directory.display()
        ));
    }

    fn mime(path: &str) -> &'static str {
        match Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
        {
            Some("html") => "text/html; charset=utf-8",
            Some("css") => "text/css; charset=utf-8",
            Some("js" | "mjs") => "text/javascript; charset=utf-8",
            Some("json" | "map") => "application/json; charset=utf-8",
            Some("svg") => "image/svg+xml",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("ico") => "image/x-icon",
            Some("woff") => "font/woff",
            Some("woff2") => "font/woff2",
            Some("txt") => "text/plain; charset=utf-8",
            _ => "application/octet-stream",
        }
    }

    let mut routes = Vec::new();
    for (path, content, encoding) in files {
        let content_type = mime(&path);
        if path == "/index.html" {
            routes.push(("/".to_string(), content.clone(), content_type, encoding));
        }
        routes.push((path, content, content_type, encoding));
    }

    let mut source = String::from(
        "function thawAssetPath(path: string): string {\nconst raw = path.split(\"?\")[0].split(\"#\")[0];\ntry { return decodeURIComponent(raw); } catch { return \"\"; }\n}\nfunction thawHasAssetDecoded(path: string): boolean {\n",
    );
    for (path, _, _, _) in &routes {
        source.push_str(&format!(
            "if (path === {}) {{ return true; }}\n",
            serde_json::to_string(path).unwrap()
        ));
    }
    source.push_str("return false;\n}\nfunction thawHasAsset(path: string): boolean { return thawHasAssetDecoded(thawAssetPath(path)); }\nfunction thawAssetDecoded(path: string): string {\n");
    for (path, content, _, _) in &routes {
        source.push_str(&format!(
            "if (path === {}) {{ return {}; }}\n",
            serde_json::to_string(path).unwrap(),
            serde_json::to_string(content).unwrap()
        ));
    }
    source.push_str("return \"\";\n}\nfunction thawAsset(path: string): string { return thawAssetDecoded(thawAssetPath(path)); }\nfunction thawAssetContentTypeDecoded(path: string): string {\n");
    for (path, _, content_type, _) in &routes {
        source.push_str(&format!(
            "if (path === {}) {{ return {}; }}\n",
            serde_json::to_string(path).unwrap(),
            serde_json::to_string(content_type).unwrap()
        ));
    }
    source.push_str("return \"application/octet-stream\";\n}\nfunction thawAssetContentType(path: string): string { return thawAssetContentTypeDecoded(thawAssetPath(path)); }\nfunction thawAssetEncodingDecoded(path: string): string {\n");
    for (path, _, _, encoding) in &routes {
        source.push_str(&format!(
            "if (path === {}) {{ return {}; }}\n",
            serde_json::to_string(path).unwrap(),
            serde_json::to_string(encoding).unwrap()
        ));
    }
    source.push_str("return \"utf8\";\n}\nfunction thawAssetEncoding(path: string): string { return thawAssetEncodingDecoded(thawAssetPath(path)); }\n");
    source.push_str(
        "function thawAssetRouteDecoded(path: string): string {\nif (thawHasAssetDecoded(path)) { return path; }\nif (path !== \"\" && path.indexOf(\".\") < 0 && thawHasAssetDecoded(\"/\")) { return \"/\"; }\nreturn path;\n}\nfunction thawAssetRoute(path: string): string { return thawAssetRouteDecoded(thawAssetPath(path)); }\nfunction thawServeAsset(response: { statusCode: number; setHeader: (name: string, value: any) => boolean; end: (body: string) => boolean; write: (body: string) => boolean; __thaw_endEncoded: (content: string, encoding: string) => boolean }, path: string): boolean {\npath = thawAssetRouteDecoded(thawAssetPath(path));\nif (!thawHasAssetDecoded(path)) { return false; }\nresponse.setHeader(\"Content-Type\", thawAssetContentTypeDecoded(path));\nreturn response.__thaw_endEncoded(thawAssetDecoded(path), thawAssetEncodingDecoded(path));\n}\n",
    );
    Ok(source)
}

// Keep the build inputs explicit: the slices come from separate CLI/registry
// sources and are independently varied by integration tests.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_with_link_mode(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
) -> Result<(), String> {
    build_with_assets(
        input,
        output,
        extra_links,
        bridge_dts,
        ffi_metadata,
        registry_dir,
        use_packages,
        static_link,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_with_assets(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
) -> Result<(), String> {
    build_with_native_mode(
        input,
        output,
        extra_links,
        bridge_dts,
        ffi_metadata,
        registry_dir,
        use_packages,
        static_link,
        assets,
        true,
        false,
        false,
    )
}

/// `THAW_JS_RUNTIME_DEBUG=1`: name the compiled functions that call into a `thaw_js_*` runtime symbol.
fn report_thaw_js_mixed(ir: &str) {
    if let Ok(name) = std::env::var("THAW_JS_RUNTIME_DUMP_FN") {
        let mut printing = false;
        for line in ir.lines() {
            if line.starts_with("define ") {
                printing = line.contains(&format!("@{name}("));
            }
            if printing {
                eprintln!("{line}");
            }
        }
    }
    let mut current = String::new();
    let mut seen = std::collections::BTreeSet::new();
    for line in ir.lines() {
        if let Some(rest) = line.strip_prefix("define ") {
            current = rest
                .split('@')
                .nth(1)
                .and_then(|r| r.split('(').next())
                .unwrap_or("?")
                .to_string();
        } else if line.contains("call ") {
            if let Some(callee) = line.split("@thaw_js_").nth(1) {
                let callee = callee.split('(').next().unwrap_or("");
                // `@thaw_js_symbol.N` / `@thaw_js_callback_key.N` are thaw-js string constants.
                if !callee.contains([' ', ',', '.']) {
                    seen.insert(format!("{current} -> thaw_js_{callee}"));
                }
            }
        }
    }
    for entry in seen.iter().take(24) {
        eprintln!("thaw-js routing: unported thaw_js_* call in routed build: {entry}");
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_with_native_mode(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
) -> Result<(), String> {
    build_with_native_mode_shared(
        input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
        static_link, assets, embed_native_addons, install_missing, icu4c, false,
    )
}

/// `build_with_native_mode`, plus `--shared-rt` (opt-in dynamic core runtime).
#[allow(clippy::too_many_arguments)]
fn build_with_native_mode_shared(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
    shared_rt: bool,
) -> Result<(), String> {
    build_with_thaw_js_routing_shared(
        input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
        static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt,
        None,
    )
}

/// Tests' `build` over the shared inner builder: the thaw-js lane is the only lane.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn build_with_thaw_js_routing(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
) -> Result<(), String> {
    build_with_thaw_js_routing_shared(
        input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
        static_link, assets, embed_native_addons, install_missing, icu4c, false, None,
    )
}

/// `--engine=` / `THAW_ENGINE`: `Some(true)` V8, `Some(false)` thaw-js, `None` unset (V8 where this build can have it).
fn forced_engine() -> Result<Option<bool>, String> {
    match std::env::var("THAW_ENGINE").as_deref() {
        Ok("v8") => Ok(Some(true)),
        Ok("thaw-js") => Ok(Some(false)),
        // thaw-cli's own tests are of thaw-js builds, also on a machine that has the V8 archive
        Ok("") | Err(_) => Ok(cfg!(test).then_some(false)),
        Ok(other) => Err(format!("--engine={other}: unknown engine (thaw-js or v8)")),
    }
}

/// Set by `thaw build` (not `-q`): `thaw run` and friends keep the program's stderr to itself.
pub(crate) static ENGINE_NOTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This thaw can build the V8 runtime without a download: `RUSTY_V8_ARCHIVE` names the archive (now, or when thaw
/// itself was built, see `main`).
fn v8_runtime_available() -> bool {
    std::env::var_os("RUSTY_V8_ARCHIVE").is_some_and(|path| Path::new(&path).is_file())
}

/// The first `thaw_tjs_*` function the program's IR calls that thaw-v8 only aborts in.
fn v8_missing_symbol(ir: &str) -> Option<&'static str> {
    const ABI: &str = include_str!("../../thaw-v8/src/abi.rs");
    let list = ABI.split_once("\nunimplemented_symbols! {")?.1.split_once('}')?.0;
    list.split(',').map(str::trim).filter(|name| !name.is_empty()).find(|name| {
        let call = format!("@{name}(");
        ir.lines().any(|line| !line.starts_with("declare ") && line.contains(&call))
    })
}

/// A global or `process` member `text` names that thaw-js has and thaw-v8 lacks (or that cannot work there).
// ponytail: a text scan, so comments count and computed names (`globalThis["cry" + "pto"]`) do not; drop entries as
// thaw-v8 gains them.
fn v8_gap_name(text: &str) -> Option<&'static str> {
    const WORDS: [&str; 1] = ["ShadowRealm"];
    const PROCESS: [&str; 3] = ["dlopen", "execve", "finalization"];
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let words: std::collections::HashSet<&str> = text.split(|c| !ident(c)).collect();
    WORDS.into_iter().find(|word| words.contains(word)).or_else(|| {
        text.match_indices("process.").find_map(|(at, found)| {
            let member = text[at + found.len()..].split(|c| !ident(c)).next()?;
            PROCESS.into_iter().find(|name| *name == member)
        })
    })
}

/// Whether `text` can start this executable again, which thaw-v8 cannot answer (its `thaw_tjs_run_cli` is a stub:
/// the child would run the whole program once more).
fn v8_runs_itself(text: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.split(|c| !ident(c)).any(|word| word == "fork" || word == "execPath")
        || ["argv[0]", "argv[1]", "argv0"].iter().any(|name| text.contains(name))
}

/// Whether the program's own code can hand the engine text the build does not see: `eval`, `Function(..)`, or a
/// `loadScript` of anything but one string literal. Such text cannot be checked, so it runs on thaw-js.
fn v8_unseen_script(source: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let function = |(at, _): (usize, &str)| !source[..at].ends_with(ident);
    // `{ eval: true }` is a `Worker` option (`v8_serves_workers` checks its source), not a call
    let eval = |(at, word): (usize, &str)| {
        !source[..at].ends_with(ident)
            && !source[at + word.len()..].starts_with(ident)
            && !source[at + word.len()..].trim_start().strip_prefix(':').is_some_and(|rest| rest.trim_start().starts_with("true"))
    };
    if source.match_indices("eval").any(eval) || source.match_indices("Function(").any(function) {
        return true;
    }
    source.match_indices("loadScript").any(|(at, found)| {
        let Some(argument) = source[at + found.len()..].trim_start().strip_prefix('(') else {
            return false; // the import or a mention, not a call
        };
        let argument = argument.trim_start();
        let Some(quote) = argument.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
            return true;
        };
        let mut chars = argument[1..].char_indices();
        while let Some((end, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if quote == '`' && argument[1 + end..].starts_with("${") {
                return true;
            } else if c == quote {
                return !argument[2 + end..].trim_start().trim_start_matches(',').trim_start().starts_with(')');
            }
        }
        true
    })
}

#[cfg(test)]
#[test]
fn default_engine_needs_to_see_every_script() {
    assert!(!v8_unseen_script("loadScript(`globalThis.f = (a) => a + 1;`);\nloadScript('x = \\'y\\'',);"));
    assert!(!v8_unseen_script("isFunction(x)"));
    for unseen in ["loadScript(code)", "loadScript(`a ${b}`)", "loadScript('a' + b)", "callDynamic('eval', x)", "new Function(s)"] {
        assert!(v8_unseen_script(unseen), "{unseen}");
    }
    assert_eq!(v8_gap_name("loadScript(`crypto.randomUUID()`)"), None);
    assert_eq!(v8_gap_name("process.stdin.on()"), None);
    assert_eq!(v8_gap_name("process.dlopen()"), Some("dlopen"));
    assert_eq!(v8_gap_name("process.umask()"), None);
    assert_eq!(v8_gap_name("process.env.A; cryptography()"), None);
    assert_eq!(v8_gap_name("await WebAssembly.compileStreaming(response)"), None);
    assert_eq!(v8_gap_name("atob(a); performance.now(); navigator.language; new WebSocket(u)"), None);
    assert_eq!(v8_gap_name("new ShadowRealm()"), Some("ShadowRealm"));
}

/// Whether thaw-v8's `node:worker_threads` serves the program's own `sources`: every `Worker` is constructed in place
/// as `new Worker(<literal source>, { eval: true, .. })`, and nothing names what is not ported yet (`SHARE_ENV`, a
/// worker's CPU and heap figures, snapshots and profiles, `moveMessagePortToContext`).
fn v8_serves_workers(sources: &[String]) -> bool {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{Expr, ImportSpecifier, Lit, MemberProp, ModuleExportName, Prop, PropName, PropOrSpread};

    struct Uses {
        names: Vec<String>,
        served: bool,
    }
    impl Uses {
        fn is_worker(&self, expr: &Expr) -> bool {
            match expr {
                Expr::Ident(name) => self.names.iter().any(|n| *n == *name.sym),
                Expr::Member(member) => matches!(&member.prop, MemberProp::Ident(p) if p.sym == *"Worker"),
                _ => false,
            }
        }
    }
    fn literal(expr: &Expr) -> Option<String> {
        match expr {
            Expr::Lit(Lit::Str(text)) => Some(text.value.to_string_lossy().into_owned()),
            Expr::Tpl(text) if text.exprs.is_empty() => {
                text.quasis.first()?.cooked.as_ref().map(|c| c.to_string_lossy().into_owned())
            }
            _ => None,
        }
    }
    fn eval_true(expr: &Expr) -> bool {
        let Expr::Object(object) = expr else { return false };
        object.props.iter().any(|prop| {
            let PropOrSpread::Prop(prop) = prop else { return false };
            let Prop::KeyValue(pair) = prop.as_ref() else { return false };
            matches!(&pair.key, PropName::Ident(key) if key.sym == *"eval")
                && matches!(pair.value.as_ref(), Expr::Lit(Lit::Bool(b)) if b.value)
        })
    }
    impl Visit for Uses {
        fn visit_import_specifier(&mut self, specifier: &ImportSpecifier) {
            if let ImportSpecifier::Named(named) = specifier {
                if matches!(&named.imported, Some(ModuleExportName::Ident(i)) if i.sym == *"Worker") {
                    self.names.push(named.local.sym.to_string());
                }
            }
        }
        fn visit_new_expr(&mut self, new: &thaw_parser::ast::NewExpr) {
            if !self.is_worker(&new.callee) {
                return new.visit_children_with(self);
            }
            let args = new.args.as_deref().unwrap_or_default();
            match (args.first().and_then(|a| literal(&a.expr)), args.get(1)) {
                // the worker's own source may spawn workers too
                (Some(source), Some(options)) if eval_true(&options.expr) => self.served &= v8_serves_workers(&[source]),
                _ => self.served = false,
            }
            args.visit_with(self);
        }
        // the class used any other way (passed on, subclassed, ...)
        fn visit_expr(&mut self, expr: &Expr) {
            self.served &= !self.is_worker(expr);
            expr.visit_children_with(self);
        }
    }
    const UNPORTED: &[&str] = &[
        "SHARE_ENV", "cpuUsage", "getHeapStatistics", "getHeapSnapshot", "startCpuProfile", "moveMessagePortToContext",
    ];
    sources.iter().all(|source| {
        if UNPORTED.iter().any(|name| source.contains(name)) {
            return false;
        }
        if !source.contains("Worker") {
            return true;
        }
        let Ok(module) = thaw_parser::parse_typescript(source) else { return false };
        let mut uses = Uses { names: vec!["Worker".into()], served: true };
        module.visit_with(&mut uses);
        uses.served
    })
}

#[cfg(test)]
#[test]
fn v8_serves_eval_workers_only() {
    let serves = |source: &str| v8_serves_workers(&[source.to_string()]);
    assert!(serves("import { Worker } from 'node:worker_threads'; new Worker(`1`, { eval: true });"));
    assert!(serves("import * as wt from 'node:worker_threads'; const w: wt.Worker = new wt.Worker('1', { eval: true, workerData: 1 });"));
    assert!(serves("import { MessageChannel } from 'node:worker_threads'; new MessageChannel();"));
    for other in [
        "new Worker(new URL('./w.js', import.meta.url));",
        "new Worker('./w.js', { eval: false });",
        "new Worker(source, { eval: true });",
        "new Worker('1', options);",
        "import { Worker as W } from 'node:worker_threads'; new W('./w.js');",
        "import { Worker } from 'node:worker_threads'; class Pool extends Worker {}",
        "const W = require('node:worker_threads').Worker;",
        "new Worker(`new Worker('./w.js')`, { eval: true });",
        "import { Worker, SHARE_ENV } from 'node:worker_threads';",
    ] {
        assert!(!serves(other), "{other}");
    }
    assert!(!v8_unseen_script("new Worker(`1`, { eval: true });"));
    assert!(v8_unseen_script("eval(code)"));
}

/// Why a program that needs an engine gets thaw-js although none was asked for; `None`: V8 serves it.
fn v8_fallback_reason(available: bool, napi: bool, static_link: bool, missing: &[&str], ir: impl FnOnce() -> String) -> Option<String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("V8 is only supported on Linux x86-64".into())
    } else if !available {
        Some("this thaw has no V8 runtime; set RUSTY_V8_ARCHIVE".into())
    } else if napi {
        Some("native addons are not supported on V8".into())
    } else if static_link {
        // V8's allocator defines `malloc`, which clashes with the static libc's
        Some("--static is not supported on V8".into())
    } else if !missing.is_empty() {
        Some(format!("not supported on V8: {}", missing.join(", ")))
    } else {
        v8_missing_symbol(&ir()).map(|name| format!("`{name}` is not implemented on V8"))
    }
}

#[cfg(test)]
#[test]
fn a_program_that_can_run_itself_again_stays_on_thaw_js() {
    assert!(v8_runs_itself("cp.fork(file)"));
    assert!(v8_runs_itself("spawn(process.execPath, ['-e', 'x'])"));
    assert!(v8_runs_itself("spawn(process.argv[0], [script])"));
    assert!(!v8_runs_itself("spawn('sh', process.argv.slice(2))"));
}

#[cfg(test)]
#[test]
fn default_engine_falls_back_with_a_reason() {
    let plain = || "  call void @thaw_tjs_run_cli()\ndeclare void @thaw_tjs_declare(ptr)".to_string();
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        assert_eq!(v8_fallback_reason(true, false, false, &[], plain), None);
    }
    for reason in [
        v8_fallback_reason(false, false, false, &[], plain),
        v8_fallback_reason(true, true, false, &[], plain),
        v8_fallback_reason(true, false, true, &[], plain),
        v8_fallback_reason(true, false, false, &["tls"], plain),
        v8_fallback_reason(true, false, false, &[], || "  call void @thaw_tjs_declare(ptr %0)".into()),
    ] {
        assert!(reason.is_some());
    }
    assert_eq!(v8_missing_symbol("  call void @thaw_tjs_declare(ptr %0)"), Some("thaw_tjs_declare"));
}

/// Marker error: a program that lowered timers to the native queue also needs a JS engine (or another
/// event-loop owner), so it is rebuilt with timers served by the build's engine (thaw-js or thaw-js).
const NATIVE_TIMERS_NEED_ENGINE: &str = "native timers need engine-served timers";

#[cfg(test)]
thread_local! {
    /// Errors of the native-timer build attempts on this thread (tests assert the retry happened or not).
    pub(crate) static NATIVE_TIMER_RETRIES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether a routed build's failure falls back to the thaw-js build. A native-timers conflict is not a
/// routing failure: the caller rebuilds the same routing with engine-served timers instead.
fn routed_failure_falls_back(error: &str) -> bool {
    error != NATIVE_TIMERS_NEED_ENGINE
}

/// Native timers are on unless `THAW_NATIVE_TIMERS=0`.
fn native_timers_enabled() -> bool {
    std::env::var("THAW_NATIVE_TIMERS").as_deref() != Ok("0")
}

#[cfg(test)]
mod native_timers_retry_tests {
    use super::*;

    #[test]
    fn native_timers_conflict_retries_without_the_legacy_engine_fallback() {
        // the conflict is not a routed failure: the retry keeps the routing (thaw-js or thaw-js by
        // the program's own needs) instead of recording a "fell back to thaw-js" blocker
        assert!(!routed_failure_falls_back(NATIVE_TIMERS_NEED_ENGINE));
        assert!(routed_failure_falls_back("some other build error"));
    }
}

thread_local! {
    static LIB_BUILD_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks the current thread as building a `thaw lib` library, where thaw-jit specialisation is the only way
/// to run a package function (there is no JS engine) and is lowered ahead of time on non-x86-64 targets.
struct LibBuildScope(bool);

impl LibBuildScope {
    fn enter(active: bool) -> Self {
        Self(LIB_BUILD_ACTIVE.with(|flag| flag.replace(active)))
    }
}

impl Drop for LibBuildScope {
    fn drop(&mut self) {
        LIB_BUILD_ACTIVE.with(|flag| flag.set(self.0));
    }
}

fn building_library() -> bool {
    LIB_BUILD_ACTIVE.with(std::cell::Cell::get)
}

/// Builds with the native `node:http` server, and once more with the JS server when that fails.
#[allow(clippy::too_many_arguments)]
fn build_with_thaw_js_routing_shared(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
    shared_rt: bool,
    lib_mode: Option<&LibBuildMode>,
) -> Result<(), String> {
    let build = || {
        build_with_native_timers_retry(
            input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
            static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
        )
    };
    thaw_hir::take_native_http_server_used();
    let native = build();
    let Err(error) = native else { return Ok(()) };
    if lib_mode.is_some() || !thaw_hir::take_native_http_server_used() {
        return Err(error);
    }
    thaw_hir::set_js_http_server(true);
    let routed = build();
    thaw_hir::set_js_http_server(false);
    let reason = error.strip_prefix("unsupported on thaw-js: ").unwrap_or(&error);
    // The first error is the one that names the program's problem.
    routed.map(|()| eprintln!("note: node:http server rebuilt on the JS server: {reason}")).map_err(|_| error)
}

#[allow(clippy::too_many_arguments)]
fn build_with_native_timers_retry(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
    shared_rt: bool,
    lib_mode: Option<&LibBuildMode>,
) -> Result<(), String> {
    let _lib_build = LibBuildScope::enter(lib_mode.is_some());
    clear_thaw_js_blockers();
    // Timers lower to thaw-runtime's queue first (no JS context for timer-only programs); any
    // failure, or a program that also needs a JS engine, is rebuilt with engine-served timers (the
    // build's routing decides whether that engine is thaw-js or thaw-js).
    if lib_mode.is_none() && native_timers_enabled() {
        thaw_hir::set_native_timers(true);
        let native = build_with_thaw_js_routing_inner(
            input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
            static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
        );
        thaw_hir::set_native_timers(false);
        match native {
            Ok(()) => return Ok(()),
            // Logged, never failed: the engine-timer rebuild below is the designed retry, and a
            // lowering gap here is only a missing native fast path (see the plan's R2 risks).
            Err(error) => {
                #[cfg(test)]
                NATIVE_TIMER_RETRIES.with(|retries| retries.borrow_mut().push(error.clone()));
                if error.starts_with("--engine=") {
                    return Err(error);
                }
                if error != NATIVE_TIMERS_NEED_ENGINE {
                    // In error mode the attempt's error carries the routed "unsupported on thaw-js" wrapper;
                    // this is a timer rebuild note, not a refusal, so drop that prefix.
                    let reason = error.strip_prefix("unsupported on thaw-js: ").unwrap_or(&error);
                    eprintln!("note: native timers rebuilt with engine timers: {reason}");
                }
            }
        }
    }
    build_with_thaw_js_routing_inner(
        input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
        static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_with_thaw_js_routing_inner(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    install_missing: bool,
    icu4c: bool,
    shared_rt: bool,
    lib_mode: Option<&LibBuildMode>,
) -> Result<(), String> {
    let mut result = build_with_native_mode_routed(
        input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
        static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
    );
    // A native `worker_threads` build that fails is retried once on thaw-js workers.
    if result.is_err() && crate::native_workers::retry_without_native() {
        if std::env::var_os("THAW_NATIVE_WORKERS_DEBUG").is_some() {
            eprintln!("native worker_threads build failed, retrying on thaw-js: {:?}", result.as_ref().err());
        }
        result = build_with_native_mode_routed(
            input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages,
            static_link, assets, embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
        );
    }
    crate::native_workers::reset();
    match result {
        // A refusal or routed failure is a build error: thaw-js is the only engine, there is no retry.
        Err(error) if routed_failure_falls_back(&error) && !error.starts_with("--engine=") => {
            let refused = thaw_js_recorded_refusals_text();
            let sep = if refused.is_empty() { "" } else { "; " };
            Err(format!("unsupported on thaw-js: {error}{sep}{refused}"))
        }
        result => result,
    }
}

thread_local! {
    /// The entry source rewritten by `v8_callbacks`, for the build that follows.
    static V8_CALLBACK_SOURCE: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

#[allow(clippy::too_many_arguments)]
fn build_with_native_mode_routed(
    input: &Path,
    output: &Path,
    extra_links: &[PathBuf],
    bridge_dts: &[PathBuf],
    ffi_metadata: &[PathBuf],
    registry_dir: &Path,
    use_packages: &[String],
    static_link: bool,
    assets: Option<&Path>,
    embed_native_addons: bool,
    // Fetch a bare import that isn't already in the registry (and isn't in
    // an adjacent `node_modules`) straight from npm, `npx`/`bun`-style.
    // `false` (tests, and `--no-install` on the CLI) keeps the build
    // offline and reports the existing "run `thaw install`" help instead.
    install_missing: bool,
    // `thaw build --icu4c`: compile the opt-in ICU4C backend into the
    // thaw-js staticlib for `Intl.Collator usage: 'search'`. ICU4C is
    // resolved at runtime via `dlopen`, so this only selects the feature
    // (no linker changes, and a program still runs without ICU4C).
    icu4c: bool,
    shared_rt: bool,
    // `thaw lib build`: compile `input` as a shared library instead of an executable.
    lib_mode: Option<&LibBuildMode>,
) -> Result<(), String> {
    if shared_rt && static_link {
        return Err("--shared-rt cannot be combined with --static".into());
    }
    if cfg!(target_vendor = "apple") && static_link {
        return Err("--static is not supported on macOS (there is no static libSystem)".into());
    }
    if static_link && !embed_native_addons {
        return Err("--static and --external-native cannot be used together".into());
    }
    if static_link {
        ensure_static_system_libraries()?;
        for path in extra_links {
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("so" | "dylib")
            ) {
                return Err(format!(
                    "--static cannot link shared library `{}`; provide a static archive (`.a`)",
                    path.display()
                ));
            }
        }
    }
    phase_mark("start");
    let (user_source, moved) = match V8_CALLBACK_SOURCE.take() {
        Some(source) => (source, true),
        None => (
            std::fs::read_to_string(input).map_err(|e| format!("failed to read `{}`: {e}", input.display()))?,
            false,
        ),
    };
    // V8: self-contained callbacks of npm packages run as JavaScript (`v8_callbacks`).
    let may_use_v8 = forced_engine()?.unwrap_or_else(v8_runtime_available);
    if !moved && lib_mode.is_none() && may_use_v8 && std::env::var("THAW_V8_JS_CALLBACKS").as_deref() != Ok("0") {
        if let Some((source, _package)) = crate::v8_callbacks::prepare(&user_source, registry_dir) {
            V8_CALLBACK_SOURCE.set(Some(source));
            let built = build_with_native_mode_routed(
                input, output, extra_links, bridge_dts, ffi_metadata, registry_dir, use_packages, static_link, assets,
                embed_native_addons, install_missing, icu4c, shared_rt, lib_mode,
            );
            V8_CALLBACK_SOURCE.set(None);
            match built {
                Ok(()) => return Ok(()),
                // the program as written decides whether there is an error
                Err(error) => eprintln!("thaw: compiling the callbacks instead: {error}"),
            }
        }
    }
    // A program that spawns itself as a worker thread runs `node:worker_threads` natively.
    let (user_source, native_workers) = match crate::native_workers::install(input, &user_source) {
        Some((source, guard)) => (source, Some(guard)),
        None => (user_source, None),
    };
    let user_source = module_graph::rewrite_builtin_dynamic_imports(&user_source);
    let scratch = BuildScratch::new(output)?;
    let external_native_dirs = (!embed_native_addons)
        .then(|| external_native_directories(output, &scratch))
        .transpose()?;
    let external_specifiers = module_graph::external_specifiers(input, &user_source)?;
    let mut runtime_packages = module_graph::external_runtime_specifiers(input, &user_source)?;
    let mut static_packages = module_graph::external_static_specifiers(input, &user_source)?;
    let dynamic_packages = module_graph::external_dynamic_specifiers(input, &user_source)?;
    let mut resolved_packages = use_packages.to_vec();
    runtime_packages.extend(use_packages.iter().cloned());
    static_packages.extend(use_packages.iter().cloned());
    for (specifier, location) in &external_specifiers {
        let package = if let Some(builtin) = path_builtin_name(specifier) {
            thaw_registry::resolve_builtin(builtin)
                .map_err(|error| format!("{location}: {error}"))?;
            specifier.clone()
        } else if specifier.starts_with("node:") {
            thaw_registry::resolve_builtin(specifier)
                .map_err(|error| format!("{location}: {error}"))?;
            specifier.clone()
        } else {
            let package = specifier.clone();
            if thaw_registry::resolve(registry_dir, &package).is_err() {
                if let Some(name) = external_package_name(&package) {
                    if let Some(node_modules) = installed_node_modules(input, &name) {
                        if thaw_registry::resolve(registry_dir, &name).is_err() {
                            thaw_registry::add_installed_root(registry_dir, &node_modules, &name)
                                .map_err(|error| {
                                format!(
                                    "{location}: failed to register installed `{name}`: {error}"
                                )
                            })?;
                        }
                        if package != name
                            && thaw_registry::resolve(registry_dir, &package).is_err()
                        {
                            thaw_registry::add_installed_subpath(
                                registry_dir,
                                &node_modules,
                                &package,
                            )
                            .map_err(|error| {
                                format!(
                                    "{location}: failed to register installed `{package}`: {error}"
                                )
                            })?;
                        }
                    }
                }
            }
            // Last resort, `npx`/`bun`-style: fetch the package from npm
            // into this build's own registry rather than making the user
            // run `thaw registry add` / `thaw install` first. The root
            // package name is fetched (a `pkg/sub` specifier's subpath is
            // then resolved from the installed root).
            //
            // Only a genuinely *absent* package is fetched -- one with no
            // registry directory at all. A directory that exists but still
            // fails to resolve (broken metadata, an unexported subpath, an
            // invalid name) is a real error, not a reason to hit the network
            // and replace it with an unrelated one from npm.
            if install_missing {
                let install = external_package_name(&package).unwrap_or_else(|| package.clone());
                if missing_from_registry(registry_dir, &install) {
                    if let Err(error) = thaw_registry::add(registry_dir, &install) {
                        return Err(format!("{location}: failed to fetch `{install}`: {error}"));
                    }
                }
            }
            thaw_registry::resolve(registry_dir, &package).map_err(|error| {
                let help = nearest_package_directory(input)
                    .map(|directory| format!("\nhelp: run `thaw install {}`", directory.display()))
                    .unwrap_or_default();
                format!("{location}: {error}{help}")
            })?;
            package
        };
        if !resolved_packages.contains(&package) {
            resolved_packages.push(package);
        }
    }
    // The realm `fetch` reads the global, which the thaw-js transport serves from the node:http and node:https
    // bundles: link them as if imported, at runtime only (their module loads on the first fetch, not eagerly).
    // They are `forced_runtime_only`: no typed declarations, so they cannot clash with the program's own imports.
    let mut forced_runtime_only = std::collections::HashSet::new();
    // the shim loads these even for an imported node:http, whose declarations it keeps (`generate_registry_shims`)
    let fetch_transport_bundles = {
        let sources = module_graph::graph_sources(input, &user_source)?;
        let sources = sources.iter().map(String::as_str).collect::<Vec<_>>();
        let fetch_transport_bundles = realm_fetch_transport_bundles(&sources);
        if !fetch_transport_bundles.is_empty() {
            for builtin in REALM_FETCH_TRANSPORT_BUNDLES {
                thaw_registry::resolve_builtin(builtin)?;
            }
            force_realm_fetch_bundles(
                &mut runtime_packages,
                &mut resolved_packages,
                &mut forced_runtime_only,
            );
        }
        fetch_transport_bundles
    };
    // a worker realm only has the bundles the program carries: link the builtins its workers `require`
    {
        let sources = module_graph::graph_sources(input, &user_source)?;
        let sources = sources.iter().map(String::as_str).collect::<Vec<_>>();
        let names = eval_worker_builtin_bundles(&sources, input.parent());
        force_worker_builtin_bundles(
            &names,
            &mut runtime_packages,
            &mut static_packages,
            &mut resolved_packages,
            &mut forced_runtime_only,
        );
    }
    // thaw-js: the installed packages the bundles require by name are compiled in too (they are the served peers)
    let served_peers = add_implicit_peers(
        registry_dir,
        &mut resolved_packages,
        &mut runtime_packages,
        &mut static_packages,
    );
    let mut native_addons = resolved_packages
        .iter()
        .filter(|package| runtime_packages.contains(*package))
        .filter(|package| path_builtin_name(package).is_none())
        .filter_map(|package| {
            thaw_registry::resolve(registry_dir, package)
                .ok()?
                .native_addon
        })
        .collect::<Vec<_>>();
    native_addons.sort();
    native_addons.dedup();
    let mut forced_jit_fallbacks = std::collections::HashSet::new();
    let (module, registry_native_libs, mut runtime_features, shim_source, mut manifest) = loop {
        let (
            registry_shim,
            registry_native_libs,
            qualified_call_rewrites,
            class_constructor_rewrites,
            class_method_rewrites,
            callback_instance_rewrites,
            static_class_method_rewrites,
            class_getter_rewrites,
            class_setter_rewrites,
            static_class_getter_rewrites,
            static_class_setter_rewrites,
            factory_class_rewrites,
            fallback_function_overload_rewrites,
            mut external_exports,
            external_namespace_aliases,
            external_nested_namespaces,
            mut external_export_assignments,
            external_module_indices,
            runtime_features,
            jit_symbol_origins,
        ) = generate_registry_shims(
            registry_dir,
            &resolved_packages,
            &runtime_packages,
            &static_packages,
            &dynamic_packages,
            &user_source,
            &thaw_parser::common::FileName::Real(input.to_path_buf()),
            embed_native_addons,
            output,
            external_native_dirs.as_ref().map(|dirs| dirs.0.as_path()),
            &forced_jit_fallbacks,
            &forced_runtime_only,
            &fetch_transport_bundles,
            &served_peers,
        )?;
        let external_resolutions =
            registry_import_meta_resolutions(registry_dir, &resolved_packages);
        // `qs.stringify(x)`-style calls, for a name that collided across two
        // `--use`d packages, only exist as source-level syntax sugar over the
        // package-qualified alias `generate_registry_shims` actually
        // generated -- see `rewrite_qualified_calls`'s doc comment. A no-op
        // (and no parse at all) when there were no collisions.
        let (registry_shim, js_infer_aot) = if std::env::var("THAW_JS_INFER").as_deref() == Ok("1")
        {
            js_infer_patch_shim(
                registry_shim,
                registry_dir,
                &resolved_packages,
                &user_source,
            )
        } else {
            (registry_shim, JsInferAot::default())
        };
        for (package, symbol, clone) in &js_infer_aot.symbol_moves {
            // every export bound to the typed fallback symbol (`clamp` and `default`, ...) moves
            if let Some(exports) = external_exports.get_mut(package) {
                for target in exports.values_mut().filter(|t| *t == symbol) {
                    *target = clone.clone();
                }
            }
            for target in external_export_assignments
                .values_mut()
                .filter(|t| *t == symbol)
            {
                *target = clone.clone();
            }
        }
        let registry_shim_len = registry_shim.len();
        let mut shim_source = registry_shim + &generate_bridge_shims(bridge_dts)?;
        if let Ok(path) = std::env::var("THAW_DUMP_SHIM") {
            // debugging aid: the generated registry shim (TypeScript) of this build. `path` keeps the LAST pass (the
            // thaw-js retry of a routed build overwrites the thaw-js pass); `path.passN` keeps every pass in order
            static DUMP_PASS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let pass = DUMP_PASS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let _ = std::fs::write(format!("{path}.pass{pass}"), &shim_source);
            let _ = std::fs::write(path, &shim_source);
        }
        if let Some(directory) = assets {
            shim_source.push_str(&generate_asset_shim(directory)?);
        }
        if static_link
            && (shim_source.contains("loadNativeAddonEmbedded(")
                || shim_source.contains("loadNativeAddon("))
        {
            return Err(
                "--static cannot include an N-API addon: `.node` modules require the dynamic loader; use the package's JavaScript fallback or a static `native.a` backend"
                    .into(),
            );
        }
        if let Ok(path) = std::env::var("THAW_JS_RUNTIME_DUMP_SHIM") {
            let _ = std::fs::write(
                format!("{path}.routed"),
                &shim_source,
            );
        }
        #[allow(unused_mut)]
        let mut manifest = serde_json::json!({
            "packages": resolved_packages,
            // Packages whose bundles run on the thaw-js runtime.
            "thaw_js_routed": thaw_js_routed_packages(&shim_source),
            "napi": shim_source.contains("loadNativeAddonEmbedded(")
                || shim_source.contains("loadNativeAddon(")
                || shim_source.contains("embedExecutable("),
        });
        manifest["thaw_js"] = thaw_js_eligibility(registry_dir, &resolved_packages);
        manifest["thaw_js_blockers"] = thaw_js_blockers_manifest();
        if std::env::var("THAW_JS_INFER").as_deref() == Ok("1") {
            manifest["js_infer"] = js_infer_entries(registry_dir, &resolved_packages, &user_source);
            manifest["js_infer_aot"] = js_infer_aot_manifest(&js_infer_aot);
        }
        let constructor_package_qualifiers =
            package_qualifier_identifiers(resolved_packages.iter().map(String::as_str));
        let transform = |source: &str, module_path: &Path, is_override: bool| {
            let input_name = if is_override && source != user_source.as_str() {
                thaw_parser::common::FileName::Custom(format!(
                    "{} (in-memory entry override)",
                    module_path.display()
                ))
            } else {
                thaw_parser::common::FileName::Real(module_path.to_path_buf())
            };
            let imported_overload_aliases = fallback_function_overload_rewrites
                .iter()
                .map(|rewrite| rewrite.0.clone())
                .collect();
            let qualified = rewrite_qualified_calls_named(
                source,
                &qualified_call_rewrites,
                &imported_overload_aliases,
                &constructor_package_qualifiers,
                &input_name,
            )?;
            let qualified_name = if qualified != source {
                thaw_parser::common::FileName::Custom(format!(
                    "{input_name} (registry rewrite stage 1)"
                ))
            } else {
                input_name
            };
            let methods = rewrite_external_class_methods_with_static_qualified_named(
                &qualified,
                &class_constructor_rewrites,
                &class_method_rewrites,
                &callback_instance_rewrites,
                &static_class_method_rewrites,
                &class_getter_rewrites,
                &class_setter_rewrites,
                &static_class_getter_rewrites,
                &static_class_setter_rewrites,
                &factory_class_rewrites,
                &fallback_function_overload_rewrites,
                &constructor_package_qualifiers,
                &qualified_name,
            )?;
            let methods_name = if methods != qualified {
                thaw_parser::common::FileName::Custom(format!(
                    "{qualified_name} (registry rewrite stage 2)"
                ))
            } else {
                qualified_name
            };
            rewrite_external_class_constructors_named(
                &methods,
                &class_constructor_rewrites,
                &constructor_package_qualifiers,
                &methods_name,
            )
        };
        let mut module = module_graph::bundle_with_named_source_transform(
            input,
            &user_source,
            &external_exports,
            &external_namespace_aliases,
            &external_nested_namespaces,
            &external_resolutions,
            &external_export_assignments,
            &external_module_indices,
            &transform,
        )?;
        thaw_hir::set_user_source_ranges(module.body.iter().map(|item| {
            let span = thaw_parser::common::Spanned::span(item);
            (span.lo.0, span.hi.0)
        }).collect());
        if !shim_source.is_empty() {
            let (mut shim, shim_source_map) = thaw_parser::parse_typescript_with_shared_source_map_named(
                &shim_source,
                thaw_parser::common::FileName::Custom(
                    "generated registry and bridge shims.ts".into(),
                ),
            )?;
            for item in &mut shim.body {
                let thaw_parser::ast::ModuleItem::Stmt(thaw_parser::ast::Stmt::Expr(statement)) =
                    item
                else {
                    continue;
                };
                if shim_source_map.lookup_byte_offset(statement.span.lo).pos.0 as usize
                    >= registry_shim_len
                {
                    continue;
                }
                let thaw_parser::ast::Expr::Lit(thaw_parser::ast::Lit::Str(value)) =
                    statement.expr.as_ref()
                else {
                    continue;
                };
                if matches!(
                    value.value.as_str(),
                    Some("__thaw_internal_execution:0" | "__thaw_internal_execution:1")
                ) || value
                    .value
                    .as_str()
                    .is_some_and(|text| text.starts_with("__thaw_internal_module:"))
                {
                    // Only compiler-produced registry shim statements receive
                    // the sentinel span recognized by HIR; user source and
                    // later bridge shims cannot switch initializer execution.
                    statement.span = Default::default();
                }
            }
            shim.body.extend(module.body);
            module.body = shim.body;
        }
        let mut newly_forced = std::collections::HashSet::new();
        if !jit_symbol_origins.is_empty() {
            for symbol in thaw_hir::jit_calls_requiring_dynamic_storage(&module)? {
                if let Some(origin) = jit_symbol_origins.get(&symbol) {
                    if !forced_jit_fallbacks.contains(origin) {
                        newly_forced.insert(origin.clone());
                    }
                }
            }
        }
        if !newly_forced.is_empty() {
            forced_jit_fallbacks.extend(newly_forced);
            continue;
        }
        break (
            module,
            registry_native_libs,
            runtime_features,
            shim_source,
            manifest,
        );
    };
    // The last shim pass judged every package: one thaw-js refused has no bundle in the shim, so the build fails here.
    let refusals = take_thaw_js_refusals();
    if !refusals.is_empty() {
        let why = refusals.iter().map(|(package, why)| format!("package `{package}` cannot run on thaw-js: {why}")).collect::<Vec<_>>().join("; ");
        return Err(format!("unsupported on thaw-js: {why}"));
    }
    // `SHARE_ENV` shares the environment table with a worker: `process.env.NAME` must read that table
    thaw_hir::set_shared_env_program(user_source.contains("SHARE_ENV"));
    thaw_hir::set_implicit_any(matches!(
        input.extension().and_then(|extension| extension.to_str()),
        Some("js" | "mjs" | "cjs")
    ));
    phase_mark("registry+parse+bundle");
    let mut program = thaw_hir::lower_module(&module)?;
    phase_mark("hir-lower");
    thaw_hir::release_jsvalue_locals(&mut program);
    thaw_hir::elide_proven_class_asserts(&mut program);
    for (symbol, metadata) in read_ffi_metadata(ffi_metadata)? {
        let param_count = program
            .extern_functions
            .iter()
            .find(|signature| signature.symbol == symbol)
            .map(|signature| signature.params.len())
            .ok_or_else(|| {
                format!("FFI metadata references unknown ambient function `{symbol}`")
            })?;
        thaw_hir::set_ffi_error_abi(&mut program, &symbol, metadata.error_abi)?;
        thaw_hir::set_ffi_ownership(
            &mut program,
            &symbol,
            metadata.return_ownership,
            metadata.error_ownership,
        )?;
        thaw_hir::set_ffi_string_abi(
            &mut program,
            &symbol,
            metadata
                .param_string_abis
                .unwrap_or_else(|| vec![thaw_hir::FfiStringAbi::NullTerminated; param_count]),
            metadata.return_string_abi,
            metadata.calling_convention,
            metadata.aggregate_return_abi,
        )?;
        if let Some(layout) = metadata.aggregate_return_layout {
            thaw_hir::set_ffi_aggregate_layout(&mut program, &symbol, layout)?;
        }
        thaw_hir::set_ffi_variadic_abi(&mut program, &symbol, metadata.variadic_abi)?;
    }

    let context = Context::create();
    // First without the thaw-js branch of dynamic `+` (it alone would disable turn resets); redo with it
    // only if the program uses thaw-js anyway, since live handles can then reach that `+`.
    let commonjs_entry = module_graph::entry_is_commonjs(input, &user_source)?;
    let mut live_add_branch = false;
    let compiler = loop {
        let mut compiler = HirCompiler::new(&context, input.to_string_lossy().as_ref());
        compiler.set_codegen_opt(codegen_opt_level()?);
        compiler.set_commonjs_entry(commonjs_entry);
        compiler.set_uses_async_hooks(user_source.contains("async_hooks"));
        compiler.set_live_add_branch(live_add_branch);
        // The table is registered in shared-runtime programs too: a DLL cannot resolve executable symbols (no RTLD_DEFAULT on Windows).
        compiler.set_host_symbol_table(lib_mode.is_none());
        compiler.set_thread_local_globals(std::env::var_os("THAW_THREAD_LOCAL_GLOBALS").is_some());
        compiler.set_jit_aot(match std::env::var("THAW_JIT_AOT").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
        if let Some(lib) = lib_mode {
            compiler.set_library_mode(lib.exports.clone());
        }
        // THAW_HIR_DUMP_FILE=<file> writes the lowered HIR (debug aid).
        if let Some(path) = std::env::var_os("THAW_HIR_DUMP_FILE") {
            let _ = std::fs::write(path, format!("{program:#?}"));
        }
        compiler.compile_program(&program)?;
        if live_add_branch || !compiler.uses_thaw_js() {
            break compiler;
        }
        live_add_branch = true;
    };
    phase_mark("llvm-ir");
    if compiler.native_timers_conflict() {
        return Err(NATIVE_TIMERS_NEED_ENGINE.to_string());
    }
    let uses_napi = compiler.uses_napi();
    if compiler.uses_thaw_js()
        && std::env::var("THAW_JS_RUNTIME_DEBUG").as_deref() == Ok("1")
        && std::env::var_os("THAW_JS_RUNTIME_DUMP_FN").is_some()
    {
        report_thaw_js_mixed(&compiler.print_to_string());
    }
    runtime_features.extend(module_graph::runtime_features(input, &user_source)?);
    // The shim holds the bundles as escaped string literals, which the gating scan cannot read: the bundles' own
    // `needs-*` markers come from `runtime_features` above (scanned raw in `generate_registry_shims`).
    runtime_features.extend(
        thaw_bridge::required_runtime_features(&shim_source)
            .into_iter()
            .filter(|f| !f.starts_with(GATE_PREFIX)),
    );
    if icu4c { runtime_features.extend(["intl", "icu4c"]); }
    // The gated thaw-js native groups (zlib, tls, node-crypto) the program may reach; a native addon can run any code.
    let gated_needed: std::collections::BTreeSet<&str> = runtime_features
        .iter()
        .copied()
        .filter(|f| f.starts_with(GATE_PREFIX))
        .collect();
    runtime_features.retain(|f| !f.starts_with(GATE_PREFIX));
    // `--shared-rt` links `libthaw_rt.so.1`: the core runtime, or with thaw-js too (one image,
    // one arena) when the program uses the JS engine. Default features only; napi and
    // runtime features fall back to the static archives, with a notice.
    let needs_intl = runtime_features.contains("intl") || compiler.uses_intl();
    let forced_variant = RT_VARIANT_OVERRIDE.with(std::cell::Cell::get);
    let forced = forced_engine()?;
    // What of the program thaw-v8 cannot run. It always has zlib, brotli, zstd and TLS, and SQLite when asked for.
    let mut v8_lacks: Vec<&str> = runtime_features.iter().copied().filter(|f| !["intl", "zlib", "brotli", "zstd", "wasm", "tls", "sqlite"].contains(f)).collect();
    let v8 = match forced {
        Some(v8) => v8,
        None if lib_mode.is_some() || !compiler.uses_thaw_js() => false,
        None => {
            if gated_needed.contains("needs-thaw-js") {
                v8_lacks.push("a Node module only thaw-js has (worker_threads, ...)");
            }
            // temporary, until thaw-v8 aliases compiled byte stores: on V8 a compiled worker's messages fail (host
            // query 60), its `SharedArrayBuffer` is a copy, and its limits and `process.exit` do not work
            if native_workers.is_some() {
                v8_lacks.push("a worker thread compiled natively");
            }
            // thaw-js's loader runs the form it wraps a plain script into; on V8 such a package exports nothing
            // (bridge.js answers `node:worker_threads` itself)
            if compiler.thaw_js_bundles().iter().any(|(name, bundle)| {
                name != "node:worker_threads" && bundle.contains("__thaw_bundle_entry_key = \"thaw-js:script\"")
            }) {
                v8_lacks.push("a package that is a plain script");
            }
            let own = module_graph::module_sources(input, &user_source)?;
            if own.iter().any(|source| v8_unseen_script(source)) {
                v8_lacks.push("a script that is only known at run time (eval, Function, loadScript of a non-literal)");
            }
            // a package's own `worker_threads` form is the registry's, which only thaw-js replaces
            let bundles = compiler.thaw_js_bundles();
            if bundles.iter().any(|(_, bundle)| bundle.contains("__thaw_worker_spawn"))
                || (bundles.iter().any(|(name, _)| name == "node:worker_threads") && !v8_serves_workers(&own))
            {
                v8_lacks.push("a worker that is not `new Worker(<literal>, { eval: true })`, or a worker_threads feature only thaw-js has");
            }
            // `fork` and running itself again (`process.execPath -e`, a script) need thaw-js's command line
            let spawns = compiler.thaw_js_bundles().iter().any(|(_, bundle)| bundle.contains("__thaw_child_process_"));
            let packages = compiler.thaw_js_bundles().iter().filter(|(name, _)| !name.starts_with("node:")).map(|(_, bundle)| bundle);
            if spawns && own.iter().chain(packages).any(|text| v8_runs_itself(text)) {
                v8_lacks.push("`child_process.fork` or a child that runs this program again");
            }
            // `node:wasi` hands its imports to thaw-js's own `WebAssembly`; V8's cannot read them
            if compiler.thaw_js_bundles().iter().any(|(_, bundle)| bundle.contains("__thawWasiOptions")) {
                v8_lacks.push("node:wasi");
            }
            // the node:* bundles are covered by `needs-thaw-js`: their other mentions are guarded or rare paths
            let packages = compiler.thaw_js_bundles().iter().filter(|(name, _)| !name.starts_with("node:")).map(|(_, bundle)| bundle);
            if let Some(name) = own.iter().chain(packages).find_map(|text| v8_gap_name(text)) {
                v8_lacks.push(name);
            }
            let reason = v8_fallback_reason(v8_runtime_available(), uses_napi, static_link, &v8_lacks, || compiler.print_to_string());
            match reason {
                // the callbacks were moved into JavaScript for V8: compile the program as written instead
                Some(reason) if moved => return Err(reason),
                Some(reason) => {
                    if ENGINE_NOTE.load(std::sync::atomic::Ordering::Relaxed) {
                        eprintln!("note: using thaw-js, not V8: {reason}");
                    }
                    false
                }
                None => true,
            }
        }
    };
    // Asked for by name: V8 lacks some of thaw-js's features; a program that only carries the
    // code, as most servers do, still runs, and one that calls it fails there.
    if v8 && compiler.uses_thaw_js() {
        if !v8_lacks.is_empty() {
            eprintln!("thaw: --engine=v8: not available yet, calls into them will fail: {}", v8_lacks.join(", "));
        }
        runtime_features.retain(|f| *f == "intl" || *f == "sqlite");
    }
    // `node:sqlite` on V8 has its own image and archive (thaw-v8's `sqlite` feature).
    let v8_sqlite = v8 && compiler.uses_thaw_js() && runtime_features.contains("sqlite");
    let other_features = runtime_features.iter().any(|f| *f != "intl" && !(v8_sqlite && *f == "sqlite"));
    // V8 is ~50 MB: a V8 program links it as a shared library unless `--static` asks otherwise.
    let shared_rt = shared_rt || (v8 && compiler.uses_thaw_js() && !static_link);
    let rt_variant = if shared_rt && !static_link && !uses_napi && lib_mode.is_none() {
        shared_rt_variant(needs_intl, other_features, forced_variant)?
    } else {
        None
    };
    let shared_rt_active = rt_variant.is_some();
    let shared_rt_js = shared_rt_active && compiler.uses_thaw_js();
    if shared_rt && !shared_rt_active && lib_mode.is_none() {
        let reason = if uses_napi {
            "native addon in use"
        } else {
            "runtime feature in use"
        };
        eprintln!("thaw: --shared-rt: {reason}, falling back to the static runtime");
    }
    if let Some(variant) = rt_variant {
        manifest["shared_rt"] = serde_json::json!(true);
        // Base keeps the manifest exactly as before.
        if variant == RtVariant::Intl {
            manifest["shared_rt_variant"] = serde_json::json!("intl");
        }
    }
    if v8 {
        let unsupported = if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some("targets other than Linux x86-64".to_string())
        } else if lib_mode.is_some() {
            Some("`thaw lib`".to_string())
        } else if uses_napi {
            Some("native addons".to_string())
        } else {
            None
        };
        if let Some(what) = unsupported {
            return Err(format!("--engine=v8 does not support {what} yet"));
        }
        manifest["engine"] = serde_json::json!("v8");
    }
    if let Some(lib) = lib_mode {
        let library_features = runtime_features.iter().any(|f| *f != "intl") || (needs_intl && lib.variant != RtVariant::Intl);
        if uses_napi || compiler.uses_thaw_js() || library_features {
            return Err(format!(
                "not-libraryizable: package needs a JS engine or a runtime feature (L2): napi={uses_napi} thaw_js={} features={runtime_features:?}",
                compiler.uses_thaw_js()
            ));
        }
        compiler.embed_package_metadata(&lib.metadata)?;
    } else {
        let marker = format!("{ARTIFACT_MARKER}{manifest}");
        compiler.embed_artifact_metadata(marker.as_bytes())?;
    }

    let obj_path = scratch.path.join("input.o");
    // The four default-feature archives are needed unless the shared runtime or library mode is used (both
    // known by now), so their cargo freshness checks overlap the LLVM passes and codegen below.
    let runtime_prebuild = spawn_if(lib_mode.is_none() && rt_variant.is_none(), || {
        prebuild_staticlibs(&["thaw-arena", "thaw-runtime", "thaw-std", "thaw-jit"])
    });
    write_object_cached(&compiler, &obj_path, lib_mode.is_some())?;
    phase_mark("llvm-passes+codegen");
    if let Some(lib) = lib_mode {
        return link_library(&obj_path, output, lib);
    }

    // Always link the runtime support crates: thaw-arena backs array/object allocation
    // (Phase 1/2), thaw-runtime backs the Lambda event loop for
    // `handler`-based programs (Phase 2), thaw-std backs `fetch`/`JSON.*`,
    // thaw-js backs `loadScript`/`callDynamic` (docs/design/bridge.md
    // section 7). It is built and
    // linked only when LLVM found a call into that host.
    let shared_rt_lib = rt_variant.map(|variant| build_rt_shared_library(shared_rt_js.then_some(match (v8, v8_sqlite) {
        (true, true) => "v8-sqlite",
        (true, false) => "v8",
        _ => "thaw-js",
    }), variant)).transpose()?;
    let static_rt_libs = match shared_rt_lib {
        Some(_) => None,
        None => {
            // Finish the overlapped checks (a no-op when none were started); results land in the memo, and
            // a failed check is still reported by the `build_staticlib` calls below, as before.
            if let Some(handle) = runtime_prebuild {
                let _ = handle.join();
            }
            Some((
                build_staticlib("thaw-arena")?,
                build_staticlib("thaw-runtime")?,
                build_staticlib("thaw-std")?,
                build_staticlib("thaw-jit")?,
            ))
        }
    };
    // thaw-js carries its own copy of thaw-intl (a leaf crate, `Intl` polyfill natives) when the program
    // references `Intl`; its `thaw_intl_*` exports then also serve the native locale calls, so the
    // standalone thaw-intl archive would define them twice.
    let thaw_js_intl = compiler.uses_thaw_js() && runtime_features.contains("intl");
    // `wasm` programs (WebAssembly, node:wasi) get thaw-js's `wasi` feature, which implies `wasm`.
    let thaw_js_wasm = compiler.uses_thaw_js() && runtime_features.contains("wasm");
    // `node:sqlite` programs get thaw-js's `sqlite` feature (bundled SQLite); other programs link none of it.
    let thaw_js_sqlite = compiler.uses_thaw_js() && runtime_features.contains("sqlite");
    // `node:zlib` zstd programs get thaw-js's `zstd` feature (C libzstd); other programs link none of it.
    let thaw_js_zstd = compiler.uses_thaw_js() && runtime_features.contains("zstd");
    let mut thaw_js_features: Vec<&str> = [
        (thaw_js_intl, "intl"),
        (thaw_js_wasm, "wasi"),
        (thaw_js_sqlite, "sqlite"),
        (thaw_js_zstd, "zstd"),
    ]
        .into_iter()
        .filter_map(|(on, feature)| on.then_some(feature))
        .collect();
    let gates = thaw_js_gate_features(&gated_needed, uses_napi, thaw_js_zstd);
    // every gated group kept and nothing else asked for: the default feature set, the prepared archive
    let default_build = thaw_js_features.is_empty() && gates.len() == THAW_JS_GATES.len();
    thaw_js_features.extend(gates);
    let thaw_js_lib = (compiler.uses_thaw_js() && !shared_rt_js)
        .then(|| {
            if v8_sqlite {
                build_staticlib_with_features("thaw-v8", &["zstd", "tls", "sqlite"])
            } else if v8 {
                build_staticlib("thaw-v8")
            } else if default_build {
                build_staticlib("thaw-js")
            } else {
                // without default features: the gated groups are exactly the ones in the list
                build_staticlib_with_features("thaw-js", &thaw_js_features)
            }
        })
        .transpose()?;
    let intl_lib = (compiler.uses_intl() && !thaw_js_intl && !shared_rt_active)
        .then(|| build_staticlib("thaw-intl"))
        .transpose()?;
    let napi_lib = uses_napi
        .then(|| match napi_features(compiler.uses_thaw_js()) {
            None => build_staticlib_without_default_features("thaw-napi"),
            Some(features) => {
                let features = features.iter().map(String::as_str).collect::<Vec<_>>();
                build_staticlib_with_features("thaw-napi", &features)
            }
        })
        .transpose()?;
    // The thaw-js-engine `thaw-napi` reaches thaw-js through `extern "C"` `thaw_tjs_*` calls only,
    // so the thaw-js archive must follow it on the link line (see the trailing pass below).
    let napi_uses_thaw_js = uses_napi && compiler.uses_thaw_js();
    if let Some(napi_lib) = &napi_lib {
        validate_native_addon_imports(&native_addons, napi_lib)?;
    }
    // Windows: addons import the Node-API from `thaw_napi.dll`, whose thunks resolve to this program's own
    // exports, so the program exports every `napi_*` by name and the per-user `thaw_napi.dll` is made current.
    let napi_windows_exports = match (&napi_lib, cfg!(windows)) {
        (Some(napi_lib), true) => {
            let names = napi_names_of(napi_lib)?;
            #[cfg(windows)]
            {
                let root = crate::rt_dll::shared_root(&|name| std::env::var(name).ok())
                    .ok_or("N-API on Windows: neither THAW_RT_DIR nor LOCALAPPDATA is set")?;
                crate::napi_win::install_forwarder(&root, &names)?;
            }
            crate::napi_win::host_export_args(&names)
        }
        _ => Vec::new(),
    };

    // `--link <path>` lets a program using `declare function` (see
    // docs/design/bridge.md section 6) actually resolve at link time,
    // until thaw-registry can fetch/build that library automatically.
    // Windows links through clang (lld-link) with the MSVC library directories in `LIB`.
    let mut linker = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    #[cfg(windows)]
    linker.env(
        "LIB",
        crate::msvc::lib_env(&|name| std::env::var(name).ok(), crate::msvc::lib_arch())?,
    );
    if let Some(arg) = preferred_linker_arg(static_link, lld_available()) {
        linker.arg(arg);
    }
    if cfg!(target_os = "linux") {
        linker.arg("-no-pie");
    }
    if static_link && !cfg!(windows) {
        linker.arg("-static").arg("-Wl,--no-dynamic-linker");
    }
    linker.arg(&obj_path);
    #[cfg(target_os = "linux")]
    if let Some(library) = shared_rt_lib.as_ref().filter(|_| v8 && shared_rt_js) {
        if let Some(cache) = crate::v8_code_cache::object(library, compiler.thaw_js_bundles(), &scratch.path) {
            linker.arg(cache);
            phase_mark("v8-code-cache");
        }
    }
    // thaw-jit is not linked here: libthaw_rt.so carries it (one copy of thaw-arena for all).
    if let Some(rt_lib) = &shared_rt_lib {
        if cfg!(windows) {
            linker.args(windows_shared_rt_link_args(rt_lib, &scratch.path)?);
        } else {
            // a copy beside the program (`THAW_BUNDLE_RT`, or deployed by hand) wins over the build cache
            if v8 && cfg!(target_os = "linux") {
                linker.arg("-Wl,-rpath,$ORIGIN");
            }
            linker.arg(rt_lib).arg(format!(
                "-Wl,-rpath,{}",
                rt_lib.parent().unwrap_or(Path::new("/")).display()
            ));
        }
    }
    if let Some((arena_lib, runtime_lib, std_lib, jit_lib)) = &static_rt_libs {
        linker.arg(arena_lib);
        // `std_lib`/`runtime_lib` have a genuine two-way symbol dependency:
        // thaw-std's `json.rs` calls a couple of thaw-runtime date/string
        // helpers, and thaw-runtime's `AnyKey`/any-array search call
        // thaw-std's `Json` comparison helpers (see thaw-std's own doc
        // comment on `thaw_json_strict_equal`). A single left-to-right
        // archive scan only resolves the *forward* direction (an archive
        // can't be reopened for a symbol that only becomes outstanding once
        // a *later* archive is scanned) -- listed twice each here, a
        // portable fix needing no `--start-group`/`--end-group`
        // linker-specific support, so the second `std_lib` pass picks up
        // what the first `runtime_lib` pass left outstanding.
        linker
            .arg(std_lib)
            .arg(runtime_lib)
            .arg(std_lib)
            .arg(runtime_lib)
            .arg(jit_lib);
    }
    if let Some(thaw_js_lib) = &thaw_js_lib {
        linker.arg(thaw_js_lib);
        if v8 && cfg!(target_os = "linux") {
            linker.arg(V8_WRAP_MMAP);
        }
    }
    if let Some(intl_lib) = intl_lib {
        // Needs thaw-arena's string allocator, which may only be pulled in by this archive.
        linker.arg(intl_lib);
        if let Some((arena_lib, ..)) = &static_rt_libs {
            linker.arg(arena_lib);
        }
    }
    if let Some(napi_lib) = napi_lib {
        linker.arg(napi_lib);
    }
    if let (true, Some(thaw_js_lib)) = (napi_uses_thaw_js, &thaw_js_lib) {
        // Second pass: the napi archive's `thaw_tjs_*` references come after the first thaw-js pass.
        linker.arg(thaw_js_lib);
    }
    // thaw-js (`thaw_js_dynamic_object_query`) and thaw-napi also call
    // back into thaw-std's `Json` helpers the same "resolved at link time"
    // way -- another trailing pass over `std_lib`/`runtime_lib` after both
    // archives, for the same backward-reference reason as the doubled
    // pair above.
    if let Some((_, runtime_lib, std_lib, _)) = &static_rt_libs {
        linker.arg(std_lib).arg(runtime_lib);
    }
    linker
        // thaw-js's C code calls libm math functions directly; `rustc`
        // normally adds `-lm` automatically when it does the final link,
        // but this is a manual `cc` invocation instead.
        .args(libm_and_dl_args())
        .args(apple_system_libs())
        // Every support crate is a static archive. Keep only the runtime
        // sections reached by this particular program, then remove the
        // remaining symbol/debug tables from the final executable. This is
        // especially important for the optional thaw-js/N-API hosts, whose
        // unrelated feature implementations otherwise survive the link.
        .args(gc_and_keep_args())
        .args(&registry_native_libs)
        .args(extra_links);
    if !static_link {
        if uses_napi {
            // Native addons resolve only the public Node-API surface from the
            // executable. Exporting every Rust symbol keeps otherwise unreachable
            // TLS/WASM/runtime sections alive and bloats dynamic symbol tables.
            if cfg!(windows) {
                linker.args(&napi_windows_exports);
            } else {
                linker.args(export_args(&napi_export_args()));
            }
        }
        if compiler.uses_thaw_js() && !shared_rt_js {
            // Promise-valued native callbacks poll these through RTLD_DEFAULT
            // while they reenter the active thaw-js or thaw-js context.
            linker.args(export_args(&js_callback_export_args()));
        }
        if thaw_js_drain_export_needed(compiler.uses_thaw_js()) && !shared_rt_js {
            // The thaw-js loop drains compiled native continuations through RTLD_DEFAULT (host.rs).
            linker.args(export_args(&thaw_js_extra_export_args()));
            linker.args(export_args(&thaw_js_ready_export_args()));
        }
    }
    // `THAW_KEEP_SYMBOLS=1`: leave the symbol table in (profiling a generated program with gdb).
    if std::env::var_os("THAW_KEEP_SYMBOLS").is_none() {
        linker.args(strip_args());
    }
    phase_mark("runtime-archives");
    let link_output = linker
        .arg("-o")
        .arg(scratch.path.join("program"))
        .output()
        .map_err(|e| format!("failed to invoke system `cc` linker: {e}"))?;

    if !link_output.status.success() {
        let stderr = String::from_utf8_lossy(&link_output.stderr);
        let hint = if static_link {
            "\nstatic linking requires the target's static libc/libm/libdl archives (on Fedora, install glibc-static; alternatively use a musl toolchain)"
        } else {
            ""
        };
        return Err(format!("linking failed:\n{stderr}{hint}"));
    }

    phase_mark("link");
    let linked = scratch.path.join("program");
    let linked_bytes = std::fs::read(&linked).map_err(|error| {
        format!(
            "failed to inspect linked artifact `{}`: {error}",
            linked.display()
        )
    })?;
    let linked_manifest = artifact_manifest_from_bytes(&linked_bytes)?;
    if linked_manifest != manifest {
        return Err("linked artifact metadata differs from the build manifest".into());
    }

    if static_link && !cfg!(target_vendor = "apple") && elf_has_program_interpreter(&linked)? {
        return Err(format!(
            "static link produced `{}` with a dynamic ELF interpreter",
            output.display()
        ));
    }

    publish_build_artifacts(&scratch, output, external_native_dirs.as_ref())?;

    // `--bundle` (Windows): ship the shared runtime DLL beside the program so it also runs without the per-user copy.
    if v8 && std::env::var_os("THAW_BUNDLE_RT").is_some() {
        if let Some(rt_lib) = &shared_rt_lib {
            let target = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).join(rt_lib.file_name().unwrap_or_default());
            std::fs::copy(rt_lib, &target).map_err(|e| format!("failed to copy `{}` next to the program: {e}", rt_lib.display()))?;
        }
    }
    if cfg!(windows) && std::env::var_os("THAW_BUNDLE_RT").is_some() {
        if let Some(rt_lib) = &shared_rt_lib {
            let dll = rt_lib.with_extension("dll");
            let target = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).join(dll.file_name().unwrap_or_default());
            std::fs::copy(&dll, &target).map_err(|e| format!("failed to copy `{}` next to the program: {e}", dll.display()))?;
        }
    }

    Ok(())
}

struct BuildScratch {
    path: PathBuf,
    preserve: std::cell::Cell<bool>,
}

impl BuildScratch {
    fn new(output: &Path) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        for _ in 0..100 {
            let path = parent.join(format!(
                ".thaw-build-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        preserve: std::cell::Cell::new(false),
                    })
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!(
                        "failed to create build directory `{}`: {error}",
                        path.display()
                    ))
                }
            }
        }
        Err(format!(
            "failed to reserve a build directory beside `{}`",
            output.display()
        ))
    }
}

impl Drop for BuildScratch {
    fn drop(&mut self) {
        if !self.preserve.get() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn external_native_directories(
    output: &Path,
    scratch: &BuildScratch,
) -> Result<(PathBuf, PathBuf), String> {
    let name = output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("output path has no valid file name")?;
    let destination = output.with_file_name(format!("{name}.native"));
    let staging = scratch.path.join("native");
    std::fs::create_dir(&staging)
        .map_err(|error| format!("failed to create `{}`: {error}", staging.display()))?;
    Ok((staging, destination))
}

fn publish_build_artifacts(
    scratch: &BuildScratch,
    output: &Path,
    external_native_dirs: Option<&(PathBuf, PathBuf)>,
) -> Result<(), String> {
    let staged_output = scratch.path.join("program");
    let old_output = scratch.path.join("old-program");
    let old_native = scratch.path.join("old-native");
    if output.is_dir() {
        return Err(format!("output `{}` is a directory", output.display()));
    }
    let has_native = if let Some((staging, destination)) = external_native_dirs {
        if destination.symlink_metadata().is_ok() && !destination.is_dir() {
            return Err(format!(
                "native output `{}` is not a directory",
                destination.display()
            ));
        }
        std::fs::read_dir(staging)
            .map_err(|error| format!("failed to read `{}`: {error}", staging.display()))?
            .next()
            .transpose()
            .map_err(|error| format!("failed to inspect `{}`: {error}", staging.display()))?
            .is_some()
    } else {
        false
    };
    let had_output = output.symlink_metadata().is_ok();
    if had_output {
        std::fs::rename(output, &old_output)
            .map_err(|error| format!("failed to save `{}`: {error}", output.display()))?;
    }
    let mut installed_native = false;
    let mut had_native = false;
    if let Some((staging, destination)) = external_native_dirs {
        had_native = destination.symlink_metadata().is_ok();
        if had_native {
            if let Err(error) = std::fs::rename(destination, &old_native) {
                return Err(rollback_publish_failure(
                    scratch,
                    format!("failed to save `{}`: {error}", destination.display()),
                    output,
                    &old_output,
                    had_output,
                    None,
                    &old_native,
                    false,
                    false,
                ));
            }
        }
        if has_native {
            if let Err(error) = std::fs::rename(staging, destination) {
                return Err(rollback_publish_failure(
                    scratch,
                    format!("failed to install `{}`: {error}", destination.display()),
                    output,
                    &old_output,
                    had_output,
                    Some(destination),
                    &old_native,
                    had_native,
                    false,
                ));
            }
            installed_native = true;
        }
    }
    if let Err(error) = std::fs::rename(&staged_output, output) {
        return Err(rollback_publish_failure(
            scratch,
            format!("failed to install `{}`: {error}", output.display()),
            output,
            &old_output,
            had_output,
            external_native_dirs.map(|(_, destination)| destination.as_path()),
            &old_native,
            had_native,
            installed_native,
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn rollback_publish_failure(
    scratch: &BuildScratch,
    cause: String,
    output: &Path,
    old_output: &Path,
    had_output: bool,
    native_destination: Option<&Path>,
    old_native: &Path,
    had_native: bool,
    installed_native: bool,
) -> String {
    let mut failures = Vec::new();
    if let Some(destination) = native_destination {
        if installed_native {
            if let Err(error) = std::fs::remove_dir_all(destination) {
                failures.push(format!("remove new `{}`: {error}", destination.display()));
            }
        }
        if had_native {
            if let Err(error) = std::fs::rename(old_native, destination) {
                failures.push(format!("restore `{}`: {error}", destination.display()));
            }
        }
    }
    if had_output {
        if let Err(error) = std::fs::rename(old_output, output) {
            failures.push(format!("restore `{}`: {error}", output.display()));
        }
    }
    if failures.is_empty() {
        cause
    } else {
        scratch.preserve.set(true);
        format!(
            "{cause}; rollback failed ({}); saved artifacts remain in `{}`",
            failures.join("; "),
            scratch.path.display()
        )
    }
}

/// Symbol names from `nm`. `defined` selects the global definitions of an archive/library, otherwise the
/// undefined imports of an addon. GNU nm and Apple nm take different flags, and Mach-O names carry a `_`.
fn nm_symbols(path: &Path, defined: bool) -> Result<Vec<String>, String> {
    let args: &[&str] = match (cfg!(target_vendor = "apple"), defined) {
        (false, true) => &["-g", "--defined-only"],
        (false, false) => &["-D", "--undefined-only"],
        (true, true) => &["-g", "-U"],
        (true, false) => &["-u"],
    };
    // `llvm-nm` ships with the LLVM distribution on Windows; it has no dynamic-symbol (`-D`) mode for PE files.
    let program = if cfg!(windows) { "llvm-nm" } else { "nm" };
    let output = Command::new(program)
        .args(args.iter().filter(|arg| !(cfg!(windows) && **arg == "-D")))
        .arg(path)
        .output()
        .map_err(|error| format!("failed to inspect `{}` with nm: {error}", path.display()))?;
    // Apple's nm exits nonzero when a Rust archive holds an object from a newer LLVM, yet still lists the rest.
    let usable = output.status.success() || (cfg!(target_vendor = "apple") && !output.stdout.is_empty());
    if !usable {
        return Err(format!(
            "failed to inspect `{}` with nm: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().last().map(str::to_string))
        .map(|name| match name.strip_prefix('_') {
            Some(stripped) if cfg!(target_vendor = "apple") => stripped.to_string(),
            _ => name,
        })
        .collect())
}

fn validate_native_addon_imports(addons: &[PathBuf], napi_lib: &Path) -> Result<(), String> {
    let supported = napi_names_of(napi_lib)?.into_iter().collect::<std::collections::HashSet<_>>();
    for addon in addons {
        let imports = if cfg!(windows) { windows_addon_imports(addon)? } else { nm_symbols(addon, false)? };
        if let Some(error) = native_addon_compatibility_error(addon, &imports, &supported) {
            return Err(error);
        }
    }
    Ok(())
}

/// `napi_*` / `node_api_*` functions the napi archive defines.
fn napi_names_of(napi_lib: &Path) -> Result<Vec<String>, String> {
    Ok(nm_symbols(napi_lib, true)?
        .into_iter()
        .filter(|name| name.starts_with("napi_") || name.starts_with("node_api_"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect())
}

/// Windows addon: the names it imports from `thaw_napi.dll` (an addon importing the Node-API from `node.exe` is
/// refused). Other imports, such as KERNEL32, are the addon's own business.
fn windows_addon_imports(addon: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("llvm-readobj")
        .arg("--coff-imports")
        .arg(addon)
        .output()
        .map_err(|e| format!("failed to inspect `{}` with llvm-readobj: {e}", addon.display()))?;
    if !output.status.success() {
        return Err(format!("llvm-readobj failed on `{}`: {}", addon.display(), String::from_utf8_lossy(&output.stderr).trim()));
    }
    let imports = crate::napi_win::coff_imports(&String::from_utf8_lossy(&output.stdout));
    crate::napi_win::addon_napi_imports(&addon.display().to_string(), &imports)
}

/// `thaw napi-lib`: make `thaw_napi.lib` / `thaw_napi.dll` current in the per-user directory and print the `.lib` path.
fn run_napi_lib() -> Result<(), String> {
    if !cfg!(windows) {
        return Err("thaw napi-lib is for Windows addons (other platforms resolve napi_* from the executable)".into());
    }
    #[cfg(windows)]
    {
        let archive = build_staticlib_without_default_features("thaw-napi")?;
        let names = napi_names_of(&archive)?;
        let root = crate::rt_dll::shared_root(&|name| std::env::var(name).ok())
            .ok_or("neither THAW_RT_DIR nor LOCALAPPDATA is set")?;
        let dir = crate::napi_win::install_forwarder(&root, &names)?;
        println!("{}", dir.join("thaw_napi.lib").display());
    }
    Ok(())
}

fn native_addon_compatibility_error(
    addon: &Path,
    imports: &[String],
    supported: &std::collections::HashSet<String>,
) -> Option<String> {
    let missing = imports
        .iter()
        .filter(|name| name.starts_with("napi_") || name.starts_with("node_api_"))
        .filter(|name| !supported.contains(name.split('@').next().unwrap_or_default()))
        .cloned()
        .collect::<Vec<_>>();
    let internals = imports
        .iter()
        .filter(|name| {
            name.as_str() == "node_module_register"
                || name.contains("@v8@@")
                || name.contains("@node@@")
                || name.starts_with("_ZN2v8")
                || name.starts_with("_ZN4node")
                || name.starts_with("_ZNK2v8")
                || name.starts_with("_ZNK4node")
        })
        .cloned()
        .collect::<Vec<_>>();
    if missing.is_empty() && internals.is_empty() {
        return None;
    }
    let mut details = Vec::new();
    if !missing.is_empty() {
        details.push(format!(
            "unsupported Node-API symbols: {}",
            missing.join(", ")
        ));
    }
    if !internals.is_empty() {
        details.push(format!(
            "Node/V8 internal symbols are not part of Node-API: {}",
            internals.join(", ")
        ));
    }
    Some(format!(
        "native addon `{}` is not compatible with the Thaw N-API host: {}",
        addon.display(),
        details.join("; ")
    ))
}

fn napi_export_args() -> [&'static str; 2] {
    [
        "-Wl,--export-dynamic-symbol=napi_*",
        "-Wl,--export-dynamic-symbol=node_api_*",
    ]
}

fn js_callback_export_args() -> [&'static str; 8] {
    [
        "-Wl,--export-dynamic-symbol=thaw_runtime_poll_one",
        "-Wl,--export-dynamic-symbol=thaw_runtime_set_js_job_hooks",
        "-Wl,--export-dynamic-symbol=thaw_runtime_queue_js_job",
        "-Wl,--export-dynamic-symbol=thaw_runtime_cancel_js_job",
        "-Wl,--export-dynamic-symbol=thaw_runtime_set_js_turn_hook",
        "-Wl,--export-dynamic-symbol=thaw_runtime_microtask_checkpoint",
        "-Wl,--export-dynamic-symbol=thaw_promise_state",
        "-Wl,--export-dynamic-symbol=thaw_promise_mark_handled",
    ]
}

/// The thaw-js loop's native-continuation drain (`drain_native_continuations`, host.rs) looks this symbol up via
/// RTLD_DEFAULT; it is not in `thaw-js_callback_export_args` and must be exported from a thaw-js routed build.
fn thaw_js_extra_export_args() -> [&'static str; 16] {
    [
        // the Promise bridges are reactions: thaw-js subscribes to a compiled Promise and settles in its slot
        "-Wl,--export-dynamic-symbol=thaw_promise_subscribe",
        "-Wl,--export-dynamic-symbol=thaw_runtime_run_in_slot",
        "-Wl,--export-dynamic-symbol=thaw_runtime_async_work_pending",
        "-Wl,--export-dynamic-symbol=thaw_runtime_run_until_idle",
        // the thaw-js loop polls a compiled http server through RTLD_DEFAULT (host.rs poll_native_servers)
        "-Wl,--export-dynamic-symbol=thaw_http_poll_servers",
        // native Error write-through and tracked handle ids, looked up via RTLD_DEFAULT (host.rs native_error_write, tracked_handle_id)
        "-Wl,--export-dynamic-symbol=thaw_error_set_prop",
        "-Wl,--export-dynamic-symbol=thaw_error_delete_prop",
        "-Wl,--export-dynamic-symbol=thaw_json_borrowed_tracked_handle_id",
        "-Wl,--export-dynamic-symbol=thaw_json_borrowed_tracked_error_text",
        // compiled closure labels, looked up via RTLD_DEFAULT (host.rs function_label_symbol)
        "-Wl,--export-dynamic-symbol=thaw_function_label_for",
        // node:test mock.timers: the mocked clock cell the typed Date.now reads (web/test_mock_timers.rs, dlsym)
        "-Wl,--export-dynamic-symbol=thaw_mock_clock_set",
        "-Wl,--export-dynamic-symbol=thaw_mock_clock_clear",
        // the realm's createHook registers its native promise sink through RTLD_DEFAULT (host.rs native_async_hooks_set)
        "-Wl,--export-dynamic-symbol=thaw_runtime_async_hooks_set",
        // an AsyncLocalStorage asks for reaction contexts through RTLD_DEFAULT (host.rs native_async_frames_set)
        "-Wl,--export-dynamic-symbol=thaw_runtime_async_frames_set",
        // a fatal error ends a live server too: the loop drops pending timers and fd watchers first (host.rs abort_native_pending_work)
        "-Wl,--export-dynamic-symbol=thaw_runtime_abort_pending_work",
        "-Wl,--export-dynamic-symbol=thaw_runtime_callback_failed",
    ]
}

/// thaw-js looks up the ready-continuation hand-off (`park_native_ready` / `adopt_native_ready`, eventloop.rs) via RTLD_DEFAULT.
fn thaw_js_ready_export_args() -> [&'static str; 2] {
    [
        "-Wl,--export-dynamic-symbol=thaw_runtime_park_ready",
        "-Wl,--export-dynamic-symbol=thaw_runtime_adopt_ready",
    ]
}

fn thaw_js_drain_export_needed(uses_thaw_js: bool) -> bool {
    uses_thaw_js
}

/// Linker flags that differ between ELF (GNU ld/lld) and Mach-O (Apple ld). Everything else is shared.
#[cfg(not(any(target_vendor = "apple", windows)))]
fn gc_and_keep_args() -> [&'static str; 2] {
    ["-Wl,--gc-sections", "-Wl,--undefined=__thaw_artifact_metadata"]
}

#[cfg(windows)]
fn gc_and_keep_args() -> [&'static str; 3] {
    crate::msvc::gc_and_keep_args()
}

#[cfg(target_vendor = "apple")]
fn gc_and_keep_args() -> [&'static str; 2] {
    ["-Wl,-dead_strip", "-Wl,-u,___thaw_artifact_metadata"]
}

#[cfg(not(any(target_vendor = "apple", windows)))]
fn strip_args() -> Vec<&'static str> {
    // THAW_KEEP_SYMBOLS=1 keeps the symbol table so a profiler can name the runtime functions of an executable
    if std::env::var_os("THAW_KEEP_SYMBOLS").is_some_and(|v| v == "1") {
        Vec::new()
    } else {
        vec!["-Wl,--strip-all"]
    }
}

#[cfg(windows)]
fn strip_args() -> [&'static str; 0] {
    crate::msvc::strip_args()
}

// Apple ld signs arm64 output itself; stripping with `-S -x` keeps that signature valid.
#[cfg(target_vendor = "apple")]
fn strip_args() -> [&'static str; 2] {
    ["-Wl,-S", "-Wl,-x"]
}

#[cfg(not(target_vendor = "apple"))]
fn apple_system_libs() -> [&'static str; 0] {
    []
}

#[cfg(target_vendor = "apple")]
fn apple_system_libs() -> [&'static str; 1] {
    ["-lresolv"]
}

/// `-Wl,--export-dynamic-symbol=<name>` on ELF; `-Wl,-exported_symbol,_<name>` on Mach-O.
fn export_args(elf_args: &[&'static str]) -> Vec<String> {
    if cfg!(windows) {
        return crate::msvc::export_args(elf_args);
    }
    elf_args
        .iter()
        .map(|arg| match arg.strip_prefix("-Wl,--export-dynamic-symbol=") {
            Some(name) if cfg!(target_vendor = "apple") => format!("-Wl,-exported_symbol,_{name}"),
            _ => (*arg).to_string(),
        })
        .collect()
}

/// `-lm -ldl` on unix; the Windows system import libraries on Windows (no libm/libdl there).
#[cfg(not(windows))]
fn libm_and_dl_args() -> [&'static str; 2] {
    ["-lm", "-ldl"]
}

#[cfg(windows)]
fn libm_and_dl_args() -> [&'static str; 12] {
    crate::msvc::system_libs()
}

fn lld_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("ld.lld")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

fn preferred_linker_arg(static_link: bool, lld_available: bool) -> Option<&'static str> {
    // Apple's own linker is the Mach-O path; lld is only the ELF preference.
    // lld-link is the only linker used for Windows output.
    ((!static_link && lld_available && !cfg!(target_vendor = "apple")) || cfg!(windows))
        .then_some("-fuse-ld=lld")
}

#[test]
fn native_addons_export_only_node_api_symbols() {
    assert_eq!(
        napi_export_args(),
        [
            "-Wl,--export-dynamic-symbol=napi_*",
            "-Wl,--export-dynamic-symbol=node_api_*",
        ]
    );
}

#[test]
fn native_addon_import_audit_rejects_missing_and_internal_symbols() {
    let supported = ["napi_get_undefined".to_string()]
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    assert!(native_addon_compatibility_error(
        Path::new("compatible.node"),
        &["napi_get_undefined@NAPI_1.0".into(), "uv_run".into()],
        &supported,
    )
    .is_none());

    let error = native_addon_compatibility_error(
        Path::new("incompatible.node"),
        &["napi_future_api".into(), "_ZN4node10EnvironmentE".into()],
        &supported,
    )
    .unwrap();
    assert!(error.contains("napi_future_api"));
    assert!(error.contains("Node/V8 internal symbols"));
}

#[test]
fn zstd_marker_selects_the_zstd_feature_only_for_zstd_users() {
    assert!(thaw_bridge::required_runtime_features("zlib.zstdCompressSync(input)").contains("zstd"));
    assert!(thaw_bridge::required_runtime_features("require('node:zlib').createZstdDecompress()").contains("zstd"));
    assert!(!thaw_bridge::required_runtime_features("module.exports = value => value + 1").contains("zstd"));
}

#[test]
fn thaw_js_gate_features_follow_the_scan_and_keep_everything_for_addons() {
    let scan = |source: &str| -> std::collections::BTreeSet<&'static str> {
        thaw_bridge::required_runtime_features(source)
            .into_iter()
            .filter(|f| f.starts_with(GATE_PREFIX))
            .collect()
    };
    // not gated: a pure program links none of the three groups
    assert!(thaw_js_gate_features(&scan("module.exports = v => v + 1"), false, false).is_empty());
    // gated per group
    assert_eq!(
        thaw_js_gate_features(&scan("require('node:crypto').randomBytes(8)"), false, false),
        ["node-crypto"]
    );
    assert_eq!(thaw_js_gate_features(&scan("fetch(u)"), false, false), ["zlib", "tls"]);
    // zstd is a zlib mode
    assert_eq!(thaw_js_gate_features(&scan("1"), false, true), ["zlib"]);
    // not gated away: unseen code, native addons
    assert_eq!(thaw_js_gate_features(&scan("Temporal.Now.instant()"), false, false), ["temporal"]);
    let all = ["zlib", "tls", "node-crypto", "temporal"];
    assert_eq!(thaw_js_gate_features(&scan("require(x)"), false, false), all);
    assert_eq!(thaw_js_gate_features(&scan("1"), true, false), all);
}

#[test]
fn legacy_engine_callbacks_export_only_their_runtime_poll_symbols() {
    assert_eq!(
        js_callback_export_args(),
        [
            "-Wl,--export-dynamic-symbol=thaw_runtime_poll_one",
            "-Wl,--export-dynamic-symbol=thaw_runtime_set_js_job_hooks",
            "-Wl,--export-dynamic-symbol=thaw_runtime_queue_js_job",
            "-Wl,--export-dynamic-symbol=thaw_runtime_cancel_js_job",
            "-Wl,--export-dynamic-symbol=thaw_runtime_set_js_turn_hook",
            "-Wl,--export-dynamic-symbol=thaw_runtime_microtask_checkpoint",
            "-Wl,--export-dynamic-symbol=thaw_promise_state",
            "-Wl,--export-dynamic-symbol=thaw_promise_mark_handled",
        ]
    );
}

#[test]
fn thaw_js_builds_export_the_native_continuation_drain() {
    assert_eq!(
        thaw_js_extra_export_args().to_vec(),
        vec![
            "-Wl,--export-dynamic-symbol=thaw_promise_subscribe",
            "-Wl,--export-dynamic-symbol=thaw_runtime_run_in_slot",
            "-Wl,--export-dynamic-symbol=thaw_runtime_async_work_pending",
            "-Wl,--export-dynamic-symbol=thaw_runtime_run_until_idle",
            "-Wl,--export-dynamic-symbol=thaw_http_poll_servers",
            "-Wl,--export-dynamic-symbol=thaw_error_set_prop",
            "-Wl,--export-dynamic-symbol=thaw_error_delete_prop",
            "-Wl,--export-dynamic-symbol=thaw_json_borrowed_tracked_handle_id",
            "-Wl,--export-dynamic-symbol=thaw_json_borrowed_tracked_error_text",
            "-Wl,--export-dynamic-symbol=thaw_function_label_for",
            "-Wl,--export-dynamic-symbol=thaw_mock_clock_set",
            "-Wl,--export-dynamic-symbol=thaw_mock_clock_clear",
            "-Wl,--export-dynamic-symbol=thaw_runtime_async_hooks_set",
            "-Wl,--export-dynamic-symbol=thaw_runtime_async_frames_set",
            "-Wl,--export-dynamic-symbol=thaw_runtime_abort_pending_work",
            "-Wl,--export-dynamic-symbol=thaw_runtime_callback_failed",
        ]
    );
    assert!(thaw_js_drain_export_needed(true));
    assert!(!thaw_js_drain_export_needed(false));
}

#[test]
fn thaw_js_builds_export_the_ready_continuation_hand_off() {
    assert_eq!(
        thaw_js_ready_export_args(),
        [
            "-Wl,--export-dynamic-symbol=thaw_runtime_park_ready",
            "-Wl,--export-dynamic-symbol=thaw_runtime_adopt_ready",
        ]
    );
}

/// Every `c"thaw_*"` dlsym literal in thaw-js host.rs must be a dynamic export of a thaw-js routed binary,
/// i.e. listed in one of the `--export-dynamic-symbol` lists here. A missing one is a silent runtime no-op.
/// exports.txt is deliberately not a fallback: it only feeds libthaw_rt.so, not the linked binary.
#[test]
fn every_thaw_js_dlsym_target_is_a_dynamic_export() {
    const HOST: &str = include_str!("../../thaw-js/src/host.rs");
    let exported: Vec<&str> = thaw_js_extra_export_args()
        .into_iter()
        .chain(thaw_js_ready_export_args())
        .chain(js_callback_export_args())
        .filter_map(|arg| arg.strip_prefix("-Wl,--export-dynamic-symbol="))
        .collect();
    let mut looked_up = Vec::new();
    for (at, _) in HOST.match_indices("c\"thaw_") {
        let rest = &HOST[at + 2..];
        looked_up.push(&rest[..rest.find('"').unwrap()]);
    }
    assert!(
        looked_up.len() >= 9,
        "dlsym literal scan found {looked_up:?}"
    );
    for name in looked_up {
        assert!(
            exported.contains(&name),
            "thaw-js dlsyms `{name}` but no --export-dynamic-symbol list in build.rs exports it"
        );
    }
}

#[test]
fn lld_is_preferred_only_for_dynamic_builds_when_installed() {
    assert_eq!(preferred_linker_arg(false, true), Some("-fuse-ld=lld"));
    assert_eq!(preferred_linker_arg(false, false), None);
    assert_eq!(preferred_linker_arg(true, true), None);
}

/// Experimental, opt-in (`THAW_JS_ENGINE=thaw-js`): for every resolved
/// package with a JavaScript bundle, which constructs would keep the thaw-js evaluator from running it.
/// Package names loaded through `loadThawJs("<name>", ...)` in the generated shim.
fn thaw_js_routed_packages(shim_source: &str) -> Vec<String> {
    let mut names = ["loadThawJs(\"", "declareThawJs(\""]
        .into_iter()
        .flat_map(|needle| shim_source.match_indices(needle).map(move |(i, m)| (i, m.len())))
        .filter_map(|(index, len)| {
            let rest = &shim_source[index + len..];
            rest.find('"').map(|end| rest[..end].to_string())
        })
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
}

fn thaw_js_eligibility(registry_dir: &Path, packages: &[String]) -> serde_json::Value {
    let entries = packages.iter().filter_map(|package| {
        let bundle = thaw_registry::resolve(registry_dir, package).ok()?.bundle_js?;
        Some(match thaw_js::scan::scan_bundle(&bundle) {
            Ok(report) => serde_json::json!({
                "package": package,
                "eligible": report.is_clean(),
                "blockers": report.blockers.iter().map(|(feature, (count, _))| (feature.clone(), *count)).collect::<std::collections::BTreeMap<_, _>>(),
            }),
            Err(error) => serde_json::json!({ "package": package, "eligible": false, "error": error }),
        })
    });
    serde_json::Value::Array(entries.collect())
}

/// Marker prefix `thaw_bridge::gated_natives` reports a possibly-reached thaw-js native group with.
const GATE_PREFIX: &str = "needs-";

/// The gated thaw-js native groups: the marker the source scan reports and the thaw-js cargo feature it keeps.
const THAW_JS_GATES: [(&str, &str); 4] = [
    ("needs-zlib", "zlib"),
    ("needs-tls", "tls"),
    ("needs-crypto", "node-crypto"),
    ("needs-temporal", "temporal"),
];

/// The thaw-js cargo features for the gated groups the program may reach. Everything stays on when a native addon
/// is linked (it can run any code), for zstd (a zlib mode) and with `THAW_NO_GATING=1`.
fn thaw_js_gate_features(
    needed: &std::collections::BTreeSet<&str>,
    uses_napi: bool,
    zstd: bool,
) -> Vec<&'static str> {
    let keep_all = uses_napi || std::env::var_os("THAW_NO_GATING").is_some_and(|v| v == "1");
    THAW_JS_GATES
        .iter()
        .filter(|(marker, feature)| keep_all || needed.contains(marker) || (zstd && *feature == "zlib"))
        .map(|(_, feature)| *feature)
        .collect()
}

#[cfg(test)]
fn source_uses_wasm(source: &str) -> bool {
    thaw_bridge::required_runtime_features(source).contains("wasm")
}

#[cfg(test)]
fn source_uses_tls(source: &str) -> bool {
    thaw_bridge::required_runtime_features(source).contains("tls")
}

#[cfg(test)]
fn source_uses_brotli(source: &str) -> bool {
    thaw_bridge::required_runtime_features(source).contains("brotli")
}

#[cfg(test)]
fn source_uses_intl(source: &str) -> bool {
    thaw_bridge::required_runtime_features(source).contains("intl")
}

/// `thaw-napi` features for a N-API program: the thaw-js engine when the program needs one, else none
/// (`None` builds `thaw-napi` with no engine at all).
fn napi_features(uses_thaw_js: bool) -> Option<Vec<String>> {
    uses_thaw_js.then(|| vec!["engine-thaw-js".to_string()])
}

#[test]
fn runtime_feature_selection_preserves_exact_requirements() {
    let features = thaw_bridge::required_runtime_features("__thaw_tls_ brotli Intl.NumberFormat");
    // the runtime features proper; the `needs-*` markers are the thaw-js gating scan, asserted separately
    assert_eq!(
        features
            .iter()
            .copied()
            .filter(|f| !f.starts_with(GATE_PREFIX))
            .collect::<Vec<_>>(),
        ["brotli", "intl", "tls"]
    );
    // brotli and tls markers can reach zlib and tls natives (crypto is not implied)
    assert_eq!(
        features.iter().copied().filter(|f| f.starts_with(GATE_PREFIX)).collect::<Vec<_>>(),
        ["needs-tls", "needs-zlib"]
    );
}

#[test]
fn napi_features_select_thaw_js_engine_only_when_needed() {
    assert_eq!(napi_features(true), Some(vec!["engine-thaw-js".to_string()]));
    assert_eq!(napi_features(false), None);
}

fn ensure_static_system_libraries() -> Result<(), String> {
    if cfg!(windows) {
        return Err("unsupported on Windows: --static (the CRT is already linked statically)".into());
    }
    let mut missing = Vec::new();
    for library in ["libc.a", "libm.a", "libdl.a"] {
        let output = Command::new("cc")
            .arg(format!("-print-file-name={library}"))
            .output()
            .map_err(|error| format!("failed to inspect the system C toolchain: {error}"))?;
        let resolved = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !output.status.success() || resolved == library || !Path::new(&resolved).is_file() {
            missing.push(library);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "--static requires missing system archives: {} (on Fedora, install glibc-static; alternatively use a musl toolchain)",
            missing.join(", ")
        ))
    }
}

fn elf_has_program_interpreter(path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("failed to inspect `{}`: {error}", path.display()))?;
    let endian = elf_endian(&bytes).map_err(|error| format!("`{}`: {error}", path.display()))?;
    let header = &bytes[..64];
    let offset = endian.u64(&header[32..])?;
    let entry_size = u64::from(endian.u16(&header[54..])?);
    let count = u64::from(endian.u16(&header[56..])?);
    if count == 0 {
        return Ok(false);
    }
    if entry_size < 56 {
        return Err(format!(
            "`{}` has an invalid ELF program table",
            path.display()
        ));
    }
    let table_size = count
        .checked_mul(entry_size)
        .ok_or("ELF program table overflows")?;
    elf_range(&bytes, offset, table_size).map_err(|error| {
        format!(
            "`{}` has an invalid ELF program table: {error}",
            path.display()
        )
    })?;
    for index in 0..count {
        let entry_offset = index
            .checked_mul(entry_size)
            .and_then(|step| offset.checked_add(step))
            .ok_or("ELF program header offset overflows")?;
        let entry = elf_range(&bytes, entry_offset, 4)?;
        if endian.u32(entry)? == 3 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Runs `work` on a background thread when `enabled`; `None` (nothing started) otherwise.
fn spawn_if(enabled: bool, work: impl FnOnce() + Send + 'static) -> Option<std::thread::JoinHandle<()>> {
    enabled.then(|| std::thread::spawn(work))
}

#[test]
fn spawn_if_runs_the_work_once_only_when_enabled() {
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let bump = |counter: &std::sync::Arc<std::sync::atomic::AtomicUsize>| {
        let counter = counter.clone();
        move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    };
    assert!(spawn_if(false, bump(&counter)).is_none());
    spawn_if(true, bump(&counter)).unwrap().join().unwrap();
    assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Builds `pkg` as a staticlib (thaw-arena, thaw-runtime, ...) and returns
/// the path to the resulting `.a` file, parsed out of `cargo build`'s JSON
/// artifact output. That's robust to `CARGO_TARGET_DIR` overrides, unlike
/// guessing a relative path.
fn build_staticlib(pkg: &str) -> Result<PathBuf, String> {
    build_staticlib_with_options(pkg, false, &[])
}

/// Builds a package without its default features. This is used for the N-API
/// host when the generated program has no thaw-js call sites, so the host's
/// optional thaw-js bridge is not compiled into the final archive.
fn build_staticlib_without_default_features(pkg: &str) -> Result<PathBuf, String> {
    build_staticlib_with_options(pkg, true, &[])
}

fn build_staticlib_with_features(pkg: &str, features: &[&str]) -> Result<PathBuf, String> {
    build_staticlib_with_options(pkg, true, features)
}

fn build_staticlib_with_options(
    pkg: &str,
    no_default_features: bool,
    features: &[&str],
) -> Result<PathBuf, String> {
    if let Some(path) = prepared_staticlib(pkg, no_default_features, features) {
        return Ok(path);
    }
    memoized_staticlib(
        &STATICLIB_MEMO,
        staticlib_build_key(pkg, no_default_features, features),
        || cargo_build_staticlib(pkg, no_default_features, features),
    )
}

static STATICLIB_MEMO: StaticlibMemo = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Runs the cargo checks for several default-feature archives concurrently and memoizes the results, so the
/// `build_staticlib` calls that follow hit the memo. Each cargo spawn costs ~80 ms even when nothing is stale
/// and a build needs four runtime archives; one `cargo build` per archive keeps each archive's feature set (a
/// single `-p a -p b` call would unify features and rebuild). Prepared or already memoized archives are
/// skipped; a failure is left for the per-archive build to report.
fn prebuild_staticlibs(pkgs: &[&str]) {
    let missing: Vec<&str> = pkgs
        .iter()
        .copied()
        .filter(|pkg| {
            prepared_staticlib(pkg, false, &[]).is_none()
                && !STATICLIB_MEMO
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&staticlib_build_key(pkg, false, &[]))
                    .is_some_and(|path| path.is_file())
        })
        .collect();
    if missing.len() < 2 {
        return;
    }
    let results: Vec<Result<PathBuf, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = missing
            .iter()
            .map(|pkg| scope.spawn(|| cargo_build_staticlib(pkg, false, &[])))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_else(|_| Err("cargo thread panicked".into())))
            .collect()
    });
    let mut memo = STATICLIB_MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (pkg, result) in missing.iter().zip(results) {
        if let Ok(path) = result {
            memo.insert(staticlib_build_key(pkg, false, &[]), path);
        }
    }
}

/// Process-wide memo of cargo's staticlib results. `thaw node-compat` builds the same few
/// archives for every case. Cargo would treat each repeat as a no-op, but every spawn costs
/// ~0.1-0.3s and the spawns used to run one at a time under a global lock.
type StaticlibMemo = std::sync::Mutex<std::collections::BTreeMap<StaticlibBuildKey, PathBuf>>;

/// Everything that can change which archive cargo produces or where it lands: the package and
/// feature selection, the workspace, the working directory, and every `CARGO*`/`RUST*`
/// environment variable (target dir, RUSTFLAGS, toolchain selection, ...).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct StaticlibBuildKey {
    package: String,
    no_default_features: bool,
    features: Vec<String>,
    workspace: PathBuf,
    cwd: Option<PathBuf>,
    env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    lto: bool,
}

fn staticlib_build_key(
    pkg: &str,
    no_default_features: bool,
    features: &[&str],
) -> StaticlibBuildKey {
    let mut env: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            name.starts_with("CARGO") || name.starts_with("RUST")
        })
        .collect();
    env.sort();
    StaticlibBuildKey {
        package: pkg.to_string(),
        no_default_features,
        features: features.iter().map(|feature| feature.to_string()).collect(),
        workspace: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"),
        cwd: std::env::current_dir().ok(),
        env,
        lto: runtime_lto(),
    }
}

/// Set while `thaw prepare` runs: the archives it ships are built with the `thaw-rt` profile (fat LTO, one
/// codegen unit), which shrinks programs ~10% and runs runtime-bound code 5-30% faster, at roughly +50% build
/// time per archive. On-demand builds (dev checkouts, CI) keep the plain release profile.
static PREPARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `THAW_RT_LTO=1` forces the `thaw-rt` profile for every runtime archive build, `THAW_RT_LTO=0` forces plain
/// `--release` (also for `thaw prepare`); unset follows [`PREPARING`].
fn runtime_lto() -> bool {
    match std::env::var("THAW_RT_LTO").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => PREPARING.load(std::sync::atomic::Ordering::Relaxed),
    }
}

/// Returns the memoized archive for `key`, or runs `build` and memoizes its success. The memo
/// lock is held across `build`, so concurrent first requests for a key run cargo once and the
/// others wait, then hit. A hit is used only while the archive file still exists; failures are
/// not memoized, so a later call retries.
// ponytail: sources are fixed for one `thaw` process, so an edit made mid-process is not picked
// up by a memoized key. Clear the memo or key on a source hash if a long-lived host ever needs that.
fn memoized_staticlib(
    memo: &StaticlibMemo,
    key: StaticlibBuildKey,
    build: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let mut entries = memo.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(path) = entries.get(&key).filter(|path| path.is_file()) {
        return Ok(path.clone());
    }
    let path = build()?;
    entries.insert(key, path.clone());
    Ok(path)
}

fn cargo_build_staticlib(
    pkg: &str,
    no_default_features: bool,
    features: &[&str],
) -> Result<PathBuf, String> {
    let mut command = Command::new("cargo");
    command
        .args(["build", "-p", pkg, "--message-format=json"])
        .args(if runtime_lto() {
            ["--profile", "thaw-rt"]
        } else {
            ["--profile", "release"]
        })
        .arg("--manifest-path")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"));
    if no_default_features {
        command.arg("--no-default-features");
        if !features.is_empty() {
            command.args(["--features", &features.join(",")]);
        }
        // Keep feature variants in separate target directories. CLI tests build
        // several artifacts concurrently; sharing target/release would let a
        // thaw-js-enabled and a thaw-js-free static archive replace each other.
        command
            .arg("--target-dir")
            .arg(feature_target_dir(pkg, features));
    }
    if cfg!(target_os = "linux") && pkg == "thaw-rt-dylib" {
        initial_exec_tls(&mut command);
    }
    let output = command
        .output()
        .map_err(|e| format!("failed to invoke `cargo build -p {pkg}`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "building {pkg} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    staticlib_artifact_path(&stdout, pkg)
        .ok_or_else(|| format!("could not find a staticlib for `{pkg}` in `cargo build` output"))
}

/// The shared runtime is loaded with the program, so its `thread_local`s can use the initial-exec model; the
/// default one calls `__tls_get_addr` on every access (10-20% of the instructions of `any`-heavy programs).
/// ponytail: `-Z tls-model` is unstable, hence `RUSTC_BOOTSTRAP`; drop both once rustc stabilises a TLS model
/// option. An explicit `RUSTFLAGS` replaces the `--config` flags and so keeps the default model.
fn initial_exec_tls(command: &mut Command) {
    // `--target` keeps the flag off proc macros and build scripts: rustc cannot dlopen an initial-exec one.
    // `--config` appends to `[build].rustflags`, so a config's frame pointers stay.
    command
        .env("RUSTC_BOOTSTRAP", "1")
        .args(["--target", env!("THAW_HOST_TARGET")])
        .args(["--config", "build.rustflags=[\"-Ztls-model=initial-exec\"]"]);
}

/// `--shared-rt`: the core runtime as `libthaw_rt.so.1` (crate `thaw-rt-dylib`), copied into
/// `thaw-libs/cache/<fingerprint>/shared/<rt_abi_hash>/` so the program can `rpath` it.
fn build_rt_shared_library(engine: Option<&str>, variant: RtVariant) -> Result<PathBuf, String> {
    // The crate is a staticlib: rustc's own cdylib version script would export every
    // `#[no_mangle]` symbol of the dependencies, so the shared object is linked here, with
    // `thaw_rt.map` as the only version script.
    let mut features = Vec::from_iter(engine);
    if variant == RtVariant::Intl {
        features.push("intl");
    }
    let archive = if features.is_empty() {
        build_staticlib("thaw-rt-dylib")?
    } else {
        build_staticlib_with_features("thaw-rt-dylib", &features)?
    };
    let bytes = std::fs::read(&archive)
        .map_err(|e| format!("failed to read `{}`: {e}", archive.display()))?;
    let abi_hash = rt_abi_hash_of_bytes(&bytes)?;
    let dir = prepared_staticlib_root()?
        .join("cache")
        .join(runtime_fingerprint())
        .join("shared")
        .join(&abi_hash);
    if cfg!(windows) {
        return build_rt_dll(&archive, &dir, variant, &abi_hash);
    }
    // the V8 image has the same C ABI but must never be picked up in place of the thaw-js one
    let soname = match engine {
        Some("v8" | "v8-sqlite") => variant.soname().replacen("libthaw_rt", "libthaw_rt_v8", 1),
        _ => variant.soname().to_string(),
    };
    let soname = soname.as_str();
    let lib = dir.join(soname);
    if !lib.is_file() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create `{}`: {e}", dir.display()))?;
        // Link under a private name, then rename: concurrent builds never see a partial file.
        let map = dir.join(format!("thaw_rt.map.tmp-{}-{}", std::process::id(), unique_suffix()));
        std::fs::write(&map, rt_shared_export_file())
            .map_err(|e| format!("failed to write `{}`: {e}", map.display()))?;
        let tmp = dir.join(format!("{soname}.tmp-{}-{}", std::process::id(), unique_suffix()));
        let output = rt_shared_link_command(&archive, &map, &tmp, soname)
            .output()
            .map_err(|e| format!("failed to invoke `cc` for {soname}: {e}"))?;
        let _ = std::fs::remove_file(&map);
        if !output.status.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "linking {soname} failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        std::fs::rename(&tmp, &lib)
            .map_err(|e| format!("failed to install `{}`: {e}", lib.display()))?;
    }
    Ok(lib)
}

/// Windows `--shared-rt`: links `thaw_rt-<hash>.dll` + its import library from the runtime archive (exports from
/// `llvm-nm`, written as a `.def`), installs the DLL into the per-user shared directory and returns the `.lib`.
fn build_rt_dll(archive: &Path, dir: &Path, variant: RtVariant, abi_hash: &str) -> Result<PathBuf, String> {
    let dll_name = crate::rt_dll::dll_name(variant, abi_hash);
    let dll = dir.join(&dll_name);
    let lib = dir.join(crate::rt_dll::import_lib_name(variant, abi_hash));
    if !dll.is_file() || !lib.is_file() {
        std::fs::create_dir_all(dir).map_err(|e| format!("failed to create `{}`: {e}", dir.display()))?;
        // Link in a private directory under the final name (the import library records the DLL's file name).
        let work = dir.join(format!("tmp-{}-{}", std::process::id(), unique_suffix()));
        std::fs::create_dir_all(&work).map_err(|e| format!("failed to create `{}`: {e}", work.display()))?;
        let result = link_rt_dll(archive, &work, &dll_name, &crate::rt_dll::import_lib_name(variant, abi_hash))
            .and_then(|()| {
                std::fs::rename(work.join(&dll_name), &dll).map_err(|e| format!("failed to install `{}`: {e}", dll.display()))?;
                let lib_name = crate::rt_dll::import_lib_name(variant, abi_hash);
                std::fs::rename(work.join(&lib_name), &lib).map_err(|e| format!("failed to install `{}`: {e}", lib.display()))
            });
        let _ = std::fs::remove_dir_all(&work);
        result?;
    }
    let root = crate::rt_dll::shared_root(&|name| std::env::var(name).ok())
        .ok_or("--shared-rt: neither THAW_RT_DIR nor LOCALAPPDATA is set")?;
    crate::rt_dll::install(&root, variant, abi_hash, &dll)?;
    Ok(lib)
}

fn link_rt_dll(archive: &Path, work: &Path, dll_name: &str, lib_name: &str) -> Result<(), String> {
    let nm = Command::new("llvm-nm")
        .args(["--defined-only", "-g", "--format=posix"])
        .arg(archive)
        .output()
        .map_err(|e| format!("failed to invoke llvm-nm: {e}"))?;
    if !nm.status.success() {
        return Err(format!("llvm-nm failed:\n{}", String::from_utf8_lossy(&nm.stderr)));
    }
    let names = crate::rt_dll::export_names(&String::from_utf8_lossy(&nm.stdout))?;
    let def = work.join("exports.def");
    std::fs::write(&def, crate::rt_dll::def_file(dll_name, &names))
        .map_err(|e| format!("failed to write `{}`: {e}", def.display()))?;
    let mut command = Command::new("clang");
    #[cfg(windows)]
    command.env("LIB", crate::msvc::lib_env(&|name| std::env::var(name).ok(), crate::msvc::lib_arch())?);
    command
        .args(["-fuse-ld=lld", "-shared", "-o"])
        .arg(work.join(dll_name))
        .arg(crate::msvc::whole_archive_arg(archive))
        .arg(format!("-Wl,/DEF:{}", def.display()))
        .arg(format!("-Wl,/IMPLIB:{}", work.join(lib_name).display()))
        .args(["-Wl,/Brepro", "-Wl,/OPT:REF", "-Wl,/OPT:ICF"])
        .args(crate::msvc::system_libs());
    let output = command.output().map_err(|e| format!("failed to invoke clang for {dll_name}: {e}"))?;
    if !output.status.success() {
        return Err(format!("linking {dll_name} failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    Ok(())
}

/// Windows program side of `--shared-rt`: the delay-load stub object (finds the DLL, see `rt_dll::DELAY_LOAD_STUB`)
/// and the linker arguments for it. `rt_lib` is `thaw_rt-<hash>.lib`.
fn windows_shared_rt_link_args(rt_lib: &Path, scratch: &Path) -> Result<Vec<String>, String> {
    let stem = rt_lib.file_stem().and_then(|s| s.to_str()).ok_or("bad runtime import library name")?;
    let hash = stem.rsplit('-').next().unwrap_or_default();
    let dll_name = format!("{stem}.dll");
    let source = scratch.join("thaw_rt_stub.c");
    let object = scratch.join("thaw_rt_stub.obj");
    std::fs::write(&source, crate::rt_dll::DELAY_LOAD_STUB).map_err(|e| e.to_string())?;
    let mut compile = Command::new("clang");
    compile
        .arg("-c")
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .arg(format!("-DTHAW_RT_DLL_NAME=\"{dll_name}\""))
        .arg(format!("-DTHAW_RT_DLL_HASH=\"{hash}\""));
    #[cfg(windows)]
    compile.env("LIB", crate::msvc::lib_env(&|name| std::env::var(name).ok(), crate::msvc::lib_arch())?);
    let output = compile.output().map_err(|e| format!("failed to invoke clang for the runtime stub: {e}"))?;
    if !output.status.success() {
        return Err(format!("compiling the runtime stub failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    Ok(vec![
        object.display().to_string(),
        rt_lib.display().to_string(),
        format!("-Wl,/DELAYLOAD:{dll_name}"),
        "-ldelayimp".to_string(),
    ])
}

#[cfg(not(target_vendor = "apple"))]
fn rt_shared_export_file() -> &'static str {
    include_str!("../../thaw-rt-dylib/thaw_rt.map")
}

/// The Mach-O equivalent of the version script (C names carry a `_` prefix).
#[cfg(target_vendor = "apple")]
fn rt_shared_export_file() -> &'static str {
    "_thaw_*\n___thaw_*\n_createServer\n_existsSync\n_readFileSync\n_writeFileSync\n_mkdirSync\n"
}

/// V8's address-space reservations go through `thaw-v8`'s wrapper, so programs start under `ulimit -v`.
const V8_WRAP_MMAP: &str = "-Wl,--wrap=mmap64";

#[cfg(not(target_vendor = "apple"))]
fn rt_shared_link_command(archive: &Path, map: &Path, output: &Path, soname: &str) -> Command {
    let mut command = Command::new("cc");
    command
        .args(["-shared", "-Wl,--whole-archive"])
        .arg(archive)
        .args([
            "-Wl,--no-whole-archive",
            "-Wl,-z,defs",
            "-Wl,-Bsymbolic",
            "-Wl,--no-undefined-version",
            "-Wl,--build-id=none",
            &format!("-Wl,-soname,{soname}"),
            "-Wl,--gc-sections",
            "-Wl,--strip-all",
            "-lm",
            "-ldl",
            "-lpthread",
        ])
        .arg(format!("-Wl,--version-script={}", map.display()))
        .arg("-o")
        .arg(output);
    if soname.starts_with("libthaw_rt_v8") {
        command.arg(V8_WRAP_MMAP);
    }
    command
}

#[cfg(target_vendor = "apple")]
fn rt_shared_link_command(archive: &Path, map: &Path, output: &Path, soname: &str) -> Command {
    let mut command = Command::new("cc");
    command
        .arg("-dynamiclib")
        .arg(format!("-Wl,-force_load,{}", archive.display()))
        .arg(format!("-Wl,-install_name,@rpath/{soname}"))
        .arg(format!("-Wl,-exported_symbols_list,{}", map.display()))
        .args(["-Wl,-dead_strip", "-Wl,-S", "-Wl,-x", "-lm", "-ldl", "-lpthread", "-lresolv"])
        .arg("-o")
        .arg(output);
    command
}

/// Distinguishes temp files made by concurrent builds inside one process.
fn unique_suffix() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The ABI hash the runtime embeds as `THAW_ABI_HASH=<16 hex>;` (see `thaw-rt-dylib/src/cabi.rs`).
fn rt_abi_hash_of_bytes(bytes: &[u8]) -> Result<String, String> {
    const MARKER: &[u8] = b"THAW_ABI_HASH=";
    let position = bytes
        .windows(MARKER.len())
        .position(|window| window == MARKER)
        .ok_or("runtime library has no THAW_ABI_HASH marker")?;
    let hash = bytes
        .get(position + MARKER.len()..position + MARKER.len() + 16)
        .filter(|hash| hash.iter().all(u8::is_ascii_hexdigit))
        .ok_or("runtime library has a malformed THAW_ABI_HASH marker")?;
    Ok(String::from_utf8_lossy(hash).into_owned())
}

fn staticlib_artifact_path(stdout: &str, pkg: &str) -> Option<PathBuf> {
    let target_name = pkg.replace('-', "_");
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message.get("reason").and_then(serde_json::Value::as_str) != Some("compiler-artifact")
            || message
                .pointer("/target/name")
                .and_then(serde_json::Value::as_str)
                != Some(target_name.as_str())
        {
            continue;
        }
        if let Some(path) = message
            .get("filenames")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(PathBuf::from)
            // MSVC names a staticlib `<crate>.lib`; everything else `lib<crate>.a`.
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "a" || (cfg!(windows) && extension == "lib"))
            })
        {
            return Some(path);
        }
    }
    None
}

fn run_prepare(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: thaw prepare".into());
    }
    if prepared_runtime_is_current() {
        println!("prepared runtime archives are current (cache hit)");
        return Ok(());
    }
    PREPARING.store(true, std::sync::atomic::Ordering::Relaxed);
    for package in [
        "thaw-arena",
        "thaw-runtime",
        "thaw-std",
        "thaw-jit",
        "thaw-js",
        "thaw-intl",
    ] {
        store_prepared_staticlib(package, false, &[])?;
    }
    // the program that provably reaches none of the gated groups (`thaw_js_gate_features`)
    store_prepared_staticlib("thaw-js", true, &[])?;
    store_prepared_staticlib("thaw-napi", true, &[])?;
    store_prepared_staticlib("thaw-napi", true, &["engine-thaw-js"])?;
    let root = prepared_staticlib_root()?;
    std::fs::write(root.join("compiler.fingerprint"), runtime_fingerprint())
        .map_err(|error| format!("failed to write prepared runtime fingerprint: {error}"))?;
    println!("prepared common runtime archives");
    Ok(())
}

fn store_prepared_staticlib(
    package: &str,
    no_default_features: bool,
    features: &[&str],
) -> Result<(), String> {
    println!(
        "preparing {package} ({})...",
        staticlib_variant(no_default_features, features)
    );
    let destination = prepared_staticlib_path(package, no_default_features, features)?;
    let cached = prepared_staticlib_cache_path(package, no_default_features, features)?;
    if cached.is_file() {
        std::fs::remove_file(&cached)
            .map_err(|error| format!("failed to replace `{}`: {error}", cached.display()))?;
    }
    if destination.is_file() {
        std::fs::remove_file(&destination)
            .map_err(|error| format!("failed to replace `{}`: {error}", destination.display()))?;
    }
    let legacy = destination.with_extension("");
    if legacy.is_file() {
        std::fs::remove_file(&legacy)
            .map_err(|error| format!("failed to remove `{}`: {error}", legacy.display()))?;
    }
    let source = build_staticlib_with_options(package, no_default_features, features)?;
    std::fs::create_dir_all(destination.parent().unwrap())
        .map_err(|error| format!("failed to create runtime archive directory: {error}"))?;
    let input = std::fs::File::open(&source)
        .map_err(|error| format!("failed to read `{}`: {error}", source.display()))?;
    let output = std::fs::File::create(&destination)
        .map_err(|error| format!("failed to create `{}`: {error}", destination.display()))?;
    let mut decoder = std::io::BufReader::new(input);
    let mut encoder = flate2::write::GzEncoder::new(output, flate2::Compression::default());
    std::io::copy(&mut decoder, &mut encoder)
        .and_then(|_| encoder.finish())
        .map_err(|error| {
            format!(
                "failed to compress `{}` to `{}`: {error}",
                source.display(),
                destination.display()
            )
        })?;
    Ok(())
}

fn prepared_runtime_is_current() -> bool {
    let Ok(root) = prepared_staticlib_root() else {
        return false;
    };
    if !matches!(
        std::fs::read_to_string(root.join("compiler.fingerprint")).as_deref(),
        Ok(recorded) if recorded == runtime_fingerprint()
    ) {
        return false;
    }
    [
        prepared_staticlib_path("thaw-arena", false, &[]),
        prepared_staticlib_path("thaw-runtime", false, &[]),
        prepared_staticlib_path("thaw-std", false, &[]),
        prepared_staticlib_path("thaw-jit", false, &[]),
        prepared_staticlib_path("thaw-js", false, &[]),
        prepared_staticlib_path("thaw-js", true, &[]),
        prepared_staticlib_path("thaw-napi", true, &[]),
        prepared_staticlib_path("thaw-napi", true, &["engine-thaw-js"]),
    ]
    .into_iter()
    .all(|path| path.is_ok_and(|path| path.is_file()))
}

fn prepared_staticlib(
    package: &str,
    no_default_features: bool,
    features: &[&str],
) -> Option<PathBuf> {
    let root = prepared_staticlib_root().ok()?;
    let recorded = std::fs::read_to_string(root.join("compiler.fingerprint")).ok()?;
    if recorded != runtime_fingerprint() {
        return None;
    }
    let archive = prepared_staticlib_path(package, no_default_features, features).ok()?;
    if !archive.is_file() {
        return None;
    }
    let path = prepared_staticlib_cache_path(package, no_default_features, features).ok()?;
    if path.is_file() {
        if cache_file_is_private(&path) {
            return Some(path);
        }
        // Someone else could have written this copy; drop it and decompress again.
        std::fs::remove_file(&path).ok()?;
    }
    std::fs::create_dir_all(path.parent()?).ok()?;
    let input = std::fs::File::open(archive).ok()?;
    let temporary = path.with_extension(format!("a.{}.tmp", std::process::id()));
    let mut decoder = flate2::read::GzDecoder::new(input);
    let mut output = std::fs::File::create(&temporary).ok()?;
    if std::io::copy(&mut decoder, &mut output).is_err()
        || std::fs::rename(&temporary, &path).is_err()
    {
        let _ = std::fs::remove_file(temporary);
        return None;
    }
    Some(path)
}

/// A cached archive is reused only when the current user owns it and nobody
/// else can write it. The effective uid is read from `/proc/self`, which is
/// owned by the process's euid (on Apple from `geteuid`); without it, the copy is rebuilt.
#[cfg(unix)]
fn cache_file_is_private(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(file), Some(uid)) = (std::fs::metadata(path), process_euid()) else {
        return false;
    };
    file.uid() == uid && file.mode() & 0o022 == 0
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn process_euid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").ok().map(|process| process.uid())
}

/// Apple has no `/proc`; ask libSystem directly.
#[cfg(target_vendor = "apple")]
fn process_euid() -> Option<u32> {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid takes no arguments and cannot fail.
    Some(unsafe { geteuid() })
}

#[cfg(not(unix))]
fn cache_file_is_private(_path: &Path) -> bool {
    true
}

fn prepared_staticlib_path(
    package: &str,
    no_default_features: bool,
    features: &[&str],
) -> Result<PathBuf, String> {
    let directory =
        prepared_staticlib_root()?.join(staticlib_variant(no_default_features, features));
    Ok(directory.join(format!("lib{}.a.gz", package.replace('-', "_"))))
}

fn prepared_staticlib_cache_path(
    package: &str,
    no_default_features: bool,
    features: &[&str],
) -> Result<PathBuf, String> {
    Ok(prepared_staticlib_root()?
        .join("cache")
        .join(runtime_fingerprint())
        .join(staticlib_variant(no_default_features, features))
        .join(format!("lib{}.a", package.replace('-', "_"))))
}

fn prepared_staticlib_root() -> Result<PathBuf, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("failed to locate the thaw executable: {error}"))?;
    Ok(executable
        .parent()
        .ok_or("the thaw executable has no parent directory")?
        .join("thaw-libs"))
}

fn runtime_fingerprint() -> &'static str {
    env!("THAW_RUNTIME_FINGERPRINT")
}

fn staticlib_variant(no_default_features: bool, features: &[&str]) -> String {
    if !no_default_features {
        "default".to_string()
    } else if features.is_empty() {
        "minimal".to_string()
    } else {
        features.join("-")
    }
}

fn feature_target_dir(pkg: &str, features: &[&str]) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .join(format!(
            "thaw-{pkg}-{}",
            if features.is_empty() {
                "minimal".to_string()
            } else {
                features.join("-")
            }
        ))
}

#[cfg(test)]
mod prepared_cache_trust_tests {
    use super::*;

    #[test]
    fn shared_tmp_cache_is_ignored_and_valid_cache_is_reused() {
        let package = "thaw-p2probe";
        let root = prepared_staticlib_root().unwrap();
        std::fs::create_dir_all(root.join("minimal")).unwrap();
        std::fs::write(root.join("compiler.fingerprint"), runtime_fingerprint()).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut encoder, b"GOOD").unwrap();
        std::fs::write(
            prepared_staticlib_path(package, true, &[]).unwrap(),
            encoder.finish().unwrap(),
        )
        .unwrap();
        let shared = std::env::temp_dir()
            .join("thaw-runtime-cache")
            .join(runtime_fingerprint())
            .join("minimal")
            .join("libthaw_p2probe.a");
        std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
        std::fs::write(&shared, b"EVIL").unwrap();

        let linked = prepared_staticlib(package, true, &[]).expect("prepared archive");
        assert!(
            !linked.starts_with(std::env::temp_dir()),
            "{}",
            linked.display()
        );
        assert_eq!(std::fs::read(&linked).unwrap(), b"GOOD");
        assert_eq!(prepared_staticlib(package, true, &[]).unwrap(), linked);
        std::fs::remove_file(&shared).ok();
        std::fs::remove_dir_all(root.join("cache")).ok();
        std::fs::remove_file(prepared_staticlib_path(package, true, &[]).unwrap()).ok();
    }

    #[cfg(unix)]
    #[test]
    fn group_or_world_writable_cached_archive_is_rebuilt() {
        use std::os::unix::fs::PermissionsExt;
        let package = "thaw-p3probe";
        let root = prepared_staticlib_root().unwrap();
        std::fs::create_dir_all(root.join("minimal")).unwrap();
        std::fs::write(root.join("compiler.fingerprint"), runtime_fingerprint()).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut encoder, b"GOOD").unwrap();
        std::fs::write(
            prepared_staticlib_path(package, true, &[]).unwrap(),
            encoder.finish().unwrap(),
        )
        .unwrap();
        let cached = prepared_staticlib_cache_path(package, true, &[]).unwrap();
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"EVIL").unwrap();
        std::fs::set_permissions(&cached, std::fs::Permissions::from_mode(0o666)).unwrap();

        let linked = prepared_staticlib(package, true, &[]).expect("prepared archive");
        assert_eq!(std::fs::read(&linked).unwrap(), b"GOOD");
        std::fs::remove_file(&cached).ok();
        std::fs::remove_file(prepared_staticlib_path(package, true, &[]).unwrap()).ok();
    }
}

#[cfg(all(test, unix))]
mod asset_symlink_tests {
    use super::*;

    fn asset_root(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("thaw-asset-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("assets")).unwrap();
        base
    }

    #[test]
    fn asset_symlink_to_a_file_inside_the_root_is_collected() {
        let base = asset_root("inside");
        let root = base.join("assets");
        std::fs::write(root.join("app.js"), "console.log(1)").unwrap();
        std::os::unix::fs::symlink(root.join("app.js"), root.join("alias.js")).unwrap();
        let shim = generate_asset_shim(&root).unwrap();
        assert!(shim.contains("/alias.js"), "{shim}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn asset_symlink_outside_the_root_is_an_error() {
        let base = asset_root("outside");
        let root = base.join("assets");
        std::fs::write(base.join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(base.join("secret.txt"), root.join("leak.txt")).unwrap();
        let error = generate_asset_shim(&root).unwrap_err();
        assert!(
            error.contains("points outside the asset directory"),
            "{error}"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }
}

#[cfg(test)]
mod staticlib_memo_tests {
    use super::*;

    #[test]
    fn memo_runs_the_builder_once_and_rebuilds_a_deleted_archive() {
        let dir = std::env::temp_dir().join(format!("thaw-staticlib-memo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("libthaw_fake.a");
        let memo = StaticlibMemo::new(Default::default());
        let runs = std::cell::Cell::new(0);
        let build = || -> Result<PathBuf, String> {
            runs.set(runs.get() + 1);
            std::fs::write(&archive, b"archive").map_err(|e| e.to_string())?;
            Ok(archive.clone())
        };
        let key = staticlib_build_key("thaw-fake", true, &["intl"]);

        let first = memoized_staticlib(&memo, key.clone(), build).unwrap();
        let second = memoized_staticlib(&memo, key.clone(), build).unwrap();
        assert_eq!(first, archive);
        assert_eq!(second, archive);
        assert_eq!(runs.get(), 1, "a repeated request must hit the memo");

        std::fs::remove_file(&archive).unwrap();
        let rebuilt = memoized_staticlib(&memo, key.clone(), build).unwrap();
        assert_eq!(rebuilt, archive);
        assert_eq!(runs.get(), 2, "a deleted archive must trigger a rebuild");
        assert!(archive.is_file());

        let other = staticlib_build_key("thaw-fake", true, &[]);
        assert_ne!(other, key);
        memoized_staticlib(&memo, other, build).unwrap();
        assert_eq!(runs.get(), 3, "other features must miss");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
