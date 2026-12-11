//! Memory probe: live and total counts of the object records, scopes and closures this thread created.
//! The counts are always kept (a thread-local `Cell` bump per allocation and free); `mem_trace_report`
//! prints them to stderr only when `THAW_JS_MEM_TRACE` is set.
//!
//! Thread-local rather than process-wide: a realm is confined to the thread that built it, and a
//! process-wide counter would race with every other realm in the same test binary. A value dropped
//! on another thread makes that thread's live count wrap below zero; the sum over threads still balances.
//!
//! The census (`census_closure`, `mem_trace_census_report`) is the closure-capture measurement behind the
//! leak note: it runs only when `THAW_JS_MEM_TRACE` is set. Its counters are cumulative; the cycle figure is
//! taken from the registry at report time.
//!
//! `reg_obj`/`reg_scope` in the report line are the `gc_registry` counts (see that module).
use crate::{Kind, Obj, ObjData, Scope, Slot, Value};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

struct Tally {
    live: Cell<usize>,
    total: Cell<usize>,
}

impl Tally {
    const fn new() -> Tally {
        Tally {
            live: Cell::new(0),
            total: Cell::new(0),
        }
    }

    fn created(&self) {
        self.live.set(self.live.get().wrapping_add(1));
        self.total.set(self.total.get().wrapping_add(1));
    }

    fn dropped(&self) {
        self.live.set(self.live.get().wrapping_sub(1));
    }
}

thread_local! {
    static OBJ: Tally = const { Tally::new() };
    static SCOPE: Tally = const { Tally::new() };
    static CLOSURE: Tally = const { Tally::new() };
}

/// Moves this thread's live/total counts out at a coroutine hand-off (`host::park_host_tls`), so the counts follow the
/// realm's JS across threads instead of wrapping on the thread that drops a node another thread created.
pub(crate) fn take_tallies() -> [(usize, usize); 3] {
    [&OBJ, &SCOPE, &CLOSURE].map(|t| t.with(|t| (t.live.take(), t.total.take())))
}

/// Adds counts from `take_tallies` to this thread's.
pub(crate) fn add_tallies(parked: [(usize, usize); 3]) {
    for (t, (live, total)) in [&OBJ, &SCOPE, &CLOSURE].into_iter().zip(parked) {
        t.with(|t| {
            t.live.set(t.live.get().wrapping_add(live));
            t.total.set(t.total.get().wrapping_add(total));
        });
    }
}

/// An `ObjData` was created; `closure` when it is a function object (`Kind::Closure`).
pub(crate) fn obj_created(closure: bool) {
    OBJ.with(Tally::created);
    if closure {
        CLOSURE.with(Tally::created);
    }
}

/// An `ObjData` was dropped; pass the `closure` flag it was created with.
pub(crate) fn obj_dropped(closure: bool) {
    OBJ.with(Tally::dropped);
    if closure {
        CLOSURE.with(Tally::dropped);
    }
}

pub(crate) fn scope_created() {
    SCOPE.with(Tally::created);
}

pub(crate) fn scope_dropped() {
    SCOPE.with(Tally::dropped);
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn heap_in_use() -> usize {
    // SAFETY: mallinfo2 only reads the allocator's counters.
    unsafe { libc::mallinfo2() }.uordblks
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn heap_in_use() -> usize {
    0
}

/// The report line for `label`, without printing it.
pub fn mem_trace_line(label: &str) -> String {
    let (o, s, c) = (
        OBJ.with(|t| (t.live.get(), t.total.get())),
        SCOPE.with(|t| (t.live.get(), t.total.get())),
        CLOSURE.with(|t| (t.live.get(), t.total.get())),
    );
    let (reg_obj, reg_scope) = crate::gc_registry::counts();
    format!(
        "thaw-js mem-trace {label}: obj live={} total={} scope live={} total={} closure live={} total={} rss_kb={} heap_in_use={} reg_obj={reg_obj} reg_scope={reg_scope} handles={}",
        o.0 as isize,
        o.1,
        s.0 as isize,
        s.1,
        c.0 as isize,
        c.1,
        crate::eventloop::process_rss_bytes() / 1024,
        heap_in_use(),
        crate::host::live_handle_count(),
    )
}

/// Prints `mem_trace_line(label)` to stderr when `THAW_JS_MEM_TRACE` is set; does nothing otherwise.
/// With `THAW_JS_HEAP_STATS` set too, the `exit` report adds a census of the live objects (`heap_census`).
/// `THAW_JS_STARTUP_TRACE`: one stderr line per mark with the milliseconds since the first mark and since the last
/// (start-up attribution; every `mem_trace_report` label is also a mark).
pub fn startup_mark(label: &str) {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("THAW_JS_STARTUP_TRACE").is_some()) {
        return;
    }
    thread_local! {
        static MARKS: std::cell::Cell<Option<(Instant, Instant)>> = const { std::cell::Cell::new(None) };
    }
    let now = Instant::now();
    let (first, last) = MARKS.with(|m| m.get()).unwrap_or((now, now));
    MARKS.with(|m| m.set(Some((first, now))));
    if label.ends_with(": end") {
        ACC.with(|a| {
            for (what, ms, n) in a.borrow().iter() {
                eprintln!("[startup] total {what}: {ms:.1} ms over {n}");
            }
        });
    }
    if label == "after-build" {
        let (t, b, n) = PARSE.with(|p| p.get());
        eprintln!(
            "[startup] builtin parse total {t:.1} ms over {n} runs, {} KB",
            b / 1024
        );
    }
    eprintln!(
        "[startup] {:8.2} ms  +{:7.2}  {label}",
        (now - first).as_secs_f64() * 1e3,
        (now - last).as_secs_f64() * 1e3
    );
}

pub fn mem_trace_report(label: &str) {
    startup_mark(label);
    if std::env::var_os("THAW_JS_MEM_TRACE").is_some() {
        eprintln!("{}", mem_trace_line(label));
        if (label == "exit" || label == "teardown-before")
            && std::env::var_os("THAW_JS_HEAP_STATS").is_some()
        {
            heap_census();
        }
    }
}

/// Live objects grouped by kind and by their first own keys (a stand-in for a shape), top 25 by count.
fn heap_census() {
    use std::collections::HashMap;
    let mut by: HashMap<String, (usize, usize)> = HashMap::new();
    for o in crate::gc_registry::live_objs() {
        let kind = match &*o.kind.borrow() {
            Kind::Plain => "plain",
            Kind::Array(_) => "array",
            Kind::Closure { .. } => "closure",
            Kind::Native(_) => "native",
            Kind::Map(_) => "map",
            Kind::Set(_) => "set",
            Kind::Promise(_) => "promise",
            Kind::Symbol { .. } => "symbol",
            _ => "other",
        };
        let keys: Vec<String> = o
            .raw_props
            .borrow()
            .iter()
            .take(4)
            .map(|p| p.key.to_string())
            .collect();
        let e = by
            .entry(format!("{kind} {{{}}}", keys.join(",")))
            .or_default();
        e.0 += 1;
        e.1 += crate::estimate_bytes(&o);
    }
    if let Ok(sig) = std::env::var("THAW_JS_HEAP_REFS") {
        heap_referrers(&sig);
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (k, (n, b)) in v.into_iter().take(25) {
        eprintln!("thaw-js heap-census {n:>8} {b:>10} B  {k}");
    }
}

/// Census state: `on` is 0 until the first closure is created on this thread, then 1 (off) or 2 (on).
struct Census {
    on: Cell<u8>,
    closures: Cell<usize>,
    /// Closures whose captured scopes (root excluded) bind nothing.
    chain_empty: Cell<usize>,
    /// ... whose captured bindings are all named by the closure's free names.
    used_only: Cell<usize>,
    /// ... whose captured bindings are none of the free names.
    unused_only: Cell<usize>,
    /// ... with both kinds.
    mixed: Cell<usize>,
    chain_bindings: Cell<usize>,
    chain_unused: Cell<usize>,
}

thread_local! {
    static CENSUS: Census = const {
        Census {
            on: Cell::new(0),
            closures: Cell::new(0),
            chain_empty: Cell::new(0),
            used_only: Cell::new(0),
            unused_only: Cell::new(0),
            mixed: Cell::new(0),
            chain_bindings: Cell::new(0),
            chain_unused: Cell::new(0),
        }
    };
}

/// Whether the census is on (`THAW_JS_MEM_TRACE` set). The environment is read once per thread.
fn census_on() -> bool {
    CENSUS.with(|c| match c.on.get() {
        0 => {
            let on = std::env::var_os("THAW_JS_MEM_TRACE").is_some();
            c.on.set(if on { 2 } else { 1 });
            on
        }
        v => v == 2,
    })
}

/// Census at closure creation: how the captured scope chain relates to the names the closure's body uses.
/// The chain is every scope from `scope` up to, not including, the root (the global scope is not a leak
/// source). `free` is the analyzer's free-name list for `def`, which is sorted.
///
/// ponytail: the analysis runs again for every closure created while the census is on (debug-only cost);
/// cache the free names per `FuncDef` if a corpus run is too slow with it.
pub(crate) fn census_closure(def: &crate::FuncDef, scope: &Rc<Scope>) {
    // a lazy builtin body is not parsed until its first call: nothing to count yet
    if !census_on() || def.body.ast.get().is_none() {
        return;
    }
    let free = crate::compile::analyze(def).free;
    let (mut bindings, mut unused) = (0usize, 0usize);
    let mut cur = Some(scope);
    while let Some(s) = cur {
        let Some(parent) = s.parent.as_ref() else {
            break;
        };
        if let Ok(vars) = s.vars.try_borrow() {
            for (name, _) in vars.list.iter() {
                bindings += 1;
                if free.binary_search_by(|f| f.as_str().cmp(&**name)).is_err() {
                    unused += 1;
                }
            }
        }
        cur = Some(parent);
    }
    CENSUS.with(|c| {
        c.closures.set(c.closures.get() + 1);
        c.chain_bindings.set(c.chain_bindings.get() + bindings);
        c.chain_unused.set(c.chain_unused.get() + unused);
        let bucket = if bindings == 0 {
            &c.chain_empty
        } else if unused == 0 {
            &c.used_only
        } else if unused == bindings {
            &c.unused_only
        } else {
            &c.mixed
        };
        bucket.set(bucket.get() + 1);
    });
}

/// The objects `o` points at through its own data properties (accessors and lazy prototypes are not followed).
/// The objects `o` points at: its own data properties, its array elements, and, for a closure, the object
/// bindings of its captured scope chain (root excluded, as in `census_closure`). Those last edges are what
/// make `o.f = function () { return o }` a cycle.
fn children(o: &ObjData) -> Vec<Obj> {
    let mut out = Vec::new();
    if let Ok(props) = o.raw_props.try_borrow() {
        out.extend(props.iter().filter_map(|p| match &p.slot {
            Slot::Data(Value::Object(c)) => Some(c.clone()),
            _ => None,
        }));
    }
    if let Ok(kind) = o.kind.try_borrow() {
        match &*kind {
            Kind::Array(items) => out.extend(items.iter().filter_map(|v| match v {
                Value::Object(c) => Some(c.clone()),
                _ => None,
            })),
            Kind::Closure { scope, .. } => {
                let mut cur = Some(scope);
                while let Some(s) = cur {
                    let Some(parent) = s.parent.as_ref() else {
                        break;
                    };
                    if let Ok(vars) = s.vars.try_borrow() {
                        for (_, b) in vars.list.iter() {
                            if let Value::Object(h) = &b.value {
                                out.push(h.clone());
                            }
                        }
                    }
                    cur = Some(parent);
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether `h` reaches itself through `children`.
fn reaches_itself(h: &Obj) -> bool {
    let target = Rc::as_ptr(h);
    let mut stack = children(h);
    let mut seen = HashSet::new();
    while let Some(c) = stack.pop() {
        if Rc::as_ptr(&c) == target {
            return true;
        }
        if seen.insert(Rc::as_ptr(&c)) {
            stack.extend(children(&c));
        }
    }
    false
}

/// Report-time census line (printed when `THAW_JS_MEM_TRACE` is set): the cumulative closure-creation counters,
/// then over the closures live now (from the registry): how many capture a scope binding an object that reaches
/// itself through `children` (`live_closures_holder_in_cycle`), split by whether that binding is a name
/// the closure's body uses (`..._via_used`) or only an unused one (`..._via_unused_only`).
pub(crate) fn census_line(label: &str) -> String {
    let [closures, empty, used, unused, mixed] = census_snapshot();
    let (bindings, unused_bindings) =
        CENSUS.with(|c| (c.chain_bindings.get(), c.chain_unused.get()));
    let (mut live_closures, mut in_cycle, mut via_used, mut via_unused_only) = (0usize, 0, 0, 0);
    let mut cycle_memo: HashMap<*const ObjData, bool> = HashMap::new();
    let mut free_memo: HashMap<*const crate::FuncDef, Vec<String>> = HashMap::new();
    for o in crate::gc_registry::live_objs() {
        let kind = o.kind.borrow();
        let Kind::Closure { def, scope } = &*kind else {
            continue;
        };
        live_closures += 1;
        let free = free_memo
            .entry(Rc::as_ptr(def))
            .or_insert_with(|| crate::compile::analyze(def).free);
        let (mut hit_used, mut hit_unused) = (false, false);
        let mut cur = Some(scope);
        while let Some(s) = cur {
            let Some(parent) = s.parent.as_ref() else {
                break;
            };
            if let Ok(vars) = s.vars.try_borrow() {
                for (name, b) in vars.list.iter() {
                    if let Value::Object(h) = &b.value {
                        let cyc = *cycle_memo
                            .entry(Rc::as_ptr(h))
                            .or_insert_with(|| reaches_itself(h));
                        if cyc {
                            if free.binary_search_by(|f| f.as_str().cmp(&**name)).is_ok() {
                                hit_used = true;
                            } else {
                                hit_unused = true;
                            }
                        }
                    }
                }
            }
            cur = Some(parent);
        }
        in_cycle += usize::from(hit_used || hit_unused);
        via_used += usize::from(hit_used);
        via_unused_only += usize::from(hit_unused && !hit_used);
    }
    format!(
        "thaw-js mem-trace {label}: closures_created={closures} chain_empty={empty} used_only={used} unused_only={unused} mixed={mixed} chain_bindings={bindings} chain_bindings_unused={unused_bindings} live_closures={live_closures} live_closures_holder_in_cycle={in_cycle} live_closures_cycle_via_used={via_used} live_closures_cycle_via_unused_only={via_unused_only}"
    )
}

/// Prints `census_line(label)` to stderr when `THAW_JS_MEM_TRACE` is set; does nothing otherwise.
pub(crate) fn mem_trace_census_report(label: &str) {
    if census_on() {
        eprintln!("{}", census_line(label));
    }
}

/// Thread-local counts `(obj live, scope live, closure live)`, for tests.
#[cfg(test)]
pub(crate) fn live_counts() -> (isize, isize, isize) {
    (
        OBJ.with(|t| t.live.get() as isize),
        SCOPE.with(|t| t.live.get() as isize),
        CLOSURE.with(|t| t.live.get() as isize),
    )
}

/// Turns the census on or off for this thread (the environment is not read), for tests.
#[cfg(test)]
pub(crate) fn census_for_tests(on: bool) {
    CENSUS.with(|c| c.on.set(if on { 2 } else { 1 }));
}

/// Census closure counters `[closures, chain_empty, used_only, unused_only, mixed]`.
pub(crate) fn census_snapshot() -> [usize; 5] {
    CENSUS.with(|c| {
        [
            c.closures.get(),
            c.chain_empty.get(),
            c.used_only.get(),
            c.unused_only.get(),
            c.mixed.get(),
        ]
    })
}

/// Thread-local total closures created so far, for tests.
#[cfg(test)]
pub(crate) fn closure_total() -> usize {
    CLOSURE.with(|t| t.total.get())
}

fn describe(o: &Obj) -> String {
    let kind = match &*o.kind.borrow() {
        Kind::Plain => "plain",
        Kind::Array(_) => "array",
        Kind::Closure { .. } => "closure",
        Kind::Native(_) => "native",
        Kind::Map(_) => "map",
        Kind::Set(_) => "set",
        Kind::Promise(_) => "promise",
        _ => "other",
    };
    let keys: Vec<String> = o
        .raw_props
        .borrow()
        .iter()
        .take(4)
        .map(|p| p.key.to_string())
        .collect();
    format!(
        "{kind}@{:p} {{{}}} rc={}",
        Rc::as_ptr(o),
        keys.join(","),
        Rc::strong_count(o)
    )
}

/// Debug aid: the referrer chain (up to 14 levels, objects and captured scopes) of the first live object whose
/// description contains `sig`. A node whose strong count exceeds its referrer count is held from outside the
/// registered graph (a Rust value, a native closure, a root).
fn heap_referrers(sig: &str) {
    use crate::gc::{obj_edges, scope_edges, Edge};
    let (objs, scopes) = crate::gc_registry::snapshot(false);
    let objs: Vec<Obj> = objs.into_iter().flatten().collect();
    let scopes: Vec<Rc<Scope>> = scopes.into_iter().flatten().collect();
    // node = (is_scope, index)
    let mut refs: HashMap<usize, Vec<(bool, usize)>> = HashMap::new();
    let mut add = |from: (bool, usize), e: Edge| match e {
        Edge::Obj(t) => refs
            .entry(Rc::as_ptr(t) as *const u8 as usize)
            .or_default()
            .push(from),
        Edge::Scope(t) => refs
            .entry(Rc::as_ptr(t) as *const u8 as usize)
            .or_default()
            .push(from),
    };
    for (i, o) in objs.iter().enumerate() {
        obj_edges(o, &mut |e| add((false, i), e));
    }
    for (i, s) in scopes.iter().enumerate() {
        scope_edges(s, &mut |e| add((true, i), e));
    }
    let addr = |n: (bool, usize)| {
        if n.0 {
            Rc::as_ptr(&scopes[n.1]) as *const u8 as usize
        } else {
            Rc::as_ptr(&objs[n.1]) as *const u8 as usize
        }
    };
    let rc = |n: (bool, usize)| {
        if n.0 {
            Rc::strong_count(&scopes[n.1])
        } else {
            Rc::strong_count(&objs[n.1])
        }
    };
    let show = |n: (bool, usize)| {
        if n.0 {
            let names: Vec<String> = scopes[n.1]
                .vars
                .borrow()
                .list
                .iter()
                .take(6)
                .map(|(k, _)| k.to_string())
                .collect();
            format!("scope@{:#x} vars[{}]", addr(n), names.join(","))
        } else {
            describe(&objs[n.1])
        }
    };
    let Some(start) = objs.iter().position(|o| describe(o).contains(sig)) else {
        eprintln!("thaw-js heap-refs: no object matches {sig}");
        return;
    };
    // shortest path from a root (a node held from outside the registered graph) to the target, by BFS over
    // the forward edges; prints each hop with its root marker
    let all: Vec<(bool, usize)> = (0..objs.len())
        .map(|i| (false, i))
        .chain((0..scopes.len()).map(|i| (true, i)))
        .collect();
    let ext = |n: (bool, usize)| {
        rc(n)
            .saturating_sub(1)
            .saturating_sub(refs.get(&addr(n)).map_or(0, Vec::len))
    };
    let mut fwd: HashMap<(bool, usize), Vec<(bool, usize)>> = HashMap::new();
    for (&t, froms) in &refs {
        let _ = t;
        let _ = froms;
    }
    let by_addr: HashMap<usize, (bool, usize)> = all.iter().map(|&n| (addr(n), n)).collect();
    for (t, froms) in &refs {
        if let Some(&tn) = by_addr.get(t) {
            for &f in froms {
                fwd.entry(f).or_default().push(tn);
            }
        }
    }
    let mut prev: HashMap<(bool, usize), Option<(bool, usize)>> = HashMap::new();
    let mut q = std::collections::VecDeque::new();
    for &n in &all {
        if ext(n) > 0 {
            prev.insert(n, None);
            q.push_back(n);
        }
    }
    while let Some(n) = q.pop_front() {
        for &m in fwd.get(&n).map(Vec::as_slice).unwrap_or(&[]) {
            if let std::collections::hash_map::Entry::Vacant(e) = prev.entry(m) {
                e.insert(Some(n));
                q.push_back(m);
            }
        }
    }
    // histogram of the roots that keep the matching objects alive
    let mut by_root: HashMap<String, usize> = HashMap::new();
    let mut deepest = (0usize, (false, start));
    for (i, o) in objs.iter().enumerate() {
        if !describe(o).contains(sig) {
            continue;
        }
        let mut n = (false, i);
        let mut hops = 0;
        while let Some(Some(p)) = prev.get(&n) {
            n = *p;
            hops += 1;
        }
        if hops > deepest.0 {
            deepest = (hops, (false, i));
        }
        let key = if prev.contains_key(&(false, i)) {
            format!(
                "{} hops={}",
                show(n).split('@').next().unwrap_or(""),
                hops.min(1)
            ) + &format!(
                " root={}",
                show(n)
                    .replace('@', "#")
                    .split(' ')
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        } else {
            "UNREACHABLE (garbage the collector skipped)".to_string()
        };
        *by_root.entry(key).or_default() += 1;
    }
    let mut v: Vec<_> = by_root.into_iter().collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (k, n) in v.into_iter().take(12) {
        eprintln!("thaw-js heap-refs-roots {n:>6}  {k}");
    }
    let target = deepest.1;
    eprintln!(
        "thaw-js heap-refs: deepest match is {} hops from its root",
        deepest.0
    );
    if !prev.contains_key(&target) {
        eprintln!("thaw-js heap-refs: the target is not reachable from any root (a garbage cycle the collector skipped)");
        return;
    }
    let mut path = vec![target];
    while let Some(Some(p)) = prev.get(path.last().unwrap()) {
        path.push(*p);
    }
    path.reverse();
    for (d, n) in path.iter().enumerate() {
        eprintln!(
            "thaw-js heap-refs {d}: {}  external_rc={}",
            show(*n),
            ext(*n)
        );
    }
}

thread_local! {
    static PARSE: std::cell::Cell<(f64, usize, usize)> = const { std::cell::Cell::new((0.0, 0, 0)) };
}

/// Start-up trace: the time spent parsing builtin (prelude) text, summed; reported by `startup_mark("after-build")`.
pub(crate) fn note_parse(d: std::time::Duration, bytes: usize) {
    PARSE.with(|p| {
        let (t, b, n) = p.get();
        p.set((t + d.as_secs_f64() * 1e3, b + bytes, n + 1));
    });
}

thread_local! {
    static ACC: std::cell::RefCell<Vec<(&'static str, f64, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Start-up trace: adds `d` to the running total of `what` (printed by the next `startup_mark` ending in `end`).
pub(crate) fn startup_acc(what: &'static str, d: std::time::Duration) {
    ACC.with(|a| {
        let mut a = a.borrow_mut();
        match a.iter_mut().find(|e| e.0 == what) {
            Some(e) => {
                e.1 += d.as_secs_f64() * 1e3;
                e.2 += 1;
            }
            None => a.push((what, d.as_secs_f64() * 1e3, 1)),
        }
    });
}

/// `THAW_JS_STARTUP_TRACE` is set (the caller skips its timers otherwise).
pub(crate) fn startup_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("THAW_JS_STARTUP_TRACE").is_some())
}
