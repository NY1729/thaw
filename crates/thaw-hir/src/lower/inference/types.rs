/// Is a callback whose parameter is typed `actual` usable where one
/// whose parameter is typed `expected` is wanted? The caller will
/// hand the callback an `expected`, so `actual` may be a *narrower*
/// object that names only a leading subset of `expected`'s fields
/// (width subtyping, as in TS: a `(r: { method; url }) => void`
/// handler is fine for a slot that provides `{ method; url; body;
/// ... }`). Restricted to a matching *prefix* so the handler's
/// field offsets still line up with the value it's handed; the
/// reverse -- naming a field the caller won't provide, or a
/// different order -- stays rejected. Real trigger: `createServer`
/// handlers annotated `{ method; url; statusCode; body }` after
/// `IncomingMessage` grew an `on` member.
///
/// `actual` equals `expected` where `expected` still holds the unresolved `Dynamic` placeholder
/// (a parameter inferred from a call site that has not converged): `Dynamic` stands for any type,
/// also under `Array`, `Promise` and `Function`.
fn equal_with_dynamic_placeholders(expected: &HirType, actual: &HirType) -> bool {
    match (expected, actual) {
        (HirType::Dynamic, _) => true,
        (HirType::Array(e), HirType::Array(a)) | (HirType::Promise(e), HirType::Promise(a)) => {
            equal_with_dynamic_placeholders(e, a)
        }
        (HirType::Function(ep, er), HirType::Function(ap, ar)) => {
            ep.len() == ap.len()
                && ep.iter().zip(ap).all(|(e, a)| equal_with_dynamic_placeholders(e, a))
                && equal_with_dynamic_placeholders(er, ar)
        }
        _ => expected == actual,
    }
}

fn callback_param_compatible(expected: &HirType, actual: &HirType) -> bool {
    if expected == actual {
        return true;
    }
    // One native layout seen at two unrolling depths of its own back-edge.
    if expected.same_modulo_recursive(actual) {
        return true;
    }
    // A Promise rejection callback annotated `any` receives the active
    // caught value through the same owned Json adapter as lexical catches.
    // Normalization performs that conversion before invoking its declared
    // `(value: Json)` ABI; it must not reinterpret the union's 16 bytes as a
    // Json pointer.
    if expected == &crate::caught_exception_carrier_type() && actual == &HirType::Json {
        return true;
    }
    // `expected`'s own omittable slots (a `CallableFunction`'s
    // `fixed` params, e.g. `TemplateFunction = (data?: Data) =>
    // string`) are wrapped in `Optional`/`Nullish`
    // (`optional_parameter_type`, thaw-hir's `lower_ts_type` for a
    // `TsFnType`) so the callable's *own body* can synthesize a
    // real default when a caller omits that argument -- a
    // parallel `HirOptionalMask` already conveys the same
    // omittability to any external arity check, which is all that
    // matters when checking whether some other value's parameter
    // list can stand in for this one. A plain adapter `Function`
    // (the generated wrapper around a dynamic call's returned JS
    // closure, real example: ejs's own `compile(...):
    // TemplateFunction`) always supplies a definite value at every
    // declared slot, so its own matching param position stays
    // unwrapped -- `Optional(Json)` has no direct match against a
    // bare `Json` above, rejecting every such returned-callable
    // value outright, whether it was ever invoked or not (an
    // unconditionally-processed Fallback declaration). Retry
    // against the unwrapped inner type before giving up; checked
    // *after* the exact-match attempt above so two independently
    // wrapped shapes (a callback-typed slot, which this same
    // wrapping applies to on both sides) still compare equal
    // first, rather than each losing its wrapper and potentially
    // matching something it shouldn't.
    if let HirType::Optional(inner) | HirType::Nullish(inner) = expected {
        if callback_param_compatible(inner, actual) {
            return true;
        }
    }
    if let (HirType::Object(expected_fields), HirType::Object(actual_fields)) = (expected, actual) {
        return actual_fields.len() <= expected_fields.len()
            && actual_fields.iter().zip(expected_fields).all(
                |((name, actual_ty), (expected_name, expected_ty))| {
                    name == expected_name && callback_param_compatible(expected_ty, actual_ty)
                },
            );
    }
    matches!(
        (expected, actual),
        (
            HirType::Json,
            HirType::F64
                | HirType::I64 | HirType::BigInt
                | HirType::Bool
                | HirType::Undefined
                | HirType::Null
                | HirType::Str
                | HirType::StrLiteral(_)
                | HirType::Dictionary(_)
                | HirType::Array(_)
                | HirType::Tuple(_)
                | HirType::Object(_)
                | HirType::Union(_)
                | HirType::Optional(_)
                | HirType::Nullable(_)
                | HirType::Nullish(_)
                | HirType::JsValue
        ) | (HirType::JsValue, HirType::Json)
    )
}

/// Is `narrow` an object type that names only fields `wide` also has, with
/// identical types, in any order (width subtyping by name)? Such a parameter can
/// be lowered at the wider type: the value handed over keeps its one physical
/// layout, so field reads and writes through the narrower annotation still reach
/// the original object.
fn object_width_subset(narrow: &HirType, wide: &HirType) -> bool {
    let (HirType::Object(narrow_fields), HirType::Object(wide_fields)) = (narrow, wide) else {
        return false;
    };
    narrow != wide
        && narrow_fields.len() <= wide_fields.len()
        && narrow_fields.iter().all(|(name, ty)| {
            wide_fields
                .iter()
                .any(|(wide_name, wide_ty)| wide_name == name && wide_ty == ty)
        })
}

/// A callback parameter declared to return `void` accepts a function
/// value of any return type, including `Promise<T>` -- the caller has
/// stated it discards whatever comes back, so an `async` handler
/// passed where a `=> void` callback is declared (e.g. `createServer`'s
/// handler, which may legitimately be written either plain or `async`)
/// is compatible. This mirrors TypeScript's own contextual typing of
/// void-returning callback types (what lets `async` callbacks pass to
/// `Array.prototype.forEach` etc.).
///
/// An expected `JsValue` return (a `(...) => any` callback whose declared
/// return type genuinely accepts anything, including nothing) also accepts
/// a real, concrete callback that returns void -- otherwise an ordinary
/// `function(x) { ... }` with no explicit `return` (inferred `Void`) never
/// satisfied it. Real trigger: a generic Events-map method's callback
/// parameter (`handler: (...args: Events[Event]) => any`, e.g.
/// `minipass`'s `.on()`).
fn callable_return_compatible(expected_ret: &HirType, ret: &HirType) -> bool {
    expected_ret == ret || *expected_ret == HirType::Void || *expected_ret == HirType::JsValue
}

/// Whether a callback return slot takes any returned value: a dynamic
/// (`unknown`/`any`/JS) slot boxes whatever the callback returns, including
/// `void`, so a `void`-annotated or `async` callback is acceptable there.
pub(in crate::lower) fn callback_return_accepts_any(slot: &HirType) -> bool {
    matches!(slot, HirType::Dynamic | HirType::Void | HirType::Json | HirType::JsValue)
}

/// Whether a `Function` value of type `actual` can stand in where `declared`
/// is expected *without an adapter*: same parameter count and per-parameter
/// physical layout (identical types, or a narrower `Object` whose fields are
/// a prefix of the declared object's -- same offsets), and an identical
/// return (`void` discards any). Unlike `callable_value_compatible` this
/// deliberately rejects `Optional`/`CallableFunction` differences, which
/// change the ABI and need a real adapter (e.g. a default-argument wrapper).
pub(in crate::lower) fn callable_abi_compatible(declared: &HirType, actual: &HirType) -> bool {
    let (HirType::Function(declared_params, declared_ret), HirType::Function(params, ret)) =
        (declared, actual)
    else {
        return false;
    };
    (declared_ret == ret || **declared_ret == HirType::Void)
        && declared_params.len() == params.len()
        && declared_params
            .iter()
            .zip(params)
            .all(|(declared, actual)| {
                declared == actual
                    || match (declared, actual) {
                        (HirType::Object(declared_fields), HirType::Object(actual_fields)) => {
                            actual_fields.len() <= declared_fields.len()
                                && actual_fields.iter().zip(declared_fields).all(
                                    |((actual_name, actual_ty), (declared_name, declared_ty))| {
                                        actual_name == declared_name && actual_ty == declared_ty
                                    },
                                )
                        }
                        _ => false,
                    }
            })
}

/// Whether a `Function`/`CallableFunction` value of type `actual` can stand
/// in where `expected` is declared: return-type compatibility (ignoring
/// `void`) plus per-parameter width subtyping.
fn callable_value_compatible(expected: &HirType, actual: &HirType) -> bool {
    // A `this`-taking closure also carries the ordinary receiver-free entry, so
    // it stands in wherever its visible function type is expected.
    let actual = match actual {
        HirType::FunctionWithThis(_, visible) => visible.as_ref(),
        other => other,
    };
    match (expected, actual) {
        (HirType::Function(expected_params, expected_ret), HirType::Function(params, ret)) => {
            callable_return_compatible(expected_ret, ret)
                && expected_params.len() == params.len()
                && expected_params
                    .iter()
                    .zip(params)
                    .all(|(expected, actual)| callback_param_compatible(expected, actual))
        }
        (
            HirType::CallableFunction(fixed, _, rest, expected_ret),
            HirType::Function(params, ret),
        ) => {
            callable_return_compatible(expected_ret, ret)
                && params.len() >= fixed.len()
                && fixed
                    .iter()
                    .zip(params)
                    .all(|(expected, actual)| callback_param_compatible(expected, actual))
                && match rest {
                    Some(rest) => {
                        let tail = &params[fixed.len()..];
                        tail == [HirType::Array(rest.clone())]
                            || tail
                                .iter()
                                .all(|ty| callback_param_compatible(rest, ty))
                    }
                    None => params.len() == fixed.len(),
                }
        }
        (
            HirType::CallableFunction(
                expected_fixed,
                expected_optional,
                Some(expected_rest),
                expected_ret,
            ),
            HirType::CallableFunction(actual_fixed, actual_optional, Some(actual_rest), ret),
        ) => {
            expected_optional.is_empty()
                && actual_optional.is_empty()
                && expected_rest == actual_rest
                && callable_return_compatible(expected_ret, ret)
                && actual_fixed.len() >= expected_fixed.len()
                && expected_fixed
                    .iter()
                    .zip(actual_fixed)
                    .all(|(expected, actual)| callback_param_compatible(expected, actual))
                && actual_fixed[expected_fixed.len()..]
                    .iter()
                    .all(|actual| callback_param_compatible(expected_rest, actual))
        }
        _ => false,
    }
}

#[cfg(test)]
mod callable_compatibility_tests {
    use super::*;

    fn rest_callable(fixed: Vec<HirType>, rest: HirType, ret: HirType) -> HirType {
        HirType::CallableFunction(
            fixed,
            HirOptionalMask::Inline(0),
            Some(Box::new(rest)),
            Box::new(ret),
        )
    }

    #[test]
    fn accepts_compatible_actual_rest_callables_and_rejects_mismatches() {
        let json_rest = rest_callable(vec![], HirType::Json, HirType::Void);
        assert!(callable_value_compatible(
            &json_rest,
            &rest_callable(vec![HirType::Json], HirType::Json, HirType::Void),
        ));
        assert!(callable_value_compatible(
            &rest_callable(vec![HirType::Str], HirType::Json, HirType::Void),
            &rest_callable(
                vec![HirType::Str, HirType::Json],
                HirType::Json,
                HirType::Void,
            ),
        ));
        assert!(!callable_value_compatible(
            &rest_callable(vec![HirType::Str], HirType::Json, HirType::Void),
            &rest_callable(vec![HirType::Json, HirType::Json], HirType::Json, HirType::Void),
        ));
        assert!(!callable_value_compatible(
            &json_rest,
            &rest_callable(vec![HirType::Json], HirType::Str, HirType::Void),
        ));
        assert!(!callable_value_compatible(
            &rest_callable(vec![HirType::Json], HirType::Json, HirType::Str),
            &rest_callable(vec![HirType::Json], HirType::Json, HirType::Void),
        ));
    }
}

/// True when a `Bytes` appears anywhere inside `ty`.
fn type_contains_bytes(ty: &HirType) -> bool {
    match ty {
        HirType::Bytes | HirType::TypedArray(_) => true,
        HirType::Array(t)
        | HirType::Optional(t)
        | HirType::Nullable(t)
        | HirType::Nullish(t)
        | HirType::Set(t)
        | HirType::Promise(t)
        | HirType::Dictionary(t) => type_contains_bytes(t),
        HirType::Map(k, v) => type_contains_bytes(k) || type_contains_bytes(v),
        HirType::Tuple(ts) | HirType::Union(ts) => ts.iter().any(type_contains_bytes),
        HirType::Object(fs) => fs.iter().any(|(_, t)| type_contains_bytes(t)),
        _ => false,
    }
}

/// `Bytes` and `Array(F64)` share one physical layout (the separate identity is only for
/// method dispatch); types are layout-equal when equal after erasing `Bytes`.
/// Result type of the array-shaped `__thaw_bytes_*` conversions (a free, never-inlined
/// function so `infer_expr_type_inner`, which recurses deeply, keeps its stack frame).
#[inline(never)]
fn bytes_array_intrinsic_type(name: &str) -> HirType {
    match name {
        "__thaw_bytes_widen_list" => HirType::Array(Box::new(HirType::Array(Box::new(HirType::F64)))),
        "__thaw_bytes_narrow_list" => HirType::Array(Box::new(HirType::Bytes)),
        _ => HirType::Array(Box::new(HirType::F64)),
    }
}

fn bytes_layout_eq(a: &HirType, b: &HirType) -> bool {
    a == b
        || ((type_contains_bytes(a) || type_contains_bytes(b)) && {
            let (mut x, mut y) = (a.clone(), b.clone());
            erase_ty(&mut x);
            erase_ty(&mut y);
            x == y
        })
}

impl<'a> FnLowerer<'a> {
    fn expect_type(
        &self,
        expected: &HirType,
        value: &HirExpr,
        context: &str,
    ) -> Result<(), String> {
        let actual = self.infer_expr_type(value)?;
        let callable_compatible = callable_value_compatible(expected, &actual);
        if actual == HirType::Dynamic
            || *expected == HirType::Dynamic
            || actual == *expected
            || actual.same_modulo_recursive(expected)
            || bytes_layout_eq(expected, &actual)
            || callable_compatible
            || class_identity_subtype(expected, &actual)
            // A function whose return type is still the unresolved `Dynamic` placeholder (an
            // unannotated method read at top level before its body converged) accepts the
            // resolved return; the global's type is refined afterwards.
            || matches!((expected, &actual), (HirType::Function(expected_params, expected_ret),
                    HirType::Function(actual_params, _))
                if **expected_ret == HirType::Dynamic && expected_params == actual_params)
            || (matches!(expected, HirType::Function(..)) && equal_with_dynamic_placeholders(expected, &actual))
            || (*expected == HirType::Str && matches!(actual, HirType::StrLiteral(_)))
            || match (expected, value) {
                (HirType::Tuple(types), HirExpr::ArrayLit(values)) => {
                    types.len() == values.len()
                        && types
                            .iter()
                            .zip(values)
                            .all(|(ty, value)| self.expect_type(ty, value, context).is_ok())
                }
                // `[[k, v], ...]` against `Array<Tuple>`: each literal element is the tuple.
                (HirType::Array(element), HirExpr::ArrayLit(values)) if matches!(element.as_ref(), HirType::Tuple(_)) => {
                    values
                        .iter()
                        .all(|value| self.expect_type(element, value, context).is_ok())
                }
                (HirType::Object(types), HirExpr::ObjectLit(values)) => {
                    types.len() == values.len()
                        && types.iter().all(|(name, ty)| {
                            values.iter().any(|(value_name, value)| {
                                value_name == name
                                    && self.expect_type(ty, value, context).is_ok()
                            })
                        })
                }
                _ => false,
            }
        {
            Ok(())
        } else {
            Err(format!(
                "{context} has type {actual:?}, expected {expected:?}"
            ))
        }
    }

    /// Infers the concrete native type of an expression. This is also the
    /// shared checker for assignments, returns, operators, indexes and call
    /// arguments, keeping unresolved/dynamic layouts out of LLVM lowering.
    fn infer_expr_type(&self, expr: &HirExpr) -> Result<HirType, String> {
        // Indexing, `.length`, iteration, spread, the array methods, and
        // codegen are all written for `Array` -- surface a byte buffer as
        // `Array(F64)` for them. Method *dispatch* that must tell them
        // apart (`buf.toString`) reads the receiver's type from `scope`.
        Ok(match self.infer_expr_type_inner(expr)? {
            HirType::TypedArray(kind) if kind.is_big() => HirType::Array(Box::new(HirType::BigInt)),
            HirType::Bytes | HirType::TypedArray(_) => HirType::Array(Box::new(HirType::F64)),
            other => other,
        })
    }

    fn infer_expr_type_inner(&self, expr: &HirExpr) -> Result<HirType, String> {
        match expr {
            HirExpr::Lit(HirLit::F64(_)) => Ok(HirType::F64),
            HirExpr::Lit(HirLit::I64(_)) => Ok(HirType::I64),
            HirExpr::Lit(HirLit::BigInt(_)) => Ok(HirType::BigInt),
            HirExpr::Lit(HirLit::Str(_)) | HirExpr::Lit(HirLit::Wtf8(_)) => Ok(HirType::Str),
            HirExpr::Lit(HirLit::Bool(_)) => Ok(HirType::Bool),
            HirExpr::Lit(HirLit::Undefined | HirLit::ArrayHole) => Ok(HirType::Undefined),
            HirExpr::Lit(HirLit::Null) => Ok(HirType::Null),
            HirExpr::Var(name) => self
                .scope
                .get(name)
                .cloned()
                .ok_or_else(|| commonjs_global_error(name).unwrap_or_else(|| format!("unknown variable `{name}`"))),
            HirExpr::NonArrowThis { access: NonArrowThisAccess::Value, .. } => Ok(HirType::Json),
            HirExpr::NonArrowThis { declared, .. } => Ok(declared.clone()),
            HirExpr::NonArrowReceiverPack { declared, .. } => Ok(HirType::NonArrowReceiver(Box::new(declared.clone()))),
            HirExpr::FunctionRef(_, params, ret) => {
                Ok(HirType::Function(params.clone(), Box::new(ret.clone())))
            }
            HirExpr::FunctionRefThis(symbol, receiver, params, ret) => {
                let declared = self.signatures.get(symbol).or_else(|| {
                    symbol.split_once("__thaw_")
                        .and_then(|(base, _)| self.signatures.get(base))
                });
                let rest = declared.filter(|signature| signature.native_rest.is_some())
                    .and_then(|_| match params.last() {
                        Some(HirType::Array(element)) => Some(element.clone()),
                        _ => None,
                    });
                let fixed = params.len().saturating_sub(usize::from(rest.is_some()));
                let optional = declared.map(|signature| signature.generic_param_optional
                    .iter().copied().take(fixed).collect::<Vec<_>>())
                    .unwrap_or_default();
                let visible = if rest.is_some() || optional.iter().any(|value| *value) {
                    HirType::CallableFunction(params[..fixed].to_vec(),
                        optional_parameter_mask(&optional), rest,
                        Box::new(ret.clone()))
                } else {
                    HirType::Function(params.clone(), Box::new(ret.clone()))
                };
                Ok(HirType::FunctionWithThis(Box::new(receiver.clone()), Box::new(visible)))
            },
            HirExpr::MethodRef(_, _, params, ret, _, _) => {
                Ok(HirType::Function(params.clone(), Box::new(ret.clone())))
            }
            HirExpr::OptionalSome(value, payload) => {
                if !(*payload == HirType::Json
                    && self.infer_expr_type(value)? == HirType::JsValue)
                {
                    self.expect_type(payload, value, "optional payload")?;
                }
                Ok(HirType::Optional(Box::new(payload.clone())))
            }
            HirExpr::OptionalNone(payload) => Ok(HirType::Optional(Box::new(payload.clone()))),
            HirExpr::OptionalIsNone(value, payload) => {
                self.expect_type(
                    &HirType::Optional(Box::new(payload.clone())),
                    value,
                    "optional test",
                )?;
                Ok(HirType::Bool)
            }
            HirExpr::OptionalValue(value, payload) => {
                self.expect_type(
                    &HirType::Optional(Box::new(payload.clone())),
                    value,
                    "optional value extraction",
                )?;
                Ok(payload.clone())
            }
            HirExpr::NullableSome(value, payload) => {
                self.expect_type(payload, value, "nullable payload")?;
                Ok(HirType::Nullable(Box::new(payload.clone())))
            }
            HirExpr::NullableNone(payload) => Ok(HirType::Nullable(Box::new(payload.clone()))),
            HirExpr::NullableIsNone(value, payload) => {
                self.expect_type(
                    &HirType::Nullable(Box::new(payload.clone())),
                    value,
                    "nullable null check",
                )?;
                Ok(HirType::Bool)
            }
            HirExpr::NullableValue(value, payload) => {
                self.expect_type(
                    &HirType::Nullable(Box::new(payload.clone())),
                    value,
                    "nullable payload extraction",
                )?;
                Ok(payload.clone())
            }
            HirExpr::NullishSome(value, payload) => {
                self.expect_type(payload, value, "nullish payload")?;
                Ok(HirType::Nullish(Box::new(payload.clone())))
            }
            HirExpr::NullishNull(payload) | HirExpr::NullishUndefined(payload) => {
                Ok(HirType::Nullish(Box::new(payload.clone())))
            }
            HirExpr::NullishIsNull(value, payload)
            | HirExpr::NullishIsUndefined(value, payload)
            | HirExpr::NullishIsNone(value, payload) => {
                self.expect_type(
                    &HirType::Nullish(Box::new(payload.clone())),
                    value,
                    "nullish tag check",
                )?;
                Ok(HirType::Bool)
            }
            HirExpr::NullishValue(value, payload) => {
                self.expect_type(
                    &HirType::Nullish(Box::new(payload.clone())),
                    value,
                    "nullish payload extraction",
                )?;
                Ok(payload.clone())
            }
            // one past the last member: an `any` callback passed to a union of callback overloads as a live
            // callable handle; only the thaw-js call codegen consumes it (`typed_calls.rs`)
            HirExpr::UnionInject(value, index, elements)
                if *index == elements.len()
                    && elements.iter().all(|element| matches!(element, HirType::Function(..))) =>
            {
                self.expect_type(&HirType::JsValue, value, "live callback handle")?;
                Ok(HirType::Union(elements.clone()))
            }
            HirExpr::UnionInject(value, index, elements) => {
                let member = elements
                    .get(*index)
                    .ok_or_else(|| format!("union member index {index} is out of bounds"))?;
                self.expect_type(member, value, "union payload")?;
                Ok(HirType::Union(elements.clone()))
            }
            HirExpr::UnionTag(value, elements) => {
                self.expect_type(&HirType::Union(elements.clone()), value, "union tag access")?;
                Ok(HirType::F64)
            }
            HirExpr::UnionValue(value, index, elements) => {
                self.expect_type(
                    &HirType::Union(elements.clone()),
                    value,
                    "union value extraction",
                )?;
                elements
                    .get(*index)
                    .cloned()
                    .ok_or_else(|| format!("union member index {index} is out of bounds"))
            }
            HirExpr::UnionMemberIsEqual(union, member, index, elements) => {
                self.expect_type(
                    &HirType::Union(elements.clone()),
                    union,
                    "union equality receiver",
                )?;
                let expected = elements
                    .get(*index)
                    .ok_or_else(|| format!("union member index {index} is out of bounds"))?;
                self.expect_type(expected, member, "union equality member")?;
                Ok(HirType::Bool)
            }
            HirExpr::UnionIsEqual(left, right, elements) => {
                let union = HirType::Union(elements.clone());
                self.expect_type(&union, left, "union equality left operand")?;
                self.expect_type(&union, right, "union equality right operand")?;
                Ok(HirType::Bool)
            }
            HirExpr::ArrayAlloc(length, element) => {
                self.expect_type(&HirType::F64, length, "array allocation length")?;
                Ok(HirType::Array(Box::new(element.clone())))
            }
            HirExpr::ArraySetLen(array, length, element) => {
                self.expect_type(
                    &HirType::Array(Box::new(element.clone())),
                    array,
                    "array length update receiver",
                )?;
                self.expect_type(&HirType::F64, length, "array length update")?;
                Ok(HirType::Array(Box::new(element.clone())))
            }
            HirExpr::Assign(name, value) => {
                let expected = self
                    .scope
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown variable `{name}`"))?;
                self.expect_type(&expected, value, &format!("assignment to `{name}`"))?;
                Ok(expected)
            }
            HirExpr::PostfixUpdate(name, _) => {
                let ty = self
                    .scope
                    .get(name)
                    .ok_or_else(|| format!("unknown variable `{name}`"))?;
                if ty != &HirType::F64 {
                    return Err(format!("cannot apply ++/-- to {ty:?}"));
                }
                Ok(HirType::F64)
            }
            HirExpr::Conditional(_, _, _, ty) => Ok(ty.clone()),
            HirExpr::BinOp(op, left, right) => {
                let left_ty = self.infer_expr_type(left)?;
                let right_ty = self.infer_expr_type(right)?;
                match op {
                    BinOp::EqEqEq => {
                        if left_ty != HirType::Dynamic
                            && right_ty != HirType::Dynamic
                            && !left_ty.same_modulo_recursive(&right_ty)
                        {
                            return Err(format!(
                                "strict equality compares incompatible types {left_ty:?} and {right_ty:?}"
                            ));
                        }
                        Ok(HirType::Bool)
                    }
                    BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq => {
                        if matches!(
                            (&left_ty, &right_ty),
                            (HirType::I64, HirType::I64) | (HirType::BigInt, HirType::BigInt)
                        ) {
                            return Ok(HirType::Bool);
                        }
                        if !matches!(left_ty, HirType::F64 | HirType::Dynamic)
                            || !matches!(right_ty, HirType::F64 | HirType::Dynamic)
                        {
                            return Err(format!(
                                "numeric comparison requires F64 operands, got {left_ty:?} and {right_ty:?}"
                            ));
                        }
                        Ok(HirType::Bool)
                    }
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Mod
                    | BinOp::Exp
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::BitAnd
                    | BinOp::LShift
                    | BinOp::RShift
                    | BinOp::ZeroFillRShift => {
                        if matches!(
                            (&left_ty, &right_ty),
                            (HirType::I64, HirType::I64) | (HirType::BigInt, HirType::BigInt)
                        ) {
                            if *op == BinOp::ZeroFillRShift {
                                return Err("bigint does not support unsigned right shift".into());
                            }
                            return Ok(left_ty);
                        }
                        if !matches!(left_ty, HirType::F64 | HirType::Dynamic)
                            || !matches!(right_ty, HirType::F64 | HirType::Dynamic)
                        {
                            return Err(format!(
                                "arithmetic requires F64 operands, got {left_ty:?} and {right_ty:?}"
                            ));
                        }
                        Ok(HirType::F64)
                    }
                }
            }
            HirExpr::EvalThen(_, second) => self.infer_expr_type_inner(second),
            HirExpr::Call(callee, args) => {
                let HirExpr::Var(name) = callee.as_ref() else {
                    let callable = match self.infer_expr_type(callee)? {
                        HirType::FunctionWithThis(_, visible) => *visible,
                        other => other,
                    };
                    let (params, ret) = match callable {
                        HirType::Function(params, ret) => (params, ret),
                        HirType::CallableFunction(mut params, _, rest, ret) => {
                            if let Some(rest) = rest {
                                params.push(HirType::Array(rest));
                            }
                            (params, ret)
                        }
                        other => {
                            return Err(format!(
                                "call target is not a function value (callee type: {other:?})"
                            ))
                        }
                    };
                    if params.len() != args.len() {
                        return Err(format!(
                            "function value expects {} argument(s), got {}",
                            params.len(),
                            args.len()
                        ));
                    }
                    return Ok(*ret);
                };
                match name.as_str() {
                    "__thaw_exception_json_from_handle"
                    | "__thaw_exception_json_from_owned_handle" => {
                        let [handle] = args.as_slice() else {
                            return Err("live JSON handle capture expects one operand".into());
                        };
                        self.expect_type(&HirType::JsValue, handle,
                            "live JSON handle capture source")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_object_set_state"
                    | "__thaw_object_set_state_and_return"
                    | "__thaw_object_state" => {
                        let [object, operation] = args.as_slice() else {
                            return Err(format!("{name} expects an object and an operation"));
                        };
                        self.expect_type(&HirType::F64, operation, "object state operation")?;
                        if name == "__thaw_object_set_state_and_return" {
                            return self.infer_expr_type(object);
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_property_flags" => {
                        if args.len() != 2 { return Err("native descriptor query expects object and key".into()); }
                        return Ok(HirType::F64);
                    }
                    "__thaw_object_set_property_flags"
                    | "__thaw_object_can_set_property_flags" => {
                        if args.len() != 3 { return Err("native descriptor update expects object, key, flags".into()); }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_define_data_value" => {
                        if args.len() != 4 { return Err("native data definition expects object, key, value, flags".into()); }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_date_assert_native_identity" => {
                        let [value] = args.as_slice() else { return Err("Date identity assertion expects one operand".into()); };
                        self.expect_type(&date_object_type(), value, "Date identity operand")?;
                        return Ok(date_object_type());
                    }
                    "__thaw_date_has_native_identity" => {
                        let [value] = args.as_slice() else { return Err("Date identity check expects one operand".into()); };
                        self.expect_type(&date_object_type(), value, "Date identity operand")?;
                        return Ok(HirType::Bool);
                    }

                    "__thaw_assert_class_identity" => {
                        let (object, HirExpr::Lit(HirLit::Str(_))) = (match args.as_slice() {
                            [object, name] | [object, name, HirExpr::Lit(HirLit::Str(_))] => (object, name),
                            _ => return Err("class identity assertion expects an object and a literal class name".into()),
                        }) else {
                            return Err("class identity assertion expects an object and a literal class name".into());
                        };
                        let ty = self.infer_expr_type(object)?;
                        if !matches!(ty, HirType::Object(_)) {
                            return Err("class identity assertion requires a fixed object".into());
                        }
                        return Ok(ty);
                    }
                    "__thaw_object_has_class_identity" => {
                        let [object, HirExpr::Lit(HirLit::Str(_))] = args.as_slice() else {
                            return Err("class identity query expects an object and a literal class name".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("class identity query requires a fixed object".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_delete_field" | "__thaw_object_field_restore" => {
                        let [object, key] = args.as_slice() else {
                            return Err("optional field delete/restore expects an object and a name".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("optional field delete/restore requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, key, "optional field name")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_marker_hidden" => {
                        let [object, marker] = args.as_slice() else {
                            return Err("object marker query expects an object and a name".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("object marker query requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, marker, "object marker query name")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_class_has_extras" => {
                        let [object] = args.as_slice() else {
                            return Err("class extras query expects one object".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("class extras query requires a fixed object".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_has_full_layout" => {
                        let [object] = args.as_slice() else {
                            return Err("full object layout query expects one object".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("full object layout query requires a fixed object".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_reflected_tuple_has" => {
                        let [value] = args.as_slice() else {
                            return Err("reflected tuple query expects one tuple".into());
                        };
                        if !matches!(self.infer_expr_type(value)?, HirType::Tuple(_)) {
                            return Err("reflected tuple query requires a tuple".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_full_has_own" => {
                        let [object, key] = args.as_slice() else {
                            return Err("full object own-property query expects object and key".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("full object own-property query requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, key, "full object own-property key")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_full_own_keys" => {
                        let [object, include_non_enumerable] = args.as_slice() else {
                            return Err("full object keys query expects object and mode".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("full object keys query requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Bool, include_non_enumerable, "full object keys mode")?;
                        return Ok(HirType::Array(Box::new(HirType::Str)));
                    }
                    "__thaw_object_copy_class_identity" => {
                        let [source, target] = args.as_slice() else { return Err("class identity copy expects two objects".into()) };
                        if !matches!(self.infer_expr_type(source)?, HirType::Object(_)) { return Err("class identity copy source must be an object".into()) }
                        let target = self.infer_expr_type(target)?;
                        if !matches!(target, HirType::Object(_)) { return Err("class identity copy target must be an object".into()) }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_object_hide_marker" | "__thaw_object_set_class_identity" => {
                        let [object, marker] = args.as_slice() else {
                            return Err("object marker registration expects an object and a marker".into());
                        };
                        let object_type = self.infer_expr_type(object)?;
                        if !matches!(object_type, HirType::Object(_)) {
                            return Err("object marker registration requires an object".into());
                        }
                        self.expect_type(&HirType::Str, marker, "object marker name")?;
                        return Ok(object_type);
                    }
                    "__thaw_object_order_begin" => {
                        let [object] = args.as_slice() else {
                            return Err("object order initialization expects one object".into());
                        };
                        let object_type = self.infer_expr_type(object)?;
                        if !matches!(object_type, HirType::Object(_)) {
                            return Err("object order initialization requires a fixed object".into());
                        }
                        return Ok(object_type);
                    }
                    "__thaw_object_order_seed" => {
                        let [object, key] = args.as_slice() else {
                            return Err("object order insertion expects an object and key".into());
                        };
                        let object_type = self.infer_expr_type(object)?;
                        if !matches!(object_type, HirType::Object(_)) {
                            return Err("object order insertion requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, key, "object order key")?;
                        return Ok(object_type);
                    }
                    "__thaw_object_order_delete" => {
                        let [object, key] = args.as_slice() else {
                            return Err("object own-key deletion expects an object and key".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("object own-key deletion requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, key, "object own-key deletion key")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_initialize_slot" => {
                        let [object, key, value] = args.as_slice() else {
                            return Err("Error slot initialization expects object, key, value".into());
                        };
                        let HirType::Object(fields) = self.infer_expr_type(object)? else {
                            return Err("Error slot initialization requires a fixed object".into());
                        };
                        if !object_type_is_error_family(&HirType::Object(fields.clone())) {
                            return Err("Error slot initialization requires an Error-family record".into());
                        }
                        let HirExpr::Lit(HirLit::Str(name)) = key else {
                            return Err("Error slot initialization needs a literal field name".into());
                        };
                        let field_type = fields.iter().find(|(field, _)| field == name)
                            .map(|(_, ty)| ty).ok_or("Error initializer field is absent")?;
                        self.expect_type(field_type, value, "Error initializer value")?;
                        return Ok(HirType::Object(fields));
                    }
                    "__thaw_object_order_rank" => {
                        let [object, key, rank] = args.as_slice() else {
                            return Err("object order rank expects an object, key, and fallback".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Object(_)) {
                            return Err("object order rank requires a fixed object".into());
                        }
                        self.expect_type(&HirType::Str, key, "object order key")?;
                        self.expect_type(&HirType::I64, rank, "object order fallback")?;
                        return Ok(HirType::I64);
                    }
                    "__thaw_object_has_accessor" => {
                        let [_, property, setter] = args.as_slice() else {
                            return Err(
                                "object accessor query expects an object, property, and kind".into(),
                            );
                        };
                        self.expect_type(&HirType::Str, property, "object accessor property")?;
                        self.expect_type(&HirType::Bool, setter, "object accessor kind")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_array_has_index" => {
                        let [array, index] = args.as_slice() else {
                            return Err("array presence check expects two operands".into());
                        };
                        if !matches!(self.infer_expr_type(array)?, HirType::Array(_) | HirType::Tuple(_)) {
                            return Err("array presence check requires an array".into());
                        }
                        self.expect_type(&HirType::F64, index, "array presence index")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_tuple_has_reflected_authority" => {
                        let [tuple] = args.as_slice() else {
                            return Err("tuple authority query expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(tuple)?, HirType::Tuple(_)) {
                            return Err("tuple authority query requires a tuple".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_array_delete_strict" | "__thaw_array_delete_reflect"
                    | "__thaw_array_has_property" | "__thaw_array_has_own"
                    | "__thaw_array_property_is_enumerable" => {
                        let [array, key] = args.as_slice() else {
                            return Err("array property check expects two operands".into());
                        };
                        if !matches!(self.infer_expr_type(array)?, HirType::Array(_)) {
                            return Err("array property check requires an array".into());
                        }
                        if !matches!(self.infer_expr_type(key)?, HirType::Str | HirType::Symbol) {
                            return Err("array property key must be a string or symbol".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_array_undefined_index_of" => {
                        let [array, index, reverse, kind, include_holes, union_tag] = args.as_slice() else {
                            return Err("undefined array search expects six operands".into());
                        };
                        if !matches!(self.infer_expr_type(array)?, HirType::Array(_)) {
                            return Err("undefined search requires an array".into());
                        }
                        self.expect_type(&HirType::F64, index, "search start")?;
                        self.expect_type(&HirType::Bool, reverse, "search direction")?;
                        self.expect_type(&HirType::F64, kind, "search element kind")?;
                        self.expect_type(&HirType::Bool, include_holes, "search hole mode")?;
                        self.expect_type(&HirType::F64, union_tag, "search union tag")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_tagged_array_index_of" => {
                        let [array, needle, index, reverse, includes] = args.as_slice() else {
                            return Err("tagged array search expects five operands".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        let HirType::Array(element) = ty else {
                            return Err("tagged search requires an array".into());
                        };
                        let payload = match element.as_ref() {
                            HirType::Optional(payload)
                            | HirType::Nullable(payload)
                            | HirType::Nullish(payload) => payload.as_ref(),
                            HirType::Union(members) if members.contains(&self.infer_expr_type(needle)?) => {
                                self.expect_type(&HirType::F64, index, "search start")?;
                                self.expect_type(&HirType::Bool, reverse, "search direction")?;
                                self.expect_type(&HirType::Bool, includes, "search mode")?;
                                return Ok(HirType::F64);
                            }
                            _ => return Err("tagged search requires tagged elements".into()),
                        };
                        self.expect_type(payload, needle, "search needle")?;
                        self.expect_type(&HirType::F64, index, "search start")?;
                        self.expect_type(&HirType::Bool, reverse, "search direction")?;
                        self.expect_type(&HirType::Bool, includes, "search mode")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_array_index_state" => {
                        let [array, index] = args.as_slice() else {
                            return Err("array state lookup expects two operands".into());
                        };
                        if !matches!(self.infer_expr_type(array)?, HirType::Array(_)) {
                            return Err("array state lookup requires an array".into());
                        }
                        self.expect_type(&HirType::F64, index, "array state index")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_array_densify" => {
                        let [array] = args.as_slice() else {
                            return Err("array densify expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array densify requires an array".into());
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_copy_index_state" => {
                        let [target, target_index, source, source_index] = args.as_slice() else {
                            return Err("array state copy expects four operands".into());
                        };
                        let ty = self.infer_expr_type(target)?;
                        if ty != self.infer_expr_type(source)? || !matches!(ty, HirType::Array(_)) {
                            return Err("array state copy requires matching arrays".into());
                        }
                        self.expect_type(&HirType::F64, target_index, "target index")?;
                        self.expect_type(&HirType::F64, source_index, "source index")?;
                        return Ok(ty);
                    }
                    "__thaw_array_resize" => {
                        let [array, length] = args.as_slice() else {
                            return Err("array resize expects an array and length".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array resize requires a homogeneous array".into());
                        }
                        self.expect_type(&HirType::F64, length, "array length")?;
                        return Ok(ty);
                    }
                    "__thaw_array_set_undefined" | "__thaw_array_set_hole" => {
                        let [array, index] = args.as_slice() else {
                            return Err("array undefined write expects two operands".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array undefined write requires an array".into());
                        }
                        self.expect_type(&HirType::F64, index, "undefined write index")?;
                        return Ok(ty);
                    }
                    "__thaw_array_copy_presence" | "__thaw_array_map_presence" => {
                        let [target, source] = args.as_slice() else {
                            return Err("array presence copy expects two operands".into());
                        };
                        let target_type = self.infer_expr_type(target)?;
                        if !matches!(target_type, HirType::Array(_)) {
                            return Err("array presence copy requires an array target".into());
                        }
                        if !matches!(self.infer_expr_type(source)?, HirType::Array(_) | HirType::Tuple(_)) {
                            return Err("array presence copy requires an array source".into());
                        }
                        return Ok(target_type);
                    }
                    "__thaw_array_to_spliced_presence" => {
                        let [target, source, start, delete_count, insert_count] = args.as_slice()
                        else {
                            return Err("array toSpliced presence expects five operands".into());
                        };
                        let target_type = self.infer_expr_type(target)?;
                        if !matches!(target_type, HirType::Array(_))
                            || !matches!(self.infer_expr_type(source)?, HirType::Array(_))
                        {
                            return Err("array toSpliced presence requires arrays".into());
                        }
                        for value in [start, delete_count, insert_count] {
                            self.expect_type(&HirType::F64, value, "array toSpliced presence")?;
                        }
                        return Ok(target_type);
                    }
                    "console.log" | "console.info" | "console.debug" | "console.warn"
                    | "console.error" | "console.assert" | "console.trace" | "console.dir"
                    | "console.dirxml" | "console.table" | "console.count"
                    | "console.countReset" | "console.time" | "console.timeEnd"
                    | "console.timeLog" | "console.group" | "console.groupCollapsed"
                    | "console.groupEnd" => return Ok(HirType::Void),
                    "__thaw_string_concat" => {
                        if args.len() != 2 {
                            return Err("string concatenation expects two operands".into());
                        }
                        for argument in args {
                            self.expect_type(&HirType::Str, argument, "string concatenation")?;
                        }
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_from_char_code" => {
                        let [argument] = args.as_slice() else {
                            return Err("String.fromCharCode expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "String.fromCharCode")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_from_code_point" => {
                        let [argument] = args.as_slice() else {
                            return Err("String.fromCodePoint expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "String.fromCodePoint")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_bool_to_string" => {
                        let [argument] = args.as_slice() else {
                            return Err("boolean string conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Bool, argument, "boolean string conversion")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_number_to_string" => {
                        let [argument] = args.as_slice() else {
                            return Err("number string conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "number string conversion")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_bool_to_number" => {
                        let [argument] = args.as_slice() else {
                            return Err("boolean number conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Bool, argument, "boolean number conversion")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_string_to_number" => {
                        let [argument] = args.as_slice() else {
                            return Err("string number conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "string number conversion")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_parse_float" => {
                        let [argument] = args.as_slice() else {
                            return Err("parseFloat expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "parseFloat operand")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_parse_int" => {
                        let [text, radix] = args.as_slice() else {
                            return Err("parseInt expects text and radix operands".into());
                        };
                        self.expect_type(&HirType::Str, text, "parseInt text")?;
                        self.expect_type(&HirType::F64, radix, "parseInt radix")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_string_lt" | "__thaw_string_gt" | "__thaw_string_lte"
                    | "__thaw_string_gte" => {
                        if args.len() != 2 {
                            return Err("string comparison expects two operands".into());
                        }
                        for argument in args {
                            self.expect_type(&HirType::Str, argument, "string comparison")?;
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_closure_resolve" => {
                        let [closure] = args.as_slice() else {
                            return Err("closure identity expects one operand".into());
                        };
                        return self.infer_expr_type(closure);
                    }
                    "__thaw_number_array_to_string"
                    | "__thaw_string_array_to_string"
                    | "__thaw_bool_array_to_string"
                    | "__thaw_object_array_to_string"
                    | "__thaw_object_to_string"
                    | "__thaw_bytes_to_string" => return Ok(HirType::Str),
                    "__thaw_typed_get_big" | "__thaw_typed_set_big" | "__thaw_atomics_big" => return Ok(HirType::BigInt),
                    "__thaw_atomics" | "__thaw_typed_get" | "__thaw_typed_set" | "__thaw_typed_store_array" | "__thaw_typed_reorder" => return Ok(HirType::F64),
                    "__thaw_typed_to_array" => {
                        let big = matches!(args.get(1), Some(HirExpr::Lit(HirLit::F64(code))) if TypedKind::from_code(*code).is_some_and(TypedKind::is_big));
                        return Ok(HirType::Array(Box::new(if big { HirType::BigInt } else { HirType::F64 })));
                    }
                    "__thaw_typed_alloc" | "__thaw_typed_view" | "__thaw_json_as_typed" | "__thaw_typed_from_array" | "__thaw_typed_subarray"
                    | "__thaw_typed_slice" => {
                        return match args.get(1) {
                            Some(HirExpr::Lit(HirLit::F64(code))) => TypedKind::from_code(*code)
                                .map(HirType::TypedArray)
                                .ok_or_else(|| "unknown typed array kind".to_string()),
                            _ => Err("`__thaw_typed_alloc` expects a literal kind".into()),
                        };
                    }
                    "__thaw_bytes_byte_length"
                    | "__thaw_bytes_read"
                    | "__thaw_bytes_write"
                    | "__thaw_bytes_write_i64"
                    | "__thaw_bytes_copy"
                    | "__thaw_bytes_get"
                    | "__thaw_bytes_set"
                    | "__thaw_bytes_get_safe"
                    | "__thaw_bytes_set_safe"
                    | "__thaw_bytes_store_array"
                    | "__thaw_bytes_fill"
                    | "__thaw_bytes_reorder"
                    | "__thaw_bytes_store_length"
                    | "__thaw_bytes_byte_offset"
                    | "__thaw_arraybuffer_resize"
                    | "__thaw_dataview_get"
                    | "__thaw_dataview_set"
                    | "__thaw_bytes_kind"
                    | "__thaw_bytes_index_of" => return Ok(HirType::F64),
                    "__thaw_bytes_to_array" | "__thaw_bytes_widen_list" | "__thaw_bytes_narrow_list" => {
                        return Ok(bytes_array_intrinsic_type(name.as_str()))
                    }
                    "__thaw_bytes_set_from_string" => {
                        return Ok(HirType::Object(vec![
                            ("read".to_string(), HirType::F64),
                            ("written".to_string(), HirType::F64),
                        ]));
                    }
                    "__thaw_bytes_read_i64" => return Ok(HirType::BigInt),
                    "__thaw_bytes_equals" => return Ok(HirType::Bool),
                    "__thaw_bytes_compare" => return Ok(HirType::F64),
                    "__thaw_bytes_from_string" | "__thaw_bytes_alloc" | "__thaw_bytes_alloc_fill"
                    | "__thaw_arraybuffer_alloc" | "__thaw_dataview_new" | "__thaw_arraybuffer_transfer"
                    | "__thaw_bytes_from_array" | "__thaw_bytes_concat"
                    | "__thaw_bytes_slice"
                    | "__thaw_bytes_as_u8"
                    | "__thaw_bytes_retag_like"
                    | "__thaw_bytes_clone"
                    | "__thaw_bytes_buffer"
                    | "__thaw_bytes_from_buffer_like"
                    | "__thaw_bytes_subarray" => {
                        // `Bytes`, not `Array(F64)`, so a chained
                        // `Buffer.from(...).toString("hex")` decodes.
                        // `infer_expr_type` normalizes it away for every
                        // other consumer; the erase pass collapses it.
                        return Ok(HirType::Bytes);
                    }
                    "__thaw_number_array_join"
                    | "__thaw_bigint_array_join"
                    | "__thaw_string_array_join"
                    | "__thaw_bool_array_join"
                    | "__thaw_object_array_join"
                    | "__thaw_tagged_array_join" => {
                        if args.len() != 2 {
                            return Err("array join expects two operands".into());
                        }
                        self.expect_type(&HirType::Str, &args[1], "array join separator")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_array_reverse" => {
                        let [array] = args.as_slice() else {
                            return Err("array reverse expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array reverse requires a homogeneous array".into());
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_copy_within" => {
                        if args.len() != 4 {
                            return Err("array copyWithin expects four operands".into());
                        }
                        let ty = self.infer_expr_type(&args[0])?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array copyWithin requires a homogeneous array".into());
                        }
                        for argument in &args[1..] {
                            self.expect_type(&HirType::F64, argument, "copyWithin index")?;
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_fill"
                    | "__thaw_number_array_fill"
                    | "__thaw_pointer_array_fill"
                    | "__thaw_bool_array_fill" => {
                        if args.len() != 4 {
                            return Err("array fill expects four operands".into());
                        }
                        let ty = self.infer_expr_type(&args[0])?;
                        let HirType::Array(element) = &ty else {
                            return Err("array fill requires a homogeneous array".into());
                        };
                        if self.infer_expr_type(&args[1])? != HirType::Optional(element.clone()) {
                            self.expect_type(element, &args[1], "fill value")?;
                        }
                        for argument in &args[2..] {
                            self.expect_type(&HirType::F64, argument, "fill index")?;
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_slice" | "__thaw_array_rest" => {
                        if args.len() != 3 {
                            return Err("array slice expects three operands".into());
                        }
                        let ty = self.infer_expr_type(&args[0])?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array slice requires a homogeneous array".into());
                        }
                        for argument in &args[1..] {
                            self.expect_type(&HirType::F64, argument, "slice index")?;
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_to_reversed" => {
                        let [array] = args.as_slice() else {
                            return Err("array toReversed expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array toReversed requires a homogeneous array".into());
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_push" | "__thaw_array_unshift" => {
                        let [array, values @ ..] = args.as_slice() else {
                            return Err("array push/unshift expects a receiver".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        let HirType::Array(element) = &ty else {
                            return Err("array push/unshift requires a homogeneous array".into());
                        };
                        for value in values {
                            if self.infer_expr_type(value)? != HirType::Optional(element.clone()) {
                                self.expect_type(element, value, "array push/unshift value")?;
                            }
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_array_pop" | "__thaw_array_shift" => {
                        let [array] = args.as_slice() else {
                            return Err("array pop/shift expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        let HirType::Array(element) = ty else {
                            return Err("array pop/shift requires a homogeneous array".into());
                        };
                        return Ok(*element);
                    }
                    "__thaw_array_pop_optional" | "__thaw_array_shift_optional" => {
                        let [array] = args.as_slice() else {
                            return Err("array pop/shift expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        let HirType::Array(element) = ty else {
                            return Err("array pop/shift requires a homogeneous array".into());
                        };
                        if let HirType::Nullable(payload) = element.as_ref() {
                            return Ok(HirType::Nullish(payload.clone()));
                        }
                        if let HirType::Union(members) = element.as_ref() {
                            let mut members = members.clone();
                            if !members.contains(&HirType::Undefined) {
                                members.push(HirType::Undefined);
                            }
                            return Ok(HirType::Union(members));
                        }
                        return Ok(if matches!(element.as_ref(), HirType::Optional(_) | HirType::Nullish(_) | HirType::Undefined) {
                            *element
                        } else {
                            HirType::Optional(element)
                        });
                    }
                    "__thaw_array_splice" => {
                        if args.len() < 3 {
                            return Err("array splice expects at least three operands".into());
                        }
                        let ty = self.infer_expr_type(&args[0])?;
                        let HirType::Array(element) = &ty else {
                            return Err("array splice requires a homogeneous array".into());
                        };
                        self.expect_type(&HirType::F64, &args[1], "splice start")?;
                        self.expect_type(&HirType::F64, &args[2], "splice deleteCount")?;
                        for item in &args[3..] {
                            if self.infer_expr_type(item)? != HirType::Optional(element.clone()) {
                                self.expect_type(element, item, "splice item")?;
                            }
                        }
                        return Ok(ty);
                    }
                    "__thaw_array_comparator_sort" => return Ok(HirType::F64),
                    "__thaw_array_compact_for_sort" => {
                        let [array] = args.as_slice() else {
                            return Err("array sort compaction expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(array)?, HirType::Array(_)) {
                            return Err("array sort compaction requires a homogeneous array".into());
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_number_array_sort"
                    | "__thaw_bigint_array_sort"
                    | "__thaw_bigint_array_to_sorted"
                    | "__thaw_string_array_sort"
                    | "__thaw_bool_array_sort"
                    | "__thaw_object_array_sort"
                    | "__thaw_number_array_to_sorted"
                    | "__thaw_string_array_to_sorted"
                    | "__thaw_bool_array_to_sorted"
                    | "__thaw_object_array_to_sorted" => {
                        let [array] = args.as_slice() else {
                            return Err("array sort expects one operand".into());
                        };
                        let ty = self.infer_expr_type(array)?;
                        if !matches!(ty, HirType::Array(_)) {
                            return Err("array sort requires a homogeneous array".into());
                        }
                        return Ok(ty);
                    }
                    "__thaw_any_array_flat" => {
                        if args.len() != 2 {
                            return Err("array flat expects two operands".into());
                        }
                        self.expect_type(&HirType::F64, &args[1], "array flat depth")?;
                        return Ok(HirType::Array(Box::new(HirType::Json)));
                    }
                    "__thaw_number_array_index_of"
                    | "__thaw_string_array_index_of"
                    | "__thaw_bool_array_index_of"
                    | "__thaw_object_array_index_of"
                    | "__thaw_any_array_index_of"
                    | "__thaw_number_array_last_index_of"
                    | "__thaw_string_array_last_index_of"
                    | "__thaw_bool_array_last_index_of"
                    | "__thaw_object_array_last_index_of"
                    | "__thaw_any_array_last_index_of"
                    | "__thaw_number_array_includes"
                    | "__thaw_string_array_includes"
                    | "__thaw_bool_array_includes"
                    | "__thaw_object_array_includes"
                    | "__thaw_any_array_includes"
                    | "__thaw_bigint_array_index_of"
                    | "__thaw_bigint_array_last_index_of"
                    | "__thaw_bigint_array_includes" => {
                        if args.len() != 3 {
                            return Err("array search expects three operands".into());
                        }
                        self.expect_type(&HirType::F64, &args[2], "array search start")?;
                        return Ok(if name.ends_with("_includes") {
                            HirType::Bool
                        } else {
                            HirType::F64
                        });
                    }
                    "__thaw_string_index_of"
                    | "__thaw_string_last_index_of"
                    | "__thaw_string_includes"
                    | "__thaw_string_starts_with"
                    | "__thaw_string_ends_with" => {
                        if args.len() != 3 {
                            return Err("string search expects three operands".into());
                        }
                        self.expect_type(&HirType::Str, &args[0], "string search receiver")?;
                        self.expect_type(&HirType::Str, &args[1], "string search needle")?;
                        self.expect_type(&HirType::F64, &args[2], "string search position")?;
                        return Ok(
                            if matches!(
                                name.as_str(),
                                "__thaw_string_index_of" | "__thaw_string_last_index_of"
                            ) {
                                HirType::F64
                            } else {
                                HirType::Bool
                            },
                        );
                    }
                    "__thaw_string_trim"
                    | "__thaw_string_trim_start"
                    | "__thaw_string_trim_end"
                    | "__thaw_string_to_lower_case"
                    | "__thaw_string_to_upper_case"
                    | "__thaw_string_to_well_formed"
                    | "__thaw_atob"
                    | "__thaw_btoa"
                    | "__thaw_escape"
                    | "__thaw_unescape" => {
                        let [argument] = args.as_slice() else {
                            return Err("string trim expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "string trim receiver")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_is_well_formed" => {
                        let [argument] = args.as_slice() else {
                            return Err("string well-formed check expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "string well-formed receiver")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_string_to_locale_lower_case"
                    | "__thaw_string_to_locale_upper_case" => {
                        let [value, locale] = args.as_slice() else {
                            return Err("locale string case expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "string case receiver")?;
                        self.expect_type(&HirType::Str, locale, "string case locale")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_slice" | "__thaw_string_substring" | "__thaw_string_substr" => {
                        if args.len() != 3 {
                            return Err("string slice expects three operands".into());
                        }
                        self.expect_type(&HirType::Str, &args[0], "string slice receiver")?;
                        self.expect_type(&HirType::F64, &args[1], "string slice start")?;
                        self.expect_type(&HirType::F64, &args[2], "string slice end")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_encode_uri_component" => {
                        let [argument] = args.as_slice() else {
                            return Err("encodeURIComponent expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "encodeURIComponent argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_encode_uri" => {
                        let [argument] = args.as_slice() else {
                            return Err("encodeURI expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "encodeURI argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_decode_uri_component" => {
                        let [argument] = args.as_slice() else {
                            return Err("decodeURIComponent expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "decodeURIComponent argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_decode_uri" => {
                        let [argument] = args.as_slice() else {
                            return Err("decodeURI expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "decodeURI argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_is_null" => {
                        let [argument] = args.as_slice() else {
                            return Err("string null check expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "string null check")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_array_is_null" => {
                        let [argument] = args.as_slice() else {
                            return Err("array null check expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(argument)?, HirType::Array(_)) {
                            return Err("array null check requires an array operand".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_string_to_array" => {
                        let [value] = args.as_slice() else {
                            return Err("string iterator conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, value, "string iterator source")?;
                        return Ok(HirType::Array(Box::new(HirType::Str)));
                    }
                    "__thaw_string_repeat" => {
                        let [value, count] = args.as_slice() else {
                            return Err("string repeat expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "string repeat receiver")?;
                        self.expect_type(&HirType::F64, count, "string repeat count")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_at" => {
                        let [value, index] = args.as_slice() else {
                            return Err("string at expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "string at receiver")?;
                        self.expect_type(&HirType::F64, index, "string at index")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_pad_start" | "__thaw_string_pad_end" => {
                        let [value, pad, length] = args.as_slice() else {
                            return Err("string pad expects three operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "string pad receiver")?;
                        self.expect_type(&HirType::Str, pad, "string pad value")?;
                        self.expect_type(&HirType::F64, length, "string pad target length")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_number_to_fixed" => {
                        let [value, digits] = args.as_slice() else {
                            return Err("number toFixed expects two operands".into());
                        };
                        self.expect_type(&HirType::F64, value, "toFixed receiver")?;
                        self.expect_type(&HirType::F64, digits, "toFixed digits")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_number_to_precision" | "__thaw_number_to_exponential" => {
                        let [value, digits] = args.as_slice() else {
                            return Err("number precision format expects two operands".into());
                        };
                        self.expect_type(&HirType::F64, value, "precision format receiver")?;
                        self.expect_type(&HirType::F64, digits, "precision format digits")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_number_to_radix_string" => {
                        let [value, radix] = args.as_slice() else {
                            return Err("number toString radix expects two operands".into());
                        };
                        self.expect_type(&HirType::F64, value, "toString receiver")?;
                        self.expect_type(&HirType::F64, radix, "toString radix")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_i64_to_string" | "__thaw_i64_to_bigint_string" => {
                        let [value] = args.as_slice() else {
                            return Err("bigint string conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::BigInt, value, "String bigint argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_i64_to_radix_string" => {
                        let [value, radix] = args.as_slice() else {
                            return Err("bigint radix string conversion expects two operands".into());
                        };
                        self.expect_type(&HirType::BigInt, value, "bigint toString receiver")?;
                        self.expect_type(&HirType::F64, radix, "bigint toString radix")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_object_class_name" => return Ok(HirType::Str),
                    "__thaw_i64_to_number" => {
                        let [value] = args.as_slice() else {
                            return Err("bigint number conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::BigInt, value, "bigint number conversion")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_bigint_cmp_number" => {
                        let [big, number] = args.as_slice() else {
                            return Err("bigint/number comparison expects two operands".into());
                        };
                        self.expect_type(&HirType::BigInt, big, "bigint comparison")?;
                        self.expect_type(&HirType::F64, number, "bigint comparison number")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_i64_from_number" => {
                        let [value] = args.as_slice() else {
                            return Err("bigint number conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, value, "BigInt number argument")?;
                        return Ok(HirType::BigInt);
                    }
                    "__thaw_i64_from_string" => {
                        let [value] = args.as_slice() else {
                            return Err("bigint string parsing expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, value, "BigInt string argument")?;
                        return Ok(HirType::BigInt);
                    }
                    "__thaw_i64_as_int_n" | "__thaw_i64_as_uint_n" => {
                        let [value, bits] = args.as_slice() else {
                            return Err("`BigInt.asIntN`/`asUintN` expects two operands".into());
                        };
                        self.expect_type(&HirType::BigInt, value, "BigInt.asIntN/asUintN value")?;
                        self.expect_type(&HirType::F64, bits, "BigInt.asIntN/asUintN bits")?;
                        return Ok(HirType::BigInt);
                    }
                    "__thaw_symbol_new" => {
                        let [description] = args.as_slice() else {
                            return Err("Symbol expects one description operand".into());
                        };
                        let ty = self.infer_expr_type(description)?;
                        if !matches!(ty, HirType::Str | HirType::StrLiteral(_))
                            && ty != HirType::Optional(Box::new(HirType::Str)) {
                            return Err("Symbol description must be string or optional string".into());
                        }
                        return Ok(HirType::Symbol);
                    }
                    "__thaw_symbol_to_string" => {
                        let [symbol] = args.as_slice() else {
                            return Err("symbol string conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Symbol, symbol, "String symbol argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_symbol_key" => {
                        let [symbol] = args.as_slice() else {
                            return Err("symbol key conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Symbol, symbol, "computed symbol key")?;
                        return Ok(HirType::Str);
                    }
                    // The wire text a `Json` (`any`) holds for a Symbol, as the native Symbol (same ABI as `Str`).
                    "__thaw_symbol_from_text" => {
                        let [text] = args.as_slice() else {
                            return Err("symbol text conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, text, "symbol text")?;
                        return Ok(HirType::Symbol);
                    }
                    "__thaw_symbol_for" => {
                        let [description] = args.as_slice() else {
                            return Err("Symbol.for expects one description operand".into());
                        };
                        self.expect_type(&HirType::Str, description, "Symbol.for description")?;
                        return Ok(HirType::Symbol);
                    }
                    "__thaw_symbol_key_for" | "__thaw_symbol_description" => {
                        let [symbol] = args.as_slice() else {
                            return Err("symbol key expects one operand".into());
                        };
                        self.expect_type(&HirType::Symbol, symbol, "symbol argument")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_length" => {
                        let [argument] = args.as_slice() else {
                            return Err("string length expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, argument, "string length receiver")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_error_message"
                    | "__thaw_error_name"
                    | crate::compiler_helpers::ERROR_CONSTRUCTOR_NAME
                    | "__thaw_error_cause"
                    | "__thaw_error_code"
                    | "__thaw_error_stack"
                    | "__thaw_error_stack_with_frames"
                    | "__thaw_error_suppressed_error"
                    | "__thaw_error_suppressed"
                    | "__thaw_error_to_string" => {
                        let [argument] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::Str, argument, "error property receiver")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_stack_trace_limit" => {
                        if !args.is_empty() {
                            return Err(format!("{name} expects no operands"));
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_error_set_stack_trace_limit" => {
                        let [limit] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::F64, limit, "stack trace limit")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_json_capture_stack_trace" => {
                        let [target, cut] = args.as_slice() else {
                            return Err(format!("{name} expects two operands"));
                        };
                        self.expect_type(&HirType::Json, target, "stack trace target")?;
                        self.expect_type(&HirType::Str, cut, "stack trace cut")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_error_frame" => {
                        let [name, message] = args.as_slice() else {
                            return Err("error frame expects a name and message".into());
                        };
                        self.expect_type(&HirType::Str, name, "error name")?;
                        self.expect_type(&HirType::Str, message, "error message")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_suppress" => {
                        let [error, suppressed, message] = args.as_slice() else {
                            return Err(format!("{name} expects three operands"));
                        };
                        for (value, label) in [
                            (error, "error"),
                            (suppressed, "suppressed error"),
                            (message, "SuppressedError message"),
                        ] {
                            self.expect_type(&HirType::Str, value, label)?;
                        }
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_property" => {
                        let [receiver, key] = args.as_slice() else {
                            return Err(format!("{name} expects a receiver and a property name"));
                        };
                        self.expect_type(&HirType::Str, receiver, "error property receiver")?;
                        self.expect_type(&HirType::Str, key, "error property name")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_property_json" => {
                        let [receiver, key] = args.as_slice() else {
                            return Err(format!("{name} expects a receiver and a property name"));
                        };
                        self.expect_type(&HirType::Str, receiver, "error property receiver")?;
                        self.expect_type(&HirType::Str, key, "error property name")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_object_stack_set" | "__thaw_object_stack_has" | "__thaw_object_stack_get"
                    | "__thaw_object_stack_assign" | "__thaw_object_stack_visible" => {
                        // The owner is any record; the other operands are strings.
                        for operand in args.iter().skip(1) {
                            self.expect_type(&HirType::Str, operand, "stack text")?;
                        }
                        return Ok(match name.as_str() {
                            "__thaw_object_stack_get" => HirType::Str,
                            _ => HirType::Bool,
                        });
                    }
                    "__thaw_error_set_prop" => {
                        let [error, key, value] = args.as_slice() else {
                            return Err(format!("{name} expects an error, a key and a JSON text"));
                        };
                        for (operand, label) in [(error, "error"), (key, "property name"), (value, "property JSON")] {
                            self.expect_type(&HirType::Str, operand, label)?;
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_set_prop_value" => {
                        let [error, key, value] = args.as_slice() else {
                            return Err(format!("{name} expects an error, a key and a JSON value"));
                        };
                        self.expect_type(&HirType::Str, error, "error")?;
                        self.expect_type(&HirType::Str, key, "property name")?;
                        self.expect_type(&HirType::Json, value, "property value")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_has_prop" | "__thaw_error_delete_prop" => {
                        let [error, key] = args.as_slice() else {
                            return Err(format!("{name} expects an error and a property name"));
                        };
                        self.expect_type(&HirType::Str, error, "error")?;
                        self.expect_type(&HirType::Str, key, "property name")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_get_prop" => {
                        let [error, key] = args.as_slice() else {
                            return Err(format!("{name} expects an error and a property name"));
                        };
                        self.expect_type(&HirType::Str, error, "error")?;
                        self.expect_type(&HirType::Str, key, "property name")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_error_own_keys" => {
                        let [error, hidden] = args.as_slice() else {
                            return Err(format!("{name} expects an error and a hidden-keys flag"));
                        };
                        self.expect_type(&HirType::Str, error, "error")?;
                        self.expect_type(&HirType::Bool, hidden, "hidden-keys flag")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_assign_json" => {
                        let [error, source] = args.as_slice() else {
                            return Err(format!("{name} expects an error and a JSON object text"));
                        };
                        self.expect_type(&HirType::Str, error, "error")?;
                        self.expect_type(&HirType::Str, source, "JSON object text")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_register_owner_props" => {
                        let [owner, json] = args.as_slice() else {
                            return Err(format!("{name} expects an owner and a JSON object text"));
                        };
                        if !matches!(self.infer_expr_type(owner)?, HirType::Object(_)) {
                            return Err(format!("{name} expects an object owner"));
                        }
                        self.expect_type(&HirType::Str, json, "JSON object text")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_owner_props" => {
                        let [owner, hidden] = args.as_slice() else {
                            return Err(format!("{name} expects an owner and a hidden-keys flag"));
                        };
                        if !matches!(self.infer_expr_type(owner)?, HirType::Object(_)) {
                            return Err(format!("{name} expects an object owner"));
                        }
                        self.expect_type(&HirType::Bool, hidden, "hidden-keys flag")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_json_stringify" | "__thaw_error_entries_json" => {
                        let [error] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::Str, error, "JSON.stringify receiver")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_js_typed_element_is_number" | "__thaw_js_typed_element_number" | "__thaw_js_typed_element_set_number" | "__thaw_js_typed_length" => {
                        let expected = if name == "__thaw_js_typed_element_set_number" { 3 } else if name == "__thaw_js_typed_length" { 1 } else { 2 };
                        if args.len() != expected {
                            return Err(format!("{name} expects {expected} operands"));
                        }
                        self.expect_type(&HirType::JsValue, &args[0], "typed array receiver")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_js_is_number" | "__thaw_js_number_value" => {
                        let [argument] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::JsValue, argument, "JsValue number read")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_js_handle_to_string" => {
                        let [argument] = args.as_slice() else {
                            return Err("JsValue string conversion expects one operand".into());
                        };
                        self.expect_type(&HirType::JsValue, argument, "String receiver")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_error_is_instance" => {
                        let [value, class_name] = args.as_slice() else {
                            return Err("error instanceof check expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "instanceof receiver")?;
                        self.expect_type(&HirType::Str, class_name, "instanceof class name")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_native_wrapper_is_live" => {
                        let [value] = args.as_slice() else {
                            return Err("native wrapper check expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "native wrapper check receiver")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_error_is_error" => {
                        let [value] = args.as_slice() else {
                            return Err("Error.isError expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, value, "Error.isError receiver")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_set_pending_exception_object" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        if !matches!(self.infer_expr_type(value)?, HirType::Object(_)) {
                            return Err(format!("{name} expects an object operand"));
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_set_pending_exception_json" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        if !matches!(self.infer_expr_type(value)?, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!("{name} expects a JSON-backed operand"));
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_set_pending_exception_native" => {
                        if args.len() != 3
                            || crate::native_exception_tag(&self.infer_expr_type(&args[0])?).is_none()
                            || self.infer_expr_type(&args[1])? != HirType::I64
                            || self.infer_expr_type(&args[2])? != HirType::Str
                        {
                            return Err("native exception publication requires a supported native value, category, and layout token".into());
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_set_pending_exception_native_value" => {
                        if args.len() != 1 || self.infer_expr_type(&args[0])? != HirType::NativeException {
                            return Err("native exception restoration requires its private descriptor".into());
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_native_exception_owner" => {
                        if args.len() != 3 || self.infer_expr_type(&args[0])? != HirType::NativeException
                            || self.infer_expr_type(&args[1])? != HirType::I64
                            || self.infer_expr_type(&args[2])? != HirType::Str
                        {
                            return Err("native exception projection requires descriptor, category, and layout".into());
                        }
                        return Ok(HirType::NativeException);
                    }
                    "__thaw_str_pointer_same" => {
                        if args.len() != 2 || self.infer_expr_type(&args[0])? != HirType::Str
                            || self.infer_expr_type(&args[1])? != HirType::Str
                        {
                            return Err("string pointer identity requires two strings".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_native_exception_owner_present" => {
                        if args.len() != 1 || self.infer_expr_type(&args[0])? != HirType::NativeException {
                            return Err("native exception owner check requires its projected pointer".into());
                        }
                        return Ok(HirType::Bool);
                    }
                    "@@thaw_caught_exception_from_tuple" => {
                        let expected = [
                            HirType::Str,
                            HirType::Object(Vec::new()),
                            HirType::NativeException,
                            HirType::I64,
                            HirType::F64,
                            HirType::BigInt,
                            HirType::Bool,
                        ];
                        if args.len() != expected.len() {
                            return Err(format!("{name} expects seven saved exception fields"));
                        }
                        for (argument, expected) in args.iter().zip(&expected) {
                            self.expect_type(expected, argument, name)?;
                        }
                        return Ok(crate::caught_exception_carrier_type());
                    }
                    "@@thaw_is_active_rejection_text" => {
                        let [text] = args.as_slice() else {
                            return Err("active rejection text check expects one string".into());
                        };
                        self.expect_type(&HirType::Str, text, name)?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_native_exception_tag" => {
                        if args.len() != 1 || self.infer_expr_type(&args[0])? != HirType::NativeException {
                            return Err("native exception category requires its descriptor".into());
                        }
                        return Ok(HirType::I64);
                    }
                    "__thaw_capture_exception_js_value" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::JsValue, value, name)?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_clear_pending_exception_provenance" => {
                        if !args.is_empty() {
                            return Err(format!("{name} expects no operands"));
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_set_pending_exception_f64"
                    | "__thaw_set_pending_exception_i64"
                    | "__thaw_set_pending_exception_bool" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        let expected = match name.as_str() {
                            "__thaw_set_pending_exception_f64" => HirType::F64,
                            "__thaw_set_pending_exception_i64" => HirType::BigInt,
                            _ => HirType::Bool,
                        };
                        self.expect_type(&expected, value, name)?;
                        return Ok(HirType::Void);
                    }
                    "__thaw_exception_typeof" => {
                        let [tag] = args.as_slice() else {
                            return Err("exception typeof expects one tag".into());
                        };
                        self.expect_type(&HirType::I64, tag, "exception typeof tag")?;
                        return Ok(HirType::Str);
                    }
                    "@@thaw_published_exception_text"
                    | "@@thaw_trusted_exception_text"
                    | "@@thaw_rethrow_pending_exception"
                    | "@@thaw_snapshot_caught_exception" => return Ok(HirType::Str),
                    "__thaw_pending_exception_native_text" => return Ok(HirType::Str),
                    "__thaw_pending_exception_aggregate" => return Ok(HirType::Object(Vec::new())),
                    "__thaw_pending_exception_object" => {
                        return Ok(HirType::Object(Vec::new()));
                    }
                    "__thaw_pending_exception_native" => return Ok(HirType::NativeException),
                    "__thaw_exception_object_present" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        if !matches!(self.infer_expr_type(value)?, HirType::Object(_)) {
                            return Err(format!("{name} expects an object operand"));
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_pending_exception_tag" => return Ok(HirType::I64),
                    "__thaw_pending_exception_i64" => return Ok(HirType::BigInt),
                    "__thaw_pending_exception_f64" => return Ok(HirType::F64),
                    "__thaw_pending_exception_bool" => return Ok(HirType::Bool),
                    "__thaw_set_pending_exception_tag" => {
                        let [tag] = args.as_slice() else {
                            return Err("exception tag setter expects one tag".into());
                        };
                        self.expect_type(&HirType::I64, tag, "exception tag")?;
                        return Ok(HirType::Void);
                    }
                    "__thaw_closure_alias" => {
                        let [adapter, _original] = args.as_slice() else {
                            return Err("closure alias expects an adapter and the original closure".into());
                        };
                        return self.infer_expr_type(adapter);
                    }
                    "__thaw_detach_promise" | "__thaw_detach_rejection" => {
                        let [promise] = args.as_slice() else {
                            return Err("detach Promise expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(promise)?, HirType::Promise(_)) {
                            return Err("detach Promise expects a Promise operand".into());
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_string_char_code_at" => {
                        let [value, index] = args.as_slice() else {
                            return Err("string charCodeAt expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "charCodeAt receiver")?;
                        self.expect_type(&HirType::F64, index, "charCodeAt index")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_intl_compare" | "__thaw_intl_number" | "__thaw_intl_number_text" | "__thaw_intl_number_parts" | "__thaw_intl_date" => {
                        let (expected, result): (&[HirType], HirType) = match name.as_str() {
                            "__thaw_intl_compare" => (
                                &[HirType::Str, HirType::Str, HirType::Str, HirType::Str],
                                HirType::F64,
                            ),
                            "__thaw_intl_number" | "__thaw_intl_number_parts" => {
                                (&[HirType::F64, HirType::Str, HirType::Str], HirType::Str)
                            }
                            "__thaw_intl_number_text" => (&[HirType::Str, HirType::Str, HirType::Str], HirType::Str),
                            _ => (
                                &[HirType::F64, HirType::Str, HirType::Str, HirType::F64],
                                HirType::Str,
                            ),
                        };
                        if args.len() != expected.len() {
                            return Err(format!("{name} expects {} operands", expected.len()));
                        }
                        for (argument, ty) in args.iter().zip(expected) {
                            self.expect_type(ty, argument, "locale operand")?;
                        }
                        return Ok(result);
                    }
                    "__thaw_string_locale_compare" => {
                        let [receiver, other] = args.as_slice() else {
                            return Err("string localeCompare expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, receiver, "localeCompare receiver")?;
                        self.expect_type(&HirType::Str, other, "localeCompare argument")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_string_normalize" => {
                        let [receiver, form] = args.as_slice() else {
                            return Err("string normalize expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, receiver, "normalize receiver")?;
                        self.expect_type(&HirType::Str, form, "normalize form")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_string_split" => {
                        let [receiver, separator, limit] = args.as_slice() else {
                            return Err("string split expects three operands".into());
                        };
                        self.expect_type(&HirType::Str, receiver, "split receiver")?;
                        self.expect_type(&HirType::Str, separator, "split separator")?;
                        self.expect_type(&HirType::F64, limit, "split limit")?;
                        return Ok(HirType::Array(Box::new(HirType::Str)));
                    }
                    "__thaw_string_replace" | "__thaw_string_replace_all" => {
                        let [receiver, search, replacement] = args.as_slice() else {
                            return Err("string replace expects three operands".into());
                        };
                        self.expect_type(&HirType::Str, receiver, "replace receiver")?;
                        self.expect_type(&HirType::Str, search, "replace search")?;
                        self.expect_type(&HirType::Str, replacement, "replace value")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_regex_test" => {
                        let [source, flags, value] = args.as_slice() else {
                            return Err("RegExp.test expects three operands".into());
                        };
                        self.expect_type(&HirType::Str, source, "RegExp.test source")?;
                        self.expect_type(&HirType::Str, flags, "RegExp.test flags")?;
                        self.expect_type(&HirType::Str, value, "RegExp.test value")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_date_now" | "__thaw_performance_now" => {
                        if !args.is_empty() {
                            return Err(format!("{name} expects no operands"));
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_date_get_full_year"
                    | "__thaw_date_get_month"
                    | "__thaw_date_get_date"
                    | "__thaw_date_get_day"
                    | "__thaw_date_get_hours"
                    | "__thaw_date_get_minutes"
                    | "__thaw_date_get_seconds"
                    | "__thaw_date_get_milliseconds"
                    | "__thaw_date_get_local_full_year"
                    | "__thaw_date_get_local_month"
                    | "__thaw_date_get_local_date"
                    | "__thaw_date_get_local_day"
                    | "__thaw_date_get_local_hours"
                    | "__thaw_date_get_local_minutes"
                    | "__thaw_date_get_local_seconds"
                    | "__thaw_date_get_local_milliseconds"
                    | "__thaw_date_get_month_for_full_year"
                    | "__thaw_date_get_date_for_full_year"
                    | "__thaw_date_get_local_month_for_full_year"
                    | "__thaw_date_get_local_date_for_full_year"
                    | "__thaw_date_time_clip"
                    | "__thaw_date_get_timezone_offset" => {
                        let [timestamp] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::F64, timestamp, "Date getter timestamp")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_date_to_iso_string"
                    | "__thaw_date_to_date_string"
                    | "__thaw_date_to_time_string"
                    | "__thaw_date_to_string"
                    | "__thaw_date_to_utc_string" => {
                        let [timestamp] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        self.expect_type(&HirType::F64, timestamp, "Date timestamp")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_bigint_decimal_cmp" => {
                        let [left, right] = args.as_slice() else {
                            return Err("bigint comparison expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, left, "bigint comparison left")?;
                        self.expect_type(&HirType::Str, right, "bigint comparison right")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_bigint_decimal_add"
                    | "__thaw_bigint_decimal_sub"
                    | "__thaw_bigint_decimal_mul"
                    | "__thaw_bigint_decimal_div"
                    | "__thaw_bigint_decimal_mod"
                    | "__thaw_bigint_decimal_and"
                    | "__thaw_bigint_decimal_or"
                    | "__thaw_bigint_decimal_xor"
                    | "__thaw_bigint_decimal_shl"
                    | "__thaw_bigint_decimal_shr" => {
                        let [left, right] = args.as_slice() else {
                            return Err("bigint arithmetic expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, left, "bigint arithmetic left")?;
                        self.expect_type(&HirType::Str, right, "bigint arithmetic right")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_temporal_zone_valid" => {
                        let [zone] = args.as_slice() else {
                            return Err("a time zone check expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, zone, "time zone")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_temporal_zoned_from_string"
                    | "__thaw_temporal_zoned_nanos_from_string"
                    | "__thaw_temporal_zoned_field"
                    | "__thaw_temporal_zoned_plain_timestamp"
                    | "__thaw_temporal_zoned_start_of_day"
                    | "__thaw_temporal_zoned_hours_in_day"
                    | "__thaw_temporal_zoned_transition"
                    | "__thaw_temporal_plain_to_zoned"
                    | "__thaw_temporal_with_fields"
                    | "__thaw_temporal_plain_date_field"
                    | "__thaw_temporal_calendar_field" => return Ok(HirType::F64),
                    "__thaw_temporal_calendar_valid" => return Ok(HirType::Bool),
                    "__thaw_temporal_calendar_month_code"
                    | "__thaw_temporal_calendar_era"
                    | "__thaw_temporal_calendar_from_string"
                    | "__thaw_temporal_duration_balance"
                    | "__thaw_temporal_date_difference" => return Ok(HirType::Str),
                    "__thaw_temporal_month_code" => return Ok(HirType::Str),
                    "__thaw_temporal_zoned_to_string"
                    | "__thaw_temporal_zoned_offset"
                    | "__thaw_temporal_zoned_zone_from_string" => return Ok(HirType::Str),
                    "__thaw_temporal_now"
                    | "__thaw_temporal_now_nanos"
                    | "__thaw_temporal_instant_from_string"
                    | "__thaw_temporal_instant_nanos_from_string"
                    | "__thaw_temporal_plain_date_time_from_string"
                    | "__thaw_temporal_plain_date_time_nanos_from_string"
                    | "__thaw_temporal_plain_month_day_from_string"
                    | "__thaw_temporal_plain_time_from_string"
                    | "__thaw_temporal_plain_time_nanos_from_string"
                    | "__thaw_temporal_shift"
                    | "__thaw_temporal_compare"
                    | "__thaw_temporal_round"
                    | "__thaw_temporal_duration_component"
                    | "__thaw_temporal_duration_from_string"
                    | "__thaw_temporal_duration_nanos_from_string" => return Ok(HirType::F64),
                    "__thaw_temporal_instant_to_string"
                    | "__thaw_temporal_plain_date_to_string"
                    | "__thaw_temporal_plain_date_time_to_string"
                    | "__thaw_temporal_plain_time_to_string"
                    | "__thaw_temporal_plain_year_month_to_string"
                    | "__thaw_temporal_plain_month_day_to_string"
                    | "__thaw_temporal_duration_to_string"
                    | "__thaw_temporal_duration_components_json"
                    | "__thaw_temporal_duration_to_string_components"
                    | "__thaw_temporal_epoch_nanoseconds"
                    | "__thaw_temporal_time_zone_id" => return Ok(HirType::Str),
                    "__thaw_date_set_full_year"
                    | "__thaw_date_set_local_full_year"
                    | "__thaw_date_set_month"
                    | "__thaw_date_set_local_month"
                    | "__thaw_date_set_date"
                    | "__thaw_date_set_local_date"
                    | "__thaw_date_set_hours"
                    | "__thaw_date_set_local_hours"
                    | "__thaw_date_set_minutes"
                    | "__thaw_date_set_local_minutes"
                    | "__thaw_date_set_seconds"
                    | "__thaw_date_set_local_seconds"
                    | "__thaw_date_set_milliseconds"
                    | "__thaw_date_set_local_milliseconds"
                    | "__thaw_date_local"
                    | "__thaw_date_utc" => {
                        for (index, argument) in args.iter().enumerate() {
                            self.expect_type(
                                &HirType::F64,
                                argument,
                                &format!("{name} operand {index}"),
                            )?;
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_date_parse" => {
                        let [text] = args.as_slice() else {
                            return Err("Date.parse expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, text, "Date.parse argument")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_map_size" => {
                        let [map] = args.as_slice() else {
                            return Err("Map/Set size expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(map)?, HirType::Map(_, _) | HirType::Set(_)) {
                            return Err("Map/Set size requires a Map or Set receiver".into());
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_map_clear" => {
                        let [map] = args.as_slice() else {
                            return Err("Map/Set clear expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(map)?, HirType::Map(_, _) | HirType::Set(_)) {
                            return Err("Map/Set clear requires a Map or Set receiver".into());
                        }
                        return Ok(HirType::Void);
                    }
                    "__thaw_map_num_has" | "__thaw_map_num_delete" => {
                        let [map, key] = args.as_slice() else {
                            return Err(format!("{name} expects two operands"));
                        };
                        self.infer_expr_type(map)?;
                        self.expect_type(&HirType::F64, key, "map/set numeric key")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_map_str_has" | "__thaw_map_str_delete" => {
                        let [map, key] = args.as_slice() else {
                            return Err(format!("{name} expects two operands"));
                        };
                        self.infer_expr_type(map)?;
                        // A Symbol key is its wire text, hashed like a string.
                        if self.infer_expr_type(key)? != HirType::Symbol {
                            self.expect_type(&HirType::Str, key, "map/set string key")?;
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_map_ref_has" | "__thaw_map_ref_delete" | "__thaw_map_any_has"
                    | "__thaw_map_any_delete" | "__thaw_map_big_has" | "__thaw_map_big_delete" => {
                        let [map, key] = args.as_slice() else {
                            return Err(format!("{name} expects two operands"));
                        };
                        self.infer_expr_type(map)?;
                        // Any pointer-representable key type is valid here
                        // (identity is hashed, never dereferenced) --
                        // the lowering site already validated eligibility.
                        self.infer_expr_type(key)?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_map_num_get_f64"
                    | "__thaw_map_str_get_f64"
                    | "__thaw_map_ref_get_f64"
                    | "__thaw_map_any_get_f64"
                    | "__thaw_map_big_get_f64" => {
                        return Ok(HirType::F64);
                    }
                    "__thaw_map_num_get_bool"
                    | "__thaw_map_str_get_bool"
                    | "__thaw_map_ref_get_bool"
                    | "__thaw_map_any_get_bool"
                    | "__thaw_map_big_get_bool" => {
                        return Ok(HirType::Bool);
                    }
                    "__thaw_map_num_set"
                    | "__thaw_map_str_set"
                    | "__thaw_map_ref_set"
                    | "__thaw_map_any_set"
                    | "__thaw_map_big_set" => {
                        let [map, ..] = args.as_slice() else {
                            return Err(format!("{name} expects three operands"));
                        };
                        return self.infer_expr_type(map);
                    }
                    "__thaw_regex_search" => {
                        let [value, source, flags] = args.as_slice() else {
                            return Err("String.search expects three operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "search value")?;
                        self.expect_type(&HirType::Str, source, "search source")?;
                        self.expect_type(&HirType::Str, flags, "search flags")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_regex_exec" => {
                        let [source, flags, value, last_index] = args.as_slice() else {
                            return Err("RegExp.exec expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, source, "RegExp.exec source")?;
                        self.expect_type(&HirType::Str, flags, "RegExp.exec flags")?;
                        self.expect_type(&HirType::Str, value, "RegExp.exec value")?;
                        self.expect_type(&HirType::F64, last_index, "RegExp.exec lastIndex")?;
                        return Ok(HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))));
                    }
                    "__thaw_regex_check" => {
                        let [source, flags] = args.as_slice() else {
                            return Err("RegExp check expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, source, "RegExp check source")?;
                        self.expect_type(&HirType::Str, flags, "RegExp check flags")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_regex_exec_groups" => {
                        let [matches] = args.as_slice() else {
                            return Err("RegExp groups expects one operand".into());
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))),
                            matches,
                            "RegExp groups result",
                        )?;
                        return Ok(HirType::Dictionary(Box::new(HirType::Optional(Box::new(
                            HirType::Str,
                        )))));
                    }
                    "__thaw_regex_exec_index" => {
                        let [matches] = args.as_slice() else {
                            return Err("RegExp index expects one operand".into());
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))),
                            matches,
                            "RegExp index result",
                        )?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_regex_exec_input" => {
                        let [matches] = args.as_slice() else {
                            return Err("RegExp input expects one operand".into());
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))),
                            matches,
                            "RegExp input result",
                        )?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_template_strings_register" => {
                        let [cooked, raw] = args.as_slice() else {
                            return Err(
                                "template strings registration expects two operands".into(),
                            );
                        };
                        let array_type = HirType::Array(Box::new(HirType::Str));
                        self.expect_type(&array_type, cooked, "tagged template cooked strings")?;
                        self.expect_type(&array_type, raw, "tagged template raw strings")?;
                        return Ok(HirType::Void);
                    }
                    "__thaw_template_site" => {
                        let [site, cooked, raw] = args.as_slice() else {
                            return Err("template site expects three operands".into());
                        };
                        let array_type = HirType::Array(Box::new(HirType::Str));
                        self.expect_type(&HirType::F64, site, "tagged template site")?;
                        // Invalid escapes make some cooked entries `undefined`
                        // (a null pointer in the same one-pointer layout).
                        if self.infer_expr_type(cooked)?
                            != HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str))))
                        {
                            self.expect_type(&array_type, cooked, "tagged template cooked strings")?;
                        }
                        self.expect_type(&array_type, raw, "tagged template raw strings")?;
                        return Ok(array_type);
                    }
                    "__thaw_template_strings_raw" => {
                        let [cooked] = args.as_slice() else {
                            return Err("template strings .raw expects one operand".into());
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Str)),
                            cooked,
                            "tagged template .raw receiver",
                        )?;
                        return Ok(HirType::Array(Box::new(HirType::Str)));
                    }
                    "__thaw_regex_exec_advance" => {
                        let [value, source, flags, last_index] = args.as_slice() else {
                            return Err("RegExp.exec lastIndex advance expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "RegExp.exec lastIndex value")?;
                        self.expect_type(&HirType::Str, source, "RegExp.exec lastIndex source")?;
                        self.expect_type(&HirType::Str, flags, "RegExp.exec lastIndex flags")?;
                        self.expect_type(&HirType::F64, last_index, "RegExp.exec lastIndex")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_regex_match" => {
                        let [value, source, flags, last_index] = args.as_slice() else {
                            return Err("String.match expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "match receiver")?;
                        self.expect_type(&HirType::Str, source, "match source")?;
                        self.expect_type(&HirType::Str, flags, "match flags")?;
                        self.expect_type(&HirType::F64, last_index, "match lastIndex")?;
                        return Ok(HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))));
                    }
                    "__thaw_regex_match_all" => {
                        let [value, source, flags, last_index] = args.as_slice() else {
                            return Err("String.matchAll expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "matchAll receiver")?;
                        self.expect_type(&HirType::Str, source, "matchAll source")?;
                        self.expect_type(&HirType::Str, flags, "matchAll flags")?;
                        self.expect_type(&HirType::F64, last_index, "matchAll lastIndex")?;
                        return Ok(HirType::Array(Box::new(HirType::Array(Box::new(
                            HirType::Optional(Box::new(HirType::Str)),
                        )))));
                    }
                    "__thaw_regex_replace" | "__thaw_regex_replace_all" => {
                        let [value, source, flags, replacement] = args.as_slice() else {
                            return Err("RegExp replace expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "replace receiver")?;
                        self.expect_type(&HirType::Str, source, "replace source")?;
                        self.expect_type(&HirType::Str, flags, "replace flags")?;
                        self.expect_type(&HirType::Str, replacement, "replace value")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_regex_split" => {
                        let [value, source, flags, limit] = args.as_slice() else {
                            return Err("String.split expects four operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "split receiver")?;
                        self.expect_type(&HirType::Str, source, "split source")?;
                        self.expect_type(&HirType::Str, flags, "split flags")?;
                        self.expect_type(&HirType::F64, limit, "split limit")?;
                        return Ok(HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))));
                    }
                    "__thaw_string_code_point_at" => {
                        let [value, index] = args.as_slice() else {
                            return Err("string codePointAt expects two operands".into());
                        };
                        self.expect_type(&HirType::Str, value, "codePointAt receiver")?;
                        self.expect_type(&HirType::F64, index, "codePointAt index")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_json_is_plain" => {
                        let [value] = args.as_slice() else {
                            return Err("plain-tree check expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "plain-tree JSON operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_is_array" => {
                        let [value] = args.as_slice() else {
                            return Err("Array.isArray expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "Array.isArray JSON operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_array_join" => {
                        let [value, separator] = args.as_slice() else {
                            return Err("Array.join expects a value and separator".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(
                            ty,
                            HirType::Json | HirType::Dictionary(_) | HirType::JsValue
                        ) {
                            return Err(format!(
                                "__thaw_json_array_join expected a JSON value, got {ty:?}"
                            ));
                        }
                        self.expect_type(&HirType::Str, separator, "Array.join separator")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_json_is_buffer" => {
                        let [value] = args.as_slice() else {
                            return Err("Buffer.isBuffer expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "Buffer.isBuffer JSON operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_set_prototype" => {
                        let [object, prototype] = args.as_slice() else {
                            return Err("__thaw_json_set_prototype expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, object, "Object.setPrototypeOf target")?;
                        self.expect_type(
                            &HirType::Json,
                            prototype,
                            "Object.setPrototypeOf prototype",
                        )?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_get_prototype" => {
                        let [object] = args.as_slice() else {
                            return Err("Object.getPrototypeOf expects one operand".into());
                        };
                        if !matches!(self.infer_expr_type(object)?, HirType::Dictionary(_)) {
                            self.expect_type(&HirType::Json, object, "Object.getPrototypeOf operand")?;
                        }
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_get_mut" => {
                        let [object, key] = args.as_slice() else {
                            return Err("__thaw_json_get_mut expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, object, "nested JSON assignment target")?;
                        self.expect_type(&HirType::Str, key, "nested JSON assignment key")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_index_get_mut" => {
                        let [object, index] = args.as_slice() else {
                            return Err("__thaw_json_index_get_mut expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, object, "nested JSON assignment target")?;
                        self.expect_type(&HirType::F64, index, "nested JSON assignment index")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_from_bytes" | "__thaw_json_from_typed" => return Ok(HirType::Json),
                    "__thaw_json_worker_encode" => return Ok(HirType::Str),
                    "__thaw_json_worker_decode" => return Ok(HirType::Json),
                    "__thaw_json_as_bytes" => {
                        let [value] = args.as_slice() else {
                            return Err("`__thaw_json_as_bytes` expects one operand".into());
                        };
                        return self.infer_expr_type(value);
                    }
                    "__thaw_json_clone" => {
                        let [value] = args.as_slice() else {
                            return Err("structuredClone expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "structuredClone JSON operand")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_keys" | "__thaw_json_for_in_keys" | "__thaw_json_own_keys"
                    | "__thaw_json_own_symbols" => {
                        let [value] = args.as_slice() else {
                            return Err("Object.keys expects one operand".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "Object.keys expected a JSON value or dictionary, got {ty:?}"
                            ));
                        }
                        return Ok(HirType::Array(Box::new(if name != "__thaw_json_keys" && name != "__thaw_json_for_in_keys" {
                            HirType::Json
                        } else {
                            HirType::Str
                        })));
                    }
                    "__thaw_array_keys" => {
                        let [value, include_length] = args.as_slice() else {
                            return Err("array keys expects an array and length flag".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Array(_) | HirType::Tuple(_)) {
                            return Err(format!("Object.keys expected an array, got {ty:?}"));
                        }
                        self.expect_type(&HirType::Bool, include_length, "array length key flag")?;
                        return Ok(HirType::Array(Box::new(HirType::Str)));
                    }
                    "__thaw_json_values" => {
                        let [value] = args.as_slice() else {
                            return Err("Object.values expects one operand".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Json)
                            && !matches!(
                                &ty,
                                HirType::Dictionary(element)
                                    if element.as_ref() == &HirType::Json
                            )
                        {
                            return Err(format!(
                                "Object.values expected JSON or a JSON-valued dictionary, got {ty:?}"
                            ));
                        }
                        return Ok(HirType::Array(Box::new(HirType::Json)));
                    }
                    "__thaw_json_number_values"
                    | "__thaw_json_string_values"
                    | "__thaw_json_bool_values" => {
                        let [value] = args.as_slice() else {
                            return Err("Object.values expects one operand".into());
                        };
                        let element = match name.as_str() {
                            "__thaw_json_number_values" => HirType::F64,
                            "__thaw_json_string_values" => HirType::Str,
                            _ => HirType::Bool,
                        };
                        self.expect_type(
                            &HirType::Dictionary(Box::new(element.clone())),
                            value,
                            "Object.values dictionary operand",
                        )?;
                        return Ok(HirType::Array(Box::new(element)));
                    }
                    "__thaw_json_entries" => {
                        let [value] = args.as_slice() else {
                            return Err("Object.entries expects one operand".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Json)
                            && !matches!(
                                &ty,
                                HirType::Dictionary(element)
                                    if element.as_ref() == &HirType::Json
                            )
                        {
                            return Err(format!(
                                "Object.entries expected JSON or a JSON-valued dictionary, got {ty:?}"
                            ));
                        }
                        return Ok(HirType::Array(Box::new(HirType::Tuple(vec![
                            HirType::Str,
                            HirType::Json,
                        ]))));
                    }
                    "__thaw_json_number_entries"
                    | "__thaw_json_string_entries"
                    | "__thaw_json_bool_entries" => {
                        let [value] = args.as_slice() else {
                            return Err("Object.entries expects one operand".into());
                        };
                        let element = match name.as_str() {
                            "__thaw_json_number_entries" => HirType::F64,
                            "__thaw_json_string_entries" => HirType::Str,
                            _ => HirType::Bool,
                        };
                        self.expect_type(
                            &HirType::Dictionary(Box::new(element.clone())),
                            value,
                            "Object.entries dictionary operand",
                        )?;
                        return Ok(HirType::Array(Box::new(HirType::Tuple(vec![
                            HirType::Str,
                            element,
                        ]))));
                    }
                    "__thaw_json_object_from_number_entries"
                    | "__thaw_json_object_from_string_entries"
                    | "__thaw_json_object_from_bool_entries"
                    | "__thaw_json_object_from_json_entries" => {
                        let [entries] = args.as_slice() else {
                            return Err("Object.fromEntries expects one operand".into());
                        };
                        let element = match name.as_str() {
                            "__thaw_json_object_from_number_entries" => HirType::F64,
                            "__thaw_json_object_from_string_entries" => HirType::Str,
                            "__thaw_json_object_from_bool_entries" => HirType::Bool,
                            _ => HirType::Json,
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Tuple(vec![
                                HirType::Str,
                                element.clone(),
                            ]))),
                            entries,
                            "Object.fromEntries operand",
                        )?;
                        return Ok(HirType::Dictionary(Box::new(element)));
                    }
                    "__thaw_json_object_assign" => {
                        let [target, source] = args.as_slice() else {
                            return Err("Object.assign expects two internal operands".into());
                        };
                        let target_type = self.infer_expr_type(target)?;
                        let source_type = self.infer_expr_type(source)?;
                        if target_type != source_type
                            || !matches!(target_type, HirType::Json | HirType::Dictionary(_))
                        {
                            return Err(format!(
                                "Object.assign requires matching JSON or dictionary operands, got {target_type:?} and {source_type:?}"
                            ));
                        }
                        return Ok(target_type);
                    }
                    "__thaw_json_array_at" | "__thaw_json_array_slice_range" => {
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_array_pop" | "__thaw_json_array_shift" => {
                        let [target] = args.as_slice() else {
                            return Err("array pop/shift expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, target, "array pop/shift target")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_array_push" => {
                        let [target, value] = args.as_slice() else {
                            return Err("array push expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, target, "array push target")?;
                        self.expect_type(&HirType::Json, value, "array push value")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_json_array_assign" => {
                        let [target, source] = args.as_slice() else {
                            return Err("array write-back expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, target, "array write-back target")?;
                        self.expect_type(&HirType::Json, source, "array write-back source")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_array_slice" => {
                        let [value, start] = args.as_slice() else {
                            return Err("dynamic array rest expects two operands".into());
                        };
                        self.expect_type(&HirType::Json, value, "dynamic array rest source")?;
                        self.expect_type(&HirType::F64, start, "dynamic array rest start")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_own_number" | "__thaw_json_peek_number" | "__thaw_json_field_length"
                    | "__thaw_json_element_number" => return Ok(HirType::F64),
                    "__thaw_json_release" => return Ok(HirType::Void),
                    "__thaw_json_quote" | "__thaw_json_scalar_array" => return Ok(HirType::Str),
                    "__thaw_json_meta_unused" => return Ok(HirType::Bool),
                    "__thaw_json_has_own" | "__thaw_json_property_is_enumerable" | "__thaw_json_has"
                    | "__thaw_json_object_delete_reflect" => {
                        let [value, key] = args.as_slice() else {
                            return Err("Object.hasOwn expects two operands".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "Object.hasOwn expected a JSON value or dictionary, got {ty:?}"
                            ));
                        }
                        self.expect_type(&HirType::Str, key, "Object.hasOwn key")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_is_null" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON null check expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "JSON null check operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_is_object_like" | "__thaw_json_instanceof_object" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON object check expects one operand".into());
                        };
                        let ty = self.infer_expr_type(value)?;
                        if !matches!(ty, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!("JSON object check expected JSON or dictionary, got {ty:?}"));
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_is_undefined" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON undefined check expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "JSON undefined check operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_is_nullish" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON nullish check expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "JSON nullish check operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_typeof" => return Ok(HirType::Str),
                    "__thaw_json_object_tag" => return Ok(HirType::Str),
                    "__thaw_json_stringify_scope" => {
                        let [value] = args.as_slice() else {
                            return Err(format!("{name} expects one operand"));
                        };
                        return self.infer_expr_type(value);
                    }
                    crate::compiler_helpers::JSON_UNDEFINED | "__thaw_json_null" => {
                        if !args.is_empty() {
                            return Err(format!("{name} expects no operands"));
                        }
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_receiver_number" | "__thaw_json_box_number" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON number expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, value, "JSON number")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_receiver_bool" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON bool expects one operand".into());
                        };
                        self.expect_type(&HirType::Bool, value, "JSON bool")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_error_to_string" | "__thaw_json_error_stack" => {
                        let [value] = args.as_slice() else {
                            return Err("caught JSON error helper expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "caught JSON error value")?;
                        return Ok(if name == "__thaw_json_error_stack" { HirType::Json } else { HirType::Str });
                    }
                    "__thaw_json_receiver_string" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON string expects one operand".into());
                        };
                        self.expect_type(&HirType::Str, value, "JSON string")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_host_from_borrowed_dynamic" => {
                        let [value] = args.as_slice() else {
                            return Err("borrowed live JSON host conversion expects one handle".into());
                        };
                        self.expect_type(&HirType::JsValue, value, "borrowed live JSON host handle")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_track_owned" => {
                        let [value] = args.as_slice() else {
                            return Err("owned catch JSON root expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "owned catch JSON root")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_decode_native_argument" => {
                        let [HirExpr::TypedClosure(target, value)] = args.as_slice() else {
                            return Err("checked native argument needs its target type".into());
                        };
                        self.expect_type(&HirType::Json, value, "checked native argument")?;
                        return Ok(target.clone());
                    }
                    "__thaw_dynamic_object_literal" => {
                        // the builder block, then five operands per member (see `lower/objects.rs`)
                        let Some((_, members)) = args.split_first() else {
                            return Err("live object literal marker expects its builder block".into());
                        };
                        if members.len() % 5 != 0 {
                            return Err("live object literal marker expects five operands per member".into());
                        }
                        return Ok(HirType::Json);
                    }
                    crate::compiler_helpers::JSON_HOST_FROM_DYNAMIC => {
                        let [value] = args.as_slice() else {
                            return Err("live JSON host conversion expects one handle".into());
                        };
                        self.expect_type(&HirType::JsValue, value, "live JSON host handle")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_from_consumed_dynamic" => {
                        let [value] = args.as_slice() else {
                            return Err("consuming live JSON conversion expects one handle".into());
                        };
                        self.expect_type(&HirType::JsValue, value, "consumed live JSON handle")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_argument_array" => {
                        for value in args {
                            self.expect_type(&HirType::Json, value, "dynamic JSON argument")?;
                        }
                        return Ok(HirType::Json);
                    }
                    "__thaw_tjs_live_owner_arg" => {
                        let [projected, original] = args.as_slice() else {
                            return Err("live owner argument expects a handle and the original value".into());
                        };
                        self.expect_type(&HirType::JsValue, projected, "live owner handle")?;
                        return self.infer_expr_type_inner(original);
                    }
                    "__thaw_json_prototype_unrecorded" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON prototype probe expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "JSON prototype probe")?;
                        return Ok(HirType::I64);
                    }
                    "__thaw_json_borrowed_handle_id" => {
                        let [value] = args.as_slice() else {
                            return Err("borrowed JSON handle probe expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "borrowed JSON handle")?;
                        return Ok(HirType::I64);
                    }
                    "__thaw_strict_retained_handles" => {
                        let [left, right] = args.as_slice() else {
                            return Err("retained handle comparison expects two operands".into());
                        };
                        for operand in [left, right] {
                            if !matches!(self.infer_expr_type(operand)?, HirType::BigInt | HirType::JsValue) {
                                return Err("retained handle comparison expects handle operands".into());
                            }
                        }
                        return Ok(HirType::Bool);
                    }
                    "__thaw_json_receiver_bigint" => {
                        let [value] = args.as_slice() else {
                            return Err("JSON bigint expects one operand".into());
                        };
                        self.expect_type(&HirType::BigInt, value, "JSON bigint")?;
                        return Ok(HirType::Json);
                    }
                    "__thaw_json_as_bigint_i64" => {
                        let [value] = args.as_slice() else {
                            return Err("checked Json BigInt assertion expects one operand".into());
                        };
                        self.expect_type(&HirType::Json, value, "checked Json BigInt assertion")?;
                        return Ok(HirType::BigInt);
                    }
                    "__thaw_json_is_date_shape" => return Ok(HirType::Bool),
                    "__thaw_json_is_buffer_shape" | "__thaw_json_is_bytes" | "__thaw_json_bytes_unusable" | "__thaw_json_is_bigint" | "__thaw_json_is_live_iterable" | "__thaw_json_is_native_iterator" | "__thaw_json_is_not_iterable"
                    | "__thaw_json_is_primitive_operand" => return Ok(HirType::Bool),
                    "__thaw_is_unset_number" | "__thaw_live_add_guard" => return Ok(HirType::Bool),
                    "__thaw_native_subclass_mark" => {
                        let Some(base) = args.first() else {
                            return Err("subclass mark expects a collection".into());
                        };
                        return self.infer_expr_type(base);
                    }
                    "__thaw_named_function" => {
                        let Some(closure) = args.first() else {
                            return Err("named function expects a closure".into());
                        };
                        return self.infer_expr_type(closure);
                    }
                    "__thaw_console_bytes" => return Ok(HirType::Array(Box::new(HirType::F64))),
                    "__thaw_console_typed" => {
                        let [HirExpr::TypedClosure(ty, _)] = args.as_slice() else {
                            return Err("console type tag needs its type".into());
                        };
                        return Ok(ty.clone());
                    }
                    "__thaw_json_date_timestamp" => return Ok(HirType::F64),
                    "__thaw_json_date_set_timestamp" => return Ok(HirType::F64),
                    "__thaw_json_brand_wrapper" => return Ok(HirType::Json),
                    "__thaw_json_has_wrapper_key" | "__thaw_json_is_error_instance"
                    | "__thaw_json_mark_error_projection" => {
                        return Ok(HirType::Bool)
                    }
                    "__thaw_json_map_or_set_entries"
                    | "__thaw_json_for_of_values"
                    | "__thaw_json_map_or_set_get"
                    | "__thaw_json_map_or_set_set"
                    | "__thaw_json_map_or_set_add"
                    | "__thaw_json_map_or_set_delete"
                    | "__thaw_json_map_or_set_clear" => {
                        return Ok(HirType::Json)
                    }
                    "__thaw_json_map_or_set_has" => return Ok(HirType::Bool),
                    "__thaw_json_map_or_set_keys"
                    | "__thaw_json_map_or_set_values"
                    | "__thaw_json_map_or_set_entries_view" => {
                        return Ok(HirType::Array(Box::new(HirType::Json)))
                    }
                    "__thaw_json_object_is"
                    | "__thaw_json_object_is_number"
                    | "__thaw_json_object_is_string"
                    | "__thaw_json_object_is_bool" => {
                        return Ok(HirType::Bool);
                    }
                    "__thaw_number_is_nan"
                    | "__thaw_number_is_finite"
                    | "__thaw_number_is_integer"
                    | "__thaw_number_is_safe_integer" => {
                        let [argument] = args.as_slice() else {
                            return Err("number predicate expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "number predicate")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_number_object_is" => {
                        let [left, right] = args.as_slice() else {
                            return Err("Object.is number comparison expects two operands".into());
                        };
                        self.expect_type(&HirType::F64, left, "Object.is left operand")?;
                        self.expect_type(&HirType::F64, right, "Object.is right operand")?;
                        return Ok(HirType::Bool);
                    }
                    "__thaw_number_neg" | "__thaw_math_abs" | "__thaw_math_floor"
                    | "__thaw_math_ceil" | "__thaw_math_trunc" | "__thaw_math_sqrt"
                    | "__thaw_math_sign" | "__thaw_math_round" | "__thaw_math_exp"
                    | "__thaw_math_log" | "__thaw_math_log2" | "__thaw_math_log10"
                    | "__thaw_math_sin" | "__thaw_math_cos" | "__thaw_math_tan"
                    | "__thaw_math_asin" | "__thaw_math_acos" | "__thaw_math_atan"
                    | "__thaw_math_sinh" | "__thaw_math_cosh" | "__thaw_math_tanh"
                    | "__thaw_math_cbrt" | "__thaw_math_acosh" | "__thaw_math_asinh"
                    | "__thaw_math_atanh" | "__thaw_math_expm1" | "__thaw_math_log1p" => {
                        let [argument] = args.as_slice() else {
                            return Err("unary Math function expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "Math operand")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_fround" | "__thaw_math_clz32" => {
                        let [argument] = args.as_slice() else {
                            return Err("unary Math function expects one operand".into());
                        };
                        self.expect_type(&HirType::F64, argument, "Math operand")?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_sum_precise" => {
                        let [array] = args.as_slice() else {
                            return Err("Math.sumPrecise expects one operand".into());
                        };
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::F64)),
                            array,
                            "Math.sumPrecise argument",
                        )?;
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_random" => {
                        if !args.is_empty() {
                            return Err("Math.random expects no operands".into());
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_pow" => {
                        if args.len() != 2 {
                            return Err("Math.pow expects two operands".into());
                        }
                        for argument in args {
                            self.expect_type(&HirType::F64, argument, "Math.pow operand")?;
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_atan2" => {
                        if args.len() != 2 {
                            return Err("Math.atan2 expects two operands".into());
                        }
                        for argument in args {
                            self.expect_type(&HirType::F64, argument, "Math.atan2 operand")?;
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_imul" => {
                        if args.len() != 2 {
                            return Err("Math.imul expects two operands".into());
                        }
                        for argument in args {
                            self.expect_type(&HirType::F64, argument, "Math.imul operand")?;
                        }
                        return Ok(HirType::F64);
                    }
                    "__thaw_math_min" | "__thaw_math_max" | "__thaw_math_hypot" => {
                        for argument in args {
                            self.expect_type(&HirType::F64, argument, "Math extrema operand")?;
                        }
                        return Ok(HirType::F64);
                    }
                    "fetch" => return Ok(HirType::Str),
                    "sleep" => return Ok(HirType::Promise(Box::new(HirType::Void))),
                    "__thaw_timer_set" | "__thaw_timer_ref" | "__thaw_timer_unref"
                    | "__thaw_timer_refresh" => return Ok(HirType::I64),
                    "__thaw_timer_clear" => return Ok(HirType::Void),
                    "__thaw_timer_has_ref" => return Ok(HirType::Bool),
                    "Promise.all" => {
                        for (index, arg) in args.iter().enumerate() {
                            match self.infer_expr_type(arg)? {
                                HirType::Promise(value) if *value == HirType::F64 => {}
                                HirType::F64
                                    if matches!(arg, HirExpr::Call(callee, _)
                                        if matches!(callee.as_ref(), HirExpr::Var(name)
                                            if self.signatures.get(name).is_some_and(|signature| signature.is_async && signature.ret == HirType::F64))) => {}
                                other => {
                                    return Err(format!(
                                        "Promise.all element {index} must be Promise<number>, got {other:?}"
                                    ))
                                }
                            }
                        }
                        return Ok(HirType::Promise(Box::new(HirType::Array(Box::new(
                            HirType::F64,
                        )))));
                    }
                    "JSON.parse" => return Ok(HirType::Json),
                    "JSON.stringify" | "__thaw_json_encode" | "__thaw_json_stringify_plain" => {
                        return Ok(HirType::Str)
                    }
                    "__thaw_json_stringify_number_space" => {
                        let [value, space] = args.as_slice() else {
                            return Err("JSON.stringify expects value and number space".into());
                        };
                        let value_type = self.infer_expr_type(value)?;
                        if !matches!(value_type, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "JSON.stringify expected JSON or dictionary, got {value_type:?}"
                            ));
                        }
                        self.expect_type(&HirType::F64, space, "JSON.stringify space")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_json_stringify_string_space" => {
                        let [value, space] = args.as_slice() else {
                            return Err("JSON.stringify expects value and string space".into());
                        };
                        let value_type = self.infer_expr_type(value)?;
                        if !matches!(value_type, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "JSON.stringify expected JSON or dictionary, got {value_type:?}"
                            ));
                        }
                        self.expect_type(&HirType::Str, space, "JSON.stringify space")?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_json_stringify_keys" => {
                        let [value, keys] = args.as_slice() else {
                            return Err("JSON.stringify expects value and replacer keys".into());
                        };
                        let value_type = self.infer_expr_type(value)?;
                        if !matches!(value_type, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "JSON.stringify expected JSON or dictionary, got {value_type:?}"
                            ));
                        }
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Str)),
                            keys,
                            "JSON.stringify replacer",
                        )?;
                        return Ok(HirType::Str);
                    }
                    "__thaw_json_stringify_keys_number_space"
                    | "__thaw_json_stringify_keys_string_space" => {
                        let [value, keys, space] = args.as_slice() else {
                            return Err(
                                "JSON.stringify expects value, replacer keys and space".into()
                            );
                        };
                        let value_type = self.infer_expr_type(value)?;
                        if !matches!(value_type, HirType::Json | HirType::Dictionary(_)) {
                            return Err(format!(
                                "JSON.stringify expected JSON or dictionary, got {value_type:?}"
                            ));
                        }
                        self.expect_type(
                            &HirType::Array(Box::new(HirType::Str)),
                            keys,
                            "JSON.stringify replacer",
                        )?;
                        let space_type = if name.ends_with("number_space") {
                            HirType::F64
                        } else {
                            HirType::Str
                        };
                        self.expect_type(&space_type, space, "JSON.stringify space")?;
                        return Ok(HirType::Str);
                    }
                    // retired fallback path (docs/design/bridge.md
                    // section 7): `loadScript` evaluates JS source into
                    // the global engine context; `callDynamic` calls a
                    // top-level function it defined, by name, with `Json`
                    // args in and a `Json` result out.
                    "loadScript" | "loadThawJs" | "declareThawJs" => return Ok(HirType::Bool),
                    // the last operand crosses as a `Json` pointer: any other type would be read as one
                    "callDynamic" | "callDynamicValue" | "callDynamicValueHandle" | "callDynamicMethod"
                    | "callDynamicMethodHandle"
                        if match args.last() {
                            Some(arguments) => self.infer_expr_type(arguments)? != HirType::Json,
                            None => true,
                        } =>
                    {
                        return Err(format!(
                            "`{name}` takes its arguments as an `any` array, e.g. `JSON.parse(\"[1]\")`"
                        ));
                    }
                    "callDynamic" => return Ok(HirType::Json),
                    "newDynamicFunction" | "__thaw_eval_class_token" => return Ok(HirType::JsValue),
                    "getDynamicValue" => return Ok(HirType::JsValue),
                    "callDynamicValue" => return Ok(HirType::Json),
                    "callNativeAddonValue" => return Ok(HirType::Json),
                    "callDynamicValueHandle" | crate::compiler_helpers::TO_ITERATOR_EXACT | "__thaw_to_async_iterator_exact"
                    | "__thaw_dynamic_iterator_step_begin" =>
                        return Ok(HirType::JsValue),
                    "resolveDynamicValue" => return Ok(HirType::JsValue),
                    "__thaw_js_await_handle" => {
                        return Ok(HirType::Promise(Box::new(HirType::JsValue)))
                    }
                    "callDynamicValueWithValue" => return Ok(HirType::Json),
                    "releaseDynamicValue" => return Ok(HirType::Bool),
                    "getDynamicProperty" => return Ok(HirType::JsValue),
                    "__thaw_super_static_base_handle" | "__thaw_track_generator_super_base" =>
                        return Ok(HirType::JsValue),
                    "__thaw_release_generator_super_base" => return Ok(HirType::Bool),
                    "__thaw_get_static_property_json" | "__thaw_get_super_static_property_json"
                    | "__thaw_static_binary_json" | "__thaw_static_update_pair_json" => return Ok(HirType::Json),
                    "setDynamicProperty" | "setDynamicPropertyJson" | "__thaw_set_static_property_json"
                    | "__thaw_define_static_property"
                    | "__thaw_set_super_static_property_json"
                    | "deleteDynamicProperty" | "hasDynamicProperty" => {
                        return Ok(HirType::Bool)
                    }
                    "callDynamicMethod" | "__thaw_dynamic_iterator_step_exact"
                    | "__thaw_call_selected_dynamic_method"
                    | "__thaw_call_selected_static_method"
                    | "__thaw_call_selected_super_static_method" => return Ok(HirType::Json),
                    // Sibling of `callDynamicMethod` for a method whose
                    // own result is itself a `JsValue` rather than plain
                    // data -- see `lower_dynamic_value_method_call`'s doc
                    // comment for how a call chooses between the two.
                    "callDynamicMethodHandle" | "callDynamicMethodHandleRaw"
                    | crate::compiler_helpers::CALL_SELECTED_DYNAMIC_METHOD_HANDLE
                    | "__thaw_call_selected_dynamic_method_raw"
                    | "__thaw_call_selected_static_method_handle"
                    | "__thaw_call_selected_static_method_raw" => {
                        return Ok(HirType::JsValue)
                    }
                    "readDynamicValue" => return Ok(HirType::Json),
                    "retainDynamicJson" | "retainDynamicNative" => return Ok(HirType::JsValue),
                    "retainEventKey" => return Ok(HirType::JsValue),
                    "__thaw_mark_typed_wrapper_json_argument" => return Ok(HirType::Json),
                    "@@thaw_retain_borrowed_dynamic_handle" => return Ok(HirType::JsValue),
                    "callDynamicValueMixed" => return Ok(HirType::Json),
                    "callDynamicValueMixedExact" => return Ok(HirType::Json),
                    "callDynamicValueMixedNativeJson" => return Ok(HirType::Json),
                    "__thaw_register_native_identity" => return Ok(HirType::Json),
                    name if name.starts_with("__thaw_shim_view_") => return Ok(HirType::Json),
                    "__thaw_lookup_native_object" =>
                        return Ok(HirType::Optional(Box::new(HirType::JsValue))),
                    // Owner behind a live view: the witness argument only carries the element type.
                    "__thaw_native_view_target" => {
                        let witness = args.get(2).ok_or("native view target expects a type witness")?;
                        return Ok(HirType::Optional(Box::new(self.infer_expr_type(witness)?)));
                    }
                    "__thaw_json_link_native" | "__thaw_json_link_native_object" | "__thaw_json_link_native_tree"
                    | "__thaw_json_note_view_copy" =>
                        return Ok(HirType::Void),
                    "__thaw_json_has_native_link" => return Ok(HirType::Bool),
                    "__thaw_json_linked_array" => return Ok(HirType::Json),
                    "__thaw_lookup_native_projector" =>
                        return Ok(HirType::Optional(Box::new(HirType::Function(
                            Vec::new(), Box::new(HirType::JsValue))))),
                    "__thaw_lookup_native_exception_describer" =>
                        return Ok(HirType::Optional(Box::new(HirType::Function(
                            Vec::new(), Box::new(HirType::Json))))),
                    "__thaw_register_native_exception_describer"
                    | "__thaw_register_native_object_projector"
                    | "__thaw_register_native_object_layout" => return Ok(HirType::Bool),
                    "__thaw_release_native_projection_callbacks" => return Ok(HirType::Void),
                    "__thaw_require_native_owner" => return Ok(HirType::Void),
                    "callDynamicValueMixedHandle" | "__thaw_build_native_object_wrapper"
                    | "__thaw_intern_native_object" => return Ok(HirType::JsValue),
                    "constructDynamicValue"
                    | crate::compiler_helpers::CONSTRUCT_DERIVED
                    | crate::compiler_helpers::AOT_CLASS_HANDLE
                    | crate::compiler_helpers::AOT_EVAL_CLASS_HANDLE
                    | crate::compiler_helpers::REGISTER_AOT_CLASS
                    | crate::compiler_helpers::AOT_BASE_HANDLE => return Ok(HirType::JsValue),
                    crate::compiler_helpers::AOT_CONSTRUCTED
                    | crate::compiler_helpers::AOT_MARK_WRITTEN
                    | crate::compiler_helpers::AOT_IS_WRITTEN => return Ok(HirType::Bool),
                    "loadNativeAddon" => return Ok(HirType::Bool),
                    "loadNativeAddonEmbedded" => return Ok(HirType::Bool),
                    "embedExecutable" => return Ok(HirType::Str),
                    "setProcessEnv" => return Ok(HirType::Bool),
                    "loadNativeSharedLibraryEmbedded" => return Ok(HirType::Bool),
                    "loadNativeSharedLibrary" => return Ok(HirType::Bool),
                    "callNativeAddon" => return Ok(HirType::Json),
                    "callNativeAddonWithCallback" => return Ok(HirType::Json),
                    "pollNativeAddonEvents" => return Ok(HirType::F64),
                    // Wraps a real compiled (native) function value as a
                    // live, retained JS-engine-callable value -- see
                    // `coerce_to_declared`'s own doc comment for why this
                    // is built here instead of a bare pass-through the
                    // way `JsValue`/`Undefined` are.
                    "registerNativeCallback" | "registerNativeCallbackGraph"
                    | "__thaw_register_native_method_callback_graph" => return Ok(HirType::JsValue),
                    _ => {}
                }
                if let Some(HirType::Function(params, ret)) = self.scope.get(name) {
                    if params.len() != args.len() {
                        return Err(format!(
                            "function value `{name}` expects {} argument(s), got {}",
                            params.len(),
                            args.len()
                        ));
                    }
                    return Ok(ret.as_ref().clone());
                }
                if let Some(HirType::FunctionWithThis(_, visible)) = self.scope.get(name) {
                    let (params, ret) = match visible.as_ref() {
                        HirType::Function(params, ret) => (params.len(), ret.as_ref()),
                        HirType::CallableFunction(params, _, rest, ret) =>
                            (params.len() + usize::from(rest.is_some()), ret.as_ref()),
                        _ => return Err("receiver-aware function has invalid signature".into()),
                    };
                    if params != args.len() {
                        return Err(format!("function value expects {params} argument(s), got {}", args.len()));
                    }
                    return Ok(ret.clone());
                }
                if let Some(HirType::CallableFunction(params, _, rest, ret)) = self.scope.get(name)
                {
                    let abi_count = params.len() + usize::from(rest.is_some());
                    if abi_count != args.len() {
                        return Err(format!(
                            "callable function value `{name}` expects {abi_count} ABI argument(s), got {}",
                            args.len()
                        ));
                    }
                    return Ok(ret.as_ref().clone());
                }
                if let Some(return_type) = self.generic_call_returns.get(name) {
                    return Ok(return_type.clone());
                }
                let signature = self.signatures.get(name).or_else(|| {
                    name.split_once("__thaw_")
                        .and_then(|(base, _)| self.signatures.get(base))
                        .filter(|signature| !signature.generic_type_params.is_empty())
                });
                match signature {
                    Some(sig) => {
                        if !sig.generic_type_params.is_empty() {
                            let actual = args
                                .iter()
                                .map(|arg| self.infer_expr_type(arg))
                                .collect::<Result<Vec<_>, _>>()?;
                            let (receiver, visible) = if sig.uses_this {
                                let Some((receiver, visible)) = actual.split_first() else {
                                    return Err(format!("generic function `{name}` needs a thisArg"));
                                };
                                (Some(receiver), visible)
                            } else {
                                (None, actual.as_slice())
                            };
                            let types = infer_generic_type_tuple_with_receiver(
                                sig,
                                visible,
                                receiver,
                                self.interfaces,
                                self.generic_interfaces,
                                None,
                            )?;
                            let substitution = sig
                                .generic_type_params
                                .iter()
                                .cloned()
                                .zip(types)
                                .collect::<HashMap<_, _>>();
                            resolve_ts_type_with_substitution(
                                sig.generic_return_type
                                    .as_ref()
                                    .expect("generic return type"),
                                &substitution,
                                self.interfaces,
                                self.generic_interfaces,
                                &mut Vec::new(),
                            )
                        } else if sig.is_async {
                            Ok(HirType::Promise(Box::new(sig.ret.clone())))
                        } else {
                            Ok(sig.ret.clone())
                        }
                    }
                    None => Err(commonjs_global_error(name).unwrap_or_else(|| format!("call to unknown function `{name}`"))),
                }
            }
            HirExpr::FunctionCallWithThis(_, _, _, _, ret) => Ok(ret.clone()),
            HirExpr::FunctionBindThis(_, _, bound, params, ret) => Ok(HirType::Function(
                params[bound.len()..].to_vec(),
                Box::new(ret.clone()),
            )),
            HirExpr::PromiseAll(_, element) => Ok(HirType::Promise(Box::new(HirType::Array(
                Box::new(element.clone()),
            )))),
            // `Promise.all` over void promises only joins them: it resolves to void.
            HirExpr::PromiseAllArray(_, HirType::Void) => Ok(HirType::Promise(Box::new(HirType::Void))),
            HirExpr::PromiseAllArray(_, element) => Ok(HirType::Promise(Box::new(HirType::Array(
                Box::new(element.clone()),
            )))),
            HirExpr::PromiseAllTuple(_, elements) => {
                Ok(HirType::Promise(Box::new(HirType::Tuple(elements.clone()))))
            }
            HirExpr::PromiseRace(_, element)
            | HirExpr::PromiseRaceArray(_, element)
            | HirExpr::PromiseAny(_, element)
            | HirExpr::PromiseAnyArray(_, element) => {
                Ok(HirType::Promise(Box::new(element.clone())))
            }
            HirExpr::PromiseAllSettled(_, element)
            | HirExpr::PromiseAllSettledArray(_, element) => Ok(HirType::Promise(Box::new(
                HirType::Array(Box::new(promise_settled_result_type(element.clone()))),
            ))),
            HirExpr::PromiseNew(_, resolved, _, _) | HirExpr::PromiseNewMixed(_, resolved, _, _) => {
                Ok(HirType::Promise(Box::new(resolved.clone())))
            }
            HirExpr::PromiseThen(_, _, _, output, _, _) => {
                Ok(HirType::Promise(Box::new(output.clone())))
            }
            HirExpr::PromiseThenBoth(_, _, _, _, output, _, _) => {
                Ok(HirType::Promise(Box::new(output.clone())))
            }
            HirExpr::PromiseFinally(_, _, input, _) => {
                Ok(HirType::Promise(Box::new(input.clone())))
            }
            HirExpr::DynamicCall(signature, _) => Ok(signature.ret.clone()),
            HirExpr::ArrayLit(values) => {
                if values.is_empty() {
                    return Ok(HirType::Array(Box::new(HirType::F64)));
                }
                let array_element_type =
                    |value: &HirExpr| -> Result<HirType, String> { self.infer_expr_type_inner(value) };
                let elements = values
                    .iter()
                    .filter(|value| !matches!(value, HirExpr::Lit(HirLit::ArrayHole)))
                    .map(array_element_type)
                    .collect::<Result<Vec<_>, _>>()?;
                if elements.is_empty() {
                    return Ok(HirType::Array(Box::new(HirType::F64)));
                }
                // Equal members keep their type (so `[b1, b2]` is `Buffer[]`); members equal
                // only up to the Bytes/number[] layout (`[b, [4, 5]]`) fall back to the erased
                // type, exactly as before.
                let first = &elements[0];
                if elements.iter().all(|element| element == first) {
                    Ok(HirType::Array(Box::new(first.clone())))
                } else if elements
                    .iter()
                    .all(|element| bytes_layout_eq(element, first))
                {
                    let mut erased = first.clone();
                    erase_ty(&mut erased);
                    Ok(HirType::Array(Box::new(erased)))
                } else {
                    // A heterogeneous literal keeps its physical indices.
                    // Filtering holes above is only valid for deciding
                    // whether a sparse literal has one uniform element
                    // type: Tuple member indices must still line up with
                    // the raw Array slots and their presence mask.
                    let mut physical = Vec::with_capacity(values.len());
                    for value in values {
                        physical.push(array_element_type(value)?);
                    }
                    Ok(HirType::Tuple(physical))
                }
            }
            HirExpr::ArrayConcat(_, element) => Ok(HirType::Array(Box::new(element.clone()))),
            HirExpr::Index(arr, index) => {
                self.expect_type(&HirType::F64, index, "array index")?;
                match self.infer_expr_type(arr)? {
                    HirType::Array(elem) => Ok(*elem),
                    other => Err(format!("cannot index into a value of type {other:?}")),
                }
            }
            HirExpr::TypedIndex(_, _, element) => Ok(element.clone()),
            HirExpr::IndexAssign(arr, index, value) => {
                self.expect_type(&HirType::F64, index, "array index")?;
                let HirType::Array(element) = self.infer_expr_type(arr)? else {
                    return Err("index assignment target is not an array".into());
                };
                self.expect_type(&element, value, "array assignment")?;
                Ok(*element)
            }
            HirExpr::ArrayLen(_) => Ok(HirType::F64),
            HirExpr::EnumReverseLookup(_, _) => Ok(HirType::Optional(Box::new(HirType::Str))),
            // `process.env.NAME` is `string | undefined` (unset variables are undefined).
            HirExpr::EnvVar(_) => Ok(HirType::Optional(Box::new(HirType::Str))),
            HirExpr::ObjectLit(fields) => {
                let fields = fields
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), self.infer_expr_type_inner(value)?)))
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(HirType::Object(fields))
            }
            HirExpr::ObjectAlloc(ty @ HirType::Object(_))
            | HirExpr::ClassAlloc(ty @ HirType::Object(_)) => Ok(ty.clone()),
            HirExpr::ObjectAlloc(other) | HirExpr::ClassAlloc(other) => Err(format!(
                "object allocation requires an object type, got {other:?}"
            )),
            HirExpr::PropAccess(_, object_ty, field) => match object_ty {
                HirType::Object(fields) => fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, ty)| ty.expand())
                    .ok_or_else(|| format!("object has no field `{field}`")),
                other => Err(format!(
                    "cannot access `.{field}` on a value of type {other:?}"
                )),
            },
            HirExpr::DynamicPropAccess(_, _, _, result) => Ok(result.clone()),
            HirExpr::PropAssign(_, _, _, value) => self.infer_expr_type(value),
            HirExpr::JsonObjectLit(_, element) => {
                Ok(HirType::Dictionary(Box::new(element.clone())))
            }
            HirExpr::JsValueAsJson(_) => Ok(HirType::Json),
            HirExpr::JsonGet(_, _) | HirExpr::JsonIndex(_, _) | HirExpr::JsonKey(_, _) => {
                Ok(HirType::Json)
            }
            HirExpr::JsonSet(_, _, _, element, _) => Ok(element.clone()),
            HirExpr::JsonIndexSet(_, _, _) => Ok(HirType::Json),
            HirExpr::JsonDelete(_, _) => Ok(HirType::Bool),
            HirExpr::JsonAsNumber(_) => Ok(HirType::F64),
            HirExpr::JsonAsString(_) => Ok(HirType::Str),
            HirExpr::JsonAsBool(_) => Ok(HirType::Bool),
            HirExpr::JsonAsNative(_, ty) => Ok(ty.clone()),
            HirExpr::FfiCall(sig, _) => Ok(sig.ret.clone()),
            HirExpr::Await(inner) | HirExpr::AwaitPromise(inner, _) => {
                match self.infer_expr_type(inner)? {
                    HirType::Promise(value) => Ok(*value),
                    // `await` on a value that *might* be a `Promise<T>`
                    // (round25's own union-return-type inference: an
                    // unannotated function returning a `Promise` on one
                    // branch, a plain `T` on another -- e.g. `function
                    // pick(flag) { return flag ? Promise.resolve(5) :
                    // 10; }`) resolves to `T` either way, matching real
                    // JS (`await` on an already-non-Promise value just
                    // resolves to it unchanged). Only the exact "one
                    // `Promise` member, one other member already equal
                    // to its resolved payload" shape is recognized here
                    // -- this must match `thaw-llvm`'s own
                    // `compile_await_promise_union` exactly, which relies
                    // on this unwrapped type to size the surrounding
                    // `Let`/frame slot correctly; anything wider keeps
                    // the raw `Union` unchanged (not attempted).
                    HirType::Union(members) => {
                        let promise_member =
                            members.iter().enumerate().find_map(|(index, member)| {
                                if let HirType::Promise(resolved) = member {
                                    Some((index, resolved.as_ref().clone()))
                                } else {
                                    None
                                }
                            });
                        match promise_member {
                            Some((promise_index, resolved)) => {
                                let other_members = members
                                    .iter()
                                    .enumerate()
                                    .filter(|(index, _)| *index != promise_index)
                                    .map(|(_, member)| member)
                                    .collect::<Vec<_>>();
                                if other_members.len() == 1 && other_members[0] == &resolved {
                                    Ok(resolved)
                                } else {
                                    Ok(HirType::Union(members))
                                }
                            }
                            None => Ok(HirType::Union(members)),
                        }
                    }
                    // Legacy/direct await sources can already expose their
                    // resolved type to the surrounding expression.
                    other => Ok(other),
                }
            }
            // The Lambda node now preserves typed parameters and its body,
            // but function values do not have a native ABI until the next
            // callback-lowering phase. Keep the enclosing local dynamic
            // instead of discarding or pretending to know that ABI.
            HirExpr::RecursiveClosure(_, ty, _) => Ok(ty.clone()),
            HirExpr::TypedClosure(ty, inner) => {
                // Only a function type can carry a `this` receiver; other closures
                // (e.g. `new Map()` over the `__thaw_map_new` intrinsic) must not
                // have their inner intrinsic call inferred.
                if matches!(ty, HirType::Function(..) | HirType::CallableFunction(..)) {
                    if let HirType::FunctionWithThis(receiver, _) = self.infer_expr_type(inner)? {
                        return Ok(HirType::FunctionWithThis(receiver, Box::new(ty.clone())));
                    }
                }
                Ok(ty.clone())
            },
            HirExpr::NonArrowFunction(closure) => {
                let (callable_type, inner) = match closure.as_ref() {
                    HirExpr::TypedClosure(ty, inner) => (Some(ty), inner.as_ref()),
                    other => (None, other),
                };
                match inner {
                    HirExpr::Lambda(_, params, ret, _)
                        if params.first().is_some_and(|param| param.name == "__thaw_this") =>
                    {
                        let visible_type = callable_type.cloned().unwrap_or_else(|| {
                            HirType::Function(
                                params[1..].iter().map(|param| param.ty.clone()).collect(),
                                Box::new(ret.clone()),
                            )
                        });
                        Ok(HirType::FunctionWithThis(
                            Box::new(match &params[0].ty {
                                HirType::NonArrowReceiver(receiver) => receiver.as_ref().clone(),
                                receiver => receiver.clone(),
                            }),
                            Box::new(visible_type),
                        ))
                    }
                    _ => self.infer_expr_type(closure),
                }
            }
            HirExpr::Lambda(_, params, ret, _) => Ok(HirType::Function(
                params.iter().map(|param| param.ty.clone()).collect(),
                Box::new(ret.clone()),
            )),
            HirExpr::ThrowValue(_, fallback) => self.infer_expr_type(fallback),
            HirExpr::Block(stmts) => self.infer_return_type(stmts),
        }
    }
}

/// A subclass instance is a valid value where its base class is expected: the
/// actual class identity marker lists the expected class among its ancestors,
/// and the base's physical fields are a prefix of the subclass layout, so
/// base-layout reads (including private fields) stay correct.
fn class_identity_subtype(expected: &HirType, actual: &HirType) -> bool {
    let identity = |ty: &HirType| match ty {
        HirType::Object(fields) => fields.first().and_then(|(name, _)| {
            name.strip_prefix("__thaw_class_identity_\u{1e}").map(str::to_owned)
        }),
        _ => None,
    };
    let (HirType::Object(expected_fields), HirType::Object(actual_fields)) = (expected, actual) else {
        return false;
    };
    match (identity(expected), identity(actual)) {
        (Some(expected_identity), Some(actual_identity)) => {
            let expected_name = expected_identity.split('\u{1f}').next().unwrap_or_default();
            actual_identity.split('\u{1f}').any(|name| name == expected_name)
                && expected_fields.len() <= actual_fields.len()
                && expected_fields.iter().skip(1).zip(actual_fields.iter().skip(1)).all(|(e, a)| e == a)
        }
        _ => false,
    }
}

/// `require`/`module`/`exports` are CommonJS globals; an ES module has no
/// binding for them, so say that instead of the generic unknown-name error.
fn commonjs_global_error(name: &str) -> Option<String> {
    matches!(name, "require" | "module" | "exports")
        .then(|| format!("`{name}` (CommonJS) is not supported; use ES `import`"))
}
