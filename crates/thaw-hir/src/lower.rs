//! SWC AST -> Thaw HIR lowering.
//!
//! Function parameters are inferred from their module-local call sites when
//! every call agrees; otherwise they need annotations. Local initializers and
//! function returns are inferred too, including forward call chains, and the
//! resulting concrete types are checked at assignments, returns, operators,
//! indexes, and call boundaries before LLVM lowering. Phase 1
//! adds `if`/`while`/classic `for`/`throw`/`try`/`catch`, local
//! `let`/`const`, assignment/`++`/`--`, and number arrays. Phase 2 adds
//! `process.env` and object types (`{ x: number; y: number }`-style
//! records, `f64` fields only at codegen time -- see hir_codegen).
//!
//! Object support is why this module carries a type *scope* now instead of
//! being purely syntax-directed: resolving `obj.field` needs to know
//! whether `obj` is an array (`.length`) or an object (which field, at
//! which offset) without a real type checker. Source-level bindings are
//! tracked lexically and renamed to unique HIR symbols when shadowed; the
//! type table remains flat because those HIR symbols never collide.
//!
//! A single SWC `Stmt` can lower to *several* HIR statements (`for` becomes
//! a `Let` followed by a `While`), so the statement lowering entry point is
//! `lower_stmt_seq`, not a single-statement `lower_stmt`.

use crate::hir_types::TypedKind;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use swc_common::{BytePos, SourceMap};
use swc_ecma_ast::{
    ArrowFunctionBody, AssignOp, AssignTarget, AwaitExpr, BinaryOp, CallExpr, Callee, ClassDecl,
    ClassMember, ClassMethod, ClassProp, ComputedPropName, Decl, Decorator, Expr, FnDecl, ForHead,
    IdentName, KeyValueProp, Lit, MemberExpr, MemberProp, MethodKind, Module, ModuleDecl,
    ModuleItem, ObjectLit as SwcObjectLit, ObjectPatProp, OptChainBase, ParamOrTsParamProp, Pat,
    Prop, PropName, PropOrSpread, SimpleAssignTarget, Stmt, SuperProp, TsEntityName,
    TsFnOrConstructorType, TsFnParam, TsInterfaceDecl, TsKeywordTypeKind, TsLit, TsParamPropParam,
    TsType, TsTypeElement, TsUnionOrIntersectionType, UnaryOp, UpdateOp, UsingDecl, VarDecl,
    VarDeclKind, VarDeclOrExpr,
};
use swc_ecma_visit::{Visit, VisitMut, VisitMutWith, VisitWith};

thread_local! {
    static NATIVE_TIMERS: Cell<bool> = const { Cell::new(false) };
    static SHARED_ENV_PROGRAM: Cell<bool> = const { Cell::new(false) };
    static IMPLICIT_ANY: Cell<bool> = const { Cell::new(false) };
    /// Names the module being lowered iterates or calls an array method on (JS entries only).
    static USED_AS_ARRAY: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    static RETYPED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

thread_local! {
    static USER_SOURCE_RANGES: RefCell<Option<Vec<(u32, u32)>>> = const { RefCell::new(None) };
}

/// The source ranges of the user's own modules. Slots declared anywhere else (bundled builtins, packages)
/// keep their lenient `any` conversion. Unset, all source counts as the user's.
pub fn set_user_source_ranges(ranges: Vec<(u32, u32)>) {
    USER_SOURCE_RANGES.with(|set| *set.borrow_mut() = Some(ranges));
}

pub(crate) fn is_user_source(position: u32) -> bool {
    position != 0
        && USER_SOURCE_RANGES.with(|set| {
            set.borrow()
                .as_ref()
                .is_none_or(|ranges| ranges.iter().any(|(lo, hi)| (*lo..*hi).contains(&position)))
        })
}

/// JavaScript programs have no annotations: a parameter, class field or call-site conflict that
/// inference cannot resolve is `any` (`Json`) instead of a build error, as TypeScript's
/// `noImplicitAny` would require. Set by the CLI for `.js`/`.mjs`/`.cjs` entries.
pub fn set_implicit_any(enabled: bool) {
    IMPLICIT_ANY.with(|flag| flag.set(enabled));
}

pub(crate) fn implicit_any() -> bool {
    IMPLICIT_ANY.with(Cell::get)
}

/// The program names `SHARE_ENV`: its `process.env.NAME` reads go through the `process.env` object (whose table a
/// worker writes), not libc getenv, which never sees those writes. Set by the CLI before lowering.
pub fn set_shared_env_program(shared: bool) {
    SHARED_ENV_PROGRAM.with(|flag| flag.set(shared));
}

pub(crate) fn shared_env_program() -> bool {
    SHARED_ENV_PROGRAM.with(Cell::get)
}

/// Lower eligible `setTimeout`/`setInterval`/`setImmediate` calls to thaw-runtime's native timer
/// queue. The CLI turns it on first and re-lowers with it off when the program still needs the JS timer heap.
pub fn set_native_timers(enabled: bool) {
    NATIVE_TIMERS.with(|flag| flag.set(enabled));
}

thread_local! {
    static JS_HTTP_SERVER: Cell<bool> = const { Cell::new(false) };
    static NATIVE_HTTP_SERVER_USED: Cell<bool> = const { Cell::new(false) };
    /// The module being lowered has an `upgrade`/`connect` listener rewritten for the native server
    /// (`rewrite_native_upgrade_listeners`), so its servers must stay native.
    static UPGRADE_LISTENER_REWRITTEN: Cell<bool> = const { Cell::new(false) };
}

/// Lower every `node:http` `createServer` to the JS server. The CLI's retry for a program the native
/// server cannot express (a missing member of its request/response records).
pub fn set_js_http_server(enabled: bool) {
    JS_HTTP_SERVER.with(|flag| flag.set(enabled));
}

pub(crate) fn js_http_server() -> bool {
    JS_HTTP_SERVER.with(Cell::get)
}

/// Whether the last lowerings since this was last asked built a native `node:http` server.
pub fn take_native_http_server_used() -> bool {
    NATIVE_HTTP_SERVER_USED.with(|flag| flag.replace(false))
}

pub(crate) fn native_timers() -> bool {
    NATIVE_TIMERS.with(Cell::get)
}

use crate::{
    BinOp, DynamicBackend, DynamicSignature, FfiAggregateAbi, FfiCallingConvention, FfiErrorAbi,
    FfiOwnership, FfiSignature, FfiStringAbi, FnLocs, HirExpr, HirFunction, HirInitStep, HirLit,
    HirOptionalMask, HirParam, HirProgram, HirStmt, HirType, NonArrowThisAccess, SourceLoc, Symbol,
};

type LoweredBinding = (Symbol, HirType, HirExpr);

fn dynamic_symbol(name: &str) -> Option<(DynamicBackend, String)> {
    let (backend, hex) = name
        .strip_prefix("__thaw_typed_jit_")
        .map(|hex| (DynamicBackend::Jit, hex))
        .or_else(|| {
            name.strip_prefix("__thaw_typed_tjs_")
                .map(|hex| (DynamicBackend::ThawJs, hex))
        })
        .or_else(|| {
            name.strip_prefix("__thaw_typed_napi_")
                .map(|hex| (DynamicBackend::Napi, hex))
        })?;
    let hex = match hex.split_once("__arity_") {
        Some((hex, arity)) if arity.parse::<usize>().is_ok() => hex,
        Some(_) => return None,
        None => hex,
    };
    let hex = hex.strip_suffix("__generic_rest").unwrap_or(hex);
    // Distinguishes two ambient declarations that must decode to the
    // *same* runtime symbol (so both dispatch through the one real JS
    // function at the far end) but need different Rust/LLVM-level names
    // because their parameter/return types genuinely differ -- real
    // example: `ms`'s two overloads, `(value: number, options?): string`
    // and `(value: string): number`, both really just `ms`. Purely a
    // disambiguator for thaw-hir's own declaration table; stripped
    // before hex-decoding and carries no meaning afterward.
    let hex = match hex.rsplit_once("__overload_") {
        Some((hex, overload))
            if !overload.is_empty() && overload.bytes().all(|b| b.is_ascii_digit()) =>
        {
            hex
        }
        _ => hex,
    };
    if hex.len() % 2 != 0 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes)
        .ok()
        .map(|symbol| (backend, symbol))
}

/// `dynamic_symbol`, also for the typed wrapper (`__thaw_typed_wrapper_tjs_<hex>`) the bridge generates around a thaw-js
/// function: it names the same real JS function.
fn dynamic_or_wrapper_symbol(name: &str) -> Option<(DynamicBackend, String)> {
    dynamic_symbol(name).or_else(|| {
        let hex = name.strip_prefix("__thaw_typed_wrapper_tjs_")?;
        dynamic_symbol(&format!("__thaw_typed_tjs_{hex}"))
    })
}

/// The `node:*` symbol behind a bare reference to a builtin's typed wrapper (see `dynamic_or_wrapper_symbol`).
fn builtin_wrapper_reference(value: &HirExpr) -> Option<String> {
    match value {
        HirExpr::FunctionRef(name, ..) if name.starts_with("__thaw_typed_wrapper_tjs_") => {
            dynamic_or_wrapper_symbol(name)
                .map(|(_, symbol)| symbol)
                .filter(|symbol| symbol.starts_with("node:"))
        }
        HirExpr::TypedClosure(_, inner) => builtin_wrapper_reference(inner),
        HirExpr::Call(callee, args) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_closure_alias") => {
            args.get(1).and_then(builtin_wrapper_reference)
        }
        _ => None,
    }
}

/// Module values (`__thaw_value_<pkg>_<Class>`) that are JS-realm classes, mapped to their `<pkg>::<Class>` key.
/// A program that uses such a class as a value (`Transform.prototype`) binds `extends Transform` to the value
/// local instead of the constructor symbol; this table lets the class layout still recognise the base.
static JS_CLASS_VALUE_ALIASES: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Records that the module value `local` is the JS-realm class `key` (`<pkg>::<Class>`).
pub fn note_js_class_value_alias(local: &str, key: &str) {
    if let Ok(mut aliases) = JS_CLASS_VALUE_ALIASES.lock() {
        aliases.insert(local.to_string(), key.to_string());
    }
}

/// The `<pkg>::<Class>` key of the JS-realm class whose simple name is `simple`, when exactly one is known.
pub(crate) fn js_class_value_key(simple: &str) -> Option<String> {
    let aliases = JS_CLASS_VALUE_ALIASES.lock().ok()?;
    let mut found = aliases.iter().filter(|(_, key)| {
        key.rsplit_once("::")
            .is_some_and(|(_, name)| name == simple)
    });
    let (_, key) = found.next()?;
    found.next().is_none().then(|| key.clone())
}

/// The live-class key (`<pkg>::<Class>`) an imported class is read through, when `name` is a
/// class's generated constructor: `__thaw_class_ctor_<hex of "$new$pkg::Class">` (a JS-realm class
/// reached through its dispatcher) or a typed `$new$` symbol with optional `$overload`/`$arity` suffixes.
pub(crate) fn imported_class_key(name: &str) -> Option<String> {
    // A hoisted `extends <value>` expression: the key names the global holding the base class.
    if name.starts_with(CLASS_BASE_GLOBAL_PREFIX) {
        return Some(format!("{VALUE_BASE_KEY_PREFIX}{name}"));
    }
    let bare = name
        .strip_prefix("__thawmod")
        .and_then(|rest| rest.split_once('_'))
        .filter(|(digits, _)| digits.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(name, |(_, original)| original);
    if let Some(key) = JS_CLASS_VALUE_ALIASES
        .lock()
        .ok()
        .and_then(|aliases| aliases.get(bare).cloned())
    {
        return Some(key);
    }
    let name = match name
        .strip_prefix("__thawmod")
        .and_then(|rest| rest.split_once('_'))
    {
        Some((digits, original)) if digits.bytes().all(|byte| byte.is_ascii_digit()) => original,
        _ => name,
    };
    let symbol = match name.strip_prefix("__thaw_class_ctor_") {
        Some(hex) => {
            let bytes = (0..hex.len() / 2)
                .map(|index| u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok())
                .collect::<Option<Vec<_>>>()?;
            String::from_utf8(bytes).ok()?
        }
        None => dynamic_symbol(name)?.1,
    };
    let rest = symbol.strip_prefix("$new$")?;
    let rest = rest
        .rsplit_once("$overload")
        .map_or(rest, |(class, _)| class);
    let rest = rest.rsplit_once("$arity").map_or(rest, |(class, _)| class);
    // a package class is `pkg::Class`; an `Intl` constructor is the global `Intl.X`
    (rest.contains("::") || rest.starts_with("Intl.")).then(|| rest.to_string())
}

fn ordinary_js_typed_symbol(name: &str) -> Option<String> {
    let (backend, symbol) = dynamic_symbol(name)?;
    // A thaw-js plain function is the same kind of function value: reference parameters become
    // live `Json` views (see `js_function_value_type`) instead of by-value copies.
    // ponytail: arity/overload-expanded shims (optional parameters) keep the by-value path.
    (backend == DynamicBackend::ThawJs
        && !symbol.starts_with('$')
        && !name.contains("__arity_")
        && !name.contains("__overload_"))
    .then_some(symbol)
}

/// Signature info needed to type calls to other top-level functions during
/// lowering, collected in a pre-pass over the whole module before any
/// function body is lowered (so forward references and mutual calls work).
#[derive(Clone)]
struct FnSignature {
    /// Ordered source-level callable declarations attached to this physical implementation.
    public_overloads: Vec<HirType>,
    params: Vec<HirType>,
    variadic: Option<HirType>,
    native_rest: Option<HirType>,
    abstract_class_constructor: bool,
    ret: HirType,
    is_async: bool,
    returns_sparse_array: bool,
    /// Whether a native class method observes its call-site `this` value.
    /// This distinguishes safely extractable methods from methods that need
    /// the dedicated unbound-method ABI rather than an ordinary closure.
    uses_this: bool,
    /// A function declared with no body (`declare function foo(...): T;`,
    /// or the same syntax without `declare` in a regular `.ts` file --
    /// SWC represents both identically, `body: None`). See
    /// docs/design/bridge.md section 6: calls to these lower to
    /// `HirExpr::FfiCall`, not `HirExpr::Call`.
    is_extern: bool,
    source_range: (u32, u32),
    /// `length` a plain top-level function declaration reports; `None` for every
    /// other signature (arrows, classes, methods, specializations), which stay
    /// rejected when read as `.length`.
    source_length: Option<usize>,
    /// Original class declaring an accessor; inherited signature clones keep this owner.
    accessor_owner: Option<Symbol>,
    generic_type_params: Vec<Symbol>,
    generic_type_constraints: Vec<Option<Box<TsType>>>,
    generic_type_defaults: Vec<Option<Box<TsType>>>,
    generic_param_patterns: Vec<GenericTypePattern>,
    generic_param_optional: Vec<bool>,
    /// Source syntax that allows omission, indexed in the physical ABI.
    source_omittable: HirOptionalMask,
    /// Generic top-level explicit `this` metadata, when it can be represented
    /// by the generic matcher. `LegacyUnmatched` preserves accepted physical
    /// receiver annotations that the pattern grammar cannot express.
    generic_this_pattern: Option<GenericReceiverPattern>,
    generic_return_type: Option<Box<TsType>>,
    type_predicate: Option<(usize, GenericTypePattern, bool)>,
    /// The return type's own `GenericTypePattern`, when the type
    /// parameters used to build `generic_param_patterns` also cover it --
    /// used only as a *fallback* source for inferring a type parameter a
    /// call's arguments never mention at all (e.g. `nanoid<Type extends
    /// string>(size?: number): Type`, where `Type` appears solely in the
    /// return position), matched against a call site's own contextual
    /// expected type (see `infer_generic_type_tuple` and
    /// `lower_expr_with_expected_type`). `None` wherever this isn't
    /// computed (every signature but a plain top-level function
    /// declaration's, for now) -- inference simply never gets this extra
    /// source there, same as before this existed.
    generic_return_pattern: Option<GenericTypePattern>,
}

fn expression_is_statically_sparse_array(
    expression: &Expr,
    sparse_bindings: &HashSet<String>,
) -> bool {
    match expression {
        Expr::Ident(identifier) => sparse_bindings.contains(identifier.sym.as_ref()),
        Expr::Array(array) => array.elems.iter().any(|element| {
            element.as_ref().is_none_or(|element| {
                element.spread.is_some()
                    && expression_is_statically_sparse_array(&element.expr, sparse_bindings)
            })
        }),
        Expr::Call(call) => match call.callee.as_expr().map(Box::as_ref) {
            Some(Expr::Member(member))
                if matches!(
                    &member.prop,
                    MemberProp::Ident(property)
                        if matches!(property.sym.as_ref(), "slice" | "concat" | "map")
                ) =>
            {
                expression_is_statically_sparse_array(&member.obj, sparse_bindings)
            }
            _ => false,
        },
        Expr::Cond(conditional) => {
            expression_is_statically_sparse_array(&conditional.cons, sparse_bindings)
                || expression_is_statically_sparse_array(&conditional.alt, sparse_bindings)
        }
        Expr::Paren(paren) => expression_is_statically_sparse_array(&paren.expr, sparse_bindings),
        Expr::TsAs(assertion) => {
            expression_is_statically_sparse_array(&assertion.expr, sparse_bindings)
        }
        Expr::TsSatisfies(assertion) => {
            expression_is_statically_sparse_array(&assertion.expr, sparse_bindings)
        }
        Expr::TsNonNull(assertion) => {
            expression_is_statically_sparse_array(&assertion.expr, sparse_bindings)
        }
        _ => false,
    }
}

fn statements_return_sparse_array(statements: &[Stmt]) -> bool {
    #[derive(Default)]
    struct SparseReturnVisitor {
        found: bool,
        sparse_bindings: HashSet<String>,
    }

    impl Visit for SparseReturnVisitor {
        fn visit_var_declarator(&mut self, declarator: &swc_ecma_ast::VarDeclarator) {
            if let (Pat::Ident(binding), Some(initializer)) = (&declarator.name, &declarator.init) {
                if expression_is_statically_sparse_array(initializer, &self.sparse_bindings) {
                    self.sparse_bindings.insert(binding.id.sym.to_string());
                }
            }
        }

        fn visit_return_stmt(&mut self, statement: &swc_ecma_ast::ReturnStmt) {
            self.found |= statement.arg.as_deref().is_some_and(|expression| {
                expression_is_statically_sparse_array(expression, &self.sparse_bindings)
            });
        }

        fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
        fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
    }

    let mut visitor = SparseReturnVisitor::default();
    statements.visit_with(&mut visitor);
    visitor.found
}

fn function_returns_sparse_array(function: &swc_ecma_ast::Function) -> bool {
    function
        .body
        .as_ref()
        .is_some_and(|body| statements_return_sparse_array(&body.stmts))
}

fn arrow_returns_sparse_array(arrow: &swc_ecma_ast::ArrowExpr) -> bool {
    match arrow.body.as_ref() {
        ArrowFunctionBody::Expr(expression) => {
            expression_is_statically_sparse_array(expression, &HashSet::new())
        }
        ArrowFunctionBody::FunctionBody(body) => statements_return_sparse_array(&body.stmts),
    }
}

#[derive(Clone)]
struct NativeMethodValue {
    symbol: Symbol,
    receiver: Option<HirType>,
}

#[derive(Default)]
struct ThisUseCollector {
    found: bool,
}

impl Visit for ThisUseCollector {
    fn visit_this_expr(&mut self, _: &swc_ecma_ast::ThisExpr) {
        self.found = true;
    }
}

/// The symbol of the dynamic-receiver body of a declared function with a typed `this`.
fn receiver_variant_symbol(name: &str) -> Symbol {
    format!("{name}__thaw_receiver")
}

fn function_uses_this(function: &swc_ecma_ast::Function) -> bool {
    let mut collector = ThisUseCollector::default();
    function.visit_with(&mut collector);
    collector.found
}

struct IdentifierUseCollector<'a> {
    name: &'a str,
    found: bool,
}

impl Visit for IdentifierUseCollector<'_> {
    fn visit_ident(&mut self, identifier: &swc_ecma_ast::Ident) {
        if identifier.sym == *self.name {
            self.found = true;
        }
    }

    fn visit_labeled_stmt(&mut self, statement: &swc_ecma_ast::LabeledStmt) {
        statement.body.visit_with(self);
    }

    fn visit_break_stmt(&mut self, _: &swc_ecma_ast::BreakStmt) {}

    fn visit_continue_stmt(&mut self, _: &swc_ecma_ast::ContinueStmt) {}
}

/// Whether a function body has a `return <value>` of its own (nested functions, arrows and classes have theirs).
struct ValueReturnCollector {
    found: bool,
}

impl Visit for ValueReturnCollector {
    fn visit_return_stmt(&mut self, statement: &swc_ecma_ast::ReturnStmt) {
        self.found |= statement.arg.is_some();
    }

    fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}

    fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}

    fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
}

fn function_body_returns_a_value(body: &swc_ecma_ast::FunctionBody) -> bool {
    let mut collector = ValueReturnCollector { found: false };
    body.visit_with(&mut collector);
    collector.found
}

fn named_function_is_recursive(expression: &swc_ecma_ast::FnExpr) -> bool {
    let Some(name) = &expression.ident else {
        return false;
    };
    let Some(body) = &expression.function.body else {
        return false;
    };
    let mut collector = IdentifierUseCollector {
        name: name.sym.as_ref(),
        found: false,
    };
    body.visit_with(&mut collector);
    collector.found
}

#[derive(Clone, Debug, PartialEq)]
enum GenericTypePattern {
    Variable(Symbol),
    Concrete(HirType),
    Array(Box<GenericTypePattern>),
    Promise(Box<GenericTypePattern>),
    Optional(Box<GenericTypePattern>),
    Awaited(Box<GenericTypePattern>),
    NonNullable(Box<GenericTypePattern>),
    Partial(Box<GenericTypePattern>),
    Required(Box<GenericTypePattern>),
    Record(Vec<Symbol>, Box<GenericTypePattern>),
    Pick(Box<GenericTypePattern>, Vec<Symbol>),
    Omit(Box<GenericTypePattern>, Vec<Symbol>),
    IndexedAccess(Box<GenericTypePattern>, GenericIndexKeys),
    Dictionary(Box<GenericTypePattern>),
    Object(Vec<(Symbol, GenericTypePattern)>),
    Function(
        Vec<GenericTypePattern>,
        Vec<bool>,
        Option<Box<GenericTypePattern>>,
        Box<GenericTypePattern>,
    ),
}

#[derive(Clone, Debug, PartialEq)]
enum GenericReceiverPattern {
    Pattern(GenericTypePattern),
    LegacyUnmatched,
}

#[derive(Clone, Debug, PartialEq)]
enum GenericIndexKeys {
    Finite(Vec<Symbol>),
    Variable(Symbol),
}

#[derive(PartialEq)]
struct GenericClassMethodShape {
    parameters: Vec<GenericTypePattern>,
    optional: Vec<bool>,
    rest: bool,
    result: GenericTypePattern,
    constraints: Vec<Option<GenericTypePattern>>,
    defaults: Vec<Option<GenericTypePattern>>,
    is_async: bool,
}

#[derive(Clone)]
enum CallConstraint {
    Parameter(Symbol, usize, HirType, (u32, u32)),
    Generic(Symbol, Vec<HirType>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRange {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerDiagnostic {
    pub message: String,
    pub range: Option<SourceRange>,
}

impl fmt::Display for LowerDiagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.range {
            Some(range) => write!(
                formatter,
                "{}:{}:{}: {}",
                range.file, range.line, range.column, self.message
            ),
            None => formatter.write_str(&self.message),
        }
    }
}

impl std::error::Error for LowerDiagnostic {}

/// Structured companion to [`lower_module`]. Existing callers can keep the
/// string API, while CLI/tooling callers get a stable message plus a source
/// range resolved through the parser's `SourceMap`.
pub fn lower_module_with_source_map(
    module: &Module,
    source_map: &SourceMap,
    file_name: impl Into<String>,
) -> Result<HirProgram, LowerDiagnostic> {
    lower_module(module).map_err(|raw| {
        let file = file_name.into();
        let Some((message, bytes)) = raw.rsplit_once(" at bytes ") else {
            return LowerDiagnostic {
                message: raw,
                range: None,
            };
        };
        let Some((lo, hi)) = bytes.split_once("..") else {
            return LowerDiagnostic {
                message: raw,
                range: None,
            };
        };
        let (Ok(lo), Ok(hi)) = (lo.parse::<u32>(), hi.parse::<u32>()) else {
            return LowerDiagnostic {
                message: raw,
                range: None,
            };
        };
        let start = source_map.lookup_char_pos(BytePos(lo));
        let end = source_map.lookup_char_pos(BytePos(hi));
        LowerDiagnostic {
            message: message.to_string(),
            range: Some(SourceRange {
                file,
                line: start.line,
                column: start.col_display + 1,
                end_line: end.line,
                end_column: end.col_display + 1,
            }),
        }
    })
}

include!("lower/normalize.rs");

include!("lower/classes/normalization.rs");
include!("lower/classes/escaping_locals.rs");
include!("lower/classes/mixins.rs");
include!("lower/classes/local_classes.rs");
include!("lower/classes/intl_number_format.rs");
include!("lower/classes/capture_lift.rs");
include!("lower/classes/implicit_fields.rs");
include!("lower/classes/index_store.rs");
include!("lower/classes/generic_classes.rs");
include!("lower/classes/generic_methods.rs");

include!("lower/module/helpers.rs");
include!("lower/module/js_base.rs");
include!("lower/module/class_init.rs");
include!("lower/module/classes.rs");
include!("lower/module/pipeline.rs");
include!("lower/module/globals.rs");

include!("lower/implicit_any.rs");
include!("lower/implicit_any_init.rs");
include!("lower/types.rs");

include!("lower/metadata.rs");

include!("lower/interfaces.rs");

include!("lower/generators.rs");

include!("lower/declarations.rs");

include!("lower/type_resolution.rs");

include!("lower/control_flow.rs");
include!("lower/bytes_erasure.rs");

include!("lower/context.rs");
include!("lower/storage.rs");
include!("lower/calls.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/statements/context.rs");
include!("lower/statements/narrowing.rs");
include!("lower/statements/lowering.rs");
include!("lower/statements/declarations.rs");
include!("lower/statements/var_hoist.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/destructuring.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/inference/coercions.rs");
include!("lower/inference/properties.rs");
include!("lower/inference/callables.rs");
include!("lower/inference/types.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/expressions/coercions.rs");
include!("lower/expressions/lowering.rs");
include!("lower/expressions/functions.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/promises.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/objects.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/assignments/targets.rs");
include!("lower/assignments/lowering.rs");
include!("lower/assignments/updates.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/arrays/support.rs");
include!("lower/arrays/transformations.rs");
include!("lower/arrays/operations.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/invocations/static_builtins.rs");
include!("lower/invocations/instance_builtins.rs");
include!("lower/invocations/promises.rs");

include!("lower/invocations.rs");

impl<'a> FnLowerer<'a> {}

include!("lower/generic_calls.rs");

pub mod platform_globals;
use platform_globals::{platform_global, DYNAMIC_NEW_CTORS, DYNAMIC_OPAQUE_CTORS, TYPE_ONLY_NAMES};

#[cfg(test)]
mod tests;
