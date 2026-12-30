//! Windows shared runtime: `thaw_rt-<abi-hash>.dll` naming, the `.def` export list, the per-user shared
//! directory with its manifest (designs-windows-dll.md 3.1, 3.2, 3.8) and the delay-load stub that finds the DLL.
//! Everything except the thin linker calls in `build.rs` is platform independent so Linux CI covers it.

#![cfg_attr(not(windows), allow(dead_code))]

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::RtVariant;

/// PE images export at most 65535 names; leave headroom for the package/napi lists.
pub(crate) const MAX_EXPORTS: usize = 60000;

impl RtVariant {
    pub(crate) fn dll_stem(self) -> &'static str {
        match self {
            RtVariant::Base => "thaw_rt",
            RtVariant::Intl => "thaw_rt_intl",
        }
    }
}

impl RtVariant {
    /// File name of the runtime image: the soname on unix, `thaw_rt-<hash>.dll` on Windows.
    pub(crate) fn image_name(self, abi_hash: &str) -> String {
        if cfg!(windows) {
            dll_name(self, abi_hash)
        } else {
            self.soname().to_string()
        }
    }

    /// Inverse of `image_name` (the hash is not checked).
    pub(crate) fn from_image_name(name: &str) -> Option<Self> {
        if cfg!(windows) {
            let stem = name.strip_suffix(".dll")?;
            [RtVariant::Base, RtVariant::Intl].into_iter().find(|v| {
                stem.strip_prefix(v.dll_stem())
                    .is_some_and(|rest| rest.starts_with('-'))
            })
        } else {
            Self::from_soname(name)
        }
    }
}

/// The hash is part of the file name: there is no soname/rpath, and versions live side by side.
pub(crate) fn dll_name(variant: RtVariant, abi_hash: &str) -> String {
    format!("{}-{abi_hash}.dll", variant.dll_stem())
}

pub(crate) fn import_lib_name(variant: RtVariant, abi_hash: &str) -> String {
    format!("{}-{abi_hash}.lib", variant.dll_stem())
}

/// The runtime's exports without the `thaw_` prefix: thaw-std's `node:http` / `node:fs` entry points, under the
/// names programs declare. Also listed in `thaw_rt.map`.
const UNPREFIXED: [&str; 5] = [
    "createServer",
    "existsSync",
    "readFileSync",
    "writeFileSync",
    "mkdirSync",
];

/// Function names to export, from `llvm-nm --defined-only -g --format=posix` of the runtime archive:
/// text symbols with the `thaw_` / `__thaw_` prefixes and [`UNPREFIXED`] (the same filter as `thaw_rt.map`). Data symbols are
/// refused later by the linker rather than exported without `dllimport`.
pub(crate) fn export_names(nm_output: &str) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = nm_output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (name, kind) = (fields.next()?, fields.next()?);
            let name = name
                .strip_prefix('_')
                .filter(|_| cfg!(target_arch = "x86"))
                .unwrap_or(name);
            (matches!(kind, "T" | "t")
                && (name.starts_with("thaw_")
                    || name.starts_with("__thaw_")
                    || UNPREFIXED.contains(&name)))
            .then(|| name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("llvm-nm found no thaw_* functions in the runtime archive".into());
    }
    if names.len() > MAX_EXPORTS {
        return Err(format!(
            "runtime exports {} names; a DLL can export at most {MAX_EXPORTS}",
            names.len()
        ));
    }
    Ok(names)
}

pub(crate) fn def_file(dll: &str, names: &[String]) -> String {
    let mut text = format!("LIBRARY {dll}\nEXPORTS\n");
    for name in names {
        text.push_str("    ");
        text.push_str(name);
        text.push('\n');
    }
    text
}

/// `%LOCALAPPDATA%\thaw\rt`, or `THAW_RT_DIR`.
pub(crate) fn shared_root(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("THAW_RT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env("LOCALAPPDATA")
                .filter(|dir| !dir.is_empty())
                .map(|dir| Path::new(&dir).join("thaw").join("rt"))
        })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn manifest_json(
    variant: RtVariant,
    abi_hash: &str,
    dll_bytes: &[u8],
) -> serde_json::Value {
    serde_json::json!({
        "abi_hash": abi_hash,
        "thaw_version": env!("CARGO_PKG_VERSION"),
        "variant": if variant == RtVariant::Intl { "intl" } else { "base" },
        "target": std::env::consts::ARCH,
        "dll": dll_name(variant, abi_hash),
        "sha256": sha256_hex(dll_bytes),
        "size": dll_bytes.len(),
    })
}

/// Is `dir` an installed runtime whose manifest matches the DLL on disk?
pub(crate) fn installed_ok(dir: &Path, variant: RtVariant, abi_hash: &str) -> bool {
    let Ok(manifest) = std::fs::read(dir.join("manifest.json")) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(&manifest) else {
        return false;
    };
    let Ok(dll) = std::fs::read(dir.join(dll_name(variant, abi_hash))) else {
        return false;
    };
    manifest["abi_hash"] == abi_hash && manifest["sha256"] == sha256_hex(&dll)
}

/// Copies the built DLL into `<shared root>/<abi-hash>/` (skipped when it is already installed and verified).
/// The DLL goes in under a temporary name and is renamed; the manifest is written last, so a half-installed
/// directory is never trusted. The name is unique per hash, so a DLL in use is never replaced.
pub(crate) fn install(
    root: &Path,
    variant: RtVariant,
    abi_hash: &str,
    built_dll: &Path,
) -> Result<PathBuf, String> {
    let dir = root.join(abi_hash);
    let target = dir.join(dll_name(variant, abi_hash));
    if installed_ok(&dir, variant, abi_hash) {
        return Ok(target);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create `{}`: {e}", dir.display()))?;
    let bytes = std::fs::read(built_dll)
        .map_err(|e| format!("failed to read `{}`: {e}", built_dll.display()))?;
    let suffix = format!("tmp-{}", std::process::id());
    let tmp = dir.join(format!("{}.{suffix}", dll_name(variant, abi_hash)));
    std::fs::write(&tmp, &bytes)
        .map_err(|e| format!("failed to write `{}`: {e}", tmp.display()))?;
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&tmp, &target)
        .map_err(|e| format!("failed to install `{}`: {e}", target.display()))?;
    let manifest = manifest_json(variant, abi_hash, &bytes);
    let manifest_tmp = dir.join(format!("manifest.json.{suffix}"));
    std::fs::write(
        &manifest_tmp,
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("failed to write the runtime manifest: {e}"))?;
    std::fs::rename(&manifest_tmp, dir.join("manifest.json"))
        .map_err(|e| format!("failed to install the runtime manifest: {e}"))?;
    Ok(target)
}

fn shared_root_or_err() -> Result<PathBuf, String> {
    shared_root(&|name| std::env::var(name).ok())
        .ok_or_else(|| "neither THAW_RT_DIR nor LOCALAPPDATA is set".to_string())
}

/// Installed runtimes: `(abi hash, dir)`, sorted.
pub(crate) fn installed(root: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("manifest.json").is_file())
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    found.sort();
    found
}

/// Removes every installed runtime whose hash is not in `keep`; returns the removed hashes.
pub(crate) fn prune(root: &Path, keep: &[String]) -> Result<Vec<String>, String> {
    let mut removed = Vec::new();
    for (hash, dir) in installed(root) {
        if !keep.contains(&hash) {
            std::fs::remove_dir_all(&dir)
                .map_err(|e| format!("failed to remove `{}`: {e}", dir.display()))?;
            removed.push(hash);
        }
    }
    Ok(removed)
}

/// `thaw install-rt <abi-hash>`: install a runtime built earlier (`thaw build --shared-rt` leaves it in the cache).
pub(crate) fn run_install_rt(args: &[String]) -> Result<(), String> {
    let hash = args
        .first()
        .filter(|h| !h.starts_with("--"))
        .ok_or("usage: thaw install-rt <abi-hash>")?;
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("`{hash}` is not an ABI hash"));
    }
    let cache = crate::prepared_staticlib_root()?.join("cache");
    for fingerprint in std::fs::read_dir(&cache).into_iter().flatten().flatten() {
        let dir = fingerprint.path().join("shared").join(hash);
        for variant in [RtVariant::Base, RtVariant::Intl] {
            let dll = dir.join(dll_name(variant, hash));
            if dll.is_file() {
                let installed = install(&shared_root_or_err()?, variant, hash, &dll)?;
                println!("installed {}", installed.display());
                return Ok(());
            }
        }
    }
    Err(format!(
        "no built runtime with ABI hash {hash} in `{}`; rebuild the program with --shared-rt",
        cache.display()
    ))
}

/// `thaw rt list` / `thaw rt prune --keep <hash>...`.
pub(crate) fn run_rt(args: &[String]) -> Result<(), String> {
    let usage =
        "usage: thaw rt list\n       thaw rt prune --keep <abi-hash> [--keep <abi-hash>]...";
    let root = shared_root_or_err()?;
    match args.first().map(String::as_str) {
        Some("list") => {
            for (hash, dir) in installed(&root) {
                println!("{hash} {}", dir.display());
            }
            Ok(())
        }
        Some("prune") => {
            let mut keep = Vec::new();
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match (arg.as_str(), rest.next()) {
                    ("--keep", Some(hash)) => keep.push(hash.clone()),
                    _ => return Err(usage.into()),
                }
            }
            if keep.is_empty() {
                return Err(format!(
                    "prune needs at least one --keep (nothing is removed automatically)\n{usage}"
                ));
            }
            for hash in prune(&root, &keep)? {
                println!("removed {hash}");
            }
            Ok(())
        }
        _ => Err(usage.into()),
    }
}

/// The delay-load notification hook linked into every `--shared-rt` Windows program. `thaw_rt_dll_name` and
/// `thaw_rt_dll_hash` are passed as `-D` strings. Search order: `THAW_RT_DIR\<hash>`, `%LOCALAPPDATA%\thaw\rt\<hash>`,
/// the executable's directory. A missing DLL, or one whose `thaw_rt_abi_hash` differs, ends the process with 127.
pub(crate) const DELAY_LOAD_STUB: &str = r#"
#include <windows.h>
#include <delayimp.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define WIDE2(x) L##x
#define WIDE(x) WIDE2(x)

static HMODULE try_dir(const wchar_t *dir, const wchar_t *sub) {
  wchar_t path[MAX_PATH * 2];
  if (!dir || !*dir) return NULL;
  if (sub) _snwprintf(path, MAX_PATH * 2, L"%ls\\%ls\\" WIDE(THAW_RT_DLL_NAME), dir, sub);
  else _snwprintf(path, MAX_PATH * 2, L"%ls\\" WIDE(THAW_RT_DLL_NAME), dir);
  path[MAX_PATH * 2 - 1] = 0;
  if (GetFileAttributesW(path) == INVALID_FILE_ATTRIBUTES) return NULL;
  return LoadLibraryExW(path, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
}

static FARPROC WINAPI thaw_rt_hook(unsigned event, PDelayLoadInfo info) {
  wchar_t dir[MAX_PATH * 2];
  wchar_t sub[64];
  wchar_t *slash;
  HMODULE module = NULL;
  DWORD n;
  if (event != dliNotePreLoadLibrary || _stricmp(info->szDll, THAW_RT_DLL_NAME) != 0) return NULL;
  _snwprintf(sub, 64, L"%hs", THAW_RT_DLL_HASH);
  n = GetEnvironmentVariableW(L"THAW_RT_DIR", dir, MAX_PATH);
  if (n > 0 && n < MAX_PATH) module = try_dir(dir, sub);
  if (!module) {
    wchar_t base[MAX_PATH];
    n = GetEnvironmentVariableW(L"LOCALAPPDATA", base, MAX_PATH);
    if (n > 0 && n < MAX_PATH) {
      _snwprintf(dir, MAX_PATH * 2, L"%ls\\thaw\\rt", base);
      module = try_dir(dir, sub);
    }
  }
  if (!module) {
    n = GetModuleFileNameW(NULL, dir, MAX_PATH);
    if (n > 0 && n < MAX_PATH && (slash = wcsrchr(dir, L'\\'))) {
      *slash = 0;
      module = try_dir(dir, NULL);
    }
  }
  if (module) {
    const char *(*hash)(void) = (const char *(*)(void))GetProcAddress(module, "thaw_rt_abi_hash");
    if (hash && strcmp(hash(), THAW_RT_DLL_HASH) == 0) return (FARPROC)module;
    fprintf(stderr, "thaw: runtime %s is corrupt or has a different ABI hash\n", THAW_RT_DLL_NAME);
    ExitProcess(127);
  }
  fprintf(stderr,
          "thaw: runtime %s not found (searched THAW_RT_DIR, %%LOCALAPPDATA%%\\thaw\\rt\\%s and the executable's "
          "directory); run \"thaw install-rt %s\" or rebuild with --bundle\n",
          THAW_RT_DLL_NAME, THAW_RT_DLL_HASH, THAW_RT_DLL_HASH);
  ExitProcess(127);
  return NULL;
}

const PfnDliHook __pfnDliNotifyHook2 = thaw_rt_hook;
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_filter_and_def_file() {
        let nm = "thaw_a T 10\n__thaw_b T 20\nthaw_data D 30\nrust_other T 40\nthaw_a T 10\nthaw_c t 50\n";
        let names = export_names(nm).unwrap();
        assert_eq!(names, ["__thaw_b", "thaw_a", "thaw_c"]);
        assert_eq!(
            def_file("x.dll", &names),
            "LIBRARY x.dll\nEXPORTS\n    __thaw_b\n    thaw_a\n    thaw_c\n"
        );
        assert!(export_names("rust_other T 1\n").is_err());
    }

    #[test]
    fn shared_runtime_exports_every_std_entry_point() {
        let map = include_str!("../../thaw-rt-dylib/thaw_rt.map");
        for name in UNPREFIXED {
            assert!(
                map.contains(&format!(" {name};")),
                "{name} is not in thaw_rt.map"
            );
        }
        // a new unprefixed `#[no_mangle]` in these files has to join the list
        for source in [
            include_str!("../../thaw-std/src/http.rs"),
            include_str!("../../thaw-std/src/fs.rs"),
        ] {
            for item in source.split("#[no_mangle]").skip(1) {
                let name = item
                    .split_once("fn ")
                    .and_then(|(_, rest)| rest.split(['(', '<']).next())
                    .unwrap();
                assert!(
                    name.starts_with("thaw_")
                        || name.starts_with("__thaw_")
                        || UNPREFIXED.contains(&name),
                    "{name} would be missing from the shared runtime"
                );
            }
        }
    }

    #[test]
    fn dll_names_carry_the_hash() {
        assert_eq!(dll_name(RtVariant::Base, "00ff"), "thaw_rt-00ff.dll");
        assert_eq!(
            import_lib_name(RtVariant::Intl, "00ff"),
            "thaw_rt_intl-00ff.lib"
        );
    }

    #[test]
    fn shared_root_prefers_the_override() {
        let env = |name: &str| match name {
            "THAW_RT_DIR" => Some("D:\\rt".to_string()),
            "LOCALAPPDATA" => Some("C:\\Users\\a\\AppData\\Local".to_string()),
            _ => None,
        };
        assert_eq!(shared_root(&env), Some(PathBuf::from("D:\\rt")));
        let local = |name: &str| (name == "LOCALAPPDATA").then(|| "/l".to_string());
        assert_eq!(
            shared_root(&local),
            Some(Path::new("/l").join("thaw").join("rt"))
        );
        assert_eq!(shared_root(&|_| None), None);
    }

    #[test]
    fn prune_keeps_only_the_named_runtimes() {
        let tmp = std::env::temp_dir().join(format!("thaw-rt-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let built = tmp.join("built.dll");
        std::fs::write(&built, b"x").unwrap();
        let root = tmp.join("rt");
        for hash in ["aaaa", "bbbb", "cccc"] {
            install(&root, RtVariant::Base, hash, &built).unwrap();
        }
        assert_eq!(installed(&root).len(), 3);
        assert_eq!(
            prune(&root, &["bbbb".to_string()]).unwrap(),
            ["aaaa", "cccc"]
        );
        assert_eq!(installed(&root)[0].0, "bbbb");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn install_verifies_and_keeps_versions_side_by_side() {
        let tmp = std::env::temp_dir().join(format!("thaw-rt-dll-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let built = tmp.join("built.dll");
        std::fs::write(&built, b"dll-one").unwrap();
        let root = tmp.join("rt");
        let one = install(&root, RtVariant::Base, "aaaa", &built).unwrap();
        std::fs::write(&built, b"dll-two").unwrap();
        let two = install(&root, RtVariant::Base, "bbbb", &built).unwrap();
        assert_ne!(one, two);
        assert_eq!(std::fs::read(&one).unwrap(), b"dll-one");
        assert!(installed_ok(&root.join("aaaa"), RtVariant::Base, "aaaa"));
        std::fs::write(&one, b"tampered").unwrap();
        assert!(!installed_ok(&root.join("aaaa"), RtVariant::Base, "aaaa"));
        install(&root, RtVariant::Base, "aaaa", &built).unwrap();
        assert!(installed_ok(&root.join("aaaa"), RtVariant::Base, "aaaa"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
