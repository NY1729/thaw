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

use swc_ecma_visit::{Visit, VisitWith};
use thaw_parser::ast::{
    Callee, Expr, ImportSpecifier, Module, ModuleDecl, ModuleItem, NewExpr, PropOrSpread,
};

const PRELUDE: &str = r#"
declare function thaw_worker_is_main(): number;
declare function thaw_worker_thread_id(): number;
declare function thaw_worker_data(): string;
declare function thaw_worker_spawn_self(data: string): number;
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

const isMainThread: boolean = thaw_worker_is_main() === 1;
const threadId: number = thaw_worker_thread_id();
const workerData: any = isMainThread || thaw_worker_data() === "" ? undefined : __thaw_worker_decode_ts(thaw_worker_data());

// The port's listeners live outside the class: a nullable class instance with a callback-array field is not lowered natively.
const __thawPortListeners: Array<(value: any) => void> = [];

class __ThawParentPort {
  private closed: boolean = false;
  private polling: boolean = false;
  postMessage(value: any, transfer?: ArrayBuffer[]): void {
    thaw_worker_post(0, __thaw_worker_encode_ts(value));
    if (transfer !== undefined) for (const buffer of transfer) buffer.transfer();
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
        const value = __thaw_worker_decode_ts(thaw_worker_event_text());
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

function __thawProcessExit(code?: number): void {
  if (isMainThread) process.exit(code);
  else thaw_worker_exit(code === undefined ? 0 : code);
}

// Always an object: the null tests of the source were rewritten to `isMainThread` tests (see `UseScan`).
const parentPort: __ThawParentPort = new __ThawParentPort();

class Worker {
  threadId: number = 0;
  private handle: number = 0;
  private messageListeners: Array<(value: any) => void> = [];
  private errorListeners: Array<(value: any) => void> = [];
  private exitListeners: Array<(code: number) => void> = [];
  private onlineListeners: Array<() => void> = [];
  private finished: boolean = false;
  private exitCode: number = 0;
  private terminators: Array<() => void> = [];
  constructor(filename: string, options?: { workerData?: any; resourceLimits?: { maxOldGenerationSizeMb?: number } }) {
    if (options !== undefined && options.resourceLimits !== undefined && options.resourceLimits.maxOldGenerationSizeMb !== undefined) {
      thaw_worker_set_next_limit(options.resourceLimits.maxOldGenerationSizeMb);
    }
    const data = options === undefined || options.workerData === undefined ? "" : __thaw_worker_encode_ts(options.workerData);
    this.handle = thaw_worker_spawn_self(data);
    const worker: Worker = this;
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
  postMessage(value: any, transfer?: ArrayBuffer[]): void {
    thaw_worker_post(this.handle, __thaw_worker_encode_ts(value));
    if (transfer !== undefined) for (const buffer of transfer) buffer.transfer();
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
  private pump(): void {
    let kind = thaw_worker_poll(this.handle);
    while (kind !== 0) {
      if (kind === 1) {
        for (const listener of this.onlineListeners) listener();
      } else if (kind === 2) {
        const value = __thaw_worker_decode_ts(thaw_worker_event_text());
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
];

/// The entry's source with an eligible `node:worker_threads` import replaced by the native prelude; any other source is
/// returned unchanged.
pub(crate) fn native_worker_source(source: &str) -> String {
    if !source.contains("worker_threads") {
        return source.to_string();
    }
    let Ok((module, map)) = thaw_parser::parse_typescript_with_source_map(source) else {
        return source.to_string();
    };
    let Some((index, worker_local)) = eligible_import(&module) else {
        return source.to_string();
    };
    let mut scan = UseScan {
        worker: worker_local.as_deref(),
        total: 0,
        allowed: 0,
        valid: true,
        port_total: 0,
        port_allowed: 0,
        edits: Vec::new(),
    };
    for (position, item) in module.body.iter().enumerate() {
        if position != index {
            item.visit_with(&mut scan);
        }
    }
    if !scan.valid || scan.total != scan.allowed || scan.port_total != scan.port_allowed {
        return source.to_string();
    }
    let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = &module.body[index] else {
        return source.to_string();
    };
    let offset = |position| map.lookup_byte_offset(position).pos.0 as usize;
    let mut edits: Vec<(usize, usize, &str)> = scan
        .edits
        .iter()
        .map(|(lo, hi, text)| (offset(*lo), offset(*hi), *text))
        .collect();
    edits.push((offset(import.span.lo), offset(import.span.hi), PRELUDE));
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut result = source.to_string();
    let mut limit = usize::MAX;
    for (start, end, text) in edits {
        if start >= end || end > result.len() || end > limit {
            return source.to_string();
        }
        result.replace_range(start..end, text);
        limit = start;
    }
    result
}

/// The index of the entry's `node:worker_threads` import and the local name of `Worker`, when the import only names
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
                // The prelude declares every member under its own name.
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
    total: usize,
    allowed: usize,
    valid: bool,
    /// Every `parentPort` identifier, and those used as a method/property receiver or in a null test.
    port_total: usize,
    port_allowed: usize,
    /// Null tests of `parentPort` (`parentPort === null`, `!parentPort`, `if (parentPort)`) become `isMainThread` tests:
    /// the prelude's port always exists, so these are rewritten in the source.
    edits: Vec<(
        thaw_parser::common::BytePos,
        thaw_parser::common::BytePos,
        &'static str,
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
                EqEq | EqEqEq => self
                    .edits
                    .push((binary.span.lo, binary.span.hi, "isMainThread")),
                NotEq | NotEqEq => {
                    self.edits
                        .push((binary.span.lo, binary.span.hi, "(!isMainThread)"))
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
                .push((unary.span.lo, unary.span.hi, "isMainThread"));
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
                    .push((test.span.lo, test.span.hi, "(!isMainThread)"));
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
                    self.edits
                        .push((member.span.lo, member.span.hi, "__thawProcessExit"));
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
                if self_spawn(construction) {
                    self.allowed += 1;
                } else {
                    self.valid = false;
                }
            }
        }
        construction.visit_children_with(self);
    }
}

/// `new Worker(<this file>, { workerData }?)`.
fn self_spawn(construction: &NewExpr) -> bool {
    let Some(args) = construction.args.as_deref() else {
        return false;
    };
    if args.iter().any(|argument| argument.spread.is_some()) || !(1..=2).contains(&args.len()) {
        return false;
    }
    if !is_this_file(&args[0].expr) {
        return false;
    }
    match args.get(1).map(|options| options.expr.as_ref()) {
        None => true,
        Some(Expr::Object(options)) => options.props.iter().all(|prop| match prop {
            PropOrSpread::Prop(prop) => match prop.as_ref() {
                thaw_parser::ast::Prop::Shorthand(name) => {
                    matches!(name.sym.as_ref(), "workerData" | "resourceLimits")
                }
                thaw_parser::ast::Prop::KeyValue(pair) => {
                    matches!(&pair.key, thaw_parser::ast::PropName::Ident(name) if matches!(name.sym.as_ref(), "workerData" | "resourceLimits"))
                }
                _ => false,
            },
            PropOrSpread::Spread(_) => false,
        }),
        Some(_) => false,
    }
}

fn is_this_file(expr: &Expr) -> bool {
    let meta = |expr: &Expr, property: &str| {
        matches!(expr, Expr::Member(member)
            if matches!(member.obj.as_ref(), Expr::MetaProp(meta) if meta.kind == thaw_parser::ast::MetaPropKind::ImportMeta)
                && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(name) if name.sym == *property))
    };
    match expr {
        Expr::Call(call) => {
            matches!(&call.callee, Callee::Expr(callee) if matches!(callee.as_ref(), Expr::Ident(name) if name.sym == *"fileURLToPath"))
                && matches!(call.args.as_slice(), [argument] if argument.spread.is_none() && meta(&argument.expr, "url"))
        }
        Expr::Ident(name) => name.sym == *"__filename",
        other => meta(other, "filename"),
    }
}
