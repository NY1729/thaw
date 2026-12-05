//! Windows N-API support that does not depend on a Windows host (designs-windows-dll.md 3.6): the export list of
//! `thaw_napi.lib`, and the import-table check of a prebuilt addon (`llvm-readobj --coff-imports`).
#![cfg_attr(not(windows), allow(dead_code))]

/// The module name addons rebuilt against `thaw_napi.lib` import from.
pub(crate) const NAPI_DLL: &str = "thaw_napi.dll";

/// `napi_*` / `node_api_*` functions from `llvm-nm --defined-only -g --format=posix` of the napi archive.
pub(crate) fn napi_export_names(nm_output: &str) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = nm_output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (name, kind) = (fields.next()?, fields.next()?);
            (matches!(kind, "T" | "t")
                && (name.starts_with("napi_") || name.starts_with("node_api_")))
            .then(|| name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("llvm-nm found no napi_* functions in the archive".into());
    }
    Ok(names)
}

/// `.def` for the import library: `llvm-lib /DEF:thaw_napi.def /OUT:thaw_napi.lib` records `thaw_napi.dll`.
pub(crate) fn napi_def(names: &[String]) -> String {
    crate::rt_dll::def_file(NAPI_DLL, names)
}

/// One import of a PE image: `(dll, symbol, delay_loaded)`.
pub(crate) type CoffImport = (String, String, bool);

/// Imports from `llvm-readobj --coff-imports` output (normal `Import {` blocks and `DelayImport {` blocks).
pub(crate) fn coff_imports(readobj: &str) -> Vec<CoffImport> {
    let (mut dll, mut delay, mut out) = (String::new(), false, Vec::new());
    for raw in readobj.lines() {
        let line = raw.trim();
        // Top-level blocks start at column 0; the symbols inside a delay block are nested `  Import {`.
        if raw.starts_with("DelayImport {") {
            delay = true;
        } else if raw.starts_with("Import {") {
            delay = false;
        } else if let Some(name) = line.strip_prefix("Name: ") {
            dll = name.trim().to_string();
        } else if let Some(symbol) = line.strip_prefix("Symbol: ") {
            let symbol = symbol.rsplit_once(" (").map_or(symbol, |(name, _)| name);
            out.push((dll.clone(), symbol.to_string(), delay));
        }
    }
    out
}

/// The Node-API names an addon imports. Accepted: imports from `thaw_napi.dll`, and *delay-loaded* imports from
/// `node.exe` (node-gyp's `win_delay_load_hook` resolves that name to the host executable, which exports every
/// `napi_*`). A non-delay-loaded `node.exe` import is resolved by the Windows loader before any hook can run, so it
/// is refused with a rebuild hint.
pub(crate) fn addon_napi_imports(
    addon: &str,
    imports: &[CoffImport],
) -> Result<Vec<String>, String> {
    let is_node = |dll: &str| dll.eq_ignore_ascii_case("node.exe");
    if imports
        .iter()
        .any(|(dll, symbol, delay)| is_node(dll) && !delay && symbol.starts_with("napi_"))
    {
        return Err(format!(
            "native addon `{addon}` imports the Node-API from node.exe without delay loading; rebuild it against thaw_napi.lib (`thaw napi-lib` prints its path)"
        ));
    }
    Ok(imports
        .iter()
        .filter(|(dll, _, _)| dll.eq_ignore_ascii_case(NAPI_DLL) || is_node(dll))
        .map(|(_, symbol, _)| symbol.clone())
        .collect())
}

/// C source of `thaw_napi.dll`: one jump thunk per `napi_*` name through a table that `DllMain` fills with the
/// host executable's exports (`GetProcAddress` on the main module), so the DLL itself needs no Thaw code.
pub(crate) fn forwarder_source(names: &[String], aarch64: bool) -> String {
    let count = names.len();
    let mut text = String::from("#include <windows.h>\nvoid *thaw_napi_table[");
    text.push_str(&format!(
        "{count}];\nstatic const char *const thaw_napi_names[{count}] = {{\n"
    ));
    for name in names {
        text.push_str(&format!("  \"{name}\",\n"));
    }
    text.push_str("};\n");
    for (index, name) in names.iter().enumerate() {
        let jump = if aarch64 {
            format!(
                "adrp x16, thaw_napi_table+{o}\\n ldr x16, [x16, :lo12:thaw_napi_table+{o}]\\n br x16",
                o = index * 8
            )
        } else {
            format!("jmp *thaw_napi_table+{}(%rip)", index * 8)
        };
        text.push_str(&format!(
            "__asm__(\".text\\n.globl {name}\\n.def {name}\\n.scl 2\\n.type 32\\n.endef\\n{name}:\\n {jump}\\n\");\n"
        ));
    }
    text.push_str(&format!(
        "BOOL WINAPI DllMain(HINSTANCE h, DWORD reason, LPVOID r) {{\n  (void)h; (void)r;\n  if (reason == DLL_PROCESS_ATTACH) {{\n    HMODULE host = GetModuleHandleW(NULL);\n    for (int i = 0; i < {count}; i++) thaw_napi_table[i] = (void *)GetProcAddress(host, thaw_napi_names[i]);\n  }}\n  return TRUE;\n}}\n"
    ));
    text
}

/// `-Wl,/EXPORT:<name>` for the program: lld-link takes no wildcards, so the host exports every `napi_*` by name.
pub(crate) fn host_export_args(names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| format!("-Wl,/EXPORT:{name}"))
        .collect()
}

/// Builds `thaw_napi.dll` + `thaw_napi.lib` into `<root>/napi/` (skipped when the recorded name list is unchanged).
#[cfg(windows)]
pub(crate) fn install_forwarder(
    root: &std::path::Path,
    names: &[String],
) -> Result<std::path::PathBuf, String> {
    use std::process::Command;
    let dir = root.join("napi");
    let stamp = dir.join("names.txt");
    let joined = names.join("\n");
    if dir.join(NAPI_DLL).is_file()
        && dir.join("thaw_napi.lib").is_file()
        && std::fs::read_to_string(&stamp).is_ok_and(|old| old == joined)
    {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create `{}`: {e}", dir.display()))?;
    let work = dir.join(format!("tmp-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let source = work.join("thaw_napi.c");
        std::fs::write(
            &source,
            forwarder_source(names, cfg!(target_arch = "aarch64")),
        )
        .map_err(|e| e.to_string())?;
        let def = work.join("thaw_napi.def");
        std::fs::write(&def, napi_def(names)).map_err(|e| e.to_string())?;
        let output = Command::new("clang")
            .env(
                "LIB",
                crate::msvc::lib_env(&|name| std::env::var(name).ok(), crate::msvc::lib_arch())?,
            )
            .args(["-fuse-ld=lld", "-shared", "-O1", "-o"])
            .arg(work.join(NAPI_DLL))
            .arg(&source)
            .arg(format!("-Wl,/DEF:{}", def.display()))
            .arg(format!(
                "-Wl,/IMPLIB:{}",
                work.join("thaw_napi.lib").display()
            ))
            .args(["-Wl,/Brepro", "-lkernel32"])
            .output()
            .map_err(|e| format!("failed to invoke clang for thaw_napi.dll: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "linking thaw_napi.dll failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        for file in [NAPI_DLL, "thaw_napi.lib"] {
            let target = dir.join(file);
            let _ = std::fs::remove_file(&target);
            std::fs::rename(work.join(file), &target)
                .map_err(|e| format!("failed to install `{}`: {e}", target.display()))?;
        }
        std::fs::write(&stamp, &joined).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const READOBJ: &str = "Import {\n  Name: KERNEL32.dll\n  Symbol: LoadLibraryW (12)\n}\nImport {\n  Name: thaw_napi.dll\n  Symbol: napi_create_object (0)\n  Symbol: napi_get_undefined (1)\n}\n";
    const DELAY: &str = "Import {\n  Name: KERNEL32.dll\n}\nDelayImport {\n  Name: node.exe\n  Attributes: 0x1\n  Import {\n    Symbol: napi_remove_wrap (0)\n    Address: 0x1\n  }\n}\n";

    #[test]
    fn names_and_def() {
        let names =
            napi_export_names("napi_b T 1\nnapi_a T 2\nthaw_x T 3\nnapi_d D 4\nnode_api_c t 5\n")
                .unwrap();
        assert_eq!(names, ["napi_a", "napi_b", "node_api_c"]);
        assert!(napi_def(&names).starts_with("LIBRARY thaw_napi.dll\nEXPORTS\n    napi_a\n"));
    }

    #[test]
    fn forwarder_has_a_thunk_per_name() {
        let names = vec!["napi_a".to_string(), "napi_b".to_string()];
        let x64 = forwarder_source(&names, false);
        assert!(x64.contains("void *thaw_napi_table[2];"));
        assert!(x64.contains("napi_b:\\n jmp *thaw_napi_table+8(%rip)"));
        assert!(forwarder_source(&names, true).contains("ldr x16, [x16, :lo12:thaw_napi_table+8]"));
        assert_eq!(
            host_export_args(&names),
            ["-Wl,/EXPORT:napi_a", "-Wl,/EXPORT:napi_b"]
        );
    }

    /// Verbatim `llvm-readobj --coff-imports` output for a DLL linked against `thaw_napi.lib`.
    #[test]
    fn real_readobj_output_is_parsed() {
        let text = "File: a.node\nFormat: COFF-x86-64\nArch: x86_64\nAddressSize: 64bit\nImport {\n  Name: thaw_napi.dll\n  ImportLookupTableRVA: 0x2080\n  ImportAddressTableRVA: 0x2090\n  Symbol: napi_create_object (0)\n}\n";
        let imports = coff_imports(text);
        assert_eq!(
            imports,
            [(
                "thaw_napi.dll".to_string(),
                "napi_create_object".to_string(),
                false
            )]
        );
        assert_eq!(
            addon_napi_imports("a.node", &imports).unwrap(),
            ["napi_create_object"]
        );
    }

    #[test]
    fn imports_are_walked_and_node_exe_is_refused() {
        let imports = coff_imports(READOBJ);
        assert_eq!(
            imports[0],
            (
                "KERNEL32.dll".to_string(),
                "LoadLibraryW".to_string(),
                false
            )
        );
        assert_eq!(
            addon_napi_imports("a.node", &imports).unwrap(),
            ["napi_create_object", "napi_get_undefined"]
        );
        let node = coff_imports(&READOBJ.replace("thaw_napi.dll", "node.exe"));
        assert!(addon_napi_imports("a.node", &node)
            .unwrap_err()
            .contains("thaw_napi.lib"));
    }
}
