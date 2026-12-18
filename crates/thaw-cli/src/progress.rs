//! Stage-by-stage progress for `thaw build`, written to stderr.
//!
//! The build already calls `phase_mark(name)` when a stage finishes; `mark` turns those calls into
//! `[n/N] ...` lines. Plain text, no colour, no cursor control. Nothing runs unless `enable` was called.

use std::cell::RefCell;
use std::io::Write;
use std::time::{Duration, Instant};

/// (`phase_mark` name that ends the stage, label shown while it runs, short label for the summary).
const STAGES: [(&str, &str, &str); 6] = [
    (
        "registry+parse+bundle",
        "resolving packages and parsing",
        "parse",
    ),
    ("hir-lower", "lowering to HIR", "hir"),
    ("llvm-ir", "generating LLVM IR", "llvm-ir"),
    (
        "llvm-passes+codegen",
        "optimising and generating machine code",
        "codegen",
    ),
    ("runtime-archives", "preparing runtime libraries", "runtime"),
    ("link", "linking", "link"),
];

struct Progress {
    started: Instant,
    stage_started: Instant,
    done: Vec<Duration>,
}

impl Progress {
    fn announce(out: &mut impl Write, index: usize) {
        let _ = writeln!(
            out,
            "[{}/{}] {}...",
            index + 1,
            STAGES.len(),
            STAGES[index].1
        );
    }

    fn mark(&mut self, name: &str, out: &mut impl Write) {
        let now = Instant::now();
        if name == "start" {
            // A retried build (thaw-js fallback) starts over.
            *self = Progress {
                started: now,
                stage_started: now,
                done: Vec::new(),
            };
            Self::announce(out, 0);
        } else if STAGES
            .get(self.done.len())
            .is_some_and(|stage| stage.0 == name)
        {
            self.done.push(now - self.stage_started);
            self.stage_started = now;
            if self.done.len() < STAGES.len() {
                Self::announce(out, self.done.len());
            }
        }
    }

    fn summary(&self) -> String {
        let parts: Vec<String> = self
            .done
            .iter()
            .zip(STAGES)
            .map(|(took, stage)| format!("{} {:.1}s", stage.2, took.as_secs_f64()))
            .collect();
        format!(
            "finished in {:.1}s ({})",
            self.started.elapsed().as_secs_f64(),
            parts.join(", ")
        )
    }
}

thread_local! {
    static STATE: RefCell<Option<Progress>> = const { RefCell::new(None) };
}

/// Turns progress on for this thread. Call before the build starts.
pub(crate) fn enable() {
    let now = Instant::now();
    STATE.with(|state| {
        *state.borrow_mut() = Some(Progress {
            started: now,
            stage_started: now,
            done: Vec::new(),
        })
    });
}

/// Progress is wanted when stderr is a terminal (or `THAW_PROGRESS=1`) and the user did not ask for quiet.
pub(crate) fn wanted(quiet: bool) -> bool {
    use std::io::IsTerminal;
    !quiet
        && (std::io::stderr().is_terminal()
            || std::env::var_os("THAW_PROGRESS").is_some_and(|v| v == "1"))
}

pub(crate) fn mark(name: &str) {
    STATE.with(|state| {
        if let Some(progress) = state.borrow_mut().as_mut() {
            progress.mark(name, &mut std::io::stderr());
        }
    });
}

/// Prints the final summary line (only after a successful build) and turns progress off.
pub(crate) fn finish(ok: bool) {
    if let Some(progress) = STATE.with(|state| state.borrow_mut().take()) {
        if ok {
            eprintln!("{}", progress.summary());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_are_announced_in_order_and_summarised() {
        let now = Instant::now();
        let mut progress = Progress {
            started: now,
            stage_started: now,
            done: Vec::new(),
        };
        let mut out = Vec::new();
        progress.mark("start", &mut out);
        progress.mark("object-cache-hit", &mut out); // not a stage: ignored
        for stage in STAGES {
            progress.mark(stage.0, &mut out);
        }
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), STAGES.len());
        assert_eq!(lines[0], "[1/6] resolving packages and parsing...");
        assert_eq!(lines[5], "[6/6] linking...");
        assert!(progress.summary().starts_with("finished in "));
        assert!(progress.summary().contains("link 0.0s)"));
    }
}
