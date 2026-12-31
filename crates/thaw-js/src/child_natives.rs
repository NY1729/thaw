//! The `__thaw_child_process_*` natives over `child.rs`.

use crate::child::*;
use crate::*;

/// The error Node throws when a start fails synchronously: `code`, libuv's negative `errno`, `syscall` 'spawn',
/// `path` and the message 'spawn CODE'.
fn start_error(it: &mut Interp, cmd: &str, e: &std::io::Error) -> Ctl {
    let code = error_code(e);
    let err = match it.make_error("Error", &format!("spawn {code}")) {
        Ok(v) => v,
        Err(ctl) => return ctl,
    };
    if let Value::Object(o) = &err {
        put(o, "code", Value::str(code));
        put(
            o,
            "errno",
            Value::Number(f64::from(-e.raw_os_error().unwrap_or(0))),
        );
        put(o, "syscall", Value::str("spawn"));
        put(o, "path", Value::str(cmd));
    }
    Ctl::Throw(err)
}

impl Interp {
    pub(crate) fn install_child_process(&mut self) {
        let g = self.global.clone();
        let s = |a: &[Value], i: usize, it: &mut Interp| it.to_str(&arg(a, i)).to_string();
        let f = self.native(move |it, _, a| {
            // Flush parent output first so an inheriting child's lines land after it.
            it.flush_partial();
            let cmd = s(a, 0, it);
            match spawn(&cmd, &s(a, 1, it), &s(a, 2, it)) {
                Ok(handle) => Ok(Value::Number(f64::from(handle))),
                Err(e) => Err(start_error(it, &cmd, &e)),
            }
        });
        g.declare("__thaw_child_process_spawn", f, true);
        let f = self.native(move |it, _, a| {
            Ok(Value::str(&sync(&s(a, 0, it), &s(a, 1, it), &s(a, 2, it))))
        });
        g.declare("__thaw_child_process_sync", f, true);
        let f = self.native(|it, _, a| {
            let (h, sig) = (it.num(&arg(a, 0)) as u32, it.num(&arg(a, 1)) as i32);
            Ok(Value::Bool(kill(h, sig)))
        });
        g.declare("__thaw_child_process_kill", f, true);
        let f = self.native(|it, _, a| {
            set_ref(it.num(&arg(a, 0)) as u32, arg(a, 1).truthy());
            Ok(Value::Undefined)
        });
        g.declare("__thaw_child_process_ref", f, true);
        let f = self.native(move |it, _, a| {
            let (h, end) = (it.num(&arg(a, 0)) as u32, arg(a, 2).truthy());
            // a typed array crosses as bytes; the legacy hex string still works
            match Interp::typed_of(&arg(a, 1)) {
                Some(buf) => send_stdin_bytes(h, buf.window(), end),
                None => send_stdin(h, &s(a, 1, it), end),
            }
            Ok(Value::Bool(true))
        });
        g.declare("__thaw_child_process_stdin", f, true);
        let f = self.native(|_, _, a| Ok(Value::str(&poll_mode(arg(a, 0).truthy()))));
        g.declare("__thaw_child_process_poll", f, true);
        let f = self.native(|it, _, a| {
            let i = it.num(&arg(a, 0)) as usize;
            Ok(it.array_buffer_from_vec(take_chunk(i)))
        });
        g.declare("__thaw_child_process_chunk", f, true);
        let f = self.native(|it, _, a| {
            let h = it.num(&arg(a, 0)) as u32;
            Ok(Value::Number(stdin_queued(h) as f64))
        });
        g.declare("__thaw_child_process_stdin_queued", f, true);
    }
}
