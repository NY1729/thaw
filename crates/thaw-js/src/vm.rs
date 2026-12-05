//! `node:vm` contexts: the `__thaw_vm_*` natives behind `registry/builtins/system/vm_context.js`.
//! A context is a separate `Interp` (its own intrinsics and global scope), built on its first run
//! so that contexts which are only created cost nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::{arg, Interp, Obj, Scope, Value, R, SK_VMGLOBAL};

/// Host globals a context must not see (`typeof` gives `undefined`; a bare read is `undefined` too).
const HOST_ONLY: &[&str] = &[
    "setTimeout",
    "setInterval",
    "setImmediate",
    "clearTimeout",
    "clearInterval",
    "clearImmediate",
    "queueMicrotask",
    "process",
    "Buffer",
    "require",
    "module",
    "exports",
    "fetch",
    "URL",
    "URLSearchParams",
    "TextEncoder",
    "TextDecoder",
    "structuredClone",
    "AbortController",
    "EventTarget",
    "Event",
    "performance",
    "navigator",
    "Navigator",
    "Console",
];

/// Globals every context shares with the host instead of building its own.
const SHARED: &[&str] = &["Intl", "WebAssembly", "SharedArrayBuffer", "Atomics"];

/// A fresh context realm: its own ECMAScript intrinsics, with the host-only globals hidden.
fn new_realm(host: &Interp) -> Box<Interp> {
    // symbols are thread-wide (symbol_table.rs), so this realm's symbol ids never collide with another realm's
    let mut sub = Box::new(Interp::new_vm_realm());
    let internal: Vec<Rc<str>> = sub
        .global
        .vars
        .borrow()
        .keys()
        .filter(|k| k.starts_with("__thaw_"))
        .cloned()
        .collect();
    for name in internal
        .iter()
        .map(|k| &**k)
        .chain(HOST_ONLY.iter().copied())
    {
        sub.global.declare(name, Value::Undefined, true);
        // configurable, like every global of a fresh realm (a ShadowRealm's globalThis has no fixed property but NaN & co.)
        sub.global.set_origin(name, crate::Origin::Defined);
    }
    for name in SHARED {
        if let Some(v) = host.lookup(&host.global, name) {
            if let Value::Object(o) = &v {
                sub.vm_shared.push(o.clone());
            }
            sub.global.declare(name, v, true);
            sub.global.set_origin(name, crate::Origin::Defined);
        }
    }
    let global = Value::Object(sub.global_object.clone());
    sub.global.set_this(global);
    sub
}
/// A context's realm plus what persists between runs of a sandboxed context.
pub(crate) struct VmRealm {
    pub(crate) interp: Box<Interp>,
    /// Scope `scope -> with(sandbox) -> global` holding the context's var/let/const/function
    /// bindings; built on the first run with a sandbox.
    pub(crate) script: Option<Rc<Scope>>,
    /// let/const/class names of earlier runs (a later `var` or function of the same name is a redeclaration).
    lets: Vec<Rc<str>>,
    /// var and function names of earlier runs (a later let/const/class of the same name is a redeclaration).
    vars: Vec<Rc<str>>,
}

impl Drop for VmRealm {
    /// The realm's sandbox leaves `SANDBOXES` with it.
    fn drop(&mut self) {
        let key = Rc::as_ptr(&self.interp.global_object) as usize;
        let old = SANDBOXES.with(|m| m.borrow_mut().remove(&key));
        drop(old);
    }
}

/// One context: `realm` is `None` until the first run, and taken out while the context runs.
pub(crate) struct VmSlot {
    realm: Option<Box<VmRealm>>,
    busy: bool,
    /// The Interp while the realm is out running (a run, or a call made on it): a call into the busy realm from a
    /// context it called into re-enters it through this pointer, as any nested call into an Interp does.
    running: Option<*mut Interp>,
    /// `realm_id` of the Interp that created the context; dropping that Interp drops the slot.
    owner: usize,
}

thread_local! {
    /// Every context on this thread, by id, shared by all realms. A context can be run from inside another
    /// realm (a host closure called by a context calls `vm.runInContext`), and that run executes on the caller's
    /// Interp, so a per-Interp table would not find it. Not shared between threads: an Interp holds `Rc`s, so the
    /// table moves with the control at a coroutine hand-off (`take_contexts`), never used by two threads at once.
    /// `ManuallyDrop`: at thread exit the table is not dropped, so no realm is torn down
    /// while other thread-locals are already gone; a context outlives its thread only if its owner was leaked.
    static CONTEXTS: RefCell<ManuallyDrop<HashMap<u32, VmSlot>>> =
        RefCell::new(ManuallyDrop::new(HashMap::new()));
}

thread_local! {
    /// The sandbox of each context realm that has run one, by the address of its realm's global object. A
    /// `globalThis` access finds its sandbox here whichever Interp runs it (a context closure called by the host runs
    /// on the host's Interp). Moves with `CONTEXTS` at a hand-off; an entry leaves with its realm (`VmRealm::drop`).
    static SANDBOXES: RefCell<ManuallyDrop<HashMap<usize, Obj>>> =
        RefCell::new(ManuallyDrop::new(HashMap::new()));
}

/// Process-wide, not thread-local: a context made on a coroutine thread must not reuse an id of another thread's table.
static NEXT_ID: AtomicU32 = AtomicU32::new(0);

/// This thread's context table, moved out with the other host tables at a coroutine hand-off
/// (`host::park_host_tls`); the table left behind is empty.
pub(crate) fn take_contexts() -> ManuallyDrop<HashMap<u32, VmSlot>> {
    CONTEXTS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// This thread's sandbox table, moved out at a hand-off with `take_contexts`.
pub(crate) fn take_sandboxes() -> ManuallyDrop<HashMap<usize, Obj>> {
    SANDBOXES.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// Puts back a table from `take_sandboxes` (`host::adopt_host_tls`); the table it replaces is empty.
pub(crate) fn restore_sandboxes(
    table: ManuallyDrop<HashMap<usize, Obj>>,
) -> ManuallyDrop<HashMap<usize, Obj>> {
    SANDBOXES.with(|c| c.replace(table))
}

/// The sandbox of the context whose global object is `global`; `None` for any other object.
pub(crate) fn sandbox_of(global: &Obj) -> Option<Obj> {
    SANDBOXES.with(|m| {
        let m = m.borrow();
        if m.is_empty() {
            return None;
        }
        m.get(&(Rc::as_ptr(global) as usize)).cloned()
    })
}

/// Records `sandbox` for the realm whose global object is `global` (the realm's first sandboxed run).
fn register_sandbox(global: &Obj, sandbox: &Obj) {
    let key = Rc::as_ptr(global) as usize;
    let old = SANDBOXES.with(|m| m.borrow_mut().insert(key, sandbox.clone()));
    drop(old);
}

/// Puts back a table from `take_contexts` (`host::adopt_host_tls`); the table it replaces is empty.
pub(crate) fn restore_contexts(
    table: ManuallyDrop<HashMap<u32, VmSlot>>,
) -> ManuallyDrop<HashMap<u32, VmSlot>> {
    CONTEXTS.with(|c| c.replace(table))
}

/// Removes the slots `owner` created and returns them. The caller drops them after the borrow ends:
/// dropping a realm drops its Interp, which comes back here.
pub(crate) fn take_owned(owner: usize) -> Vec<VmSlot> {
    let ids: Vec<u32> = CONTEXTS.with(|c| {
        c.borrow()
            .iter()
            .filter(|(_, s)| s.owner == owner)
            .map(|(id, _)| *id)
            .collect()
    });
    CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        ids.iter().filter_map(|id| c.remove(id)).collect()
    })
}

/// Whether a context `owner` created has promise jobs queued (an idle context; one running now is not seen).
pub(crate) fn owned_jobs_pending(owner: usize) -> bool {
    CONTEXTS.with(|c| {
        c.borrow()
            .values()
            .any(|s| s.owner == owner && s.realm.as_ref().is_some_and(|r| r.interp.has_job_work()))
    })
}

/// Runs the promise jobs of each idle context `host` created, each on its own Interp: the realm is taken out of its
/// slot meanwhile, as in a run. Jobs queued by a context on a host handler stay on the host's queue (see
/// `eventloop.rs` `Reaction::queue`). True if any context ran. A context running now is skipped.
pub(crate) fn drain_owned_jobs(host: &Interp) -> R<bool> {
    let owner = host.realm_id;
    let ids: Vec<u32> = CONTEXTS.with(|c| {
        c.borrow()
            .iter()
            .filter(|(_, s)| {
                s.owner == owner && s.realm.as_ref().is_some_and(|r| r.interp.has_job_work())
            })
            .map(|(id, _)| *id)
            .collect()
    });
    let mut ran = false;
    for id in ids {
        let claimed = CONTEXTS.with(|c| match c.borrow_mut().get_mut(&id) {
            Some(slot) if !slot.busy => {
                slot.busy = true;
                slot.realm.take()
            }
            _ => None,
        });
        let Some(mut realm) = claimed else { continue };
        ran = true;
        realm.interp.restore(host.snapshot());
        let r = realm.interp.run_jobs();
        // the realm goes back (or drops here, if its context was freed while the job ran)
        CONTEXTS.with(|c| {
            if let Some(slot) = c.borrow_mut().get_mut(&id) {
                slot.realm = Some(realm);
                slot.busy = false;
            }
        });
        r?;
    }
    Ok(ran)
}

/// The global object of the first context realm built on this thread (tests).
#[cfg(test)]
pub(crate) fn first_realm_global_object() -> Option<Obj> {
    CONTEXTS.with(|c| {
        c.borrow()
            .values()
            .find_map(|s| s.realm.as_ref().map(|r| r.interp.global_object.clone()))
    })
}

impl VmSlot {
    pub(crate) fn realm_mut(&mut self) -> Option<&mut VmRealm> {
        self.realm.as_deref_mut()
    }
}

/// Runs `code` with `sb` as the sandbox. The context's vars, functions and implicit globals are properties of `sb`
/// (`run_vm_script`), so nothing is copied in or out.
fn run_in_sandbox(realm: &mut VmRealm, sb: &Obj, code: &str) -> R<Value> {
    let script = match &realm.script {
        Some(script) => script.clone(),
        None => {
            let with = Scope::new_with(realm.interp.global.clone(), sb.clone());
            with.kind.set(SK_VMGLOBAL);
            let script = Scope::new(Some(with));
            register_sandbox(&realm.interp.global_object, sb);
            realm.script = Some(script.clone());
            realm.interp.vm_script = Some(script.clone());
            script
        }
    };
    realm
        .interp
        .run_vm_script(code, &script, sb, &mut realm.lets, &mut realm.vars)
}

/// The filename a vm call was given: `None` when it was not a value (no filename, no stack frame).
fn script_file(it: &mut Interp, v: &Value) -> Option<Rc<str>> {
    match v {
        Value::Undefined => None,
        v => Some(Rc::from(it.to_str(v).to_string())),
    }
}

/// The SyntaxError of `code` for `new vm.Script(code, { filename })`, which compiles it without running it.
fn syntax_check(it: &mut Interp, code: &str, file: Option<Rc<str>>) -> R<()> {
    let code = &*crate::builtins::to_source(code);
    if crate::too_nested(code) {
        return it.throw_error("RangeError", crate::STACK_OVERFLOW);
    }
    match thaw_parser::parse_javascript_script_located(code) {
        Ok(_) => Ok(()),
        Err(f) => it.throw_syntax(file.as_deref(), code, &f),
    }
}

/// The filename of the vm script running in this realm, for errors' `stack` (`undefined` when none).
pub(crate) fn install_script_file(it: &mut Interp) {
    let get = it.native(|it, _, _| {
        Ok(match &it.script_filename {
            Some(file) => Value::str(file),
            None => Value::Undefined,
        })
    });
    it.global.declare("__thaw_vm_script_file", get, true);
}

/// Starts the timeout of a run (`0` is none); `disarm` ends it.
fn arm(ip: &mut Interp, ms: u64) {
    ip.deadline =
        (ms > 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    ip.dl_ms = ms;
    ip.dl_hit = false;
}

fn disarm(ip: &mut Interp) {
    ip.deadline = None;
    ip.dl_hit = false;
}

pub(crate) fn install(it: &mut Interp) {
    let g = it.global.clone();
    let create = it.native(|it, _, _| {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) + 1;
        let owner = it.realm_id;
        CONTEXTS.with(|c| {
            c.borrow_mut().insert(
                id,
                VmSlot {
                    realm: None,
                    busy: false,
                    running: None,
                    owner,
                },
            )
        });
        Ok(Value::Number(f64::from(id)))
    });
    g.declare("__thaw_vm_create", create, true);
    let free = it.native(|it, _, a| {
        let id = it.num(&arg(a, 0)) as u32;
        // the slot (and its realm) drops after the borrow ends
        let slot = CONTEXTS.with(|c| c.borrow_mut().remove(&id));
        drop(slot);
        Ok(Value::Undefined)
    });
    g.declare("__thaw_vm_free", free, true);
    // (id, code, filename, timeoutMs, sandbox, stop). The filename names the script in the stack of an error the
    // run makes (`script_filename`); the previous one is put back when the run ends, on every path.
    let run = it.native(|it, _, a| {
        let id = it.num(&arg(a, 0)) as i64;
        let code = it.to_str(&arg(a, 1)).to_string();
        let file = script_file(it, &arg(a, 2));
        let ms = it.num(&arg(a, 3)) as u64;
        if id < 0 {
            // runInThisContext: indirect-eval semantics in this realm
            let prev = std::mem::replace(&mut it.script_filename, file);
            arm(it, ms);
            let r = it.run_vm_plain(&code);
            disarm(it);
            it.script_filename = prev;
            return r;
        }
        let sandbox = match arg(a, 4) {
            Value::Object(sb) => Some(sb),
            Value::Undefined => None,
            _ => return it.throw_error("TypeError", "vm sandbox must be an object"),
        };
        let id = id as u32;
        // the realm is taken out of its slot while it runs, so a nested run of this context is refused
        enum Claim {
            Released,
            Busy,
            Taken(Option<Box<VmRealm>>),
        }
        let claim = CONTEXTS.with(|c| match c.borrow_mut().get_mut(&id) {
            None => Claim::Released,
            Some(slot) if slot.busy => Claim::Busy,
            Some(slot) => {
                slot.busy = true;
                Claim::Taken(slot.realm.take())
            }
        });
        let mut realm = match claim {
            Claim::Released => return it.throw_error("Error", "the vm context was released"),
            Claim::Busy => return it.throw_error("Error", "the vm context is busy"),
            Claim::Taken(Some(realm)) => realm,
            Claim::Taken(None) => Box::new(VmRealm {
                interp: new_realm(it),
                script: None,
                lets: Vec::new(),
                vars: Vec::new(),
            }),
        };
        // stack limits and depth follow the calling thread
        realm.interp.restore(it.snapshot());
        set_running(id, Some(&mut *realm.interp as *mut Interp));
        let prev = std::mem::replace(&mut realm.interp.script_filename, file);
        arm(&mut realm.interp, ms);
        let r = match &sandbox {
            Some(sb) => run_in_sandbox(&mut realm, sb, &code),
            None => realm.interp.run_vm_plain(&code),
        };
        disarm(&mut realm.interp);
        realm.interp.script_filename = prev;
        // put the realm back unless the context was freed while it ran (then it drops here, after the borrow)
        CONTEXTS.with(|c| {
            if let Some(slot) = c.borrow_mut().get_mut(&id) {
                slot.realm = Some(realm);
                slot.busy = false;
                slot.running = None;
            }
        });
        r
    });
    g.declare("__thaw_vm_run", run, true);
    // (id): installs the module loader on the context realm (its modules evaluate on that realm) and returns its
    // `import()` hook, for `ShadowRealm.prototype.importValue`
    let loader = it.native(|it, _, a| {
        let id = it.num(&arg(a, 0)) as u32;
        let tag = CONTEXTS.with(|c| {
            c.borrow()
                .get(&id)
                .and_then(|s| s.realm.as_ref().map(|r| tag_of(r.interp.realm_id)))
        });
        let Some(tag) = tag else {
            return Ok(Value::Undefined);
        };
        let hook = on_realm(it, tag, |sub| {
            sub.install_esm_convert();
            sub.install_module_loader();
            let global = sub.global.clone();
            sub.lookup(&global, "__thaw_esm_import")
        });
        Ok(hook.flatten().unwrap_or(Value::Undefined))
    });
    g.declare("__thaw_vm_loader", loader, true);
    // (source, filename, syntaxOnly): `new vm.Script` checks the syntax with `syntaxOnly`, and a SyntaxError names
    // the filename
    let eval = it.native(|it, _, a| {
        let src = it.to_str(&arg(a, 0)).to_string();
        let file = script_file(it, &arg(a, 1));
        syntax_check(it, &src, file)?;
        if arg(a, 2).truthy() {
            Ok(Value::Undefined)
        } else {
            it.run_sloppy(&src)
        }
    });
    g.declare("__thaw_vm_eval", eval, true);
}

/// Runs the native `inner` of realm `tag` on that realm's Interp when it is idle (a context's `Function`, `Array`...
/// called from the host or another context makes that context's objects). The calling realm runs it when the realm is
/// the caller itself, busy further up the stack, or gone.
pub(crate) fn call_native_in(
    it: &mut Interp,
    tag: u16,
    inner: &crate::NativeFn,
    this: &Value,
    args: &[Value],
) -> R<Value> {
    if tag_of(it.realm_id) == tag {
        return inner(it, this, args);
    }
    let claimed = CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        let (id, slot) = c.iter_mut().find(|(_, s)| {
            !s.busy
                && s.realm
                    .as_ref()
                    .is_some_and(|r| tag_of(r.interp.realm_id) == tag)
        })?;
        slot.busy = true;
        Some((*id, slot.realm.take()?))
    });
    let Some((id, mut realm)) = claimed else {
        // busy further up the stack: re-enter it
        if let Some(ptr) = running_ptr(tag) {
            // SAFETY: the pointer is the Box<Interp> of a realm that is out running on this thread; every frame
            // above holds the Interp only through calls that may re-enter it (see `VmSlot::running`)
            let sub = unsafe { &mut *ptr };
            sub.rt.constructing = std::mem::take(&mut it.rt.constructing);
            sub.rt.native_nt = it.rt.native_nt.clone();
            sub.rt.native_proto = None;
            let r = inner(sub, this, args);
            it.rt.native_proto = sub.rt.native_proto.take();
            sub.rt.native_nt = None;
            return r;
        }
        return inner(it, this, args);
    };
    realm.interp.restore(it.snapshot());
    set_running(id, Some(&mut *realm.interp as *mut Interp));
    realm.interp.rt.constructing = std::mem::take(&mut it.rt.constructing);
    realm.interp.rt.native_nt = it.rt.native_nt.clone();
    realm.interp.rt.native_proto = None;
    let r = inner(&mut realm.interp, this, args);
    it.rt.native_proto = realm.interp.rt.native_proto.take();
    realm.interp.rt.native_nt = None;
    CONTEXTS.with(|c| {
        if let Some(slot) = c.borrow_mut().get_mut(&id) {
            slot.realm = Some(realm);
            slot.busy = false;
            slot.running = None;
        }
    });
    r
}

/// The `realm_id` of the realm function `f` was made in (GetFunctionRealm): a proxy looks through to its target
/// (a revoked one throws). 0 is the host realm, or a realm that is not known.
pub(crate) fn function_realm(it: &mut Interp, f: &Value) -> R<u16> {
    let f = match f {
        Value::Object(o) if matches!(&*o.kind.borrow(), crate::Kind::Proxy(_)) => {
            it.proxy_unwrap(f, "GetFunctionRealm")?
        }
        f => f.clone(),
    };
    let Value::Object(o) = &f else { return Ok(0) };
    // a bound function has its target's realm
    let tag = o.realm_tag.get();
    let target = it
        .rt
        .bound_target(o)
        .or_else(|| with_realm(it, tag, |i| i.rt.bound_target(o)).flatten());
    if let Some(t) = target {
        return function_realm(it, &t);
    }
    let root = match &*o.kind.borrow() {
        crate::Kind::Native(_) => return Ok(tag),
        crate::Kind::Closure { scope, .. } => {
            let mut s = scope.clone();
            while let Some(p) = s.parent.clone() {
                s = p;
            }
            s
        }
        _ => return Ok(0),
    };
    if Rc::ptr_eq(&root, &it.global) {
        return Ok(if it.is_vm { tag_of(it.realm_id) } else { 0 });
    }
    Ok(CONTEXTS.with(|c| {
        c.borrow()
            .values()
            .find_map(|s| {
                let r = s.realm.as_ref()?;
                Rc::ptr_eq(&r.interp.global, &root).then_some(tag_of(r.interp.realm_id))
            })
            .unwrap_or(0)
    }))
}

/// The binding `name` of realm `tag`'s global scope (`tag` 0 is `it`'s own realm unless that is a context).
pub(crate) fn realm_global(it: &Interp, tag: u16, name: &str) -> Option<Value> {
    if tag == 0 && !it.is_vm || tag != 0 && tag == tag_of(it.realm_id) {
        return it.lookup(&it.global, name);
    }
    CONTEXTS.with(|c| {
        c.borrow().values().find_map(|s| {
            let r = s.realm.as_ref()?;
            (tag_of(r.interp.realm_id) == tag)
                .then(|| r.interp.lookup(&r.interp.global, name))
                .flatten()
        })
    })
}

/// The 16-bit realm tag stored on a context's natives (`ObjData::realm_tag`; 0 is the host). ponytail: ids wrap after
/// 65535 contexts, where two live realms could share a tag; widen the field if that matters.
pub(crate) fn tag_of(realm_id: usize) -> u16 {
    (realm_id % 65535) as u16 + 1
}

/// Runs `f` on the realm whose tag is `tag` (`it` itself when that is its own realm). `None`: no such idle realm.
pub(crate) fn with_realm<T>(it: &Interp, tag: u16, f: impl FnOnce(&Interp) -> T) -> Option<T> {
    if tag == 0 && !it.is_vm || tag != 0 && tag == tag_of(it.realm_id) {
        return Some(f(it));
    }
    CONTEXTS.with(|c| {
        let c = c.borrow();
        let r = c.values().find_map(|s| {
            s.realm
                .as_ref()
                .filter(|r| tag_of(r.interp.realm_id) == tag)
        })?;
        Some(f(&r.interp))
    })
}

/// Runs `body` on the idle realm `tag` (`None` when it is busy, gone or this one): the caller's depth and stack limit
/// follow. The caller then runs the work itself.
pub(crate) fn on_realm<T>(
    it: &mut Interp,
    tag: u16,
    body: impl FnOnce(&mut Interp) -> T,
) -> Option<T> {
    let claimed = CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        let (id, slot) = c.iter_mut().find(|(_, s)| {
            !s.busy
                && s.realm
                    .as_ref()
                    .is_some_and(|r| tag_of(r.interp.realm_id) == tag)
        })?;
        slot.busy = true;
        Some((*id, slot.realm.take()?))
    });
<<<<<<< HEAD
    let Some((id, mut realm)) = claimed else {
        // busy further up the stack: re-enter it
        let ptr = running_ptr(tag)?;
        // SAFETY: as in `call_native_in`
        let sub = unsafe { &mut *ptr };
        sub.rt.pending_nt = it.rt.pending_nt.take();
        return Some(body(sub));
    };
    realm.interp.restore(it.snapshot());
    set_running(id, Some(&mut *realm.interp as *mut Interp));
=======
    let (id, mut realm) = claimed?;
    realm.interp.restore(it.snapshot());
>>>>>>> origin/main
    realm.interp.rt.pending_nt = it.rt.pending_nt.take();
    let r = body(&mut realm.interp);
    CONTEXTS.with(|c| {
        if let Some(slot) = c.borrow_mut().get_mut(&id) {
            slot.realm = Some(realm);
            slot.busy = false;
<<<<<<< HEAD
            slot.running = None;
=======
>>>>>>> origin/main
        }
    });
    Some(r)
}
<<<<<<< HEAD

fn set_running(id: u32, ptr: Option<*mut Interp>) {
    CONTEXTS.with(|c| {
        if let Some(slot) = c.borrow_mut().get_mut(&id) {
            slot.running = ptr;
        }
    });
}

/// The Interp of busy realm `tag`, when it is out running.
fn running_ptr(tag: u16) -> Option<*mut Interp> {
    CONTEXTS.with(|c| {
        c.borrow().values().find_map(|s| {
            let p = s.running?;
            // SAFETY: only the realm id is read, from the Interp the slot points at
            (tag_of(unsafe { (*p).realm_id }) == tag).then_some(p)
        })
    })
}
=======
>>>>>>> origin/main
