use super::*;
use crate::HirType;

fn lower(source: &str) -> HirProgram {
    let module = thaw_parser::parse_typescript(source).expect("parse error");
    lower_module(&module).expect("lowering error")
}

/// Strip the object-literal lowering scaffolding so tests can assert the literal itself:
/// per-field evaluation-order temporaries (`__thaw_object_field_N` IIFE parameters) and the
/// native-projection owner wrapper (`__thaw_full_native_owner_N`) are inlined back.
fn unstage_object_literal(expr: &HirExpr, subst: &[(String, HirExpr)]) -> HirExpr {
    let is_staging = |name: &str| {
        name.starts_with("__thaw_object_field_")
            || name.starts_with("__thaw_object_spread_")
            || name.starts_with("__thaw_full_native_owner_")
    };
    match expr {
        HirExpr::Call(callee, args) => match callee.as_ref() {
            HirExpr::Lambda(_, params, _, body)
                if params.len() == args.len()
                    && params.iter().all(|param| is_staging(&param.name)) =>
            {
                let mut inner = subst.to_vec();
                for (param, arg) in params.iter().zip(args) {
                    inner.push((param.name.clone(), unstage_object_literal(arg, subst)));
                }
                unstage_object_literal(body, &inner)
            }
            _ => expr.clone(),
        },
        // The registration prelude only records layout; the value is the owner itself.
        HirExpr::EvalThen(_, value) if matches!(value.as_ref(), HirExpr::Var(name) if is_staging(name)) => {
            unstage_object_literal(value, subst)
        }
        HirExpr::ObjectLit(fields) => HirExpr::ObjectLit(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), unstage_object_literal(value, subst)))
                .collect(),
        ),
        HirExpr::Var(name) => subst
            .iter()
            .rev()
            .find(|(bound, _)| bound == name)
            .map_or_else(|| expr.clone(), |(_, value)| value.clone()),
        other => other.clone(),
    }
}

fn unstage_let(statement: &HirStmt) -> HirStmt {
    match statement {
        HirStmt::Let(name, ty, init) => {
            HirStmt::Let(name.clone(), ty.clone(), unstage_object_literal(init, &[]))
        }
        other => other.clone(),
    }
}

include!("tests/async.rs");
include!("tests/platform_globals.rs");
include!("tests/classes.rs");
include!("tests/control_flow.rs");
include!("tests/core.rs");
include!("tests/ffi.rs");
include!("tests/http_response_bytes.rs");
include!("tests/types.rs");
include!("tests/values.rs");
include!("tests/var_hoist.rs");

include!("tests/storage.rs");
include!("tests/storage_scale.rs");
include!("tests/fx21_constructor_return.rs");

include!("tests/object_literal_marker.rs");

include!("tests/callable_static_read.rs");

include!("tests/js_base.rs");
include!("tests/function_properties.rs");

include!("tests/thaw_js_live_args.rs");
include!("tests/thaw_js_live_owner_args.rs");

include!("tests/dynamic_callee_chain.rs");
include!("tests/class_provenance.rs");

#[test]
fn shared_array_buffer_posted_to_a_worker_stays_native() {
    let program = lower(
        r#"class Worker { constructor(a: any, b: any) {} on(n: string, f: any): void {} }
function main(): void {
  const sab = new SharedArrayBuffer(8);
  const view = new Int32Array(sab);
  console.log("not-equal", Atomics.wait(view, 0, 5, 10));
  console.log("timed-out", Atomics.wait(view, 1, 0, 10));
  const worker = new Worker(1, { workerData: { sab } });
  worker.on("message", (message: string) => {
    console.log(message, Atomics.load(view, 0), Atomics.load(view, 1));
  });
  worker.on("exit", (code: number) => { console.log("exit", code); });
}
"#,
    );
    let text = format!("{program:?}");
    assert!(
        text.contains("__thaw_arraybuffer_alloc"),
        "the buffer stays native"
    );
}

#[test]
fn worker_data_cast_to_shared_array_buffer_views_natively() {
    let program = lower(
        r#"function main(workerData: any): void {
  const view = new Int32Array(workerData.sab as SharedArrayBuffer);
  console.log(Atomics.add(view, 0, 1));
}
"#,
    );
    let text = format!("{program:?}");
    assert!(
        text.contains("__thaw_atomics"),
        "Atomics.add stays native over the cast buffer"
    );
}
