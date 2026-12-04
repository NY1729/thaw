//! MSVC/Windows SDK discovery and the COFF (lld-link) flavour of the linker arguments.
//!
//! `clang -fuse-ld=lld` needs the CRT/UCRT/SDK library directories in `LIB`, normally set by `vcvars*.bat`.
//! A user running `thaw build` from a plain shell has no such environment, so we find it ourselves, the
//! way the `cc`/`find-msvc-tools` crates do: an already-complete `LIB`, else `VCINSTALLDIR`, else `vswhere`.
//! The discovery is plain filesystem work (no Windows API), so it is unit-tested on every platform.
// Wired into the link command only on Windows; the pure helpers stay compiled (and tested) everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::path::{Path, PathBuf};

/// Windows library architecture directory name for the host (the target is always the host).
pub fn lib_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

/// Highest-versioned sub-directory of `dir` (`14.40.33807`, `10.0.22621.0`), by numeric components.
fn newest_subdir(dir: &Path) -> Option<PathBuf> {
    let version = |name: &str| -> Vec<u64> {
        name.split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .max_by_key(|entry| version(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
}

/// `<vc>\Tools\MSVC\<newest>\lib\<arch>` for a Visual Studio install root (`...\2022\BuildTools`) or its `VC` dir.
pub fn msvc_crt_dir(install: &Path, arch: &str) -> Option<PathBuf> {
    let vc = if install.join("VC").is_dir() {
        install.join("VC")
    } else {
        install.to_path_buf()
    };
    let dir = newest_subdir(&vc.join("Tools").join("MSVC"))?
        .join("lib")
        .join(arch);
    dir.join("libcmt.lib").is_file().then_some(dir)
}

/// `ucrt` and `um` library directories of the newest Windows 10/11 SDK under `kits_root` (`...\Windows Kits\10`).
pub fn sdk_lib_dirs(kits_root: &Path, arch: &str) -> Vec<PathBuf> {
    let Some(version) = newest_subdir(&kits_root.join("Lib")) else {
        return Vec::new();
    };
    ["ucrt", "um"]
        .iter()
        .map(|part| version.join(part).join(arch))
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Joins directories into a `LIB` value (`;` separated, existing `LIB` entries kept after ours).
fn join_lib(dirs: &[PathBuf], existing: Option<&str>) -> String {
    let mut parts: Vec<String> = dirs.iter().map(|dir| dir.display().to_string()).collect();
    parts.extend(
        existing
            .filter(|value| !value.is_empty())
            .map(str::to_string),
    );
    parts.join(";")
}

/// Install root from `vswhere -latest -products * -property installationPath`.
fn vswhere_install(program_files_x86: &Path) -> Option<PathBuf> {
    let exe = program_files_x86
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    let output = std::process::Command::new(exe)
        .args(["-latest", "-products", "*", "-property", "installationPath"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    (output.status.success() && !line.is_empty()).then(|| PathBuf::from(line))
}

/// The `LIB` value to give the linker, or an explanatory error when no MSVC toolchain can be found.
/// `env` reads environment variables (injected so tests do not touch the process environment).
pub fn lib_env(env: &dyn Fn(&str) -> Option<String>, arch: &str) -> Result<String, String> {
    let existing = env("LIB");
    // A vcvars shell already provides everything (the CRT directory holds libcmt.lib).
    if existing.as_deref().is_some_and(|lib| {
        lib.split(';')
            .any(|dir| Path::new(dir).join("libcmt.lib").is_file())
    }) {
        return Ok(existing.unwrap_or_default());
    }
    let program_files_x86 = env("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let crt = env("VCINSTALLDIR")
        .and_then(|vc| msvc_crt_dir(Path::new(&vc), arch))
        .or_else(|| vswhere_install(&program_files_x86).and_then(|install| msvc_crt_dir(&install, arch)))
        .ok_or(
            "could not find the MSVC libraries (libcmt.lib): install Visual Studio Build Tools with the C++ workload, \
             or run `thaw` from a Developer Command Prompt"
                .to_string(),
        )?;
    let kits = env("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| program_files_x86.join("Windows Kits").join("10"));
    let sdk = sdk_lib_dirs(&kits, arch);
    if sdk.is_empty() {
        return Err(format!(
            "could not find the Windows SDK libraries under `{}`: install the Windows 10/11 SDK",
            kits.display()
        ));
    }
    let mut dirs = vec![crt];
    dirs.extend(sdk);
    Ok(join_lib(&dirs, existing.as_deref()))
}

/// Keep unreachable sections out, but never the artifact metadata symbol (`/INCLUDE:` is lld-link's `--undefined`).
pub fn gc_and_keep_args() -> [&'static str; 3] {
    [
        "-Wl,/OPT:REF",
        "-Wl,/OPT:ICF",
        "-Wl,/INCLUDE:__thaw_artifact_metadata",
    ]
}

/// Images carry no symbol table unless `/DEBUG` is given, so stripping is the default.
pub fn strip_args() -> [&'static str; 0] {
    []
}

/// `-Wl,--export-dynamic-symbol=NAME` becomes `-Wl,/EXPORT:NAME` (lld-link takes no wildcards).
pub fn export_args(elf_args: &[&'static str]) -> Vec<String> {
    elf_args
        .iter()
        .map(
            |arg| match arg.strip_prefix("-Wl,--export-dynamic-symbol=") {
                Some(name) => format!("-Wl,/EXPORT:{name}"),
                None => (*arg).to_string(),
            },
        )
        .collect()
}

/// Link a whole static archive (every member, as `--whole-archive` on ELF).
pub fn whole_archive_arg(archive: &Path) -> String {
    format!("-Wl,/WHOLEARCHIVE:{}", archive.display())
}

/// Windows system import libraries the Rust std/runtime staticlibs pull in (`-lm`/`-ldl` do not exist here).
// ponytail: seeded from `rustc --print native-static-libs`; the first Windows CI link run corrects it.
pub fn system_libs() -> [&'static str; 12] {
    [
        "-lws2_32",
        "-luserenv",
        "-lntdll",
        "-lbcrypt",
        "-ladvapi32",
        "-lkernel32",
        "-lole32",
        "-lshell32",
        "-lsecur32",
        "-lcrypt32",
        "-lpsapi",
        "-lsynchronization",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn discovers_newest_crt_and_sdk_directories() {
        let root = std::env::temp_dir().join(format!("thaw-msvc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let vs = root.join("VS");
        touch(&vs.join("VC/Tools/MSVC/14.9.1/lib/x64/libcmt.lib"));
        touch(&vs.join("VC/Tools/MSVC/14.40.33807/lib/x64/libcmt.lib"));
        let kits = root.join("Kits");
        std::fs::create_dir_all(kits.join("Lib/10.0.19041.0/um/x64")).unwrap();
        std::fs::create_dir_all(kits.join("Lib/10.0.22621.0/um/x64")).unwrap();
        std::fs::create_dir_all(kits.join("Lib/10.0.22621.0/ucrt/x64")).unwrap();
        let crt = msvc_crt_dir(&vs, "x64").unwrap();
        assert!(crt.ends_with("14.40.33807/lib/x64"), "{crt:?}");
        assert!(msvc_crt_dir(&vs, "arm64").is_none());
        let sdk = sdk_lib_dirs(&kits, "x64");
        assert_eq!(sdk.len(), 2);
        assert!(sdk[0].ends_with("10.0.22621.0/ucrt/x64"));
        let vc_dir = vs.join("VC");
        let (vc, kits_s) = (vc_dir.display().to_string(), kits.display().to_string());
        let env = move |name: &str| match name {
            "VCINSTALLDIR" => Some(vc.clone()),
            "WindowsSdkDir" => Some(kits_s.clone()),
            "LIB" => Some("C:\\extra".to_string()),
            _ => None,
        };
        let lib = lib_env(&env, "x64").unwrap();
        assert!(
            lib.starts_with(&crt.display().to_string()) && lib.ends_with(";C:\\extra"),
            "{lib}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn coff_link_arguments() {
        assert!(gc_and_keep_args().contains(&"-Wl,/INCLUDE:__thaw_artifact_metadata"));
        assert_eq!(
            export_args(&["-Wl,--export-dynamic-symbol=thaw_x"]),
            ["-Wl,/EXPORT:thaw_x"]
        );
        assert_eq!(
            whole_archive_arg(Path::new("a.lib")),
            "-Wl,/WHOLEARCHIVE:a.lib"
        );
    }

    #[test]
    fn reads_the_artifact_section_of_a_pe_image() {
        // MZ header -> PE\0\0 at 0x40, one section `.thawart` with 5 payload bytes at file offset 0x200.
        let mut image = vec![0u8; 0x300];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        image[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        image[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
        image[0x54..0x56].copy_from_slice(&0u16.to_le_bytes());
        let entry = 0x58;
        image[entry..entry + 8].copy_from_slice(b".thawart");
        image[entry + 8..entry + 12].copy_from_slice(&5u32.to_le_bytes());
        image[entry + 16..entry + 20].copy_from_slice(&0x100u32.to_le_bytes());
        image[entry + 20..entry + 24].copy_from_slice(&0x200u32.to_le_bytes());
        image[0x200..0x205].copy_from_slice(b"hello");
        assert_eq!(crate::obj_format(&image).unwrap(), crate::ObjFormat::Coff);
        assert_eq!(
            crate::coff_section(&image, crate::COFF_ARTIFACT_SECTION).unwrap(),
            b"hello"
        );
        assert!(crate::coff_section(&image, b".other").is_err());
    }
}
