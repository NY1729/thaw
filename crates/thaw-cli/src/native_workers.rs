//! Native `node:worker_threads` for the single-file idiom: a program that spawns *itself*
//!
//! ```ts
//! import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";
//! import { fileURLToPath } from "node:url";
//! if (isMainThread) {
//!   const w = new Worker(fileURLToPath(import.meta.url), { workerData: 21 });
//!   w.on("message", (m) => console.log(m));
//! } else {
//!   parentPort!.postMessage(workerData * 2);
//! }
//! ```
//!
//! When every use of the import is one of the shapes below, the import is replaced by a small TypeScript prelude that
//! implements `Worker`, `parentPort`, `isMainThread`, `workerData` and `threadId` on the `thaw_worker_*` runtime
//! primitives (an OS thread re-running the compiled program with its own thread-local globals; messages as JSON text
//! polled by a native timer). Anything else keeps the thaw-js `node:worker_threads`.
//!
//! Supported: imports of `Worker`/`isMainThread`/`parentPort`/`workerData`/`threadId` only; `new Worker(x, opts?)` where
//! `x` is `fileURLToPath(import.meta.url)`, `import.meta.filename` or `__filename` and `opts` is absent or an object
//! literal with just `workerData`; the `Worker` name used nowhere else (no subclass, no passing around).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use swc_ecma_visit::{Visit, VisitWith};
use thaw_parser::ast::{
    Callee, Expr, ImportSpecifier, Module, ModuleDecl, ModuleItem, NewExpr, PropOrSpread,
};
use thaw_parser::common::Spanned;

use crate::module_graph::{self, NativeWorkerGraph};

const SHIM: &str = r#"
declare function thaw_worker_is_main(): number;
declare function thaw_worker_thread_id(): number;
declare function thaw_worker_data(): string;
declare function thaw_worker_spawn_entry(entry: number, data: string): number;
declare function thaw_worker_post(handle: number, message: string): number;
declare function thaw_worker_poll(handle: number): number;
declare function thaw_worker_event_text(): string;
declare function thaw_worker_event_code(): number;
declare function thaw_worker_terminate(handle: number): void;
declare function thaw_worker_watch(handle: number, pump: () => void, referenced: number): number;
declare function thaw_worker_unwatch(handle: number): void;
declare function thaw_worker_watch_set_ref(handle: number, referenced: number): void;
declare function thaw_worker_exit(code: number): void;
declare function thaw_worker_set_next_limit(megabytes: number): void;
declare function __thaw_worker_encode_ts(value: any): string;
declare function __thaw_worker_decode_ts(text: string): any;

declare function thaw_port_pair(): number;
declare function thaw_port_close(id: number): void;

// Ports in a message travel as `{ __thawPort: id }`; the receiving side turns them back into MessagePort objects.
function __thawDecode(text: string): any {
  const value: any = __thaw_worker_decode_ts(text);
  return text.indexOf("__thawPort") >= 0 ? __thawRehydrate(value) : value;
}

function __thawRehydrate(value: any): any {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) value[i] = __thawRehydrate(value[i]);
    return value;
  }
  if (typeof value.__thawPort === "number") return __thawPortObject(value.__thawPort);
  const keys: string[] = Object.keys(value);
  for (let i = 0; i < keys.length; i++) {
    const name = String(keys[i]);
    value[name] = __thawRehydrate(value[name]);
  }
  return value;
}

// Encodes a message; ports in the transfer list cross as `{ __thawPort: id }` (the closures of the port object stay).
function __thawEncode(value: any, transfer: any[] | undefined): string {
  let ported = false;
  if (transfer !== undefined) for (const item of transfer) if (typeof item.__thawPort === "number") ported = true;
  const text = __thaw_worker_encode_ts(ported ? __thawStrip(value) : value);
  __thawTransfer(transfer);
  return text;
}

function __thawStrip(value: any): any {
  if (value === null || typeof value !== "object") return value;
  if (typeof value.__thawPort === "number") return { __thawPort: value.__thawPort };
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) value[i] = __thawStrip(value[i]);
    return value;
  }
  const keys: string[] = Object.keys(value);
  for (let i = 0; i < keys.length; i++) {
    const name = String(keys[i]);
    value[name] = __thawStrip(value[name]);
  }
  return value;
}

// Transferred ports leave this thread (their listeners are dropped); transferred buffers are detached.
function __thawTransfer(transfer: any[] | undefined): void {
  if (transfer === undefined) return;
  for (const item of transfer) {
    if (typeof item.__thawPort === "number") __thawPortDetach(item.__thawPort);
    else item.transfer();
  }
}

// Per-port listener tables live outside the class: the class instance itself is what crosses threads (its fields are encoded).
const __thawPortIds: number[] = [];
const __thawPortMessage: Array<Array<(value: any) => void>> = [];
const __thawPortClose: Array<Array<() => void>> = [];
const __thawPortWatching: boolean[] = [];

function __thawPortSlot(id: number): number {
  let slot = __thawPortIds.indexOf(id);
  if (slot < 0) {
    __thawPortIds.push(id);
    __thawPortMessage.push([]);
    __thawPortClose.push([]);
    __thawPortWatching.push(false);
    slot = __thawPortIds.length - 1;
  }
  return slot;
}

function __thawPortDetach(id: number): void {
  thaw_worker_unwatch(id);
  const slot = __thawPortSlot(id);
  __thawPortMessage.splice(slot, 1, []);
  __thawPortClose.splice(slot, 1, []);
  __thawPortWatching.splice(slot, 1, false);
}

function __thawPortFinish(id: number): void {
  const slot = __thawPortSlot(id);
  const listeners = __thawPortClose[slot];
  __thawPortClose.splice(slot, 1, []);
  __thawPortMessage.splice(slot, 1, []);
  __thawPortWatching.splice(slot, 1, false);
  for (const listener of listeners) listener();
}

function __thawPortPump(id: number): void {
  let kind = thaw_worker_poll(id);
  while (kind !== 0) {
    if (kind === 2) {
      const value = __thawDecode(thaw_worker_event_text());
      for (const listener of __thawPortMessage[__thawPortSlot(id)]) listener(value);
    } else if (kind === 4) {
      thaw_worker_unwatch(id);
      __thawPortFinish(id);
      return;
    }
    kind = thaw_worker_poll(id);
  }
}

function __thawPortStart(id: number): void {
  const slot = __thawPortSlot(id);
  if (__thawPortWatching[slot]) return;
  __thawPortWatching.splice(slot, 1, true);
  thaw_worker_watch(id, (): void => __thawPortPump(id), 1);
}

// A port is a plain object of closures (not a class instance): it must survive being stored in and read back from a
// message value, where class identity is lost. `MessagePort` as a type is `any` for the same reason.
export type MessagePort = any;

function __thawPortObject(id: number): any {
  // The methods return the port itself: a closure cannot name the object literal it is part of.
  const holder: any[] = [];
  const port: any = {
    __thawPort: id,
    postMessage: (value: any, transfer?: any[]): void => {
      thaw_worker_post(id, __thawEncode(value, transfer));
    },
    on: (event: string, listener: any): any => {
      const slot: number = __thawPortSlot(id);
      if (event === "message") {
        __thawPortMessage[slot].push(listener);
        __thawPortStart(id);
      } else if (event === "close") {
        __thawPortClose[slot].push(listener);
      }
      return holder[0];
    },
    once: (event: string, listener: any): any => {
      const done: boolean[] = [false];
      const wrapper = (value: any): void => {
        if (done[0]) return;
        done[0] = true;
        holder[0].off(event, wrapper);
        listener(value);
      };
      return holder[0].on(event, wrapper);
    },
    off: (event: string, listener: any): any => {
      const slot: number = __thawPortSlot(id);
      if (event === "message") {
        const at = __thawPortMessage[slot].indexOf(listener);
        if (at >= 0) __thawPortMessage[slot].splice(at, 1);
      } else if (event === "close") {
        const at = __thawPortClose[slot].indexOf(listener);
        if (at >= 0) __thawPortClose[slot].splice(at, 1);
      }
      return holder[0];
    },
    start: (): void => {
      __thawPortStart(id);
    },
    close: (): void => {
      thaw_worker_unwatch(id);
      // The local `close` event runs before the peer is told, so the two ports report in a fixed order (as in Node).
      Promise.resolve().then((): void => {
        __thawPortFinish(id);
        thaw_port_close(id);
      });
    },
    ref: (): void => {
      thaw_worker_watch_set_ref(id, 1);
    },
    unref: (): void => {
      thaw_worker_watch_set_ref(id, 0);
    },
  };
  holder.push(port);
  return port;
}

export class MessageChannel {
  port1: any;
  port2: any;
  constructor() {
    const id = thaw_port_pair();
    this.port1 = __thawPortObject(id);
    this.port2 = __thawPortObject(id + 1);
  }
}

export function receiveMessageOnPort(port: any): any {
  const kind = thaw_worker_poll(port.__thawPort);
  if (kind === 2) return { message: __thawDecode(thaw_worker_event_text()) };
  return undefined;
}

export const isMainThread: boolean = thaw_worker_is_main() === 1;
export const threadId: number = thaw_worker_thread_id();
export const workerData: any = isMainThread || thaw_worker_data() === "" ? undefined : __thawDecode(thaw_worker_data());

// The port's listeners live outside the class: a nullable class instance with a callback-array field is not lowered natively.
const __thawPortListeners: Array<(value: any) => void> = [];

class __ThawParentPort {
  private closed: boolean = false;
  private polling: boolean = false;
  postMessage(value: any, transfer?: any[]): void {
    thaw_worker_post(0, __thawEncode(value, transfer));
  }
  on(event: string, listener: (value: any) => void): __ThawParentPort {
    if (event === "message") {
      __thawPortListeners.push(listener);
      this.start();
    }
    return this;
  }
  once(event: string, listener: (value: any) => void): __ThawParentPort {
    return this.on(event, listener);
  }
  close(): void {
    this.closed = true;
    thaw_worker_unwatch(0);
  }
  ref(): void {
    thaw_worker_watch_set_ref(0, 1);
  }
  unref(): void {
    thaw_worker_watch_set_ref(0, 0);
  }
  private start(): void {
    if (this.polling) return;
    this.polling = true;
    const port: __ThawParentPort = this;
    thaw_worker_watch(0, (): void => port.pump(), 1);
  }
  private pump(): void {
    if (this.closed) return;
    let kind = thaw_worker_poll(0);
    while (kind !== 0) {
      if (kind === 2) {
        const value = __thawDecode(thaw_worker_event_text());
        for (const listener of __thawPortListeners) listener(value);
      } else if (kind === 5) {
        this.closed = true;
        thaw_worker_unwatch(0);
        return;
      }
      kind = thaw_worker_poll(0);
    }
  }
}

// In a worker `process.exit` raises the stop request and throws the stop sentinel: nothing after it runs (no `catch` takes it).
export function __thawProcessExit(code?: number): void {
  if (isMainThread) process.exit(code);
  else {
    thaw_worker_exit(code === undefined ? 0 : code);
    throw new Error("worker stopped");
  }
}

// Always an object: the null tests of the source were rewritten to `isMainThread` tests (see `UseScan`).
export const parentPort: __ThawParentPort = new __ThawParentPort();

export class Worker {
  threadId: number = 0;
  private handle: number = 0;
  private messageListeners: Array<(value: any) => void> = [];
  private errorListeners: Array<(value: any) => void> = [];
  private exitListeners: Array<(code: number) => void> = [];
  private onlineListeners: Array<() => void> = [];
  private finished: boolean = false;
  private exitCode: number = 0;
  private terminators: Array<() => void> = [];
  constructor(entry: number, options?: { workerData?: any; transferList?: any[]; resourceLimits?: { maxOldGenerationSizeMb?: number } }) {
    if (options !== undefined && options.resourceLimits !== undefined && options.resourceLimits.maxOldGenerationSizeMb !== undefined) {
      thaw_worker_set_next_limit(options.resourceLimits.maxOldGenerationSizeMb);
    }
    const data = options === undefined || options.workerData === undefined ? "" : __thawEncode(options.workerData, options.transferList);
    this.handle = thaw_worker_spawn_entry(entry, data);
    const worker: Worker = this;
    if (this.handle === 0) {
      // The OS refused the thread: like Node, report ERR_WORKER_INIT_FAILED on 'error' and then exit with code 1.
      Promise.resolve().then((): void => worker.failInit());
      return;
    }
    thaw_worker_watch(this.handle, (): void => worker.pump(), 1);
  }
  ref(): void {
    thaw_worker_watch_set_ref(this.handle, 1);
  }
  unref(): void {
    thaw_worker_watch_set_ref(this.handle, 0);
  }
  on(event: string, listener: any): Worker {
    if (event === "message") this.messageListeners.push(listener);
    else if (event === "error") this.errorListeners.push(listener);
    else if (event === "exit") this.exitListeners.push(listener);
    else if (event === "online") this.onlineListeners.push(listener);
    return this;
  }
  once(event: string, listener: any): Worker {
    return this.on(event, listener);
  }
  postMessage(value: any, transfer?: any[]): void {
    thaw_worker_post(this.handle, __thawEncode(value, transfer));
  }
  terminate(): Promise<number> {
    thaw_worker_terminate(this.handle);
    return new Promise<number>((resolve: (value: number) => void) => {
      const worker: Worker = this;
      const finish = (): void => { const code: number = worker.exitCode; resolve(code); };
      if (this.finished) finish();
      else this.terminators.push(finish);
    });
  }
  private failInit(): void {
    const failure = new Error("Worker initialization failure: failed to start the worker thread");
    (failure as any).code = "ERR_WORKER_INIT_FAILED";
    if (this.errorListeners.length === 0) throw failure;
    for (const listener of this.errorListeners) listener(failure);
    this.finished = true;
    this.exitCode = 1;
    for (const listener of this.exitListeners) listener(1);
    for (const done of this.terminators) done();
  }
  private pump(): void {
    let kind = thaw_worker_poll(this.handle);
    while (kind !== 0) {
      if (kind === 1) {
        for (const listener of this.onlineListeners) listener();
      } else if (kind === 2) {
        const value = __thawDecode(thaw_worker_event_text());
        for (const listener of this.messageListeners) listener(value);
      } else if (kind === 3) {
        const text = thaw_worker_event_text();
        const colon = text.indexOf(": ");
        const failure = new Error(colon > 0 ? text.slice(colon + 2) : text);
        const open = text.indexOf("[");
        if (open >= 0 && open < colon) (failure as any).code = text.slice(open + 1, text.indexOf("]"));
        if (this.errorListeners.length === 0) throw failure;
        for (const listener of this.errorListeners) listener(failure);
      } else if (kind === 4) {
        this.finished = true;
        this.exitCode = thaw_worker_event_code();
        for (const listener of this.exitListeners) listener(this.exitCode);
        for (const done of this.terminators) done();
        return;
      }
      kind = thaw_worker_poll(this.handle);
    }
  }
}
"#;

const ALLOWED_IMPORTS: &[&str] = &[
    "Worker",
    "isMainThread",
    "parentPort",
    "workerData",
    "threadId",
    "MessageChannel",
    "MessagePort",
    "receiveMessageOnPort",
];

thread_local! {
    /// 0: normal; 1: the build in progress installed a native plan; 2: native workers are disabled (the retry on thaw-js).
    static STATE: Cell<u8> = const { Cell::new(0) };
}

/// Clears the installed plan when the build ends.
pub(crate) struct PlanGuard;

impl Drop for PlanGuard {
    fn drop(&mut self) {
        module_graph::set_native_workers(None);
    }
}

/// Whether the build that just ended ran with a native plan (and so is worth retrying on thaw-js when it failed).
/// Disables the plan for the next build on this thread.
pub(crate) fn retry_without_native() -> bool {
    STATE.with(|state| {
        let installed = state.get() == 1;
        state.set(if installed { 2 } else { 0 });
        installed
    })
}

/// The build is done (success or final failure): later builds on this thread plan again.
pub(crate) fn reset() {
    STATE.with(|state| state.set(0));
}

/// Plans native workers for a build rooted at `entry`: every module of the graph (and of every worker file) that imports
/// `node:worker_threads` must use only the supported shapes, otherwise the whole program stays on thaw-js. On success the
/// shim module is installed for the graph and the entry's rewritten source is returned.
pub(crate) fn install(entry: &Path, entry_source: &str) -> Option<(String, PlanGuard)> {
    module_graph::set_native_workers(None);
    if STATE.with(Cell::get) == 2
        || !cfg!(target_os = "linux")
        || !entry_source.contains("worker_threads")
    {
        return None;
    }
    let entry = entry.canonicalize().ok()?;
    let entry_dir = entry.parent()?.to_path_buf();
    let mut worker_files: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut sources: HashMap<PathBuf, String> = HashMap::new();
    let mut roots = vec![entry.clone()];
    let mut next_root = 0;
    let mut any = false;
    let mut spawns = false;
    let mut interrupts = false;
    while next_root < roots.len() {
        let root = roots[next_root].clone();
        next_root += 1;
        let graph =
            module_graph::graph_module_sources(&root, (root == entry).then_some(entry_source))
                .ok()?;
        for (path, _) in graph {
            if !seen.insert(path.clone()) {
                continue;
            }
            let raw = if path == entry {
                entry_source.to_string()
            } else {
                std::fs::read_to_string(&path).ok()?
            };
            if !raw.contains("worker_threads") {
                continue;
            }
            let (edited, spawned) = rewrite_module(&raw, &path, &entry, &mut worker_files)?;
            any |= spawned.imports;
            spawns |= spawned.spawns;
            interrupts |= spawned.interrupts;
            sources.insert(path, edited);
            for file in &worker_files {
                if !roots.contains(file) {
                    roots.push(file.clone());
                }
            }
        }
    }
    // Without a `new Worker(...)` nothing needs real threads: MessageChannel / MessagePort alone keep the thaw-js semantics.
    if !any || !spawns {
        return None;
    }
    if !worker_files.is_empty() {
        // Never called: keeps the worker files in the module graph (as lazy modules). The boot dispatch itself is
        // generated by the bundler once module indices are known.
        let mut boot = String::from("\nfunction __thawWorkerRoots(): void {\n");
        for file in &worker_files {
            boot.push_str(&format!(
                "  import({:?});\n",
                relative_specifier(&entry_dir, file)
            ));
        }
        boot.push_str("}\n");
        sources.get_mut(&entry)?.push_str(&boot);
    }
    let entry_text = sources.get(&entry)?.clone();
    let shim_path = entry_dir.join("__thaw_worker_threads_shim.ts");
    let mut shim = SHIM.to_string();
    if interrupts {
        // The program interrupts worker code: loop back-edges and `catch` entries poll the thread's stop byte.
        shim.push_str("\ndeclare function thaw_worker_stop_polls(): void;\nexport function __thawStopPolls(): void { thaw_worker_stop_polls(); }\n");
    }
    sources.insert(shim_path.clone(), shim);
    module_graph::set_native_workers(Some(NativeWorkerGraph {
        shim_path,
        sources,
        worker_files,
    }));
    STATE.with(|state| state.set(1));
    Some((entry_text, PlanGuard))
}

/// `./w.js` style specifier of `file` seen from `dir`.
fn relative_specifier(dir: &Path, file: &Path) -> String {
    let dir_parts: Vec<_> = dir.components().collect();
    let file_parts: Vec<_> = file.components().collect();
    let common = dir_parts
        .iter()
        .zip(&file_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = Vec::new();
    for _ in common..dir_parts.len() {
        parts.push("..".into());
    }
    for part in &file_parts[common..] {
        parts.push(part.as_os_str().to_string_lossy().into_owned());
    }
    let joined = parts.join("/");
    if joined.starts_with("..") {
        joined
    } else {
        format!("./{joined}")
    }
}

struct ModuleScan {
    imports: bool,
    /// The module spawns at least one `new Worker(...)`.
    spawns: bool,
    /// `process.exit`, `terminate()` or `resourceLimits`: code of a worker must be interruptible.
    interrupts: bool,
}

/// One module's edited source: null tests of `parentPort`, `process.exit` and the first argument of every
/// `new Worker(...)` rewritten; `None` when the module uses the import in a shape the native shim does not support.
/// New worker files are appended to `worker_files` (the id of a file is its index + 1; the entry is 0).
fn rewrite_module(
    source: &str,
    path: &Path,
    entry: &Path,
    worker_files: &mut Vec<PathBuf>,
) -> Option<(String, ModuleScan)> {
    let (module, map) = thaw_parser::parse_typescript_with_source_map(source).ok()?;
    let Some((_, worker_local)) = eligible_import(&module) else {
        // A module that mentions the word without importing the module (a comment, a string) is left alone.
        let other_form =
            mentions_import(&module) || source.contains("require(") || source.contains("import(");
        return if other_form {
            None
        } else {
            Some((
                source.to_string(),
                ModuleScan {
                    imports: false,
                    spawns: false,
                    interrupts: false,
                },
            ))
        };
    };
    let mut scan = UseScan {
        worker: worker_local.as_deref(),
        path,
        entry,
        worker_files,
        total: 0,
        allowed: 0,
        valid: true,
        port_total: 0,
        port_allowed: 0,
        exits: false,
        edits: Vec::new(),
    };
    for item in &module.body {
        item.visit_with(&mut scan);
    }
    if !scan.valid || scan.total != scan.allowed || scan.port_total != scan.port_allowed {
        return None;
    }
    let exits = scan.exits;
    let offset = |position| map.lookup_byte_offset(position).pos.0 as usize;
    let mut edits: Vec<(usize, usize, String)> = scan
        .edits
        .iter()
        .map(|(lo, hi, text)| (offset(*lo), offset(*hi), text.clone()))
        .collect();
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut result = source.to_string();
    let mut limit = usize::MAX;
    for (start, end, text) in edits {
        if start >= end || end > result.len() || end > limit {
            return None;
        }
        result.replace_range(start..end, &text);
        limit = start;
    }
    if exits {
        result.insert_str(
            0,
            "import { __thawProcessExit } from \"node:worker_threads\"; ",
        );
    }
    let interrupts = exits || source.contains("terminate(") || source.contains("resourceLimits");
    Some((
        result,
        ModuleScan {
            imports: true,
            spawns: scan.total > 0,
            interrupts,
        },
    ))
}

/// Whether the module has any import/require of `worker_threads` (so an ineligible shape must reject the program).
fn mentions_import(module: &Module) -> bool {
    module.body.iter().any(|item| {
        matches!(item, ModuleItem::ModuleDecl(ModuleDecl::Import(import))
            if matches!(import.src.value.as_str(), Some("node:worker_threads" | "worker_threads")))
    })
}

/// The index of the module's `node:worker_threads` import and the local name of `Worker`, when the import only names
/// the supported members under their own names (`Worker` may be renamed).
fn eligible_import(module: &Module) -> Option<(usize, Option<String>)> {
    let mut found = None;
    for (index, item) in module.body.iter().enumerate() {
        let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else {
            continue;
        };
        if !matches!(
            import.src.value.as_str(),
            Some("node:worker_threads" | "worker_threads")
        ) {
            continue;
        }
        if found.is_some() || import.type_only {
            return None;
        }
        let mut worker = None;
        for specifier in &import.specifiers {
            let ImportSpecifier::Named(binding) = specifier else {
                return None;
            };
            let imported = match &binding.imported {
                Some(thaw_parser::ast::ModuleExportName::Ident(name)) => name.sym.to_string(),
                Some(_) => return None,
                None => binding.local.sym.to_string(),
            };
            if !ALLOWED_IMPORTS.contains(&imported.as_str()) {
                return None;
            }
            if binding.local.sym.as_ref() != imported {
                // The detection below keys on the member's own name.
                return None;
            }
            if imported == "Worker" {
                worker = Some(imported);
            }
        }
        found = Some((index, worker));
    }
    found
}

struct UseScan<'a> {
    worker: Option<&'a str>,
    path: &'a Path,
    entry: &'a Path,
    worker_files: &'a mut Vec<PathBuf>,
    total: usize,
    allowed: usize,
    valid: bool,
    exits: bool,
    /// Every `parentPort` identifier, and those used as a method/property receiver or in a null test.
    port_total: usize,
    port_allowed: usize,
    /// Null tests of `parentPort` (`parentPort === null`, `!parentPort`, `if (parentPort)`) become `isMainThread` tests:
    /// the shim's port always exists, so these are rewritten in the source.
    edits: Vec<(
        thaw_parser::common::BytePos,
        thaw_parser::common::BytePos,
        String,
    )>,
}

fn is_port(expr: &Expr) -> bool {
    matches!(expr, Expr::Ident(name) if name.sym == *"parentPort")
}

fn is_nothing(expr: &Expr) -> bool {
    matches!(expr, Expr::Lit(thaw_parser::ast::Lit::Null(_)))
        || matches!(expr, Expr::Ident(name) if name.sym == *"undefined")
}

impl Visit for UseScan<'_> {
    // The import itself names the members the shim exports.
    fn visit_import_decl(&mut self, _import: &thaw_parser::ast::ImportDecl) {}

    fn visit_ident(&mut self, ident: &thaw_parser::ast::Ident) {
        if self.worker.is_some_and(|name| ident.sym == *name) {
            self.total += 1;
        }
        if ident.sym == *"parentPort" {
            self.port_total += 1;
        }
        // Globals served by the thaw-js engine cannot run on a worker thread: such a program stays on thaw-js.
        if matches!(
            ident.sym.as_ref(),
            "process" | "require" | "module" | "exports" | "__dirname"
        ) {
            self.valid = false;
        }
    }

    fn visit_member_expr(&mut self, member: &thaw_parser::ast::MemberExpr) {
        let receiver = match member.obj.as_ref() {
            Expr::TsNonNull(assertion) => assertion.expr.as_ref(),
            other => other,
        };
        if is_port(receiver) {
            self.port_allowed += 1;
        }
        member.visit_children_with(self);
    }

    fn visit_bin_expr(&mut self, binary: &thaw_parser::ast::BinExpr) {
        use thaw_parser::ast::BinaryOp::{EqEq, EqEqEq, NotEq, NotEqEq};
        let (other_is_port, other) = if is_port(&binary.left) {
            (true, &binary.right)
        } else if is_port(&binary.right) {
            (true, &binary.left)
        } else {
            (false, &binary.left)
        };
        if other_is_port && is_nothing(other) {
            match binary.op {
                EqEq | EqEqEq => {
                    self.edits
                        .push((binary.span.lo, binary.span.hi, "isMainThread".into()))
                }
                NotEq | NotEqEq => {
                    self.edits
                        .push((binary.span.lo, binary.span.hi, "(!isMainThread)".into()))
                }
                _ => return binary.visit_children_with(self),
            }
            self.port_total += 1;
            self.port_allowed += 1;
            return;
        }
        binary.visit_children_with(self);
    }

    fn visit_unary_expr(&mut self, unary: &thaw_parser::ast::UnaryExpr) {
        if unary.op == thaw_parser::ast::UnaryOp::Bang && is_port(&unary.arg) {
            self.edits
                .push((unary.span.lo, unary.span.hi, "isMainThread".into()));
            self.port_total += 1;
            self.port_allowed += 1;
            return;
        }
        unary.visit_children_with(self);
    }

    fn visit_if_stmt(&mut self, statement: &thaw_parser::ast::IfStmt) {
        if is_port(&statement.test) {
            if let Expr::Ident(test) = statement.test.as_ref() {
                self.edits
                    .push((test.span.lo, test.span.hi, "(!isMainThread)".into()));
            }
            self.port_total += 1;
            self.port_allowed += 1;
            statement.cons.visit_with(self);
            if let Some(alternative) = &statement.alt {
                alternative.visit_with(self);
            }
            return;
        }
        statement.visit_children_with(self);
    }

    /// `process.exit(code)` ends the calling thread's program: in a worker, only that worker.
    fn visit_call_expr(&mut self, call: &thaw_parser::ast::CallExpr) {
        if let thaw_parser::ast::Callee::Expr(callee) = &call.callee {
            if let Expr::Member(member) = callee.as_ref() {
                if matches!(member.obj.as_ref(), Expr::Ident(name) if name.sym == *"process")
                    && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(name) if name.sym == *"exit")
                {
                    self.exits = true;
                    self.edits
                        .push((member.span.lo, member.span.hi, "__thawProcessExit".into()));
                    for argument in &call.args {
                        argument.visit_with(self);
                    }
                    return;
                }
            }
        }
        call.visit_children_with(self);
    }

    fn visit_new_expr(&mut self, construction: &NewExpr) {
        if let (Some(name), Expr::Ident(callee)) = (self.worker, construction.callee.as_ref()) {
            if callee.sym == *name {
                self.total += 1;
                match self.worker_spawn(construction) {
                    Some((lo, hi, id)) => {
                        self.allowed += 1;
                        self.edits.push((lo, hi, id.to_string()));
                        // Only the options are scanned: the file expression is replaced by the entry id.
                        if let Some(options) =
                            construction.args.as_deref().and_then(|args| args.get(1))
                        {
                            options.visit_with(self);
                        }
                    }
                    None => self.valid = false,
                }
                return;
            }
        }
        construction.visit_children_with(self);
    }
}

impl UseScan<'_> {
    /// `new Worker(<file>, { workerData, resourceLimits }?)`: the span of the file expression and the entry id it names.
    fn worker_spawn(
        &mut self,
        construction: &NewExpr,
    ) -> Option<(
        thaw_parser::common::BytePos,
        thaw_parser::common::BytePos,
        usize,
    )> {
        let args = construction.args.as_deref()?;
        if args.iter().any(|argument| argument.spread.is_some()) || !(1..=2).contains(&args.len()) {
            return None;
        }
        match args.get(1).map(|options| options.expr.as_ref()) {
            None => {}
            Some(Expr::Object(options)) => {
                let supported = options.props.iter().all(|prop| match prop {
                    PropOrSpread::Prop(prop) => match prop.as_ref() {
                        thaw_parser::ast::Prop::Shorthand(name) => {
                            matches!(name.sym.as_ref(), "workerData" | "transferList" | "resourceLimits")
                        }
                        thaw_parser::ast::Prop::KeyValue(pair) => {
                            matches!(&pair.key, thaw_parser::ast::PropName::Ident(name) if matches!(name.sym.as_ref(), "workerData" | "transferList" | "resourceLimits"))
                        }
                        _ => false,
                    },
                    PropOrSpread::Spread(_) => false,
                });
                if !supported {
                    return None;
                }
            }
            Some(_) => return None,
        }
        let expr = args[0].expr.as_ref();
        let target = if is_this_file(expr) {
            self.path.to_path_buf()
        } else {
            self.literal_file(expr)?
        };
        let id = if target == self.entry {
            0
        } else {
            if !matches!(
                target.extension().and_then(|ext| ext.to_str()),
                Some("js" | "mjs" | "ts" | "mts")
            ) {
                return None;
            }
            match self.worker_files.iter().position(|file| *file == target) {
                Some(index) => index + 1,
                None => {
                    self.worker_files.push(target);
                    self.worker_files.len()
                }
            }
        };
        Some((expr.span().lo, expr.span().hi, id))
    }

    /// A statically known worker file: an absolute path string, `new URL("./w.js", import.meta.url)`,
    /// `path.join(__dirname, "w.js")` / `path.resolve(...)` (also `import.meta.dirname`), resolved against this module.
    fn literal_file(&self, expr: &Expr) -> Option<PathBuf> {
        let dir = self.path.parent()?;
        let resolve = |relative: &str| -> Option<PathBuf> {
            let candidate = dir.join(relative);
            candidate
                .is_file()
                .then(|| candidate.canonicalize().ok())
                .flatten()
        };
        match expr {
            // A plain relative string is resolved against the current directory by Node, not against this file: stays on
            // thaw-js. An absolute path is the same everywhere.
            Expr::Lit(thaw_parser::ast::Lit::Str(text)) => {
                let path = Path::new(text.value.as_str()?);
                (path.is_absolute() && path.is_file())
                    .then(|| path.canonicalize().ok())
                    .flatten()
            }
            Expr::New(construction) => {
                let Expr::Ident(callee) = construction.callee.as_ref() else {
                    return None;
                };
                let args = construction.args.as_deref()?;
                if callee.sym != *"URL"
                    || args.len() != 2
                    || args.iter().any(|argument| argument.spread.is_some())
                {
                    return None;
                }
                let Expr::Lit(thaw_parser::ast::Lit::Str(text)) = args[0].expr.as_ref() else {
                    return None;
                };
                if !is_import_meta(&args[1].expr, "url") {
                    return None;
                }
                resolve(text.value.as_str()?)
            }
            Expr::Call(call) => {
                let Callee::Expr(callee) = &call.callee else {
                    return None;
                };
                if matches!(callee.as_ref(), Expr::Ident(name) if name.sym == *"fileURLToPath") {
                    return match call.args.as_slice() {
                        [argument]
                            if argument.spread.is_none()
                                && matches!(argument.expr.as_ref(), Expr::New(_)) =>
                        {
                            self.literal_file(&argument.expr)
                        }
                        _ => None,
                    };
                }
                let joins = match callee.as_ref() {
                    Expr::Member(member) => {
                        matches!(member.obj.as_ref(), Expr::Ident(name) if name.sym == *"path")
                            && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(name) if matches!(name.sym.as_ref(), "join" | "resolve"))
                    }
                    Expr::Ident(name) => matches!(name.sym.as_ref(), "join" | "resolve"),
                    _ => false,
                };
                if !joins
                    || call.args.len() != 2
                    || call.args.iter().any(|argument| argument.spread.is_some())
                {
                    return None;
                }
                let base_is_dir = matches!(call.args[0].expr.as_ref(), Expr::Ident(name) if name.sym == *"__dirname")
                    || is_import_meta(&call.args[0].expr, "dirname");
                let Expr::Lit(thaw_parser::ast::Lit::Str(text)) = call.args[1].expr.as_ref() else {
                    return None;
                };
                let text = text.value.as_str()?;
                if !base_is_dir || text.starts_with('/') {
                    return None;
                }
                resolve(text)
            }
            _ => None,
        }
    }
}

fn is_import_meta(expr: &Expr, property: &str) -> bool {
    matches!(expr, Expr::Member(member)
        if matches!(member.obj.as_ref(), Expr::MetaProp(meta) if meta.kind == thaw_parser::ast::MetaPropKind::ImportMeta)
            && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(name) if name.sym == *property))
}

fn is_this_file(expr: &Expr) -> bool {
    match expr {
        Expr::Call(call) => {
            matches!(&call.callee, Callee::Expr(callee) if matches!(callee.as_ref(), Expr::Ident(name) if name.sym == *"fileURLToPath"))
                && matches!(call.args.as_slice(), [argument] if argument.spread.is_none() && is_import_meta(&argument.expr, "url"))
        }
        Expr::Ident(name) => name.sym == *"__filename",
        // `new URL(import.meta.url)`: the same file as a URL object.
        Expr::New(construction) => {
            matches!(construction.callee.as_ref(), Expr::Ident(name) if name.sym == *"URL")
                && matches!(construction.args.as_deref(), Some([argument]) if argument.spread.is_none() && is_import_meta(&argument.expr, "url"))
        }
        other => is_import_meta(other, "filename"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(name: &str, main: &str) -> bool {
        let dir =
            std::env::temp_dir().join(format!("thaw-native-workers-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("w.ts"),
            "import { parentPort } from \"node:worker_threads\";\nparentPort!.postMessage(1);\n",
        )
        .unwrap();
        let main = main.replace("ABSOLUTE", &dir.join("w.ts").display().to_string());
        std::fs::write(dir.join("main.ts"), &main).unwrap();
        let native = install(&dir.join("main.ts"), &main).is_some();
        module_graph::set_native_workers(None);
        reset();
        let _ = std::fs::remove_dir_all(dir);
        native
    }

    #[test]
    fn static_worker_specs_stay_native_except_cwd_relative_strings() {
        let head = "import { Worker } from \"node:worker_threads\";\nimport { fileURLToPath } from \"node:url\";\nimport path from \"node:path\";\n";
        for (spec, native) in [
            ("new URL(\"./w.ts\", import.meta.url)", true),
            ("fileURLToPath(new URL(\"./w.ts\", import.meta.url))", true),
            ("path.join(import.meta.dirname, \"w.ts\")", true),
            ("\"ABSOLUTE\"", true),
            // Node resolves these against the current directory, not the importing file
            ("\"./w.ts\"", false),
            ("\"w.ts\"", false),
        ] {
            let main = format!("{head}new Worker({spec});\n");
            assert_eq!(plan("specs", &main), native, "{spec}");
        }
    }
}
