impl<'a> FnLowerer<'a> {
    /// `value` as a byte-buffer record: a `Buffer` passes through, a `number[]`
    /// is narrowed (copied) first.
    fn as_bytes_value(&self, value: HirExpr) -> Result<HirExpr, String> {
        Ok(if self.infer_expr_type_inner(&value)?.is_bytes() {
            value
        } else {
            HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_from_array".into())), vec![value])
        })
    }

    /// A byte-list argument (`Buffer.concat` list, `Uint8Array.from` source) whose static
    /// type is dynamic or mixed (`Json`, `JsValue`, `Array` of those, `Tuple`) is coerced to `Array(elem)`,
    /// which inserts the runtime element checks. Other shapes pass through unchanged.
    fn coerce_byte_list(&mut self, list: HirExpr, elem: HirType) -> Result<HirExpr, String> {
        let elem_ty = elem.clone();
        let array = HirType::Array(Box::new(elem));
        let ty = self.infer_expr_type(&list)?;
        match &ty {
            HirType::Json | HirType::JsValue => self.coerce_to_declared(&array, list),
            // An array of live values reaches the element checks through its `Json` form.
            HirType::Array(element) if element.as_ref() == &HirType::JsValue => {
                let json_name = format!("__thaw_live_byte_list_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(json_name.clone(), HirType::Json);
                let json = HirExpr::Var(json_name.clone());
                let listed = self.coerce_to_declared(&HirType::Json, list)?;
                // Every element must be a real byte view (not an object that merely inherits from `Buffer`).
                let all_bytes = self.call_realm_helper(crate::compiler_helpers::ALL_BYTE_VIEWS, json.clone())?;
                let decoded = self.coerce_to_declared(&array, json.clone())?;
                let thrown = Self::bytes_error_throw(
                    "TypeError",
                    vec![HirExpr::Lit(HirLit::Str(
                        "The \"list[0]\" argument must be an instance of Buffer or Uint8Array.".into(),
                    ))],
                    "ERR_INVALID_ARG_TYPE",
                );
                let HirExpr::ThrowValue(message, _) = thrown else { unreachable!("bytes_error_throw builds a ThrowValue") };
                let fallback = self.coerce_to_declared(&array, json)?;
                let guarded = HirExpr::Conditional(
                    Box::new(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::JsonAsNumber(Box::new(all_bytes))),
                        Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                    )),
                    Box::new(decoded),
                    Box::new(HirExpr::ThrowValue(message, Box::new(fallback))),
                    array.clone(),
                );
                self.wrap_call_argument_bindings(guarded, &[(json_name, HirType::Json, listed)])
            }
            HirType::Array(element) if element.as_ref() == &HirType::Json => self.coerce_to_declared(&array, list),
            // A tuple literal coerces element-wise; a tuple value decodes through its Json form.
            // A member that cannot be a byte (or element) is left for the caller's strict check.
            HirType::Tuple(_) if matches!(list, HirExpr::ArrayLit(_)) => self.coerce_to_declared(&array, list),
            HirType::Tuple(members)
                if members.iter().all(|member| {
                    matches!(member, HirType::Json | HirType::JsValue | HirType::Array(_)) || *member == elem_ty
                }) =>
            {
                // Each member is read by index from a bound temp and coerced on its own, so a
                // `Bytes` member stays bytes instead of being round-tripped through Json.
                let name = format!("__thaw_byte_list_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let values = members
                    .iter()
                    .enumerate()
                    .map(|(index, member)| {
                        let read = HirExpr::TypedIndex(
                            Box::new(HirExpr::Var(name.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            member.clone(),
                        );
                        self.coerce_to_declared(&elem_ty, read)
                            .map_err(|error| format!("array element {index}: {error}"))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                let literal = self.lower_native_array_literal(values, elem_ty)?;
                self.wrap_call_argument_bindings(literal, &[(name, ty.clone(), list)])
            }
            _ => Ok(list),
        }
    }

    /// A lambda-wrapped statement block (captures inferred from the scope), so a statement
    /// sequence with a `throw` can sit in expression position.
    pub(in crate::lower) fn block_as_expr(&mut self, body: HirExpr, ret: HirType) -> HirExpr {
        let mut referenced = BTreeSet::new();
        collect_referenced_bindings(&body, &mut referenced);
        let captures = referenced
            .into_iter()
            .filter_map(|name| self.scope.get(&name).cloned().map(|ty| HirParam { name, ty }))
            .collect();
        HirExpr::Call(
            Box::new(HirExpr::Lambda(captures, Vec::new(), ret, Box::new(body))),
            Vec::new(),
        )
    }

    /// `throw new <kind>(<prefix><detail>)` with a Node `code`, as a statement.
    pub(in crate::lower) fn node_error_throw(kind: &str, code: &str, prefix: &str, detail: Option<HirExpr>) -> HirStmt {
        // A real Error value (`__thaw_error_frame` + its `code` property), not a bare tagged string: it keeps
        // its identity and own properties when it crosses into thaw-js (`assert.throws(fn, { code })`).
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let name = format!("__thaw_node_error_{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let head = HirExpr::Lit(HirLit::Str(prefix.to_string()));
        let message = match detail {
            Some(detail) => HirExpr::Call(Box::new(HirExpr::Var("__thaw_string_concat".to_string())), vec![head, detail]),
            None => head,
        };
        let frame = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_frame".to_string())),
            vec![HirExpr::Lit(HirLit::Str(kind.to_string())), message],
        );
        let set_code = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_set_prop".to_string())),
            vec![
                HirExpr::Var(name.clone()),
                HirExpr::Lit(HirLit::Str("code".to_string())),
                HirExpr::Lit(HirLit::Str(format!("\"{code}\""))),
            ],
        );
        // One statement that terminates on every path (an always-taken `if` whose arms both throw).
        let arm = vec![
            HirStmt::Let(name.clone(), HirType::Str, frame),
            HirStmt::Expr(set_code),
            HirStmt::Throw(HirExpr::Call(
                Box::new(HirExpr::Var("@@thaw_trusted_exception_text".to_string())),
                vec![HirExpr::Var(name)],
            )),
        ];
        HirStmt::If(HirExpr::Lit(HirLit::Bool(true)), arm.clone(), arm)
    }

    /// The `size` of `Buffer.alloc`-style calls. Node never coerces it: anything but a number is
    /// `ERR_INVALID_ARG_TYPE`. A statically known non-number throws; a dynamic value is
    /// checked with `typeof` at run time.
    fn buffer_size_argument(&mut self, size: HirExpr) -> Result<HirExpr, String> {
        const MESSAGE: &str = "The \"size\" argument must be of type number. Received ";
        let ty = self.infer_expr_type(&size)?;
        let (received, detail) = match &ty {
            HirType::F64 | HirType::I64 => return self.coerce_primitive_to_number(size),
            HirType::Json | HirType::JsValue => {
                let name = format!("__thaw_buffer_size_arg_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                let json = self.coerce_to_declared(&HirType::Json, size)?;
                let var = HirExpr::Var(name.clone());
                let is_number = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                        vec![var.clone()],
                    )),
                    Box::new(HirExpr::Lit(HirLit::Str("number".into()))),
                );
                let fail = Self::node_error_throw("TypeError", "ERR_INVALID_ARG_TYPE", MESSAGE, None);
                let invalid = self.block_as_expr(HirExpr::Block(vec![fail]), HirType::F64);
                let checked = HirExpr::Conditional(
                    Box::new(is_number),
                    Box::new(HirExpr::JsonAsNumber(Box::new(var))),
                    Box::new(invalid),
                    HirType::F64,
                );
                return self.wrap_call_argument_bindings(checked, &[(name, HirType::Json, json)]);
            }
            HirType::Str | HirType::StrLiteral(_) => ("type string (", Some(self.coerce_primitive_to_string(size.clone())?)),
            HirType::Bool => ("type boolean (", Some(self.coerce_primitive_to_string(size.clone())?)),
            HirType::Null => ("null", None),
            HirType::Undefined => ("undefined", None),
            _ => ("an instance of Object", None),
        };
        let wrapped = detail.map(|d| {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                vec![d, HirExpr::Lit(HirLit::Str(")".into()))],
            )
        });
        let stmt = Self::node_error_throw("TypeError", "ERR_INVALID_ARG_TYPE", &format!("{MESSAGE}{received}"), wrapped);
        Ok(HirExpr::EvalThen(
            Box::new(size),
            Box::new(self.block_as_expr(HirExpr::Block(vec![stmt]), HirType::F64)),
        ))
    }

    /// `Buffer.byteLength(value)` with a statically known value the runtime cannot measure
    /// (`null`, `undefined`, a number, a boolean): Node throws `ERR_INVALID_ARG_TYPE`. Passing
    /// such a value on made the runtime read a null pointer as text (a segfault for `null`).
    /// `None` for a type the runtime handles.
    pub(in crate::lower) fn buffer_byte_length_rejected(&mut self, text: &HirExpr) -> Result<Option<HirExpr>, String> {
        const MESSAGE: &str = "The \"string\" argument must be of type string or an instance of Buffer or ArrayBuffer. Received ";
        let (received, detail) = match self.infer_expr_type(text)? {
            HirType::Null => ("null", None),
            HirType::Undefined => ("undefined", None),
            HirType::F64 | HirType::I64 => ("type number (", Some(self.coerce_primitive_to_string(text.clone())?)),
            HirType::Bool => ("type boolean (", Some(self.coerce_primitive_to_string(text.clone())?)),
            _ => return Ok(None),
        };
        let wrapped = detail.map(|d| HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
            vec![d, HirExpr::Lit(HirLit::Str(")".into()))],
        ));
        let stmt = Self::node_error_throw("TypeError", "ERR_INVALID_ARG_TYPE", &format!("{MESSAGE}{received}"), wrapped);
        Ok(Some(HirExpr::EvalThen(
            Box::new(text.clone()),
            Box::new(self.block_as_expr(HirExpr::Block(vec![stmt]), HirType::F64)),
        )))
    }

    /// An encoding argument as the C string the runtime decodes. Passing a non-string value
    /// through unchanged made the runtime read an arbitrary pointer as text (a crash for a
    /// `null`/`URL`/`Uint8Array` encoding). `undefined` is `utf8`; `to_text` (the
    /// `toString(enc)` rule) otherwise stringifies the value, so the runtime rejects it as an
    /// unknown encoding, while `Buffer.from(text, enc)` ignores a non-string encoding.
    fn buffer_encoding_argument(&mut self, encoding: HirExpr, to_text: bool) -> Result<HirExpr, String> {
        let utf8 = || HirExpr::Lit(HirLit::Str("utf8".into()));
        match self.infer_expr_type(&encoding)? {
            HirType::Str | HirType::StrLiteral(_) => self.coerce_primitive_to_string(encoding),
            HirType::Undefined => Ok(HirExpr::EvalThen(Box::new(encoding), Box::new(utf8()))),
            HirType::Json | HirType::JsValue => {
                let name = format!("__thaw_buffer_encoding_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                let json = self.coerce_to_declared(&HirType::Json, encoding)?;
                let var = HirExpr::Var(name.clone());
                let typeof_is = |kind: &str| {
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                            vec![HirExpr::Var(name.clone())],
                        )),
                        Box::new(HirExpr::Lit(HirLit::Str(kind.into()))),
                    )
                };
                let other = if to_text { self.coerce_primitive_to_string(var.clone())? } else { utf8() };
                let text = self.coerce_primitive_to_string(var)?;
                let inner = HirExpr::Conditional(Box::new(typeof_is("undefined")), Box::new(utf8()), Box::new(other), HirType::Str);
                let result = HirExpr::Conditional(Box::new(typeof_is("string")), Box::new(text), Box::new(inner), HirType::Str);
                self.wrap_call_argument_bindings(result, &[(name, HirType::Json, json)])
            }
            _ if to_text => self.coerce_primitive_to_string(encoding),
            _ => Ok(HirExpr::EvalThen(Box::new(encoding), Box::new(utf8()))),
        }
    }

    /// `buffer_encoding_argument`, plus Node's `ERR_UNKNOWN_ENCODING` for a string literal that
    /// names no encoding (`Buffer.from(text, "bogus")`, `buf.toString("bogus")`). The runtime
    /// decoders fall back to utf8 silently. `Buffer.from` accepts `""` as utf8.
    /// A non-literal encoding is checked at run time the same way.
    fn checked_buffer_encoding_argument(&mut self, encoding: HirExpr, to_text: bool) -> Result<HirExpr, String> {
        const KNOWN: [&str; 12] = [
            "utf8", "utf-8", "hex", "base64", "base64url", "ascii", "latin1", "binary", "ucs2", "ucs-2",
            "utf16le", "utf-16le",
        ];
        // A literal argument may come back wrapped (`TypedClosure(Str, Lit)`), so read it first.
        let literal = match &encoding {
            HirExpr::Lit(HirLit::Str(text)) => Some(text.clone()),
            _ => None,
        };
        let encoding = self.buffer_encoding_argument(encoding, to_text)?;
        // A non-string literal stringifies to one (`toString(null)` names the encoding "null").
        let literal = literal.or_else(|| match &encoding {
            HirExpr::Lit(HirLit::Str(text)) => Some(text.clone()),
            _ => None,
        });
        let Some(text) = literal.as_ref() else {
            if matches!(encoding, HirExpr::Lit(_)) {
                return Ok(encoding);
            }
            return self.runtime_checked_encoding(encoding, to_text, &KNOWN);
        };
        if KNOWN.contains(&text.to_ascii_lowercase().as_str()) || (text.is_empty() && !to_text) {
            return Ok(encoding);
        }
        let fail = Self::node_error_throw(
            "TypeError",
            "ERR_UNKNOWN_ENCODING",
            &format!("Unknown encoding: {text}"),
            None,
        );
        Ok(self.block_as_expr(HirExpr::Block(vec![fail]), HirType::Str))
    }

    fn runtime_checked_encoding(&mut self, encoding: HirExpr, to_text: bool, known: &[&str]) -> Result<HirExpr, String> {
        let name = format!("__thaw_buffer_enc_{}", self.next_binding);
        let low = format!("__thaw_buffer_enc_low_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Str);
        self.scope.insert(low.clone(), HirType::Str);
        let is = |var: &str, text: &str| {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(var.to_string())),
                Box::new(HirExpr::Lit(HirLit::Str(text.into()))),
            )
        };
        let mut ok = HirExpr::Lit(HirLit::Bool(false));
        let empty_ok = !to_text;
        let candidates = known.iter().map(|k| (low.as_str(), *k)).chain(empty_ok.then_some((name.as_str(), "")));
        for (var, text) in candidates {
            ok = HirExpr::Conditional(
                Box::new(is(var, text)),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                Box::new(ok),
                HirType::Bool,
            );
        }
        let fail = Self::node_error_throw("TypeError", "ERR_UNKNOWN_ENCODING", "Unknown encoding: ", Some(HirExpr::Var(name.clone())));
        let lowered = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_string_to_lower_case".into())),
            vec![HirExpr::Var(name.clone())],
        );
        let body = HirExpr::Block(vec![
            HirStmt::Let(name.clone(), HirType::Str, encoding),
            HirStmt::Let(low, HirType::Str, lowered),
            HirStmt::If(ok, Vec::new(), vec![fail]),
            HirStmt::Return(Some(HirExpr::Var(name))),
        ]);
        Ok(self.block_as_expr(body, HirType::Str))
    }

    /// `Buffer.alloc`-style size validation (`ERR_OUT_OF_RANGE` unless `0 <= size <= 2^53 - 1`).
    fn checked_buffer_size(&mut self, size: HirExpr) -> Result<HirExpr, String> {
        if matches!(&size, HirExpr::Lit(HirLit::F64(n)) if (0.0..=9007199254740991.0).contains(n)) {
            return Ok(size);
        }
        let name = format!("__thaw_buffer_size_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::F64);
        let var = HirExpr::Var(name.clone());
        let fail = |this: &mut Self| -> Result<HirStmt, String> {
            let shown = this.coerce_primitive_to_string(HirExpr::Var(name.clone()))?;
            Ok(Self::node_error_throw(
                "RangeError",
                "ERR_OUT_OF_RANGE",
                "The value of \"size\" is out of range. It must be >= 0 && <= 9007199254740991. Received ",
                Some(shown),
            ))
        };
        let lit = |n: f64| Box::new(HirExpr::Lit(HirLit::F64(n)));
        let body = HirExpr::Block(vec![
            HirStmt::Let(name.clone(), HirType::F64, size),
            HirStmt::If(HirExpr::BinOp(BinOp::Lt, Box::new(var.clone()), lit(0.0)), vec![fail(self)?], Vec::new()),
            HirStmt::If(HirExpr::BinOp(BinOp::Gt, Box::new(var.clone()), lit(9007199254740991.0)), vec![fail(self)?], Vec::new()),
            HirStmt::If(
                HirExpr::BinOp(BinOp::EqEqEq, Box::new(var.clone()), Box::new(var.clone())),
                Vec::new(),
                vec![fail(self)?],
            ),
            HirStmt::Return(Some(var)),
        ]);
        Ok(self.block_as_expr(body, HirType::F64))
    }

    /// `Buffer.from(x)` for an `x` that is none of string / array / buffer: `ERR_INVALID_ARG_TYPE`.
    fn buffer_from_invalid_argument(&mut self, source: HirExpr, source_type: &HirType) -> Result<Option<HirExpr>, String> {
        const MESSAGE: &str = "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received ";
        let (received, detail) = match source_type {
            HirType::F64 | HirType::I64 => ("type number (", Some(self.coerce_primitive_to_string(source.clone())?)),
            HirType::Bool => ("type boolean (", Some(self.coerce_primitive_to_string(source.clone())?)),
            HirType::Null => ("null", None),
            HirType::Undefined => ("undefined", None),
            HirType::Object(fields) if fields.is_empty() => ("an instance of Object", None),
            _ => return Ok(None),
        };
        let mut stmts = Vec::new();
        let wrapped = detail.map(|d| {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                vec![d, HirExpr::Lit(HirLit::Str(")".into()))],
            )
        });
        let prefix = format!("{MESSAGE}{received}");
        stmts.push(Self::node_error_throw("TypeError", "ERR_INVALID_ARG_TYPE", &prefix, wrapped));
        let evaluated = HirExpr::EvalThen(
            Box::new(source),
            Box::new(self.block_as_expr(HirExpr::Block(stmts), HirType::Bytes)),
        );
        Ok(Some(evaluated))
    }

    /// `project_native_base` for a spread source, also widening a `Buffer`. A separate,
    /// never-inlined function so `lower_expr` (deeply recursive) keeps its stack frame.
    #[inline(never)]
    fn project_native_base_widening_bytes(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let value = self.project_native_base(value)?;
        self.bytes_to_f64_array(value)
    }

    /// Whether `new <class>(args)` is `new Uint8Array(buf.buffer, byteOffset, length?)` over a
    /// native `ArrayBuffer` view (a native view sharing the memory).
    #[inline(never)]
    fn is_buffer_view_constructor(
        &mut self,
        class: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<bool, String> {
        if class != "Uint8Array" || !(1..=3).contains(&args.len()) {
            return Ok(false);
        }
        let source = self.lower_expr(&args[0].expr)?;
        Ok(self.infer_expr_type_inner(&source)?.is_bytes())
    }

    #[inline(never)]
    fn lower_buffer_view_constructor(
        &mut self,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<HirExpr, String> {
        let source = self.lower_expr(&args[0].expr)?;
        let offset = match args.get(1) {
            Some(argument) => {
                let offset = self.lower_expr(&argument.expr)?;
                self.coerce_primitive_to_number(offset)?
            }
            None => HirExpr::Lit(HirLit::F64(f64::NAN)),
        };
        let length = match args.get(2) {
            Some(argument) => {
                let length = self.lower_expr(&argument.expr)?;
                self.coerce_primitive_to_number(length)?
            }
            None => HirExpr::Lit(HirLit::F64(f64::NAN)),
        };
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_from_buffer_like".to_string())),
            vec![source, offset, length, HirExpr::Lit(HirLit::F64(0.0))],
        ))
    }

    /// `Atomics.<operation>(ta, index, ...)` on a native integer typed array: bounds-checked, then one runtime call
    /// that performs the sequentially consistent operation at the element width. `None` for anything else (the
    /// dynamic `Atomics` stays in charge).
    #[inline(never)]
    fn lower_native_atomics(&mut self, operation: &str, call: &CallExpr) -> Result<Option<HirExpr>, String> {
        let (code, operands): (f64, usize) = match operation {
            "load" => (0.0, 2),
            "store" => (1.0, 3),
            "add" => (2.0, 3),
            "sub" => (3.0, 3),
            "and" => (4.0, 3),
            "or" => (5.0, 3),
            "xor" => (6.0, 3),
            "exchange" => (7.0, 3),
            "compareExchange" => (8.0, 4),
            // `wait(ta, i, expected[, timeout])` / `notify(ta, i[, count])`: the optional operand defaults to Infinity.
            "wait" => (9.0, 4),
            "notify" => (10.0, 3),
            _ => return Ok(None),
        };
        let waiting = code >= 9.0;
        if call.args.len() != operands && !(waiting && call.args.len() + 1 == operands) {
            return Ok(None);
        }
        let array = self.lower_expr(&call.args[0].expr)?;
        let HirType::TypedArray(kind) = self.infer_expr_type_inner(&array)? else {
            return Ok(None);
        };
        if !kind.supports_atomics() || (waiting && !matches!(kind.code() as u8, 5 | 9)) {
            return Ok(None);
        }
        let mut bindings = Vec::new();
        let array = self.bind_native_bytes_receiver(array, &mut bindings);
        let big = kind.is_big() && !waiting;
        let wait_big = kind.is_big() && code == 9.0;
        let mut operand = |this: &mut Self, position: usize| -> Result<HirExpr, String> {
            match call.args.get(position) {
                Some(argument) if wait_big && position == 2 => {
                    // `Atomics.wait(bigInt64Array, i, expected)`: the expected bigint is compared as a number.
                    // ponytail: exact below 2^53; a 64-bit expected beyond that needs a bigint-aware runtime entry.
                    let value = this.lower_expr(&argument.expr)?;
                    this.expect_type(&HirType::BigInt, &value, "Atomics operand")?;
                    let number = HirExpr::Call(Box::new(HirExpr::Var("__thaw_i64_to_number".into())), vec![value]);
                    Ok(this.bind_bytes_number("__thaw_atomics_operand", number, &mut bindings))
                }
                Some(argument) if big && position >= 2 => {
                    // BigInt arrays take bigint operands (a number is a TypeError).
                    let value = this.lower_expr(&argument.expr)?;
                    this.expect_type(&HirType::BigInt, &value, "Atomics operand")?;
                    let name = format!("__thaw_atomics_big_operand_{}", this.next_binding);
                    this.next_binding += 1;
                    this.scope.insert(name.clone(), HirType::BigInt);
                    bindings.push((name.clone(), HirType::BigInt, value));
                    Ok(HirExpr::Var(name))
                }
                Some(argument) => {
                    let value = this.lower_expr(&argument.expr)?;
                    let value = this.coerce_primitive_to_number(value)?;
                    Ok(this.bind_bytes_number("__thaw_atomics_operand", value, &mut bindings))
                }
                None if big && position >= 2 => Ok(HirExpr::Lit(HirLit::BigInt("0".into()))),
                None if waiting && position == (if code == 9.0 { 3 } else { 2 }) => Ok(HirExpr::Lit(HirLit::F64(f64::INFINITY))),
                None => Ok(HirExpr::Lit(HirLit::F64(0.0))),
            }
        };
        let index = operand(self, 1)?;
        let value = operand(self, 2)?;
        let replacement = operand(self, 3)?;
        let invalid = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(index.clone()),
                Box::new(HirExpr::Call(Box::new(HirExpr::Var("__thaw_math_trunc".into())), vec![index.clone()])),
            )),
            Box::new(HirExpr::Conditional(
                Box::new(HirExpr::BinOp(BinOp::GtEq, Box::new(index.clone()), Box::new(HirExpr::Lit(HirLit::F64(0.0))))),
                Box::new(HirExpr::BinOp(
                    BinOp::GtEq,
                    Box::new(index.clone()),
                    Box::new(HirExpr::ArrayLen(Box::new(array.clone()))),
                )),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                HirType::Bool,
            )),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            HirType::Bool,
        );
        let check = HirExpr::Conditional(
            Box::new(invalid),
            Box::new(Self::bytes_range_throw(vec![HirExpr::Lit(HirLit::Str("Invalid atomic access index".into()))], "")),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::F64,
        );
        let access = HirExpr::Call(
            Box::new(HirExpr::Var(if big { "__thaw_atomics_big" } else { "__thaw_atomics" }.into())),
            vec![
                array,
                HirExpr::Lit(HirLit::F64(code)),
                index,
                value,
                replacement,
                HirExpr::Lit(HirLit::F64(kind.code())),
            ],
        );
        let access = if code == 9.0 {
            // 0 "ok", 1 "not-equal", otherwise "timed-out".
            let code_var = format!("__thaw_wait_code_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(code_var.clone(), HirType::F64);
            bindings.push((code_var.clone(), HirType::F64, access));
            let is = |n: f64| HirExpr::BinOp(BinOp::EqEqEq, Box::new(HirExpr::Var(code_var.clone())), Box::new(HirExpr::Lit(HirLit::F64(n))));
            let text = |t: &str| HirExpr::Lit(HirLit::Str(t.into()));
            HirExpr::Conditional(
                Box::new(is(0.0)),
                Box::new(text("ok")),
                Box::new(HirExpr::Conditional(Box::new(is(1.0)), Box::new(text("not-equal")), Box::new(text("timed-out")), HirType::Str)),
                HirType::Str,
            )
        } else {
            access
        };
        let result = HirExpr::EvalThen(Box::new(check), Box::new(access));
        Ok(Some(self.wrap_call_argument_bindings(result, &bindings)?))
    }

    /// `new Int32Array(buffer, offset, length)` with the spec's RangeError checks (alignment, bounds), then the view.
    #[inline(never)]
    fn typed_view_with_checks(
        &mut self,
        class: &str,
        source: HirExpr,
        offset: HirExpr,
        length: HirExpr,
        bindings: &mut Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let kind = TypedKind::from_class(class).ok_or("not a typed array class")?;
        let width = kind.width() as f64;
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let to_text = |value: &HirExpr| {
            HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![value.clone()])
        };
        let compare = |op: BinOp, left: HirExpr, right: HirExpr| HirExpr::BinOp(op, Box::new(left), Box::new(right));
        let branch = |cond: HirExpr, then: HirExpr, other: HirExpr| {
            HirExpr::Conditional(Box::new(cond), Box::new(then), Box::new(other), HirType::F64)
        };
        let offset = self.bind_bytes_number("__thaw_view_offset", offset, bindings);
        let length = self.bind_bytes_number("__thaw_view_length", length, bindings);
        let source = self.bind_native_bytes_receiver(source, bindings);
        let total = HirExpr::ArrayLen(Box::new(source.clone()));
        let misaligned = Self::bytes_range_throw(
            vec![text(&format!("start offset of {class} should be a multiple of {width}"))],
            "",
        );
        let start_error = Self::bytes_range_throw(
            vec![text("Start offset "), to_text(&offset), text(" is outside the bounds of the buffer")],
            "",
        );
        let ragged = Self::bytes_range_throw(
            vec![text(&format!("byte length of {class} should be a multiple of {width}"))],
            "",
        );
        let length_error = Self::bytes_range_throw(vec![text("Invalid typed array length: "), to_text(&length)], "");
        // `length` is NaN when omitted (NaN !== NaN).
        let length_given = compare(BinOp::EqEqEq, length.clone(), length.clone());
        let bounds = HirExpr::Conditional(
            Box::new(length_given),
            Box::new(branch(
                compare(
                    BinOp::Gt,
                    compare(BinOp::Add, offset.clone(), compare(BinOp::Mul, length.clone(), number(width))),
                    total.clone(),
                ),
                length_error,
                number(0.0),
            )),
            Box::new(branch(
                // A resizable buffer's length-tracking view rounds down instead of rejecting a ragged length.
                HirExpr::Conditional(
                    Box::new(compare(
                        BinOp::EqEqEq,
                        HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_bytes_kind".into())),
                            vec![source.clone(), number(4.0)],
                        ),
                        number(1.0),
                    )),
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                    Box::new(compare(BinOp::EqEqEq, compare(BinOp::Mod, total.clone(), number(width)), number(0.0))),
                    HirType::Bool,
                ),
                branch(compare(BinOp::Gt, offset.clone(), total), start_error, number(0.0)),
                ragged,
            )),
            HirType::F64,
        );
        let check = branch(
            compare(BinOp::EqEqEq, compare(BinOp::Mod, offset.clone(), number(width)), number(0.0)),
            bounds,
            misaligned,
        );
        Ok(HirExpr::EvalThen(
            Box::new(check),
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_typed_view".into())),
                vec![source, number(kind.code()), offset, length],
            )),
        ))
    }

    /// A `Buffer` operand of `+` as its UTF-8 text; any other operand unchanged.
    #[inline(never)]
    fn bytes_operand_as_text(&self, value: HirExpr) -> Result<HirExpr, String> {
        Ok(if self.infer_expr_type_inner(&value)?.is_bytes() {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_to_string".into())),
                vec![value, HirExpr::Lit(HirLit::Str("utf8".into()))],
            )
        } else {
            value
        })
    }

    /// `value` as an `f64`-slot array: a `Buffer` is widened (copied), any other
    /// array passes through.
    fn bytes_to_f64_array(&self, value: HirExpr) -> Result<HirExpr, String> {
        Ok(match self.infer_expr_type_inner(&value)? {
            HirType::TypedArray(kind) => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_typed_to_array".into())),
                vec![value, HirExpr::Lit(HirLit::F64(kind.code()))],
            ),
            ty if ty.is_bytes() => HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_to_array".into())), vec![value]),
            _ => value,
        })
    }

    /// Whether `expr` is a byte buffer, judged without lowering it: a binding or property
    /// typed `Bytes`, a `Buffer.from(..)`-style constructor call, or a `subarray`/`slice` of one.
    fn expr_is_bytes_syntax(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Paren(paren) => self.expr_is_bytes_syntax(&paren.expr),
            // `(x as Buffer)` is a byte buffer by its annotation; `b!` on a `Buffer | null`
            // is one by the nullable payload.
            Expr::TsAs(assertion) => {
                matches!(
                    lower_ts_type(&assertion.type_ann, self.interfaces, self.generic_interfaces),
                    Ok(HirType::Bytes)
                )
            }
            Expr::TsNonNull(assertion) => {
                self.expr_is_bytes_syntax(&assertion.expr)
                    || matches!(
                        self.peek_type_without_lowering(&assertion.expr),
                        Some(HirType::Nullable(payload) | HirType::Optional(payload) | HirType::Nullish(payload))
                            if payload.is_bytes()
                    )
            }
            Expr::Call(call) => {
                let Callee::Expr(callee) = &call.callee else { return false };
                let Expr::Member(member) = callee.as_ref() else { return false };
                let MemberProp::Ident(property) = &member.prop else { return false };
                match member.obj.as_ref() {
                    Expr::Ident(object) if object.sym == *"Buffer" => matches!(
                        property.sym.as_ref(),
                        "from" | "alloc" | "allocUnsafe" | "allocUnsafeSlow" | "concat"
                    ),
                    Expr::Ident(object) if object.sym == *"Uint8Array" => {
                        matches!(property.sym.as_ref(), "from" | "fromHex" | "fromBase64")
                    }
                    object => {
                        matches!(
                            property.sym.as_ref(),
                            "subarray" | "slice" | "map" | "filter" | "toSorted" | "toReversed"
                                | "with" | "fill" | "reverse" | "sort" | "copyWithin"
                        ) && self.expr_is_bytes_syntax(object)
                    }
                }
            }
            other => self.peek_type_without_lowering(other).is_some_and(|ty| ty.is_bytes()),
        }
    }

    /// A generic `Array.prototype` method on a `Buffer` receiver: the method runs on a
    /// widened `number[]` copy, and a mutator (`fill`/`reverse`/`sort`/`copyWithin`)
    /// narrows the copy back into the buffer, which is also the call's value.
    fn lower_bytes_generic_array_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<Option<HirExpr>, String> {
        let name = property.sym.as_ref();
        if !matches!(
            name,
            "map" | "filter" | "forEach" | "reduce" | "reduceRight" | "some" | "every" | "find"
                | "findIndex" | "findLast" | "findLastIndex" | "join" | "at" | "flat" | "flatMap"
                | "fill" | "reverse" | "sort" | "toSorted" | "toReversed" | "copyWithin"
                | "entries" | "keys" | "values" | "with" | "toSpliced"
        ) || !self.expr_is_bytes_syntax(&member.obj)
        {
            return Ok(None);
        }
        let receiver = self.lower_required_member_receiver(&member.obj, name)?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Ok(None);
        }
        let typed_kind = match self.infer_expr_type_inner(&receiver)? {
            HirType::TypedArray(kind) => Some(kind),
            _ => None,
        };
        if name == "fill" && typed_kind.is_none() {
            return Ok(Some(self.lower_native_bytes_fill(receiver, call)?));
        }
        // `reverse()` and a comparator-less `sort()` (numeric on a typed array) run in place.
        if (name == "reverse" || name == "sort") && call.args.is_empty() {
            let mut bindings = Vec::new();
            let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
            let order = if name == "reverse" { 0.0 } else { 1.0 };
            let reorder = match typed_kind {
                Some(kind) => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_typed_reorder".into())),
                    vec![receiver.clone(), HirExpr::Lit(HirLit::F64(order)), HirExpr::Lit(HirLit::F64(kind.code()))],
                ),
                None => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_reorder".into())),
                    vec![receiver.clone(), HirExpr::Lit(HirLit::F64(order))],
                ),
            };
            let result = HirExpr::Block(vec![HirStmt::Expr(reorder), HirStmt::Return(Some(receiver))]);
            return Ok(Some(self.wrap_call_argument_bindings(result, &bindings)?));
        }
        let id = self.next_binding;
        self.next_binding += 1;
        let (bytes_name, array_name) = (
            format!("__thaw_bytes_generic_receiver_{id}"),
            format!("__thaw_bytes_generic_array_{id}"),
        );
        let element_type = if typed_kind.is_some_and(TypedKind::is_big) { HirType::BigInt } else { HirType::F64 };
        let array_type = HirType::Array(Box::new(element_type.clone()));
        let receiver_type = typed_kind.map_or(HirType::Bytes, HirType::TypedArray);
        self.scope.insert(bytes_name.clone(), receiver_type.clone());
        self.scope.insert(array_name.clone(), array_type.clone());
        let mut synthetic_member = member.clone();
        *synthetic_member.obj = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
            array_name.clone().into(),
            member.span,
        ));
        let mut synthetic_call = call.clone();
        synthetic_call.callee = Callee::Expr(Box::new(Expr::Member(synthetic_member.clone())));
        let result = self.lower_native_instance_builtin(&synthetic_member, property, &synthetic_call)?;
        let kind_literal = |kind: TypedKind| HirExpr::Lit(HirLit::F64(kind.code()));
        let widened = match typed_kind {
            Some(kind) => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_typed_to_array".into())),
                vec![HirExpr::Var(bytes_name.clone()), kind_literal(kind)],
            ),
            None => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_to_array".into())),
                vec![HirExpr::Var(bytes_name.clone())],
            ),
        };
        let bindings = [
            (bytes_name.clone(), receiver_type.clone(), receiver),
            (array_name.clone(), array_type, widened),
        ];
        // `map` / `filter` / `toSorted` / `toReversed` / `with` give a buffer back, with the
        // elements wrapped modulo 256.
        let result = if matches!(name, "map" | "filter" | "toSorted" | "toReversed" | "with")
            && self.infer_expr_type(&result)? == HirType::Array(Box::new(element_type.clone()))
        {
            match typed_kind {
                Some(kind) => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_typed_from_array".into())),
                    vec![result, kind_literal(kind)],
                ),
                // a plain `Uint8Array` receiver gives a `Uint8Array` back, a `Buffer` a `Buffer`
                None => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_retag_like".into())),
                    vec![
                        HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_from_array".into())), vec![result]),
                        HirExpr::Var(bytes_name.clone()),
                    ],
                ),
            }
        } else {
            result
        };
        let result = if matches!(name, "fill" | "reverse" | "sort" | "copyWithin") {
            let store = match typed_kind {
                Some(kind) => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_typed_store_array".into())),
                    vec![
                        HirExpr::Var(bytes_name.clone()),
                        HirExpr::Var(array_name),
                        HirExpr::Lit(HirLit::F64(0.0)),
                        kind_literal(kind),
                    ],
                ),
                None => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_store_array".into())),
                    vec![HirExpr::Var(bytes_name.clone()), HirExpr::Var(array_name)],
                ),
            };
            HirExpr::Block(vec![
                HirStmt::Expr(result),
                HirStmt::Expr(store),
                HirStmt::Return(Some(HirExpr::Var(bytes_name))),
            ])
        } else {
            result
        };
        Ok(Some(self.wrap_call_argument_bindings(result, &bindings)?))
    }

    /// `buf.fill(value, start?, end?)` / `buf.fill(string, encoding)`: the value is encoded
    /// to a byte pattern that the runtime repeats over the range, in place.
    fn lower_native_bytes_fill(&mut self, receiver: HirExpr, call: &CallExpr) -> Result<HirExpr, String> {
        let (arguments, mut bindings) = self.lower_native_spread_values(&call.args, "Buffer.fill")?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let value = arguments.first().cloned().ok_or("`Buffer.prototype.fill` expects a value")?;
        // an argument that is `undefined` at run time (a dynamic value) counts as absent, like Node
        let number = |lowerer: &mut Self, index: usize, default: f64| -> Result<HirExpr, String> {
            match arguments.get(index) {
                Some(value) => {
                    let ty = lowerer.infer_expr_type(value)?;
                    let undefined = lowerer.number_format_is_undefined(value.clone(), &ty);
                    let converted = lowerer.coerce_primitive_to_number(value.clone())?;
                    Ok(if matches!(undefined, HirExpr::Lit(HirLit::Bool(false))) {
                        converted
                    } else {
                        HirExpr::Conditional(
                            Box::new(undefined),
                            Box::new(HirExpr::Lit(HirLit::F64(default))),
                            Box::new(converted),
                            HirType::F64,
                        )
                    })
                }
                None => Ok(HirExpr::Lit(HirLit::F64(default))),
            }
        };
        let encoding_second = arguments.get(1).map(|value| self.infer_expr_type(value)).transpose()? == Some(HirType::Str);
        let (start, end, encoding) = if encoding_second {
            (HirExpr::Lit(HirLit::F64(0.0)), HirExpr::Lit(HirLit::F64(f64::INFINITY)), arguments.get(1).cloned())
        } else {
            // Node: an `undefined` offset fills the whole buffer whatever `end` says
            let start_undefined = match arguments.get(1) {
                Some(value) => {
                    let ty = self.infer_expr_type(value)?;
                    Some(self.number_format_is_undefined(value.clone(), &ty))
                        .filter(|flag| !matches!(flag, HirExpr::Lit(HirLit::Bool(false))))
                }
                None => None,
            };
            let end = number(self, 2, f64::INFINITY)?;
            let end = match start_undefined {
                Some(flag) => HirExpr::Conditional(
                    Box::new(flag),
                    Box::new(HirExpr::Lit(HirLit::F64(f64::INFINITY))),
                    Box::new(end),
                    HirType::F64,
                ),
                None => end,
            };
            (number(self, 1, 0.0)?, end, arguments.get(3).cloned())
        };
        let encoding = match encoding {
            Some(encoding) => {
                let ty = self.infer_expr_type(&encoding)?;
                let undefined = self.number_format_is_undefined(encoding.clone(), &ty);
                if matches!(undefined, HirExpr::Lit(HirLit::Bool(false))) {
                    Some(encoding)
                } else {
                    let checked = self.checked_buffer_encoding_argument(encoding, false)?;
                    Some(HirExpr::Conditional(
                        Box::new(undefined),
                        Box::new(HirExpr::Lit(HirLit::Str("utf8".into()))),
                        Box::new(checked),
                        HirType::Str,
                    ))
                }
            }
            None => None,
        };
        let pattern = match self.infer_expr_type(&value)? {
            HirType::Str => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_from_string".into())),
                vec![value, encoding.unwrap_or_else(|| HirExpr::Lit(HirLit::Str("utf8".into())))],
            ),
            HirType::Array(element) if *element == HirType::F64 => self.as_bytes_value(value)?,
            _ => {
                let number = self.coerce_primitive_to_number(value)?;
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_from_array".into())),
                    vec![HirExpr::ArrayLit(vec![number])],
                )
            }
        };
        let result = HirExpr::Block(vec![
            HirStmt::Expr(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_fill".into())),
                vec![receiver.clone(), pattern, start, end],
            )),
            HirStmt::Return(Some(receiver)),
        ]);
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// Binds `expr` once as a local of type `ty`, after the bindings already made (it may read them).
    fn bind_bytes_number_like(
        &mut self,
        prefix: &str,
        ty: HirType,
        expr: HirExpr,
        bindings: &mut Vec<LoweredBinding>,
    ) -> HirExpr {
        let name = format!("{prefix}_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        bindings.push((name.clone(), ty, expr));
        HirExpr::Var(name)
    }

    /// Binds `expr` once as an `f64` local so range checks and the access share it.
    fn bind_bytes_number(
        &mut self,
        prefix: &str,
        expr: HirExpr,
        bindings: &mut Vec<LoweredBinding>,
    ) -> HirExpr {
        let name = format!("{prefix}_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::F64);
        bindings.push((name.clone(), HirType::F64, expr));
        HirExpr::Var(name)
    }

    /// A non-trivial argument expression (a captured callback parameter, a member read, ...) bound once to a typed temp so
    /// `bytes_offset_type_check` can inspect it without evaluating it twice.
    fn bind_bytes_argument(
        &mut self,
        argument: HirExpr,
        bindings: &mut Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let mut ty = self.infer_expr_type(&argument)?;
        if matches!(argument, HirExpr::Var(_) | HirExpr::Lit(_)) && ty != HirType::JsValue {
            return Ok(argument);
        }
        // A callback parameter is a live realm value: read it once as `Json` so its `typeof` can be checked.
        let argument = if ty == HirType::JsValue {
            ty = HirType::Json;
            HirExpr::Call(Box::new(HirExpr::Var("readDynamicValue".into())), vec![argument])
        } else {
            argument
        };
        if !matches!(ty, HirType::Str | HirType::StrLiteral(_) | HirType::Bool | HirType::Json) {
            return Ok(argument);
        }
        let name = format!("__thaw_bytes_argument_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        bindings.push((name.clone(), ty, argument));
        Ok(HirExpr::Var(name))
    }

    /// `throw new RangeError(<parts>)` carrying a Node `code`.
    pub(in crate::lower) fn bytes_range_throw(parts: Vec<HirExpr>, code: &str) -> HirExpr {
        Self::bytes_error_throw("RangeError", parts, code)
    }

    fn bytes_error_throw(error: &str, parts: Vec<HirExpr>, code: &str) -> HirExpr {
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let mut all = vec![text(&format!("\u{1}{error}\u{1}"))];
        all.extend(parts);
        if !code.is_empty() {
            all.push(text(&format!("\u{3}{code}")));
        }
        let message = all
            .into_iter()
            .reduce(|left, right| {
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![left, right])
            })
            .expect("non-empty message");
        HirExpr::ThrowValue(Box::new(message), Box::new(HirExpr::Lit(HirLit::F64(0.0))))
    }

    /// The typed-array / DataView methods whose receiver must be in bounds and attached (`subarray`, `buffer`-level and
    /// Buffer-only methods are not among them).
    fn bytes_method_validates_view(property: &str) -> bool {
        matches!(
            property,
            "at" | "indexOf" | "lastIndexOf" | "includes" | "fill" | "set" | "slice" | "copyWithin" | "reverse" | "sort"
                | "toSorted" | "toReversed" | "with" | "map" | "filter" | "forEach" | "join" | "find" | "findIndex"
                | "findLast" | "findLastIndex" | "every" | "some" | "reduce" | "reduceRight" | "entries" | "keys"
                | "values"
        ) || (property.len() > 3 && (property.starts_with("get") || property.starts_with("set")) && property.as_bytes()[3].is_ascii_uppercase())
    }

    /// `0` while the `any` value `receiver` is not a detached or out-of-bounds byte view; throws a `TypeError` otherwise.
    fn any_bytes_view_check(receiver: &HirExpr) -> HirExpr {
        let state = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_bytes_unusable".into())), vec![receiver.clone()]);
        HirExpr::Conditional(
            Box::new(state),
            Box::new(Self::bytes_type_error_throw()),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::F64,
        )
    }

    fn bytes_type_error_throw() -> HirExpr {
        let message = ["\u{1}TypeError\u{1}", "Cannot perform this method on a detached or out-of-bounds view"]
            .map(|text| HirExpr::Lit(HirLit::Str(text.to_string())))
            .into_iter()
            .reduce(|left, right| HirExpr::Call(Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![left, right]))
            .expect("non-empty message");
        HirExpr::ThrowValue(Box::new(message), Box::new(HirExpr::Lit(HirLit::F64(0.0))))
    }

    /// `0` while `view` is attached and in bounds; throws a `TypeError` otherwise (field 6 of `__thaw_bytes_kind`).
    fn bytes_view_check(view: &HirExpr) -> HirExpr {
        let state = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_kind".into())),
            vec![view.clone(), HirExpr::Lit(HirLit::F64(6.0))],
        );
        HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(state), Box::new(HirExpr::Lit(HirLit::F64(1.0))))),
            Box::new(Self::bytes_type_error_throw()),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::F64,
        )
    }

    /// Node's `validateNumber(offset, "offset")` for a Buffer read/write: a statically non-number or dynamic argument that
    /// is neither `undefined` nor a number throws `ERR_INVALID_ARG_TYPE`. `None` when the argument is a plain number.
    /// ponytail: the "Received ..." tail distinguishes string/boolean only; null/array/object report their typeof.
    fn bytes_offset_type_check(&mut self, argument: &HirExpr) -> Result<Option<HirExpr>, String> {
        if !matches!(argument, HirExpr::Var(_) | HirExpr::Lit(_)) {
            return Ok(None);
        }
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let head = "The \"offset\" argument must be of type number. Received ";
        let throw = |tail: Vec<HirExpr>| {
            let mut parts = vec![text(head)];
            parts.extend(tail);
            Self::bytes_error_throw("TypeError", parts, "ERR_INVALID_ARG_TYPE")
        };
        match self.infer_expr_type(argument)? {
            HirType::Str | HirType::StrLiteral(_) => Ok(Some(throw(vec![text("type string ('"), argument.clone(), text("')")]))),
            HirType::Bool => Ok(Some(throw(vec![
                text("type boolean ("),
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_bool_to_string".into())), vec![argument.clone()]),
                text(")"),
            ]))),
            HirType::Json => {
                let kind = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_typeof".into())), vec![argument.clone()]);
                let is = |name: &str| {
                    HirExpr::BinOp(BinOp::EqEqEq, Box::new(kind.clone()), Box::new(text(name)))
                };
                let invalid = HirExpr::Conditional(
                    Box::new(is("number")),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                    Box::new(HirExpr::Conditional(
                        Box::new(is("undefined")),
                        Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                        Box::new(throw(vec![text("type "), kind.clone()])),
                        HirType::F64,
                    )),
                    HirType::F64,
                );
                Ok(Some(invalid))
            }
            _ => Ok(None),
        }
    }

    /// The numeric offset of a Buffer read/write: an explicit `undefined` (static, or an `any` that holds it) is the default `0`,
    /// not `NaN`.
    fn bytes_offset_number(&mut self, offset: HirExpr) -> Result<HirExpr, String> {
        match self.infer_expr_type(&offset)? {
            HirType::Undefined => Ok(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::Json if matches!(offset, HirExpr::Var(_) | HirExpr::Lit(_)) => {
                let is_undefined = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_undefined".into())), vec![offset.clone()]);
                let value = self.coerce_primitive_to_number(offset)?;
                Ok(HirExpr::Conditional(
                    Box::new(is_undefined),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                    Box::new(value),
                    HirType::F64,
                ))
            }
            _ => self.coerce_primitive_to_number(offset),
        }
    }

    /// Node's `byteLength` check for the 1-6 byte `readUInt*`/`writeInt*` forms.
    fn bytes_byte_length_check(byte_length: &HirExpr) -> HirExpr {
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let error = Self::bytes_range_throw(
            vec![
                HirExpr::Lit(HirLit::Str(
                    "The value of \"byteLength\" is out of range. It must be >= 1 and <= 6. Received ".to_string(),
                )),
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![byte_length.clone()]),
            ],
            "ERR_OUT_OF_RANGE",
        );
        let bin = |op: BinOp, right: f64| {
            Box::new(HirExpr::BinOp(op, Box::new(byte_length.clone()), Box::new(number(right))))
        };
        let branch = |cond: Box<HirExpr>, then: HirExpr, other: HirExpr| {
            HirExpr::Conditional(cond, Box::new(then), Box::new(other), HirType::F64)
        };
        let integer = Box::new(HirExpr::BinOp(BinOp::EqEqEq, bin(BinOp::Mod, 1.0), Box::new(number(0.0))));
        branch(
            bin(BinOp::GtEq, 1.0),
            branch(bin(BinOp::LtEq, 6.0), branch(integer, number(0.0), error.clone()), error.clone()),
            error,
        )
    }

    /// Node's `ERR_OUT_OF_RANGE` / `ERR_BUFFER_OUT_OF_BOUNDS` checks for a
    /// fixed-width read or write at `offset` (and, for a write of an integer
    /// type, `value` within `[min, max]`). Evaluates to `0` when valid.
    fn bytes_access_check(
        receiver: &HirExpr,
        offset: &HirExpr,
        width: &HirExpr,
        value_range: Option<(&HirExpr, f64, f64)>,
    ) -> HirExpr {
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let to_text = |value: &HirExpr| {
            HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![value.clone()])
        };
        let binary = |op: BinOp, left: &HirExpr, right: HirExpr| {
            HirExpr::BinOp(op, Box::new(left.clone()), Box::new(right))
        };
        let branch = |cond: HirExpr, then: HirExpr, other: HirExpr| {
            HirExpr::Conditional(Box::new(cond), Box::new(then), Box::new(other), HirType::F64)
        };
        let available = binary(BinOp::Sub, &HirExpr::ArrayLen(Box::new(receiver.clone())), width.clone());
        let range_error = Self::bytes_range_throw(
            vec![
                text("The value of \"offset\" is out of range. It must be >= 0 and <= "),
                to_text(&available),
                text(". Received "),
                to_text(offset),
            ],
            "ERR_OUT_OF_RANGE",
        );
        let bounds = branch(
            binary(BinOp::Lt, &available, number(0.0)),
            Self::bytes_range_throw(
                vec![text("Attempt to access memory outside buffer bounds")],
                "ERR_BUFFER_OUT_OF_BOUNDS",
            ),
            branch(
                binary(BinOp::Lt, offset, number(0.0)),
                range_error.clone(),
                branch(binary(BinOp::Gt, offset, available), range_error, number(0.0)),
            ),
        );
        let integer = branch(
            binary(
                BinOp::EqEqEq,
                &HirExpr::Call(Box::new(HirExpr::Var("__thaw_math_trunc".into())), vec![offset.clone()]),
                offset.clone(),
            ),
            bounds,
            Self::bytes_range_throw(
                vec![
                    text("The value of \"offset\" is out of range. It must be an integer. Received "),
                    to_text(offset),
                ],
                "ERR_OUT_OF_RANGE",
            ),
        );
        let Some((value, min, max)) = value_range else {
            return integer;
        };
        let value_error = Self::bytes_range_throw(
            vec![
                text(&format!(
                    "The value of \"value\" is out of range. It must be >= {min} and <= {max}. Received "
                )),
                to_text(value),
            ],
            "ERR_OUT_OF_RANGE",
        );
        branch(
            binary(BinOp::Lt, value, number(min)),
            value_error.clone(),
            branch(binary(BinOp::Gt, value, number(max)), value_error, integer),
        )
    }

    // Bind the byte buffer before argument bindings; use the raw Bytes type
    // so chained byte methods retain their native dispatch identity.
    fn bind_native_bytes_receiver(
        &mut self,
        receiver: HirExpr,
        bindings: &mut Vec<LoweredBinding>,
    ) -> HirExpr {
        let name = format!("__thaw_bytes_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Bytes);
        bindings.insert(0, (name.clone(), HirType::Bytes, receiver));
        HirExpr::Var(name)
    }

    /// `buf.readUInt16BE(offset)` / `buf.writeInt32LE(value, offset)` /
    /// `buf.readDoubleLE(offset)` &c. -- fixed-width integer / float
    /// reads and writes over the native byte layout, dispatched by
    /// `bytes_numeric_accessor`'s `(width, signed, float, big-endian,
    /// write)` decode. Reads return the value; writes mutate the buffer
    /// in place and return `offset + width` (Node's contract). A
    /// non-`Bytes` receiver, or an out-of-range offset at run time, is an
    /// error / a `0` respectively rather than a `RangeError` (thaw can't
    /// throw across this boundary).
    fn lower_native_bytes_accessor(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (width, signed, float, big_endian, write) =
            Self::bytes_numeric_accessor(property.sym.as_ref())
                .expect("dispatch checked bytes_numeric_accessor");
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err(format!(
                "`.{}()` is only supported on a Buffer / Uint8Array",
                property.sym
            ));
        }
        let (arguments, mut bindings) =
            self.lower_native_spread_values(&call.args, &format!("Buffer.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        // The offset is optional and defaults to 0.
        let mut arguments = arguments;
        if arguments.len() == usize::from(write) {
            arguments.push(HirExpr::Lit(HirLit::F64(0.0)));
        }
        let kind = if float {
            2.0
        } else if signed {
            1.0
        } else {
            0.0
        };
        let width_lit = HirExpr::Lit(HirLit::F64(width as f64));
        let kind_lit = HirExpr::Lit(HirLit::F64(kind));
        let le_lit = HirExpr::Lit(HirLit::F64(if big_endian { 0.0 } else { 1.0 }));
        let number = |lowerer: &mut Self, value: HirExpr| lowerer.coerce_primitive_to_number(value);
        let result = if write {
            // (extra arguments are ignored, as in Node)
            let [value, offset, ..] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects a value and an offset",
                    property.sym
                ));
            };
            // Arguments run left to right: the value expression is bound (evaluated) before the offset one.
            let value = number(self, value.clone())?;
            let value = self.bind_bytes_number("__thaw_bytes_write_value", value, &mut bindings);
            let offset = &self.bind_bytes_argument(offset.clone(), &mut bindings)?;
            let type_check = self.bytes_offset_type_check(offset)?;
            let offset = self.bytes_offset_number(offset.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_write_offset", offset, &mut bindings);
            // Integer writes also reject a value outside the type's range.
            let bits = (width * 8) as i32;
            let value_range = (!float && width <= 4).then(|| {
                if signed {
                    (-(2f64.powi(bits - 1)), 2f64.powi(bits - 1) - 1.0)
                } else {
                    (0.0, 2f64.powi(bits) - 1.0)
                }
            });
            let check = Self::bytes_access_check(
                &receiver,
                &offset,
                &width_lit,
                value_range.as_ref().map(|(min, max)| (&value, *min, *max)),
            );
            let check = match type_check {
                Some(first) => HirExpr::EvalThen(Box::new(first), Box::new(check)),
                None => check,
            };
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_write".to_string())),
                    vec![receiver, offset, value, width_lit, kind_lit, le_lit],
                )),
            )
        } else {
            let [offset, ..] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects an offset",
                    property.sym
                ));
            };
            let offset = &self.bind_bytes_argument(offset.clone(), &mut bindings)?;
            let type_check = self.bytes_offset_type_check(offset)?;
            let offset = self.bytes_offset_number(offset.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_read_offset", offset, &mut bindings);
            let check = Self::bytes_access_check(&receiver, &offset, &width_lit, None);
            let check = match type_check {
                Some(first) => HirExpr::EvalThen(Box::new(first), Box::new(check)),
                None => check,
            };
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_read".to_string())),
                    vec![receiver, offset, width_lit, kind_lit, le_lit],
                )),
            )
        };
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `buf.readUIntLE(offset, byteLength)` / `buf.writeIntBE(value,
    /// offset, byteLength)` &c. -- the variable-width sibling of
    /// `lower_native_bytes_accessor`: `byteLength` is a real runtime
    /// argument (clamped to 1-6 by `thaw_bytes_read`/`thaw_bytes_write`
    /// themselves; anything else reads as `0`/is a no-op, matching this
    /// API's existing "no thrown `RangeError` across this boundary"
    /// convention) rather than a name-derived compile-time constant.
    fn lower_native_bytes_variable_width_accessor(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (signed, big_endian, write) =
            Self::bytes_variable_width_accessor(property.sym.as_ref())
                .expect("dispatch checked bytes_variable_width_accessor");
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err(format!(
                "`.{}()` is only supported on a Buffer / Uint8Array",
                property.sym
            ));
        }
        let (arguments, mut bindings) =
            self.lower_native_spread_values(&call.args, &format!("Buffer.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let kind_lit = HirExpr::Lit(HirLit::F64(if signed { 1.0 } else { 0.0 }));
        let le_lit = HirExpr::Lit(HirLit::F64(if big_endian { 0.0 } else { 1.0 }));
        let number = |lowerer: &mut Self, value: HirExpr| lowerer.coerce_primitive_to_number(value);
        let result = if write {
            let [value, offset, byte_length] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects a value, an offset, and a byte length",
                    property.sym
                ));
            };
            let value = number(self, value.clone())?;
            let offset = number(self, offset.clone())?;
            let byte_length = number(self, byte_length.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_write_offset", offset, &mut bindings);
            let byte_length = self.bind_bytes_number("__thaw_bytes_write_width", byte_length, &mut bindings);
            let check = HirExpr::EvalThen(
                Box::new(Self::bytes_byte_length_check(&byte_length)),
                Box::new(Self::bytes_access_check(&receiver, &offset, &byte_length, None)),
            );
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_write".to_string())),
                    vec![receiver, offset, value, byte_length, kind_lit, le_lit],
                )),
            )
        } else {
            let [offset, byte_length] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects an offset and a byte length",
                    property.sym
                ));
            };
            let offset = number(self, offset.clone())?;
            let byte_length = number(self, byte_length.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_read_offset", offset, &mut bindings);
            let byte_length = self.bind_bytes_number("__thaw_bytes_read_width", byte_length, &mut bindings);
            let check = HirExpr::EvalThen(
                Box::new(Self::bytes_byte_length_check(&byte_length)),
                Box::new(Self::bytes_access_check(&receiver, &offset, &byte_length, None)),
            );
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_read".to_string())),
                    vec![receiver, offset, byte_length, kind_lit, le_lit],
                )),
            )
        };
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `new ArrayBuffer(n)` / `new DataView(buffer, byteOffset?, byteLength?)` over a native
    /// byte view; `None` for any other shape (the dynamic constructor path handles those).
    #[inline(never)]
    fn lower_native_arraybuffer_constructor(
        &mut self,
        class: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<Option<HirExpr>, String> {
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let to_text = |value: &HirExpr| {
            HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![value.clone()])
        };
        let branch = |cond: HirExpr, then: HirExpr, other: HirExpr| {
            HirExpr::Conditional(Box::new(cond), Box::new(then), Box::new(other), HirType::F64)
        };
        // A `SharedArrayBuffer` the declaration gate proved is only measured / viewed by native typed arrays is a
        // plain native buffer (one thread: nothing can tell it from an `ArrayBuffer`).
        let shared = class == "SharedArrayBuffer";
        let class = if shared {
            if (1..=2).contains(&args.len()) && self.native_u8_args.contains(&(args.as_ptr() as usize)) {
                "ArrayBuffer"
            } else {
                return Ok(None);
            }
        } else {
            class
        };
        let mut bindings = Vec::new();
        let result = match (class, args.len()) {
            ("ArrayBuffer", 0 | 1) => {
                let size = match args.first() {
                    Some(argument) => {
                        let size = self.lower_expr(&argument.expr)?;
                        self.coerce_primitive_to_number(size)?
                    }
                    None => number(0.0),
                };
                let size = self.bind_bytes_number("__thaw_arraybuffer_size", size, &mut bindings);
                let check = branch(
                    HirExpr::BinOp(BinOp::Lt, Box::new(size.clone()), Box::new(number(0.0))),
                    Self::bytes_range_throw(vec![text("Invalid array buffer length")], ""),
                    number(0.0),
                );
                HirExpr::EvalThen(
                    Box::new(check),
                    Box::new(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_arraybuffer_alloc".into())),
                        if shared { vec![size, number(f64::NAN), number(1.0)] } else { vec![size] },
                    )),
                )
            }
            ("ArrayBuffer", 2) => {
                // `new ArrayBuffer(n, { maxByteLength: m })` with an object literal that names only `maxByteLength`.
                let Expr::Object(options) = args[1].expr.as_ref() else {
                    return Ok(None);
                };
                let [swc_ecma_ast::PropOrSpread::Prop(prop)] = options.props.as_slice() else {
                    return Ok(None);
                };
                let swc_ecma_ast::Prop::KeyValue(pair) = prop.as_ref() else {
                    return Ok(None);
                };
                let named = match &pair.key {
                    swc_ecma_ast::PropName::Ident(name) => name.sym == *"maxByteLength",
                    swc_ecma_ast::PropName::Str(text) => text.value == *"maxByteLength",
                    _ => false,
                };
                if !named {
                    return Ok(None);
                }
                let size = self.lower_expr(&args[0].expr)?;
                let size = self.coerce_primitive_to_number(size)?;
                let size = self.bind_bytes_number("__thaw_arraybuffer_size", size, &mut bindings);
                let max = self.lower_expr(&pair.value)?;
                let max = self.coerce_primitive_to_number(max)?;
                let max = self.bind_bytes_number("__thaw_arraybuffer_max", max, &mut bindings);
                let invalid_length = branch(
                    HirExpr::BinOp(BinOp::Lt, Box::new(size.clone()), Box::new(number(0.0))),
                    Self::bytes_range_throw(vec![text("Invalid array buffer length")], ""),
                    number(0.0),
                );
                // A max below the length, or beyond what a native buffer reserves, is a RangeError.
                let invalid_max = branch(
                    HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(BinOp::Gt, Box::new(size.clone()), Box::new(max.clone()))),
                        Box::new(HirExpr::Lit(HirLit::Bool(true))),
                        Box::new(HirExpr::BinOp(BinOp::Gt, Box::new(max.clone()), Box::new(number(4294967296.0)))),
                        HirType::Bool,
                    ),
                    Self::bytes_range_throw(vec![text("Invalid array buffer max length")], ""),
                    number(0.0),
                );
                HirExpr::EvalThen(
                    Box::new(invalid_length),
                    Box::new(HirExpr::EvalThen(
                        Box::new(invalid_max),
                        Box::new(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_arraybuffer_alloc".into())),
                            if shared { vec![size, max, number(1.0)] } else { vec![size, max] },
                        )),
                    )),
                )
            }
            ("DataView", 1..=3) => {
                let source = self.lower_expr(&args[0].expr)?;
                if !self.infer_expr_type_inner(&source)?.is_bytes() {
                    return Ok(None);
                }
                let mut operand = |lowerer: &mut Self, index: usize, default: f64| -> Result<HirExpr, String> {
                    let value = match args.get(index) {
                        Some(argument) => {
                            let value = lowerer.lower_expr(&argument.expr)?;
                            lowerer.coerce_primitive_to_number(value)?
                        }
                        None => number(default),
                    };
                    Ok(lowerer.bind_bytes_number("__thaw_dataview_arg", value, &mut bindings))
                };
                let offset = operand(self, 1, 0.0)?;
                let length = operand(self, 2, f64::NAN)?;
                let source = self.bind_native_bytes_receiver(source, &mut bindings);
                let total = HirExpr::ArrayLen(Box::new(source.clone()));
                let compare = |op: BinOp, left: HirExpr, right: HirExpr| HirExpr::BinOp(op, Box::new(left), Box::new(right));
                let start_error = Self::bytes_range_throw(
                    vec![text("Start offset "), to_text(&offset), text(" is outside the bounds of the buffer")],
                    "",
                );
                let length_error =
                    Self::bytes_range_throw(vec![text("Invalid DataView length "), to_text(&length)], "");
                let check = branch(
                    compare(BinOp::Lt, offset.clone(), number(0.0)),
                    start_error.clone(),
                    branch(
                        compare(BinOp::Gt, offset.clone(), total.clone()),
                        start_error,
                        branch(
                            compare(
                                BinOp::Gt,
                                compare(BinOp::Add, offset.clone(), length.clone()),
                                total,
                            ),
                            length_error.clone(),
                            branch(compare(BinOp::Lt, length.clone(), number(0.0)), length_error, number(0.0)),
                        ),
                    ),
                );
                HirExpr::EvalThen(
                    Box::new(check),
                    Box::new(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_dataview_new".into())),
                        vec![source, offset, length],
                    )),
                )
            }
            // `const u = new Uint8Array(length)`: a native
            // byte store (O(1) element access) instead of a JS-realm typed array whose every
            // element access would cross the bridge.
            (_, 1..=3)
                if TypedKind::from_class(class).is_some()
                    && args.len() > 1
                    && self.native_u8_args.contains(&(args.as_ptr() as usize)) =>
            {
                let source = self.lower_expr(&args[0].expr)?;
                if !matches!(self.infer_expr_type_inner(&source)?, HirType::Bytes) {
                    return Ok(None);
                }
                let operand = |index: usize, this: &mut Self| -> Result<HirExpr, String> {
                    match args.get(index) {
                        Some(argument) => {
                            let value = this.lower_expr(&argument.expr)?;
                            this.coerce_primitive_to_number(value)
                        }
                        None => Ok(HirExpr::Lit(HirLit::F64(if index == 1 { 0.0 } else { f64::NAN }))),
                    }
                };
                let offset = operand(1, self)?;
                let length = operand(2, self)?;
                self.typed_view_with_checks(class, source, offset, length, &mut bindings)?
            }
            (_, 1)
                if (class == "Uint8Array" || TypedKind::from_class(class).is_some())
                    && self.native_u8_args.contains(&(args.as_ptr() as usize)) =>
            {
                let as_u8 = |buffer: HirExpr| {
                    HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_as_u8".into())), vec![buffer])
                };
                let alloc = |size: HirExpr| HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_alloc".into())), vec![size]);
                let argument = &args[0];
                let value = self.lower_expr(&argument.expr)?;
                match self.infer_expr_type_inner(&value)? {
                    HirType::F64 => {
                        let size = self.bind_bytes_number("__thaw_u8_length", value, &mut bindings);
                        let error =
                            Self::bytes_range_throw(vec![text("Invalid typed array length: "), to_text(&size)], "");
                        let check = branch(
                            HirExpr::BinOp(BinOp::Lt, Box::new(size.clone()), Box::new(number(0.0))),
                            error.clone(),
                            branch(
                                HirExpr::BinOp(BinOp::Gt, Box::new(size.clone()), Box::new(number(9007199254740991.0))),
                                error,
                                number(0.0),
                            ),
                        );
                        let size = HirExpr::EvalThen(Box::new(check), Box::new(size));
                        match TypedKind::from_class(class) {
                            Some(kind) => HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_typed_alloc".into())),
                                vec![size, number(kind.code())],
                            ),
                            None => as_u8(alloc(size)),
                        }
                    }
                    HirType::Bytes if TypedKind::from_class(class).is_some() => self.typed_view_with_checks(
                        class,
                        value,
                        HirExpr::Lit(HirLit::F64(0.0)),
                        HirExpr::Lit(HirLit::F64(f64::NAN)),
                        &mut bindings,
                    )?,
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(self.wrap_call_argument_bindings(result, &bindings)?))
    }

    /// `ArrayBuffer.isView(value)` for a native byte view (everything but an `ArrayBuffer`).
    #[inline(never)]
    fn lower_native_array_buffer_is_view(&mut self, call: &CallExpr) -> Result<Option<HirExpr>, String> {
        let [argument] = call.args.as_slice() else {
            return Ok(None);
        };
        if argument.spread.is_some() {
            return Ok(None);
        }
        let value = self.lower_expr(&argument.expr)?;
        if !self.infer_expr_type_inner(&value)?.is_bytes() {
            return Ok(None);
        }
        let name = format!("__thaw_is_view_source_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Bytes);
        let is_array_buffer = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_kind".into())), vec![HirExpr::Var(name.clone())])),
            Box::new(HirExpr::Lit(HirLit::F64(1.0))),
        );
        let result = HirExpr::Conditional(
            Box::new(is_array_buffer),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            HirType::Bool,
        );
        Ok(Some(self.wrap_call_argument_bindings(result, &[(name, HirType::Bytes, value)])?))
    }

    /// `(kind, big, write)` for `DataView.prototype.get*` / `set*`; `kind` as `thaw_dataview_get`.
    pub(super) fn dataview_accessor(property: &str) -> Option<(f64, bool, bool)> {
        let (write, rest) = match property.strip_prefix("set") {
            Some(rest) => (true, rest),
            None => (false, property.strip_prefix("get")?),
        };
        let (kind, big) = match rest {
            "Int8" => (-1.0, false),
            "Uint8" => (1.0, false),
            "Int16" => (-2.0, false),
            "Uint16" => (2.0, false),
            "Int32" => (-4.0, false),
            "Uint32" => (4.0, false),
            "Float16" => (-3.0, false),
            "Float32" => (-5.0, false),
            "Float64" => (-9.0, false),
            "BigInt64" | "BigUint64" => (8.0, true),
            _ => return None,
        };
        Some((kind, big, write))
    }

    /// Methods only a native `ArrayBuffer` / `DataView` has, so only claimed for a `Bytes` receiver.
    fn is_native_view_only_method(property: &str) -> bool {
        Self::dataview_accessor(property).is_some() || matches!(property, "transfer" | "transferToFixedLength" | "resize" | "grow" | "write" | "compare")
    }

    /// `ab.transfer(newLength?)` / `ab.transferToFixedLength(newLength?)`.
    fn lower_native_arraybuffer_transfer(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        let (arguments, mut bindings) = self.lower_native_spread_values(&call.args, &format!("ArrayBuffer.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let length = match arguments.as_slice() {
            [] => HirExpr::Lit(HirLit::F64(f64::NAN)),
            [length] => self.coerce_primitive_to_number(length.clone())?,
            _ => return Err(format!("`ArrayBuffer.prototype.{}` takes at most one argument", property.sym)),
        };
        let result = HirExpr::Call(Box::new(HirExpr::Var("__thaw_arraybuffer_transfer".into())), vec![receiver, length]);
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `ab.resize(newLength)` on a native resizable `ArrayBuffer`.
    fn lower_native_arraybuffer_resize(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        let (arguments, mut bindings) = self.lower_native_spread_values(&call.args, "ArrayBuffer.resize")?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let [length] = arguments.as_slice() else {
            return Err("`ArrayBuffer.prototype.resize` takes one argument".into());
        };
        let length = self.coerce_primitive_to_number(length.clone())?;
        let status = HirExpr::Call(Box::new(HirExpr::Var("__thaw_arraybuffer_resize".into())), vec![receiver, length]);
        let status = self.bind_bytes_number("__thaw_arraybuffer_resize_status", status, &mut bindings);
        let name = property.sym.as_ref();
        let class = if name == "grow" { "SharedArrayBuffer" } else { "ArrayBuffer" };
        let throw = |class: &str, message: &str| {
            HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(format!("\u{1}{class}\u{1}{message}")))),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )
        };
        let is = |code: f64| HirExpr::BinOp(BinOp::EqEqEq, Box::new(status.clone()), Box::new(HirExpr::Lit(HirLit::F64(code))));
        let check = HirExpr::Conditional(
            Box::new(is(1.0)),
            Box::new(throw("TypeError", &format!("Method {class}.prototype.{name} called on incompatible receiver #<{class}>"))),
            Box::new(HirExpr::Conditional(
                Box::new(is(2.0)),
                Box::new(throw("RangeError", &format!("{class}.prototype.{name}: Invalid length parameter"))),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                HirType::F64,
            )),
            HirType::F64,
        );
        let result = HirExpr::EvalThen(Box::new(check), Box::new(HirExpr::Lit(HirLit::Undefined)));
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `dv.getInt32(offset, littleEndian?)` / `dv.setFloat64(offset, value, littleEndian?)`.
    fn lower_native_dataview_access(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (kind, big, write) = Self::dataview_accessor(property.sym.as_ref()).expect("dispatch checked dataview_accessor");
        let width = match kind.abs() as u8 {
            _ if big => 8.0,
            3 => 2.0,
            5 => 4.0,
            9 => 8.0,
            other => f64::from(other),
        };
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        let (arguments, mut bindings) = self.lower_native_spread_values(&call.args, &format!("DataView.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let operands = if write { 2 } else { 1 };
        if arguments.len() < operands || arguments.len() > operands + 1 {
            return Err(format!("`DataView.prototype.{}` has the wrong number of arguments", property.sym));
        }
        let offset = self.coerce_primitive_to_number(arguments[0].clone())?;
        let offset = self.bind_bytes_number("__thaw_dataview_offset", offset, &mut bindings);
        let little = match arguments.get(operands) {
            Some(flag) => HirExpr::Conditional(Box::new(flag.clone()), Box::new(number(1.0)), Box::new(number(0.0)), HirType::F64),
            None => number(0.0),
        };
        let out_of_range = Self::bytes_range_throw(vec![HirExpr::Lit(HirLit::Str("Offset is outside the bounds of the DataView".into()))], "");
        let end = HirExpr::BinOp(BinOp::Add, Box::new(offset.clone()), Box::new(number(width)));
        let check = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::Lt, Box::new(offset.clone()), Box::new(number(0.0)))),
            Box::new(out_of_range.clone()),
            Box::new(HirExpr::Conditional(
                Box::new(HirExpr::BinOp(BinOp::Gt, Box::new(end), Box::new(HirExpr::ArrayLen(Box::new(receiver.clone()))))),
                Box::new(out_of_range),
                Box::new(number(0.0)),
                HirType::F64,
            )),
            HirType::F64,
        );
        let call_intrinsic = |name: &str, args: Vec<HirExpr>| HirExpr::Call(Box::new(HirExpr::Var(name.to_string())), args);
        let access = match (write, big) {
            (false, false) => call_intrinsic("__thaw_dataview_get", vec![receiver, number(kind), offset, little]),
            (false, true) => {
                let read = call_intrinsic("__thaw_bytes_read_i64", vec![receiver, offset, little]);
                if property.sym.contains("Uint") { Self::unsigned_bigint_read(read) } else { read }
            }
            (true, true) => {
                self.expect_type(&HirType::BigInt, &arguments[1], "`DataView.prototype.setBigInt64` value")?;
                call_intrinsic("__thaw_bytes_write_i64", vec![receiver, offset, arguments[1].clone(), little])
            }
            (true, false) => {
                let value = self.coerce_primitive_to_number(arguments[1].clone())?;
                call_intrinsic("__thaw_dataview_set", vec![receiver, number(kind), offset, value, little])
            }
        };
        self.wrap_call_argument_bindings(HirExpr::EvalThen(Box::new(check), Box::new(access)), &bindings)
    }


    /// `BigInt.asUintN(64, read)`: unsigned 64-bit reads (`readBigUInt64*`, `getBigUint64`).
    fn unsigned_bigint_read(read: HirExpr) -> HirExpr {
        HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_i64_as_uint_n".to_string())),
            vec![read, HirExpr::Lit(HirLit::F64(64.0))],
        )
    }

    /// `buf.readBigInt64LE(offset)` / `buf.writeBigUInt64BE(value,
    /// offset)` &c. -- the full-precision 64-bit sibling of
    /// `lower_native_bytes_accessor`: always exactly 8 bytes, and the
    /// value itself is a real `HirType::I64` (a genuine 64-bit integer,
    /// i.e. a TS `bigint`) rather than the `F64` every other accessor
    /// here uses -- `f64` can only exactly represent 53 bits of
    /// integer, not a full 64-bit range. Signed and unsigned share the
    /// exact same bit pattern (`__thaw_bytes_read_i64`/`_write_i64` have
    /// no separate `kind` parameter): a `BigUInt64` value `>= 2^63`
    /// round-trips correctly through a buffer but displays as negative
    /// via `.toString()`/`console.log` -- a deliberate, documented
    /// practical-subset limitation (no genuine unsigned 64-bit type
    /// exists), not a silent miscalculation.
    fn lower_native_bytes_bigint_accessor(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (signed, big_endian, write) = Self::bytes_bigint_accessor(property.sym.as_ref())
            .expect("dispatch checked bytes_bigint_accessor");
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err(format!(
                "`.{}()` is only supported on a Buffer / Uint8Array",
                property.sym
            ));
        }
        let (arguments, mut bindings) =
            self.lower_native_spread_values(&call.args, &format!("Buffer.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let mut arguments = arguments;
        if arguments.len() == usize::from(write) {
            arguments.push(HirExpr::Lit(HirLit::F64(0.0)));
        }
        let le_lit = HirExpr::Lit(HirLit::F64(if big_endian { 0.0 } else { 1.0 }));
        let result = if write {
            let [value, offset] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects a value and an offset",
                    property.sym
                ));
            };
            self.expect_type(
                &HirType::BigInt,
                value,
                &format!("`Buffer.prototype.{}` value", property.sym),
            )?;
            let offset = self.coerce_primitive_to_number(offset.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_write_offset", offset, &mut bindings);
            let check = Self::bytes_access_check(&receiver, &offset, &HirExpr::Lit(HirLit::F64(8.0)), None);
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_write_i64".to_string())),
                    vec![receiver, offset, value.clone(), le_lit],
                )),
            )
        } else {
            let [offset] = arguments.as_slice() else {
                return Err(format!(
                    "`Buffer.prototype.{}` expects an offset",
                    property.sym
                ));
            };
            let offset = self.coerce_primitive_to_number(offset.clone())?;
            let offset = self.bind_bytes_number("__thaw_bytes_read_offset", offset, &mut bindings);
            let check = Self::bytes_access_check(&receiver, &offset, &HirExpr::Lit(HirLit::F64(8.0)), None);
            let read = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_read_i64".to_string())),
                vec![receiver, offset, le_lit],
            );
            HirExpr::EvalThen(
                Box::new(check),
                Box::new(if signed { read } else { Self::unsigned_bigint_read(read) }),
            )
        };
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `buf.write(string, encoding?)` / `write(string, offset, encoding?)` /
    /// `write(string, offset, length, encoding?)`: encodes the string, then copies
    /// `min(length, space left)` bytes in place and returns the count (Node's contract).
    // ponytail: a multi-byte character cut by the end of the buffer is written partially (Node drops it).
    fn lower_native_bytes_write_string(&mut self, member: &MemberExpr, call: &CallExpr) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, "write")?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err("`.write()` is only supported on a Buffer / Uint8Array".into());
        }
        let (mut arguments, mut bindings) = self.lower_native_spread_values(&call.args, "Buffer.write")?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        // A dynamic second argument may be the encoding (`write(text, encoding)`): bind it once and test its type at run time.
        let mut dynamic_encoding = None;
        if let Some(second) = arguments.get(1).cloned() {
            if matches!(self.infer_expr_type(&second)?, HirType::Json | HirType::JsValue) {
                let name = format!("__thaw_write_second_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                let json = self.coerce_to_declared(&HirType::Json, second)?;
                bindings.push((name.clone(), HirType::Json, json));
                let is_string = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_typeof".into())), vec![HirExpr::Var(name.clone())])),
                    Box::new(HirExpr::Lit(HirLit::Str("string".into()))),
                );
                arguments[1] = HirExpr::Var(name.clone());
                // Node reads the second argument as the encoding only when no length follows it
                let no_length = match arguments.get(2).cloned() {
                    None => Some(HirExpr::Lit(HirLit::Bool(true))),
                    Some(third) => {
                        let ty = self.infer_expr_type(&third)?;
                        Some(self.number_format_is_undefined(third, &ty)).filter(|flag| !matches!(flag, HirExpr::Lit(HirLit::Bool(false))))
                    }
                };
                if let Some(no_length) = no_length {
                    let is_string = HirExpr::Conditional(Box::new(is_string), Box::new(no_length), Box::new(HirExpr::Lit(HirLit::Bool(false))), HirType::Bool);
                    dynamic_encoding = Some((is_string, HirExpr::Var(name)));
                }
            }
        }
        let text = arguments.first().cloned().ok_or("`Buffer.prototype.write` expects a string")?;
        if arguments.len() > 4 {
            return Err("`Buffer.prototype.write` expects a string, offset, length and encoding".into());
        }
        let text = match self.infer_expr_type(&text)? {
            HirType::Str | HirType::StrLiteral(_) => text,
            _ => self.coerce_primitive_to_string(text)?,
        };
        let is_text = |lowerer: &mut Self, index: usize| -> Result<bool, String> {
            Ok(match arguments.get(index) {
                Some(value) => matches!(lowerer.infer_expr_type(value)?, HirType::Str | HirType::StrLiteral(_)),
                None => false,
            })
        };
        let (offset, length, encoding) = if is_text(self, 1)? {
            (None, None, arguments.get(1))
        } else if is_text(self, 2)? {
            (arguments.get(1), None, arguments.get(2))
        } else {
            (arguments.get(1), arguments.get(2), arguments.get(3))
        };
        // An argument that is present but `undefined` at run time (a dynamic value) counts as absent, like Node.
        let undefined_flag = |lowerer: &mut Self, value: Option<&HirExpr>| -> Result<Option<HirExpr>, String> {
            match value {
                Some(value) => {
                    let ty = lowerer.infer_expr_type(value)?;
                    let flag = lowerer.number_format_is_undefined(value.clone(), &ty);
                    Ok((!matches!(flag, HirExpr::Lit(HirLit::Bool(false)))).then_some(flag))
                }
                None => Ok(None),
            }
        };
        let offset_undefined = undefined_flag(self, offset)?;
        // a string in the offset slot is the encoding: offset 0, no length
        let offset_undefined = match (&dynamic_encoding, offset_undefined) {
            (Some((is_string, _)), Some(flag)) => Some(HirExpr::Conditional(
                Box::new(is_string.clone()),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                Box::new(flag),
                HirType::Bool,
            )),
            (Some((is_string, _)), None) => Some(is_string.clone()),
            (None, flag) => flag,
        };
        let (offset_undefined, length_undefined, encoding_undefined) = (
            offset_undefined,
            undefined_flag(self, length)?,
            undefined_flag(self, encoding)?,
        );
        let number = |lowerer: &mut Self, value: Option<&HirExpr>, undefined: &Option<HirExpr>, default: f64| match value {
            Some(value) => {
                let converted = lowerer.coerce_primitive_to_number(value.clone())?;
                Ok(match undefined {
                    Some(undefined) => HirExpr::Conditional(
                        Box::new(undefined.clone()),
                        Box::new(HirExpr::Lit(HirLit::F64(default))),
                        Box::new(converted),
                        HirType::F64,
                    ),
                    None => converted,
                })
            }
            None => Ok::<_, String>(HirExpr::Lit(HirLit::F64(default))),
        };
        // Node: an `undefined` offset writes at 0 with the whole buffer as length and utf8, ignoring both other arguments
        let either_undefined = match (&offset_undefined, &length_undefined) {
            (Some(offset_flag), Some(length_flag)) => Some(HirExpr::Conditional(
                Box::new(offset_flag.clone()),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                Box::new(length_flag.clone()),
                HirType::Bool,
            )),
            (Some(flag), None) | (None, Some(flag)) => Some(flag.clone()),
            (None, None) => None,
        };
        let length_undefined = either_undefined;
        let encoding_undefined = match (&offset_undefined, encoding_undefined) {
            (Some(offset_flag), Some(encoding_flag)) => Some(HirExpr::Conditional(
                Box::new(offset_flag.clone()),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                Box::new(encoding_flag),
                HirType::Bool,
            )),
            (Some(flag), None) => Some(flag.clone()),
            (None, flag) => flag,
        };
        let (has_offset, has_length) = (offset.is_some(), length.is_some());
        let offset = number(self, offset, &offset_undefined, 0.0)?;
        let length = number(self, length, &length_undefined, -1.0)?;
        let offset = self.bind_bytes_number("__thaw_bytes_write_offset", offset, &mut bindings);
        let length = self.bind_bytes_number("__thaw_bytes_write_length", length, &mut bindings);
        let size = HirExpr::ArrayLen(Box::new(receiver.clone()));
        let mut checks = Vec::new();
        for (present, name, value, undefined) in [
            (has_offset, "offset", &offset, &offset_undefined),
            (has_length, "length", &length, &length_undefined),
        ] {
            if present {
                let check = Self::bytes_integer_range_check(name, value, &size);
                checks.push(match undefined {
                    Some(undefined) => HirExpr::Conditional(
                        Box::new(undefined.clone()),
                        Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                        Box::new(check),
                        HirType::F64,
                    ),
                    None => check,
                });
            }
        }
        let encoding = match encoding {
            Some(encoding) => {
                let checked = self.checked_buffer_encoding_argument(encoding.clone(), false)?;
                match encoding_undefined {
                    Some(undefined) => HirExpr::Conditional(
                        Box::new(undefined),
                        Box::new(HirExpr::Lit(HirLit::Str("utf8".into()))),
                        Box::new(checked),
                        HirType::Str,
                    ),
                    None => checked,
                }
            }
            None => HirExpr::Lit(HirLit::Str("utf8".into())),
        };
        let encoding = match dynamic_encoding {
            Some((is_string, var)) => {
                let named = self.coerce_primitive_to_string(var)?;
                let checked = self.checked_buffer_encoding_argument(named, false)?;
                HirExpr::Conditional(Box::new(is_string), Box::new(checked), Box::new(encoding), HirType::Str)
            }
            None => encoding,
        };
        let source = HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_from_string".into())), vec![text, encoding]);
        let mut result = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_copy".into())),
            vec![source, receiver, offset, HirExpr::Lit(HirLit::F64(0.0)), length],
        );
        for check in checks.into_iter().rev() {
            result = HirExpr::EvalThen(Box::new(check), Box::new(result));
        }
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// Node's `validateInteger(value, name, 0, max)` as an expression that is `0` when valid
    /// and throws `ERR_OUT_OF_RANGE` ("an integer" first, then the `>= 0 && <= max` range).
    fn bytes_integer_range_check(name: &str, value: &HirExpr, max: &HirExpr) -> HirExpr {
        let number = |n: f64| HirExpr::Lit(HirLit::F64(n));
        let text = |t: String| HirExpr::Lit(HirLit::Str(t));
        let to_text = |v: &HirExpr| HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![v.clone()]);
        let binary = |op: BinOp, l: &HirExpr, r: HirExpr| HirExpr::BinOp(op, Box::new(l.clone()), Box::new(r));
        let branch = |c: HirExpr, t: HirExpr, o: HirExpr| HirExpr::Conditional(Box::new(c), Box::new(t), Box::new(o), HirType::F64);
        let prefix = format!("The value of \"{name}\" is out of range. It must be ");
        let not_integer = Self::bytes_range_throw(
            vec![text(format!("{prefix}an integer. Received ")), to_text(value)],
            "ERR_OUT_OF_RANGE",
        );
        let out_of_range = Self::bytes_range_throw(
            vec![text(format!("{prefix}>= 0 && <= ")), to_text(max), text(". Received ".into()), to_text(value)],
            "ERR_OUT_OF_RANGE",
        );
        let in_range = binary(BinOp::LtEq, value, max.clone());
        let non_negative = binary(BinOp::GtEq, value, number(0.0));
        branch(
            binary(BinOp::EqEqEq, &binary(BinOp::Mod, value, number(1.0)), number(0.0)),
            branch(non_negative, branch(in_range, number(0.0), out_of_range.clone()), out_of_range),
            not_integer,
        )
    }

    /// `source.copy(target, targetStart?, sourceStart?, sourceEnd?)` --
    /// blits bytes into an existing byte buffer in place and returns the
    /// count copied (Node's contract). Both receiver and `target` must be
    /// `Bytes`; the three offsets default to `0`, `0`, and the source
    /// length (`-1` sentinel, resolved in the runtime).
    fn lower_native_bytes_copy(
        &mut self,
        member: &MemberExpr,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, "copy")?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err("`.copy()` is only supported on a Buffer / Uint8Array".into());
        }
        let (arguments, mut bindings) =
            self.lower_native_spread_values(&call.args, "Buffer.copy")?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        if arguments.is_empty() || arguments.len() > 4 {
            return Err(
                "`Buffer.prototype.copy` expects a target and up to three offsets".into(),
            );
        }
        let target = arguments[0].clone();
        self.expect_type(
            &HirType::Array(Box::new(HirType::F64)),
            &target,
            "`.copy()` target",
        )?;
        let target = self.as_bytes_value(target)?;
        // Node's `toInteger` defaults and range checks: an absent or `undefined` offset is its default, a
        // fraction truncates, and only a value that truncates below zero (or past the source) throws.
        let mut names = Vec::new();
        for (index, name) in ["targetStart", "sourceStart", "sourceEnd"].into_iter().enumerate() {
            let default = if index == 2 {
                HirExpr::ArrayLen(Box::new(receiver.clone()))
            } else {
                HirExpr::Lit(HirLit::F64(0.0))
            };
            let value = match arguments.get(index + 1) {
                Some(value) => {
                    let ty = self.infer_expr_type(value)?;
                    let undefined = self.number_format_is_undefined(value.clone(), &ty);
                    if matches!(undefined, HirExpr::Lit(HirLit::Bool(true))) {
                        default
                    } else {
                        let number = self.coerce_primitive_to_number(value.clone())?;
                        if matches!(undefined, HirExpr::Lit(HirLit::Bool(false))) {
                            number
                        } else {
                            HirExpr::Conditional(Box::new(undefined), Box::new(default), Box::new(number), HirType::F64)
                        }
                    }
                }
                None => default,
            };
            names.push((name, self.bind_bytes_number("__thaw_bytes_copy_offset", value, &mut bindings)));
        }
        let mut checks = Vec::new();
        if arguments.len() > 1 {
            for (name, value) in &names {
                let limit = (*name == "sourceStart").then(|| HirExpr::ArrayLen(Box::new(receiver.clone())));
                checks.push(Self::bytes_copy_offset_check(name, value, limit));
            }
        }
        let mut operands = vec![receiver, target];
        operands.extend(names.into_iter().map(|(_, value)| value));
        let mut result = HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_copy".to_string())), operands);
        for check in checks.into_iter().rev() {
            result = HirExpr::EvalThen(Box::new(check), Box::new(result));
        }
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `buf.copy`'s check of one offset: `0` when it truncates into range, else `ERR_OUT_OF_RANGE`.
    fn bytes_copy_offset_check(name: &str, value: &HirExpr, limit: Option<HirExpr>) -> HirExpr {
        let number = |n: f64| HirExpr::Lit(HirLit::F64(n));
        let text = |t: String| HirExpr::Lit(HirLit::Str(t));
        let to_text = |v: &HirExpr| HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![v.clone()]);
        let mut range = vec![text(format!("The value of \"{name}\" is out of range. It must be >= 0"))];
        if let Some(limit) = &limit {
            range.extend([text(" && <= ".into()), to_text(limit)]);
        }
        range.extend([text(". Received ".into()), to_text(value)]);
        let error = Self::bytes_range_throw(range, "ERR_OUT_OF_RANGE");
        let branch = |c: HirExpr, t: HirExpr, o: HirExpr| HirExpr::Conditional(Box::new(c), Box::new(t), Box::new(o), HirType::F64);
        let compare = |op: BinOp, right: HirExpr| HirExpr::BinOp(op, Box::new(value.clone()), Box::new(right));
        let below = compare(BinOp::LtEq, number(-1.0));
        let valid = match limit {
            Some(limit) => {
                let past = HirExpr::BinOp(BinOp::Add, Box::new(limit), Box::new(number(1.0)));
                branch(compare(BinOp::GtEq, past), error.clone(), number(0.0))
            }
            None => number(0.0),
        };
        branch(below, error, valid)
    }

    /// Node's `ERR_INVALID_ARG_TYPE` for an argument whose static type can never satisfy `expected` (`None` when it might:
    /// a byte value, a number, or something only known at run time).
    fn bytes_invalid_arg_type(&mut self, name: &str, expected: &str, argument: &HirExpr) -> Result<Option<HirExpr>, String> {
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let tail = match self.infer_expr_type(argument)? {
            HirType::Str | HirType::StrLiteral(_) => vec![text("type string ('"), argument.clone(), text("')")],
            HirType::Bool => vec![
                text("type boolean ("),
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_bool_to_string".into())), vec![argument.clone()]),
                text(")"),
            ],
            HirType::Null => vec![text("null")],
            HirType::Undefined => vec![text("undefined")],
            HirType::Object(_) => vec![text("an instance of Object")],
            HirType::F64 if expected != "of type number" => vec![text("type number ("), HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![argument.clone()]), text(")")],
            _ => return Ok(None),
        };
        let mut parts = vec![text(&format!("The \"{name}\" argument must be {expected}. Received "))];
        parts.extend(tail);
        Ok(Some(Self::bytes_error_throw("TypeError", parts, "ERR_INVALID_ARG_TYPE")))
    }

    /// `helper(value)` for a function the thaw-js prelude defines (`DYNAMIC_HELPERS`), as a `Json` result.
    pub(in crate::lower) fn call_realm_helper(&mut self, helper: &str, value: HirExpr) -> Result<HirExpr, String> {
        let argument = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![value]))?;
        let function = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(helper.into()))],
        );
        Ok(HirExpr::Call(Box::new(HirExpr::Var("callDynamicValue".into())), vec![function, argument]))
    }

    /// Whether an `any` value can be read as a byte view: a native view, or a Buffer / Uint8Array that thaw-js
    /// holds (an element of an `any[]`, which lives there). Only for readers: the latter may decode to a copy.
    fn json_reads_as_bytes(json: HirExpr) -> HirExpr {
        let call = |name: &str| HirExpr::Call(Box::new(HirExpr::Var(name.into())), vec![json.clone()]);
        let is_uint8 = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(call("__thaw_json_object_tag")),
            Box::new(HirExpr::Lit(HirLit::Str("[object Uint8Array]".into()))),
        );
        let held = HirExpr::Conditional(
            Box::new(call("__thaw_json_is_buffer")),
            Box::new(is_uint8),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
            HirType::Bool,
        );
        HirExpr::Conditional(
            Box::new(call("__thaw_json_is_bytes")),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            Box::new(held),
            HirType::Bool,
        )
    }

    /// A live typed array / ArrayBuffer argument (a thaw-js value) read once as a byte view over the engine's store.
    /// Anything else a live value holds (an object that merely inherits from `Buffer`) is Node's `ERR_INVALID_ARG_TYPE`.
    fn live_bytes_argument(&mut self, value: HirExpr, name: &str) -> Result<HirExpr, String> {
        let ty = self.infer_expr_type(&value)?;
        // An element read out of a tuple / array pattern is `Optional(Bytes)`: unwrap it (a TypeError when absent).
        if let HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) = &ty {
            if payload.is_bytes() || matches!(payload.as_ref(), HirType::Array(element) if **element == HirType::F64) {
                return Ok(self.unwrap_required_optional_member(value, ty, "compare", false)?.0);
            }
        }
        // An `any` value (`await fs.readFile(..)`) is checked the same way at run time.
        let read = match ty {
            HirType::JsValue => HirExpr::Call(Box::new(HirExpr::Var("readDynamicValue".into())), vec![value]),
            HirType::Json => value,
            _ => return Ok(value),
        };
        let json_name = format!("__thaw_live_bytes_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(json_name.clone(), HirType::Json);
        let json = HirExpr::Var(json_name.clone());
        let bytes = self.coerce_to_declared(&HirType::Bytes, json.clone())?;
        let thrown = Self::bytes_error_throw(
            "TypeError",
            vec![HirExpr::Lit(HirLit::Str(format!(
                "The \"{name}\" argument must be an instance of Buffer or Uint8Array. Received an instance of Object"
            )))],
            "ERR_INVALID_ARG_TYPE",
        );
        let HirExpr::ThrowValue(message, _) = thrown else { unreachable!("bytes_error_throw builds a ThrowValue") };
        let empty = HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_alloc".into())), vec![HirExpr::Lit(HirLit::F64(0.0))]);
        let guarded = HirExpr::Conditional(
            Box::new(Self::json_reads_as_bytes(json)),
            Box::new(bytes),
            Box::new(HirExpr::ThrowValue(message, Box::new(empty))),
            HirType::Bytes,
        );
        self.wrap_call_argument_bindings(guarded, &[(json_name, HirType::Json, read)])
    }

    /// `source.compare(target, targetStart?, targetEnd?, sourceStart?, sourceEnd?)` (Node's `Buffer.prototype.compare`).
    fn lower_native_bytes_compare(&mut self, member: &MemberExpr, call: &CallExpr) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, "compare")?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err("`.compare()` is only supported on a Buffer / Uint8Array".into());
        }
        let (arguments, mut bindings) = self.lower_native_spread_values(&call.args, "Buffer.compare")?;
        if arguments.len() > 5 {
            return Err("`Buffer.prototype.compare` expects a target and up to four offsets".into());
        }
        let Some(target) = arguments.first() else {
            let thrown = Self::bytes_error_throw(
                "TypeError",
                vec![HirExpr::Lit(HirLit::Str("The \"target\" argument must be an instance of Buffer or Uint8Array. Received undefined".into()))],
                "ERR_INVALID_ARG_TYPE",
            );
            return self.wrap_call_argument_bindings(thrown, &bindings);
        };
        let target = self.live_bytes_argument(target.clone(), "target")?;
        if let Some(thrown) = self.bytes_invalid_arg_type("target", "an instance of Buffer or Uint8Array", &target)? {
            return self.wrap_call_argument_bindings(thrown, &bindings);
        }
        let target = self.as_bytes_value(target)?;
        // bound once: an offset that is `undefined` at run time defaults to the whole of its buffer
        let target = self.bind_bytes_number_like("__thaw_compare_target", HirType::Bytes, target, &mut bindings);
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let mut offsets = Vec::new();
        for (index, value) in arguments[1..].iter().enumerate() {
            let name = ["targetStart", "targetEnd", "sourceStart", "sourceEnd"][index];
            let default = match index {
                1 => HirExpr::ArrayLen(Box::new(target.clone())),
                3 => HirExpr::ArrayLen(Box::new(receiver.clone())),
                _ => HirExpr::Lit(HirLit::F64(0.0)),
            };
            match self.infer_expr_type(value)? {
                HirType::Undefined => offsets.push(None),
                HirType::F64 => offsets.push(Some(self.coerce_primitive_to_number(value.clone())?)),
                // A dynamic offset is checked with `typeof` at run time: values do not get coerced (`{ valueOf }` is not a number).
                HirType::Json | HirType::JsValue => {
                    let json_name = format!("__thaw_compare_offset_arg_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(json_name.clone(), HirType::Json);
                    let json = self.coerce_to_declared(&HirType::Json, value.clone())?;
                    bindings.push((json_name.clone(), HirType::Json, json));
                    let var = HirExpr::Var(json_name);
                    let kind = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_typeof".into())), vec![var.clone()]);
                    let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
                    let thrown = Self::bytes_error_throw(
                        "TypeError",
                        vec![text(&format!("The \"{name}\" argument must be of type number. Received type ")), kind.clone()],
                        "ERR_INVALID_ARG_TYPE",
                    );
                    let numeric = self.coerce_primitive_to_number(var)?;
                    let checked = HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(kind.clone()), Box::new(text("number")))),
                        Box::new(numeric),
                        Box::new(thrown),
                        HirType::F64,
                    );
                    offsets.push(Some(HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(kind), Box::new(text("undefined")))),
                        Box::new(default),
                        Box::new(checked),
                        HirType::F64,
                    )));
                }
                _ => {
                    let thrown = self.bytes_invalid_arg_type(name, "of type number", value)?.expect("a non-number offset has a type error");
                    return self.wrap_call_argument_bindings(thrown, &bindings);
                }
            }
        }
        let result = self.bytes_compare_values(receiver, target, offsets, &mut bindings)?;
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// The compare of two byte values with the optional `(targetStart, targetEnd, sourceStart, sourceEnd)` offsets: Node's
    /// `validateOffset` checks (`ERR_OUT_OF_RANGE`), then `compareOffset`. Values are bound so each is evaluated once.
    fn bytes_compare_values(
        &mut self,
        source: HirExpr,
        target: HirExpr,
        offsets: Vec<Option<HirExpr>>,
        bindings: &mut Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let number = |value: f64| HirExpr::Lit(HirLit::F64(value));
        let text = |value: &str| HirExpr::Lit(HirLit::Str(value.to_string()));
        let to_text = |value: &HirExpr| HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_to_string".into())), vec![value.clone()]);
        let binary = |op: BinOp, left: &HirExpr, right: HirExpr| HirExpr::BinOp(op, Box::new(left.clone()), Box::new(right));
        let branch = |cond: HirExpr, then: HirExpr, other: HirExpr| HirExpr::Conditional(Box::new(cond), Box::new(then), Box::new(other), HirType::F64);
        // `Buffer.prototype.compare(target)` with a single argument skips every offset check.
        // (appended after the argument bindings the operands may refer to)
        let mut bind = |lowerer: &mut Self, value: HirExpr| {
            let name = format!("__thaw_compare_bytes_{}", lowerer.next_binding);
            lowerer.next_binding += 1;
            lowerer.scope.insert(name.clone(), HirType::Bytes);
            bindings.push((name.clone(), HirType::Bytes, value));
            HirExpr::Var(name)
        };
        let target = bind(self, target);
        let source = bind(self, source);
        let source_len = HirExpr::ArrayLen(Box::new(source.clone()));
        let target_len = HirExpr::ArrayLen(Box::new(target.clone()));
        let names = ["targetStart", "targetEnd", "sourceStart", "sourceEnd"];
        // (default, maximum) per offset
        let defaults = [(number(0.0), None), (target_len.clone(), Some(target_len.clone())), (number(0.0), None), (source_len.clone(), Some(source_len.clone()))];
        let mut values = Vec::new();
        let mut checks = Vec::new();
        for (index, (default, maximum)) in defaults.into_iter().enumerate() {
            let Some(Some(given)) = offsets.get(index) else {
                values.push(default);
                continue;
            };
            let value = self.bind_bytes_number("__thaw_compare_offset", given.clone(), bindings);
            let max_text = maximum.as_ref().map_or_else(|| text("9007199254740991"), to_text);
            let head = format!("The value of \"{}\" is out of range. It must be ", names[index]);
            let not_integer = Self::bytes_range_throw(vec![text(&format!("{head}an integer. Received ")), to_text(&value)], "ERR_OUT_OF_RANGE");
            let out_of_range = Self::bytes_range_throw(
                vec![text(&format!("{head}>= 0 && <= ")), max_text, text(". Received "), to_text(&value)],
                "ERR_OUT_OF_RANGE",
            );
            let upper = match &maximum {
                Some(max) => binary(BinOp::LtEq, &value, max.clone()),
                None => binary(BinOp::LtEq, &value, number(9007199254740991.0)),
            };
            let integer = binary(BinOp::EqEqEq, &binary(BinOp::Mod, &value, number(1.0)), number(0.0));
            let in_range = branch(binary(BinOp::GtEq, &value, number(0.0)), branch(upper, number(0.0), out_of_range.clone()), out_of_range);
            checks.push(branch(integer, in_range, not_integer));
            values.push(value);
        }
        let [target_start, target_end, source_start, source_end] = <[HirExpr; 4]>::try_from(values).map_err(|_| "compare offsets".to_string())?;
        let status = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_compare".into())),
            vec![source, target, target_start, target_end, source_start, source_end],
        );
        let status = self.bind_bytes_number("__thaw_compare_status", status, bindings);
        let is = |code: f64| binary(BinOp::EqEqEq, &status, number(code));
        let beyond = |name: &str| Self::bytes_range_throw(vec![text(&format!("The value of \"{name}\" is out of range."))], "ERR_OUT_OF_RANGE");
        let mut result = branch(is(2.0), beyond("sourceStart"), branch(is(3.0), beyond("targetStart"), status.clone()));
        // The offset checks run first, in argument order (the status binding is only evaluated after them).
        for check in checks.into_iter().rev() {
            result = HirExpr::EvalThen(Box::new(check), Box::new(result));
        }
        Ok(result)
    }

    /// `Uint8Array.prototype.set(source, offset?)` -- copies `source`
    /// (a numeric array or byte buffer) into the receiver starting at
    /// `offset` (default 0). The inverse of `Buffer.prototype.copy`:
    /// the receiver is the copy *target*, so it reuses the same in-place
    /// copy with the operands swapped.
    fn lower_native_bytes_set(
        &mut self,
        receiver: HirExpr,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (arguments, mut bindings) =
            self.lower_native_spread_values(&call.args, "Uint8Array.set")?;
        let typed_kind = match self.infer_expr_type_inner(&receiver)? {
            HirType::TypedArray(kind) => Some(kind),
            _ => None,
        };
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        let (source, offset) = match arguments.as_slice() {
            [source] => (source.clone(), HirExpr::Lit(HirLit::F64(0.0))),
            [source, offset] => (source.clone(), offset.clone()),
            _ => return Err("native `.set()` expects a source and an optional offset".into()),
        };
        let offset = self.coerce_primitive_to_number(offset)?;
        // A live typed array from the JS realm (`new Uint8Array([9])`) is read as a `number[]`.
        let source = match self.infer_expr_type(&source)? {
            HirType::JsValue => self.coerce_to_declared(&HirType::Array(Box::new(HirType::F64)), source)?,
            // A `Json` source (an array literal under a dynamic receiver) reads as bytes too:
            // a Buffer-shaped wrapper through its `data`, a plain array as itself.
            HirType::Json => {
                let name = format!("__thaw_bytes_set_json_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                let bytes_type = HirType::Array(Box::new(HirType::F64));
                let data = self.coerce_to_declared(
                    &bytes_type,
                    HirExpr::JsonGet(Box::new(HirExpr::Var(name.clone())), "data".to_string()),
                )?;
                let plain = self.coerce_to_declared(&bytes_type, HirExpr::Var(name.clone()))?;
                let selected = HirExpr::Conditional(
                    Box::new(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_buffer_shape".into())),
                        vec![HirExpr::Var(name.clone())],
                    )),
                    Box::new(data),
                    Box::new(plain),
                    bytes_type,
                );
                let json = self.coerce_to_declared(&HirType::Json, source)?;
                self.wrap_call_argument_bindings(selected, &[(name, HirType::Json, json)])?
            }
            _ => source,
        };
        // A typed receiver converts every source element (a plain array, bytes or another typed array). Argument
        // lowering may have bound the source to a temporary: convert the bound expression in place.
        let set_element = if typed_kind.is_some_and(TypedKind::is_big) { HirType::BigInt } else { HirType::F64 };
        let source = if typed_kind.is_some() {
            let slot = match &source {
                HirExpr::Var(name) => bindings.iter().position(|(bound, _, _)| bound == name),
                _ => None,
            };
            let raw = match slot {
                Some(at) => bindings[at].2.clone(),
                None => source.clone(),
            };
            let converted = match self.infer_expr_type_inner(&raw)? {
                HirType::TypedArray(source_kind) => Some(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_typed_to_array".into())),
                    vec![raw, HirExpr::Lit(HirLit::F64(source_kind.code()))],
                )),
                ty if ty.is_bytes() => {
                    Some(HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_to_array".into())), vec![raw]))
                }
                // Elements that may be `undefined` (`[a[0], a[1]]` reads) have a wider slot: narrow them to numbers.
                HirType::Array(element) if *element != set_element => {
                    Some(self.coerce_to_declared(&HirType::Array(Box::new(set_element.clone())), raw)?)
                }
                _ => None,
            };
            match (converted, slot) {
                (Some(converted), Some(at)) => {
                    bindings[at].2 = converted;
                    source
                }
                (Some(converted), None) => converted,
                (None, _) => source,
            }
        } else {
            self.as_bytes_value(source)?
        };
        // Source and offset are read twice (range check, then copy): bind both once.
        let source_type = self.infer_expr_type(&source)?;
        let source_name = format!("__thaw_bytes_set_source_{}", self.next_binding);
        let offset_name = format!("__thaw_bytes_set_offset_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(source_name.clone(), source_type.clone());
        self.scope.insert(offset_name.clone(), HirType::F64);
        bindings.push((source_name.clone(), source_type.clone(), source));
        bindings.push((offset_name.clone(), HirType::F64, offset));
        let source = HirExpr::Var(source_name);
        let offset = HirExpr::Var(offset_name);
        // A byte buffer shares the array layout, so both lengths read the same header.
        let source_length = HirExpr::ArrayLen(Box::new(source.clone()));
        let receiver_length = HirExpr::ArrayLen(Box::new(receiver.clone()));
        // A source that does not fit raises RangeError before any byte is written.
        let overflow = HirExpr::BinOp(
            BinOp::Gt,
            Box::new(HirExpr::BinOp(
                BinOp::Add,
                Box::new(offset.clone()),
                Box::new(source_length),
            )),
            Box::new(receiver_length),
        );
        let negative = HirExpr::BinOp(
            BinOp::Lt,
            Box::new(offset.clone()),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
        );
        let out_of_range = HirExpr::Conditional(
            Box::new(negative),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            Box::new(overflow),
            HirType::Bool,
        );
        let range_check = HirExpr::Conditional(
            Box::new(out_of_range),
            Box::new(HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(
                    "\u{1}RangeError\u{1}offset is out of bounds".into(),
                ))),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::F64,
        );
        let copy = match typed_kind {
            Some(kind) => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_typed_store_array".to_string())),
                vec![receiver, source, offset, HirExpr::Lit(HirLit::F64(kind.code()))],
            ),
            None => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_copy".to_string())),
                vec![
                    source,
                    receiver,
                    offset,
                    HirExpr::Lit(HirLit::F64(0.0)),
                    HirExpr::Lit(HirLit::F64(-1.0)),
                ],
            ),
        };
        // `Uint8Array.prototype.set` mutates the receiver but returns undefined.
        // Keep `__thaw_bytes_copy`'s numeric result for Buffer.copy callers.
        let result = HirExpr::EvalThen(
            Box::new(HirExpr::EvalThen(Box::new(range_check), Box::new(copy))),
            Box::new(HirExpr::Lit(HirLit::Undefined)),
        );
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `buf.indexOf` / `includes` / `lastIndexOf` with a string or
    /// sub-buffer needle -- a byte-subsequence search. The needle is
    /// normalised to a byte buffer (a string decodes as `utf8`, a number
    /// becomes a one-byte buffer), then `__thaw_bytes_index_of` scans
    /// `haystack` from `from` (`last` = 1 reverses). `includes` is that
    /// index `>= 0`. An empty needle matches at the clamped `from`, like
    /// Node. A negative `from` clamps to 0 (Node's from-the-end offset
    /// isn't modelled).
    fn lower_native_bytes_search(
        &mut self,
        receiver: HirExpr,
        method: &str,
        arguments: Vec<HirExpr>,
        mut spread_bindings: Vec<(Symbol, HirType, HirExpr)>,
    ) -> Result<HirExpr, String> {
        let receiver = self.bind_native_bytes_receiver(receiver, &mut spread_bindings);
        let mut arguments = arguments;
        // `indexOf(value, encoding)`: a string in the `byteOffset` position is the encoding.
        if arguments.len() == 2 && matches!(self.infer_expr_type(&arguments[1])?, HirType::Str | HirType::StrLiteral(_)) {
            arguments.insert(1, HirExpr::Lit(HirLit::Undefined));
        }
        let needle = arguments[0].clone();
        let needle_type = self.infer_expr_type(&needle)?;
        // The optional `encoding` (third argument) of a string needle; `undefined` means utf8.
        let encoding = match arguments.get(2) {
            Some(value) => {
                let ty = self.infer_expr_type(value)?;
                let undefined = self.number_format_is_undefined(value.clone(), &ty);
                let checked = self.checked_buffer_encoding_argument(value.clone(), false)?;
                HirExpr::Conditional(
                    Box::new(undefined),
                    Box::new(HirExpr::Lit(HirLit::Str("utf8".to_string()))),
                    Box::new(checked),
                    HirType::Str,
                )
            }
            None => HirExpr::Lit(HirLit::Str("utf8".to_string())),
        };
        // An `any` needle is a string, a number or a byte view, known only at run time.
        if needle_type == HirType::Json {
            let kind = |name: &str| HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_typeof".into())), vec![needle.clone()])),
                Box::new(HirExpr::Lit(HirLit::Str(name.into()))),
            );
            let (is_string, is_number) = (kind("string"), kind("number"));
            let text = self.coerce_primitive_to_string(needle.clone())?;
            let number = self.coerce_primitive_to_number(needle.clone())?;
            let view = self.live_bytes_argument(needle.clone(), "value")?;
            let mut search = |needle: HirExpr| {
                let mut arguments = arguments.clone();
                arguments[0] = needle;
                self.lower_native_bytes_search(receiver.clone(), method, arguments, Vec::new())
            };
            let (text, number, view) = (search(text)?, search(number)?, search(view)?);
            let result_type = if method == "includes" { HirType::Bool } else { HirType::F64 };
            let other = HirExpr::Conditional(Box::new(is_number), Box::new(number), Box::new(view), result_type.clone());
            let result = HirExpr::Conditional(Box::new(is_string), Box::new(text), Box::new(other), result_type);
            return self.wrap_call_argument_bindings(result, &spread_bindings);
        }
        // A typed array thaw-js holds (`new Uint8Array([1])`) is read once as its bytes.
        let (needle, needle_type) = if needle_type == HirType::JsValue {
            (self.live_bytes_argument(needle, "value")?, HirType::Array(Box::new(HirType::F64)))
        } else {
            (needle, needle_type)
        };
        let needle_bytes = match &needle_type {
            HirType::Str => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_from_string".to_string())),
                vec![needle, encoding],
            ),
            HirType::F64 => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_from_array".into())),
                vec![HirExpr::ArrayLit(vec![needle])],
            ),
            HirType::Array(inner) if **inner == HirType::F64 => self.as_bytes_value(needle)?,
            other => {
                return Err(format!(
                    "`Buffer.prototype.{method}` needle must be a string, a byte buffer, or a number (got {other:?})"
                ))
            }
        };
        let last = method == "lastIndexOf";
        let default_from = HirExpr::Lit(HirLit::F64(if last { f64::INFINITY } else { 0.0 }));
        let from = match arguments.get(1) {
            Some(value) => {
                let ty = self.infer_expr_type(value)?;
                let undefined = self.number_format_is_undefined(value.clone(), &ty);
                let converted = self.coerce_primitive_to_number(value.clone())?;
                if matches!(undefined, HirExpr::Lit(HirLit::Bool(false))) {
                    converted
                } else {
                    HirExpr::Conditional(Box::new(undefined), Box::new(default_from), Box::new(converted), HirType::F64)
                }
            }
            None => default_from,
        };
        let index = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_index_of".to_string())),
            vec![
                receiver,
                needle_bytes,
                from,
                HirExpr::Lit(HirLit::F64(if last { 1.0 } else { 0.0 })),
            ],
        );
        let result = if method == "includes" {
            HirExpr::BinOp(
                BinOp::GtEq,
                Box::new(index),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )
        } else {
            index
        };
        self.wrap_call_argument_bindings(result, &spread_bindings)
    }

    /// `Uint8Array.prototype.toHex()` / `.toBase64()` and
    /// `.setFromHex(text)` / `.setFromBase64(text)` (ECMAScript 2026). The
    /// `set*` variants write into the buffer from offset 0 and return
    /// `{ read, written }` from the native capacity-bounded decoder.
    fn lower_native_bytes_encoding_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
            return Err(format!(
                "`.{}()` is only supported on a Buffer / Uint8Array",
                property.sym
            ));
        }
        let encoding = if matches!(property.sym.as_ref(), "toHex" | "setFromHex") {
            "hex"
        } else {
            "base64"
        };
        let encoding_lit = HirExpr::Lit(HirLit::Str(encoding.to_string()));
        let (arguments, mut bindings) = self
            .lower_native_spread_values(&call.args, &format!("Uint8Array.{}", property.sym))?;
        let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
        if matches!(property.sym.as_ref(), "toHex" | "toBase64") {
            if !arguments.is_empty() {
                return Err(format!("`{}` expects no arguments", property.sym));
            }
            return self.wrap_call_argument_bindings(
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_to_string".to_string())),
                    vec![receiver, encoding_lit],
                ),
                &bindings,
            );
        }
        let [source] = arguments.as_slice() else {
            return Err(format!("`{}` expects exactly one argument", property.sym));
        };
        let source = self.coerce_primitive_to_string(source.clone())?;
        let result = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_set_from_string".to_string())),
            vec![receiver, source, encoding_lit],
        );
        self.wrap_call_argument_bindings(result, &bindings)
    }
}
