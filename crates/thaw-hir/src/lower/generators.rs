#[derive(Clone)]
enum GeneratorTerm {
    Next(usize),
    Branch(HirExpr, usize, usize),
    Yield(HirStmt, usize),
    Done,
}

struct GeneratorBlock {
    statements: Vec<HirStmt>,
    term: GeneratorTerm,
    handler: Option<GeneratorHandler>,
    cancel_target: usize,
    forwards_control: bool,
}

#[derive(Clone)]
struct GeneratorHandler {
    binding: String,
    entry: usize,
    parent: Option<Box<GeneratorHandler>>,
}

struct GeneratorStateMachine<'a> {
    values: &'a str,
    finalizers: &'a HashMap<Symbol, Vec<HirStmt>>,
    blocks: Vec<GeneratorBlock>,
    locals: Vec<HirStmt>,
    loop_depth: u32,
    iteration_locals: Vec<Symbol>,
}

impl<'a> GeneratorStateMachine<'a> {
    fn new(values: &'a str, finalizers: &'a HashMap<Symbol, Vec<HirStmt>>) -> Self {
        Self {
            values,
            finalizers,
            blocks: Vec::new(),
            locals: Vec::new(),
            loop_depth: 0,
            iteration_locals: Vec::new(),
        }
    }

    fn block(
        &mut self,
        statements: Vec<HirStmt>,
        term: GeneratorTerm,
        handler: Option<GeneratorHandler>,
        cancel_target: usize,
    ) -> usize {
        let id = self.blocks.len();
        self.blocks.push(GeneratorBlock {
            statements,
            term,
            handler,
            cancel_target,
            forwards_control: false,
        });
        id
    }

    fn sequence(
        &mut self,
        statements: &[HirStmt],
        continuation: usize,
        break_target: Option<usize>,
        continue_target: Option<usize>,
        handler: Option<GeneratorHandler>,
        cancel_target: usize,
    ) -> Option<usize> {
        let mut next = continuation;
        for statement in statements.iter().rev() {
            next = self.statement(
                statement,
                next,
                break_target,
                continue_target,
                handler.clone(),
                cancel_target,
            )?;
        }
        Some(next)
    }

    fn statement(
        &mut self,
        statement: &HirStmt,
        continuation: usize,
        break_target: Option<usize>,
        continue_target: Option<usize>,
        handler: Option<GeneratorHandler>,
        cancel_target: usize,
    ) -> Option<usize> {
        match statement {
            HirStmt::Let(name, ty, value) => {
                self.locals.push(HirStmt::Let(
                    name.clone(),
                    ty.clone(),
                    generator_placeholder(ty)?,
                ));
                if self.loop_depth > 0 {
                    self.iteration_locals.push(name.clone());
                }
                Some(self.block(
                    vec![HirStmt::Expr(HirExpr::Assign(
                        name.clone(),
                        Box::new(value.clone()),
                    ))],
                    GeneratorTerm::Next(continuation),
                    handler,
                    cancel_target,
                ))
            }
            HirStmt::If(condition, then_body, else_body) => {
                let then_entry = self.sequence(
                    then_body,
                    continuation,
                    break_target,
                    continue_target,
                    handler.clone(),
                    cancel_target,
                )?;
                let else_entry = self.sequence(
                    else_body,
                    continuation,
                    break_target,
                    continue_target,
                    handler.clone(),
                    cancel_target,
                )?;
                Some(self.block(
                    Vec::new(),
                    GeneratorTerm::Branch(condition.clone(), then_entry, else_entry),
                    handler,
                    cancel_target,
                ))
            }
            HirStmt::While(condition, body) => {
                let first_block = self.blocks.len();
                let forwards_control = body.iter().any(|statement| {
                    matches!(statement, HirStmt::Let(name, _, _) if name.starts_with("__thaw_yield_delegate_chunk_"))
                });
                let suspends = body.iter().any(stmt_contains_await);
                let condition_id = self.block(
                    Vec::new(),
                    GeneratorTerm::Done,
                    handler.clone(),
                    cancel_target,
                );
                self.loop_depth += 1;
                let body_entry = self.sequence(
                    body,
                    condition_id,
                    Some(continuation),
                    Some(condition_id),
                    handler.clone(),
                    cancel_target,
                );
                self.loop_depth -= 1;
                let body_entry = body_entry?;
                self.blocks[condition_id].term =
                    GeneratorTerm::Branch(condition.clone(), body_entry, continuation);
                if forwards_control {
                    for block in &mut self.blocks[first_block..] {
                        block.forwards_control = !(suspends
                            && matches!(
                                block.term,
                                GeneratorTerm::Next(next) if next == continuation
                            ));
                    }
                }
                Some(condition_id)
            }
            HirStmt::Break => Some(self.block(
                Vec::new(),
                GeneratorTerm::Next(break_target?),
                handler,
                cancel_target,
            )),
            HirStmt::Continue => Some(self.block(
                Vec::new(),
                GeneratorTerm::Next(continue_target?),
                handler,
                cancel_target,
            )),
            HirStmt::Return(_) => Some(self.block(
                Vec::new(),
                GeneratorTerm::Done,
                handler,
                cancel_target,
            )),
            HirStmt::Finally(body, suspended) => {
                let mut active = handler.clone();
                for _ in 0..*suspended {
                    active = active.and_then(|item| item.parent.map(|parent| *parent));
                    // `active` is restored by the caller after this sequence.
                }
                self.sequence(
                    body, continuation, break_target, continue_target,
                    active, cancel_target,
                )
            }
            HirStmt::Try(try_body, catch_name, catch_body, _) => {
                self.locals.push(HirStmt::Let(
                    catch_name.clone(),
                    HirType::Str,
                    HirExpr::Lit(HirLit::Str(String::new())),
                ));
                let nested_cancel = match self.finalizers.get(catch_name) {
                    Some(finalizer) => self.sequence(
                        finalizer,
                        cancel_target,
                        break_target,
                        continue_target,
                        handler.clone(),
                        cancel_target,
                    )?,
                    None => cancel_target,
                };
                let catch_entry = self.sequence(
                    catch_body,
                    continuation,
                    break_target,
                    continue_target,
                    handler.clone(),
                    nested_cancel,
                )?;
                self.sequence(
                    try_body,
                    continuation,
                    break_target,
                    continue_target,
                    Some(GeneratorHandler {
                        binding: catch_name.clone(),
                        entry: catch_entry,
                        parent: handler.map(Box::new),
                    }),
                    nested_cancel,
                )
            }
            HirStmt::BreakDepth(_) | HirStmt::ContinueDepth(_) => None,
            other if generator_emits_value(other, self.values) => {
                let resume = self.block(
                    Vec::new(),
                    GeneratorTerm::Next(continuation),
                    handler.clone(),
                    cancel_target,
                );
                Some(self.block(
                    Vec::new(),
                    GeneratorTerm::Yield(other.clone(), resume),
                    handler,
                    cancel_target,
                ))
            }
            other => Some(self.block(
                vec![other.clone()],
                GeneratorTerm::Next(continuation),
                handler,
                cancel_target,
            )),
        }
    }
}

/// Whether `ty` is thaw's own internal generator-producer ABI -- a
/// plain `HirType::Function`, no dedicated `HirType` variant of its
/// own, recognized structurally by its fixed parameter shape
/// (`(resumePoint: i64, closeSignal: str, ...)`, 6 params total).
/// Shared between `Stmt::ForOf` (`statements/lowering.rs`, which reads
/// this signature to drive its own batching/close-on-exit generator
/// consumption) and `coerce_to_declared`'s `Json`-target branch
/// (`inference/coercions.rs`, which needs to reject coercing a
/// generator to `any` *before* it falls into the generic
/// native-closure-to-`JsValue` wrapping path -- that path has no way
/// to expose this internal ABI's `i64` resume-point parameter to real
/// JS code, and previously failed confusingly deep inside dynamic-call
/// argument decoding, "unsupported dynamic result value I64", instead
/// of at the coercion itself).
pub(crate) fn is_generator_producer_type(ty: &HirType) -> bool {
    let HirType::Function(params, _) = ty else {
        return false;
    };
    params.len() == 6 && params[0] == HirType::I64 && params[1] == HirType::Json
}

/// Whether `ty` is, or contains, an internal generator-producer function type.
pub(crate) fn hir_type_mentions_generator(ty: &HirType) -> bool {
    match ty {
        _ if is_generator_producer_type(ty) => true,
        HirType::Array(element) | HirType::Optional(element) | HirType::Nullable(element) => {
            hir_type_mentions_generator(element)
        }
        HirType::Function(params, result) => {
            params.iter().any(hir_type_mentions_generator) || hir_type_mentions_generator(result)
        }
        HirType::Tuple(elements) | HirType::Union(elements) => {
            elements.iter().any(hir_type_mentions_generator)
        }
        HirType::Object(fields) => fields.iter().any(|(_, field)| hir_type_mentions_generator(field)),
        _ => false,
    }
}

fn generator_emits_value(statement: &HirStmt, values: &str) -> bool {
    match statement {
        HirStmt::Expr(HirExpr::Call(callee, arguments)) => {
            matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_array_push")
                && matches!(arguments.first(), Some(HirExpr::Var(name)) if name == values)
        }
        HirStmt::Expr(HirExpr::Assign(name, value)) if name == values => {
            matches!(value.as_ref(), HirExpr::ArrayConcat(..))
        }
        _ => false,
    }
}

fn generator_statements_emit_value(statements: &[HirStmt], values: &str) -> bool {
    statements.iter().any(|statement| {
        generator_emits_value(statement, values)
            || match statement {
                HirStmt::If(_, then_body, else_body) => {
                    generator_statements_emit_value(then_body, values)
                        || generator_statements_emit_value(else_body, values)
                }
                HirStmt::While(_, body) => generator_statements_emit_value(body, values),
                HirStmt::Try(try_body, _, catch_body, _) => {
                    generator_statements_emit_value(try_body, values)
                        || generator_statements_emit_value(catch_body, values)
                }
                HirStmt::Finally(body, _) => generator_statements_emit_value(body, values),
                _ => false,
            }
    })
}

fn statements_return_early(statements: &[HirStmt]) -> bool {
    statements.iter().any(|statement| match statement {
        HirStmt::Return(_) => true,
        HirStmt::If(_, then_body, else_body) => {
            statements_return_early(then_body) || statements_return_early(else_body)
        }
        HirStmt::While(_, body) | HirStmt::Finally(body, _) => statements_return_early(body),
        HirStmt::Try(body, _, catch_body, _) => {
            statements_return_early(body) || statements_return_early(catch_body)
        }
        _ => false,
    })
}

/// A `for`/`for await` over a generator source is lowered as an immediately called lambda that owns the source
/// producer. A `yield` inside it cannot suspend the enclosing generator's state machine, so a loop that emits
/// values and never returns early is spliced back into the generator body (the producer becomes a local).
pub(crate) fn inline_generator_loops(statements: Vec<HirStmt>, values: &str) -> Vec<HirStmt> {
    let mut out = Vec::with_capacity(statements.len());
    for statement in statements {
        let inlinable = match &statement {
            HirStmt::Expr(HirExpr::AwaitPromise(call, _)) => inlinable_loop_call(call, values),
            HirStmt::Expr(call) => inlinable_loop_call(call, values),
            _ => false,
        };
        match statement {
            HirStmt::Expr(expr) if inlinable => {
                let call = match expr {
                    HirExpr::AwaitPromise(call, _) => *call,
                    call => call,
                };
                let HirExpr::Call(callee, mut args) = call else { unreachable!() };
                let HirExpr::Lambda(_, mut params, _, body) = *callee else { unreachable!() };
                let HirExpr::Block(mut inner) = *body else { unreachable!() };
                if matches!(inner.last(), Some(HirStmt::Return(None))) {
                    inner.pop();
                }
                let param = params.remove(0);
                out.push(HirStmt::Let(param.name, param.ty, args.remove(0)));
                out.extend(inline_generator_loops(inner, values));
            }
            HirStmt::If(condition, then_body, else_body) => out.push(HirStmt::If(
                condition,
                inline_generator_loops(then_body, values),
                inline_generator_loops(else_body, values),
            )),
            HirStmt::While(condition, body) => {
                out.push(HirStmt::While(condition, inline_generator_loops(body, values)))
            }
            HirStmt::Try(body, name, catch_body, finally) => out.push(HirStmt::Try(
                inline_generator_loops(body, values),
                name,
                inline_generator_loops(catch_body, values),
                finally,
            )),
            other => out.push(other),
        }
    }
    out
}

fn inlinable_loop_call(call: &HirExpr, values: &str) -> bool {
    let HirExpr::Call(callee, args) = call else { return false };
    let HirExpr::Lambda(_, params, _, body) = callee.as_ref() else { return false };
    let HirExpr::Block(inner) = body.as_ref() else { return false };
    args.len() == 1
        && params.len() == 1
        && generator_statements_emit_value(inner, values)
        && !statements_return_early(&inner[..inner.len().saturating_sub(1)])
}

fn generator_placeholder(ty: &HirType) -> Option<HirExpr> {
    Some(match ty {
        HirType::F64 => HirExpr::Lit(HirLit::F64(0.0)),
        HirType::I64 => HirExpr::Lit(HirLit::I64(0)),
        HirType::BigInt => HirExpr::Lit(HirLit::BigInt("0".into())),
        HirType::Bool => HirExpr::Lit(HirLit::Bool(false)),
        HirType::Str => HirExpr::Lit(HirLit::Str(String::new())),
        HirType::Array(_) => HirExpr::ArrayLit(Vec::new()),
        HirType::Tuple(elements) => HirExpr::ArrayLit(
            elements
                .iter()
                .map(generator_placeholder)
                .collect::<Option<Vec<_>>>()?,
        ),
        HirType::Object(fields) => HirExpr::ObjectLit(
            fields
                .iter()
                .map(|(name, ty)| Some((name.clone(), generator_placeholder(ty)?)))
                .collect::<Option<Vec<_>>>()?,
        ),
        HirType::Optional(value) => HirExpr::OptionalNone(value.as_ref().clone()),
        HirType::Nullable(value) => HirExpr::NullableNone(value.as_ref().clone()),
        HirType::Nullish(value) => HirExpr::NullishUndefined(value.as_ref().clone()),
        HirType::Union(elements) => HirExpr::UnionInject(
            Box::new(generator_placeholder(elements.first()?)?),
            0,
            elements.clone(),
        ),
        HirType::Undefined => HirExpr::Lit(HirLit::Undefined),
        HirType::Null => HirExpr::Lit(HirLit::Null),
        // An absent function value is the undefined (null) function pointer.
        HirType::Function(..) | HirType::CallableFunction(..) => HirExpr::OptionalValue(
            Box::new(HirExpr::OptionalNone(ty.clone())), ty.clone(),
        ),
        // A dynamic local is `undefined` until its declaration runs.
        HirType::Json => HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new()),
        HirType::Dictionary(element) => HirExpr::JsonObjectLit(Vec::new(), element.as_ref().clone()),
        // A caught-exception carrier member: an empty pending native slot is
        // the inert initial value (it is only read after a throw publishes one).
        HirType::NativeException => HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_pending_exception_native".into())),
            Vec::new(),
        ),
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_generator_state_machine(
    statements: &[HirStmt],
    finalizers: &HashMap<Symbol, Vec<HirStmt>>,
    values: &str,
    state: &str,
    control: &str,
    error_throw: &[HirStmt],
    initialized: &str,
    returns: &str,
    return_request: &str,
    pending_return: Option<&str>,
    pending_control: &str,
    suspends: bool,
    forced_return: &str,
) -> Option<(usize, Vec<HirStmt>, Vec<HirStmt>, Vec<Symbol>)> {
    let mut machine = GeneratorStateMachine::new(values, finalizers);
    let done = machine.block(Vec::new(), GeneratorTerm::Done, None, 0);
    let entry = machine.sequence(statements, done, None, None, None, done)?;
    let delegates = suspends && machine.blocks.iter().any(|block| block.forwards_control);
    let cancel_dispatch = machine.blocks.iter().enumerate().rev().fold(
        Vec::new(),
        |otherwise, (id, block)| {
            vec![HirStmt::If(
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Var(state.into())),
                    Box::new(HirExpr::Lit(HirLit::F64(id as f64))),
                ),
                if block.forwards_control {
                    Vec::new()
                } else {
                    vec![
                        HirStmt::Expr(HirExpr::Assign(
                            control.into(),
                            Box::new(HirExpr::Lit(HirLit::I64(0))),
                        )),
                        generator_set_state(state, block.cancel_target),
                    ]
                },
                otherwise,
            )]
        },
    );
    let mut dispatch = Vec::with_capacity(machine.blocks.len());
    for (id, block) in machine.blocks.into_iter().enumerate() {
        let cancel_target = block.cancel_target;
        let mut selected = block.statements;
        match block.term {
            GeneratorTerm::Next(next) => {
                selected.push(generator_set_state(state, next));
                selected.push(HirStmt::Continue);
            }
            GeneratorTerm::Branch(condition, then_id, else_id) => {
                selected.push(HirStmt::If(
                    condition,
                    vec![generator_set_state(state, then_id)],
                    vec![generator_set_state(state, else_id)],
                ));
                selected.push(HirStmt::Continue);
            }
            GeneratorTerm::Yield(value, next) => {
                if let Some(pending_return) = pending_return {
                    selected.push(generator_transfer_return(
                        return_request,
                        pending_return,
                    ));
                }
                selected.push(value);
                selected.push(generator_set_state(state, next));
                selected.push(HirStmt::Return(Some(HirExpr::Var(values.into()))));
            }
            GeneratorTerm::Done => {
                if let Some(pending_return) = pending_return {
                    selected.push(generator_transfer_return_unless_completed(
                        pending_return,
                        forced_return,
                        returns,
                    ));
                }
                selected.push(generator_transfer_return_unless_completed(
                    return_request,
                    forced_return,
                    returns,
                ));
                selected.push(HirStmt::Expr(HirExpr::Assign(
                    state.into(),
                    Box::new(HirExpr::Lit(HirLit::F64(-1.0))),
                )));
                selected.push(HirStmt::Return(Some(HirExpr::Var(values.into()))));
            }
        }
        if !block.forwards_control {
            selected.insert(
                0,
                generator_control_transition(control, error_throw, values, state, cancel_target),
            );
            let resumed_cancel = vec![
                HirStmt::Expr(HirExpr::Assign(
                    values.into(),
                    Box::new(HirExpr::ArrayLit(Vec::new())),
                )),
                HirStmt::Expr(HirExpr::Assign(
                    control.into(),
                    Box::new(HirExpr::Lit(HirLit::I64(0))),
                )),
                HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_array_shift".into())),
                    vec![HirExpr::Var(pending_control.into())],
                )),
                generator_set_state(state, cancel_target),
            ];
            if delegates {
                selected = vec![HirStmt::If(
                HirExpr::BinOp(
                    BinOp::Gt,
                    Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                        pending_control.into(),
                    )))),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                ),
                vec![HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::Var(control.into())),
                        Box::new(HirExpr::Lit(HirLit::I64(0))),
                    ),
                    resumed_cancel,
                    selected.clone(),
                )],
                selected,
                )];
            }
        }
        if let Some(handler) = block.handler {
            let caught = format!("__thaw_generator_caught_{id}");
            // Catch into a real carrier (like a lexical catch) so the user's
            // binding, itself a carrier, receives the active value and not a
            // raw string slot.
            selected = vec![
                crate::caught_exception_carrier_prelude(caught.clone()),
                HirStmt::Try(
                    selected,
                    caught.clone(),
                    vec![
                        HirStmt::Expr(HirExpr::Assign(
                            handler.binding,
                            Box::new(HirExpr::Var(caught.clone())),
                        )),
                        generator_set_state(state, handler.entry),
                        HirStmt::Continue,
                    ],
                    None,
                ),
            ];
        }
        dispatch.push(HirStmt::If(
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(state.into())),
                Box::new(HirExpr::Lit(HirLit::F64(id as f64))),
            ),
            selected,
            Vec::new(),
        ));
    }
    // A loop-body binding that is never written again is one value per iteration: a closure may copy it.
    let source = format!("{statements:?}");
    let mut iteration_locals = machine.iteration_locals;
    iteration_locals.retain(|name| {
        !source.contains(&format!("Assign({name:?}")) && !source.contains(&format!("PostfixUpdate({name:?}"))
    });
    Some((
        entry,
        machine.locals,
        vec![
            if delegates { HirStmt::If(
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Var(control.into())),
                    Box::new(HirExpr::Lit(HirLit::I64(1))),
                ),
                vec![HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                            pending_control.into(),
                        )))),
                        Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                    ),
                    vec![HirStmt::Expr(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_array_push".into())),
                        vec![
                            HirExpr::Var(pending_control.into()),
                            HirExpr::Lit(HirLit::Bool(true)),
                        ],
                    ))],
                    Vec::new(),
                )],
                Vec::new(),
            ) } else { HirStmt::Expr(HirExpr::Lit(HirLit::Undefined)) },
            HirStmt::If(
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Var(initialized.into())),
                    Box::new(HirExpr::Lit(HirLit::Bool(false))),
                ),
                vec![HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::Var(control.into())),
                        Box::new(HirExpr::Lit(HirLit::I64(0))),
                    ),
                    vec![HirStmt::Expr(HirExpr::Assign(
                        initialized.into(),
                        Box::new(HirExpr::Lit(HirLit::Bool(true))),
                    ))],
                    vec![
                        HirStmt::Expr(HirExpr::Assign(
                            state.into(),
                            Box::new(HirExpr::Lit(HirLit::F64(-1.0))),
                        )),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var(control.into())),
                                Box::new(HirExpr::Lit(HirLit::I64(2))),
                            ),
                            error_throw.to_vec(),
                            vec![
                                generator_transfer_return(return_request, forced_return),
                                HirStmt::Return(Some(HirExpr::Var(values.into()))),
                            ],
                        ),
                    ],
                )],
                Vec::new(),
            ),
            pending_return.map(|pending_return| HirStmt::If(
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Var(control.into())),
                    Box::new(HirExpr::Lit(HirLit::I64(1))),
                ),
                vec![
                    HirStmt::If(
                        HirExpr::BinOp(
                            BinOp::Gt,
                            Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                                pending_return.into(),
                            )))),
                            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                        ),
                        vec![HirStmt::Expr(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_array_shift".into())),
                            vec![HirExpr::Var(pending_return.into())],
                        ))],
                        Vec::new(),
                    ),
                ],
                Vec::new(),
            )).unwrap_or(HirStmt::Expr(HirExpr::Lit(HirLit::Undefined))),
            HirStmt::If(
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Var(control.into())),
                    Box::new(HirExpr::Lit(HirLit::I64(1))),
                ),
                {
                    let mut cancel = vec![HirStmt::Expr(HirExpr::Assign(
                        values.into(),
                        Box::new(HirExpr::ArrayLit(Vec::new())),
                    ))];
                    cancel.extend(cancel_dispatch);
                    cancel
                },
                Vec::new(),
            ),
            HirStmt::If(
                HirExpr::BinOp(
                    BinOp::Lt,
                    Box::new(HirExpr::Var(state.into())),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                ),
                {
                    let mut done = Vec::new();
                    done.push(HirStmt::If(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::Var(control.into())),
                            Box::new(HirExpr::Lit(HirLit::I64(2))),
                        ),
                        error_throw.to_vec(),
                        Vec::new(),
                    ));
                    if let Some(pending_return) = pending_return {
                        done.push(generator_transfer_return_unless_completed(
                            pending_return,
                            forced_return,
                            returns,
                        ));
                    }
                    done.push(generator_transfer_return_unless_completed(
                        return_request,
                        forced_return,
                        returns,
                    ));
                    done.push(HirStmt::Return(Some(HirExpr::Var(values.into()))));
                    done
                },
                Vec::new(),
            ),
            HirStmt::If(
                HirExpr::BinOp(
                    BinOp::Gt,
                    Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(values.into())))),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                ),
                vec![HirStmt::Return(Some(HirExpr::Var(values.into())))],
                Vec::new(),
            ),
            HirStmt::While(
            HirExpr::Lit(HirLit::Bool(true)),
            dispatch,
            ),
        ],
        iteration_locals,
    ))
}

fn generator_transfer_return(source: &str, destination: &str) -> HirStmt {
    HirStmt::If(
        HirExpr::BinOp(
            BinOp::Gt,
            Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                source.into(),
            )))),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
        ),
        vec![HirStmt::Expr(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_array_push".into())),
            vec![
                HirExpr::Var(destination.into()),
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_array_shift".into())),
                    vec![HirExpr::Var(source.into())],
                ),
            ],
        ))],
        Vec::new(),
    )
}

fn generator_transfer_return_unless_completed(
    source: &str,
    destination: &str,
    returns: &str,
) -> HirStmt {
    HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(returns.into())))),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
        ),
        vec![generator_transfer_return(source, destination)],
        Vec::new(),
    )
}

fn generator_control_transition(
    control: &str,
    error_throw: &[HirStmt],
    values: &str,
    state: &str,
    cancel_target: usize,
) -> HirStmt {
    let cancel = HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Var(control.into())),
            Box::new(HirExpr::Lit(HirLit::I64(1))),
        ),
        vec![
            HirStmt::Expr(HirExpr::Assign(
                values.into(),
                Box::new(HirExpr::ArrayLit(Vec::new())),
            )),
            HirStmt::Expr(HirExpr::Assign(
                control.into(),
                Box::new(HirExpr::Lit(HirLit::I64(0))),
            )),
            generator_set_state(state, cancel_target),
            HirStmt::Continue,
        ],
        Vec::new(),
    );
    HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Var(control.into())),
            Box::new(HirExpr::Lit(HirLit::I64(2))),
        ),
        [
            vec![HirStmt::Expr(HirExpr::Assign(
                control.into(),
                Box::new(HirExpr::Lit(HirLit::I64(0))),
            ))],
            error_throw.to_vec(),
        ]
        .concat(),
        vec![cancel],
    )
}

fn generator_set_state(state: &str, next: usize) -> HirStmt {
    HirStmt::Expr(HirExpr::Assign(
        state.into(),
        Box::new(HirExpr::Lit(HirLit::F64(next as f64))),
    ))
}
