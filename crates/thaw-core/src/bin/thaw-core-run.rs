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
    // 0: never compile; a number: compile a function once it has run that often
    let jit = match std::env::var("THAW_CORE_JIT") {
        Ok(v) if v == "0" => None,
        Ok(v) => Some(v.parse().unwrap_or(0)),
        Err(_) => Some(thaw_core::HOT),
    };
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
