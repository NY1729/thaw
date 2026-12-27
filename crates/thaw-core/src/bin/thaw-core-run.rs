//! `thaw-core-run file.js`: run a classic script on the new core. `THAW_CORE_GC_STRESS=1` collects at every
//! allocation, `THAW_CORE_JIT=0` only interprets.

fn main() -> std::process::ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: thaw-core-run file.js");
        return 2.into();
    };
    let source = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{path}: {e}");
            return 2.into();
        }
    };
    let stress = std::env::var_os("THAW_CORE_GC_STRESS").is_some();
    let jit = std::env::var_os("THAW_CORE_JIT").is_none_or(|v| v != "0");
    let outcome = thaw_core::run_script(&source, stress, jit);
    print!("{}", outcome.out);
    match outcome.error {
        Some(e) => {
            eprintln!("{e}");
            1.into()
        }
        None => 0.into(),
    }
}
