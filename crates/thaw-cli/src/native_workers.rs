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

const isMainThread: boolean = thaw_worker_is_main() === 1;
const threadId: number = thaw_worker_thread_id();
const workerData: any = isMainThread ? undefined : JSON.parse(thaw_worker_data());

class __ThawParentPort {
  private messageListeners: Array<(value: any) => void> = [];
  private closed: boolean = false;
  private polling: boolean = false;
  postMessage(value: any): void {
    thaw_worker_post(0, JSON.stringify(value));
  }
  on(event: string, listener: (value: any) => void): __ThawParentPort {
    if (event === "message") {
      this.messageListeners.push(listener);
      this.start();
    }
    return this;
  }
  once(event: string, listener: (value: any) => void): __ThawParentPort {
    return this.on(event, listener);
  }
  close(): void {
    this.closed = true;
  }
  private start(): void {
    if (this.polling) return;
    this.polling = true;
    this.pump();
  }
  private pump(): void {
    if (this.closed) return;
    let kind = thaw_worker_poll(0);
    while (kind !== 0) {
      if (kind === 2) {
        const value = JSON.parse(thaw_worker_event_text());
        for (const listener of this.messageListeners) listener(value);
      } else if (kind === 5) {
        this.closed = true;
        return;
      }
      kind = thaw_worker_poll(0);
    }
    setTimeout(() => this.pump(), 1);
  }
}

const parentPort: __ThawParentPort | null = isMainThread ? null : new __ThawParentPort();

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
  constructor(filename: string, options?: { workerData?: any }) {
    const data = options === undefined || options.workerData === undefined ? "null" : JSON.stringify(options.workerData);
    this.handle = thaw_worker_spawn_self(data);
    this.pump();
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
  postMessage(value: any): void {
    thaw_worker_post(this.handle, JSON.stringify(value));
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
        const value = JSON.parse(thaw_worker_event_text());
        for (const listener of this.messageListeners) listener(value);
      } else if (kind === 3) {
        const failure = new Error(thaw_worker_event_text());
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
    setTimeout(() => this.pump(), 1);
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
    };
    for (position, item) in module.body.iter().enumerate() {
        if position != index {
            item.visit_with(&mut scan);
        }
    }
    if !scan.valid || scan.total != scan.allowed {
        return source.to_string();
    }
    let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = &module.body[index] else {
        return source.to_string();
    };
    let start = map.lookup_byte_offset(import.span.lo).pos.0 as usize;
    let end = map.lookup_byte_offset(import.span.hi).pos.0 as usize;
    if start >= end || end > source.len() {
        return source.to_string();
    }
    format!("{}{}{}", &source[..start], PRELUDE, &source[end..])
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
}

impl Visit for UseScan<'_> {
    fn visit_ident(&mut self, ident: &thaw_parser::ast::Ident) {
        if self.worker.is_some_and(|name| ident.sym == *name) {
            self.total += 1;
        }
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
                thaw_parser::ast::Prop::Shorthand(name) => name.sym == *"workerData",
                thaw_parser::ast::Prop::KeyValue(pair) => {
                    matches!(&pair.key, thaw_parser::ast::PropName::Ident(name) if name.sym == *"workerData")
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
