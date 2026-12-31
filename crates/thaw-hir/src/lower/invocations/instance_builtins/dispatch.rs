impl<'a> FnLowerer<'a> {
    /// A fixed-width `Buffer` numeric accessor -- `readUInt16BE`,
    /// `writeInt32LE`, `readDoubleLE`, &c. Returns `(width bytes, signed,
    /// float, big-endian, write)`. These names are `Buffer`-idiomatic and
    /// don't collide with any array/string/Date/Map method, so an
    /// unconditional match here is safe; `lower_native_bytes_accessor`
    /// still rejects a non-`Bytes` receiver.
    fn bytes_numeric_accessor(property: &str) -> Option<(usize, bool, bool, bool, bool)> {
        let (write, rest) = match property.strip_prefix("write") {
            Some(rest) => (true, rest),
            None => (false, property.strip_prefix("read")?),
        };
        if let Some(endian) = rest.strip_prefix("Float") {
            let big = match endian {
                "LE" => false,
                "BE" => true,
                _ => return None,
            };
            return Some((4, true, true, big, write));
        }
        if let Some(endian) = rest.strip_prefix("Double") {
            let big = match endian {
                "LE" => false,
                "BE" => true,
                _ => return None,
            };
            return Some((8, true, true, big, write));
        }
        let (signed, rest) = if let Some(rest) = rest.strip_prefix("UInt") {
            (false, rest)
        } else {
            (true, rest.strip_prefix("Int")?)
        };
        let (width, big) = match rest {
            "8" => (1, false),
            "16LE" => (2, false),
            "16BE" => (2, true),
            "32LE" => (4, false),
            "32BE" => (4, true),
            _ => return None,
        };
        Some((width, signed, false, big, write))
    }

    /// `buf.readUIntLE(offset, byteLength)` / `buf.writeIntBE(value,
    /// offset, byteLength)` &c. -- the variable-width sibling of
    /// `bytes_numeric_accessor`'s fixed-width names: `byteLength` (1-6,
    /// unlike the fixed accessors' compile-time-known width) is a real
    /// runtime argument, not derivable from the method name alone.
    /// Returns `(signed, big-endian, write)`. `BigUInt64`/`BigInt64` are
    /// a separate, always-8-byte family (`bytes_bigint_accessor`), not
    /// this one -- they need a genuine 64-bit value type (`HirType::
    /// I64`), which this accessor's `f64`-typed value doesn't have.
    fn bytes_variable_width_accessor(property: &str) -> Option<(bool, bool, bool)> {
        let (write, rest) = match property.strip_prefix("write") {
            Some(rest) => (true, rest),
            None => (false, property.strip_prefix("read")?),
        };
        let (signed, rest) = if let Some(rest) = rest.strip_prefix("UInt") {
            (false, rest)
        } else {
            (true, rest.strip_prefix("Int")?)
        };
        let big = match rest {
            "LE" => false,
            "BE" => true,
            _ => return None,
        };
        Some((signed, big, write))
    }

    /// `buf.readBigInt64LE(offset)` / `buf.writeBigUInt64BE(value,
    /// offset)` &c. -- always a full 8 bytes, and the one `Buffer`
    /// accessor family whose value is `HirType::I64` (a genuine 64-bit
    /// integer) rather than `F64` (which can only exactly represent 53
    /// bits) -- see `lower_native_bytes_bigint_accessor`'s doc comment
    /// for the signed/unsigned bit-pattern-sharing note. Returns
    /// `(signed, big-endian, write)`.
    fn bytes_bigint_accessor(property: &str) -> Option<(bool, bool, bool)> {
        let (write, rest) = match property.strip_prefix("write") {
            Some(rest) => (true, rest),
            None => (false, property.strip_prefix("read")?),
        };
        let rest = rest.strip_prefix("Big")?;
        let (signed, rest) = if let Some(rest) = rest.strip_prefix("UInt") {
            (false, rest)
        } else {
            (true, rest.strip_prefix("Int")?)
        };
        let big = match rest {
            "64LE" => false,
            "64BE" => true,
            _ => return None,
        };
        Some((signed, big, write))
    }

    fn is_native_instance_builtin(property: &str) -> bool {
        Self::bytes_numeric_accessor(property).is_some()
            || Self::bytes_variable_width_accessor(property).is_some()
            || Self::bytes_bigint_accessor(property).is_some()
            || matches!(
            property,
            "charAt" | "charCodeAt" | "codePointAt" | "concat" | "trim" | "trimStart" | "trimEnd"
                | "trimLeft" | "trimRight"
                | "repeat" | "padStart" | "padEnd" | "toFixed" | "toPrecision" | "toExponential"
                | "localeCompare"
                | "normalize" | "split" | "replace" | "replaceAll" | "test" | "match" | "search"
                | "matchAll" | "exec" | "toLowerCase" | "toUpperCase" | "toLocaleLowerCase"
                | "toLocaleUpperCase" | "isWellFormed" | "toWellFormed" | "toReversed"
                | "sort" | "toSorted" | "some" | "every"
                | "find" | "findIndex" | "findLast" | "findLastIndex" | "reduce" | "reduceRight"
                | "toSpliced" | "at" | "with" | "flat" | "flatMap" | "map" | "filter"
                | "forEach" | "slice" | "subarray" | "substring" | "substr" | "hasOwnProperty"
                | "propertyIsEnumerable" | "isPrototypeOf" | "deref" | "group" | "groupToMap"
                | "copyWithin" | "fill" | "reverse" | "join" | "swap16" | "swap32" | "swap64"
                | "push"
                | "pop" | "shift" | "unshift" | "splice" | "indexOf" | "lastIndexOf"
                | "next" | "return" | "throw"
                | "includes" | "startsWith" | "endsWith" | "equals" | "copy" | "toString"
                | "toHex" | "toBase64" | "setFromHex" | "setFromBase64"
                | "valueOf" | "toLocaleString" | "toLocaleDateString" | "toLocaleTimeString" | "__thawNumberParts"
                | "getTime"
                | "setTime" | "toISOString" | "getFullYear" | "getYear" | "setYear"
                | "getMonth" | "getDate" | "getDay"
                | "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds" | "getTimezoneOffset" | "getUTCFullYear"
                | "getUTCMonth" | "getUTCDate" | "getUTCDay" | "getUTCHours" | "getUTCMinutes"
                | "getUTCSeconds" | "getUTCMilliseconds" | "setFullYear" | "setMonth" | "setDate"
                | "setHours" | "setMinutes" | "setSeconds" | "setMilliseconds" | "setUTCFullYear"
                | "setUTCMonth" | "setUTCDate" | "setUTCHours" | "setUTCMinutes" | "setUTCSeconds"
                | "setUTCMilliseconds" | "toDateString" | "toTimeString" | "toUTCString" | "toJSON"
                | "keys" | "values" | "entries" | "union" | "intersection" | "difference"
                | "symmetricDifference"
                | "isSubsetOf" | "isSupersetOf" | "isDisjointFrom"
        )
    }

    /// Remembers that the function literals passed to an `Array` method run under that method's
    /// frame (`at Array.map`), for `mark_user_function`.
    fn note_array_callbacks(&mut self, member: &MemberExpr, property: &swc_ecma_ast::IdentName, call: &CallExpr) {
        if !matches!(property.sym.as_ref(), "map" | "forEach" | "filter" | "sort" | "some" | "every" | "find"
            | "findIndex" | "findLast" | "findLastIndex" | "reduce" | "reduceRight" | "flatMap")
        {
            return;
        }
        let is_array = matches!(member.obj.as_ref(), Expr::Array(_))
            || matches!(self.peek_type_without_lowering(&member.obj), Some(HirType::Array(_)));
        if !is_array {
            return;
        }
        for argument in &call.args {
            let span = match argument.expr.as_ref() {
                Expr::Arrow(arrow) => arrow.span,
                Expr::Fn(function) => function.function.span,
                _ => continue,
            };
            CALLBACK_VIA.with(|via| via.borrow_mut().insert(span.lo, format!("Array.{}", property.sym)));
        }
    }

    fn lower_native_instance_builtin(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        self.note_array_callbacks(member, property, call);
        if let Some(result) = self.lower_own_method_override(member, property, call)? {
            return Ok(result);
        }
        // A Json storage slot may still be a live Buffer or another host object.
        // Calling its method through the Json snapshot path loses the receiver's
        // actual `toString` implementation (for example, Buffer's byte decoder).
        if matches!(property.sym.as_ref(), "toString" | "toJSON" | "join" | "valueOf")
            && self.json_receiver_candidate(&member.obj)
        {
            let name = property.sym.as_ref();
            let receiver = self.lower_required_member_receiver(&member.obj, name)?;
            let receiver_type = self.infer_expr_type_inner(&receiver)?;
            if receiver_type == HirType::Json {
                return self.lower_json_dynamic_method_call_with_receiver(
                    receiver,
                    member.span,
                    name,
                    &call.args,
                );
            }
            let receiver_name = format!("__thaw_dynamic_method_receiver_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(receiver_name.clone(), receiver_type.clone());
            let mut synthetic_member = member.clone();
            *synthetic_member.obj = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                receiver_name.clone().into(),
                member.span,
            ));
            let mut synthetic_call = call.clone();
            synthetic_call.callee = Callee::Expr(Box::new(Expr::Member(synthetic_member.clone())));
            let result = self.lower_native_instance_builtin(
                &synthetic_member,
                property,
                &synthetic_call,
            )?;
            return self.wrap_call_argument_bindings(
                result,
                &[(receiver_name, receiver_type, receiver)],
            );
        }
        // A mixed-type literal (`[1, 'x', null]`) is a tuple; its read-only Array methods run on its
        // Json form (the elements keep their JavaScript types).
        if matches!(
            property.sym.as_ref(),
            "map" | "filter" | "reduce" | "reduceRight" | "some" | "every" | "find" | "findIndex" | "findLast"
                | "findLastIndex" | "forEach" | "indexOf" | "lastIndexOf" | "includes" | "join" | "slice"
                | "concat" | "at" | "flat" | "flatMap"
        ) && matches!(self.peek_type_without_lowering(&member.obj), Some(HirType::Tuple(_)))
        {
            let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
            if let HirType::Tuple(elements) = self.infer_expr_type_inner(&receiver)? {
                if elements.iter().all(Self::spread_json_encodable_type) {
                    let json = self.coerce_to_declared(&HirType::Json, receiver)?;
                    let name = format!("__thaw_tuple_json_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), HirType::Json);
                    let mut synthetic_member = member.clone();
                    *synthetic_member.obj = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                        name.clone().into(),
                        member.span,
                    ));
                    let mut synthetic_call = call.clone();
                    synthetic_call.callee = Callee::Expr(Box::new(Expr::Member(synthetic_member.clone())));
                    let result = self.lower_native_instance_builtin(&synthetic_member, property, &synthetic_call)?;
                    return self.wrap_call_argument_bindings(result, &[(name, HirType::Json, json)]);
                }
            }
        }
        if let Some((synthetic_member, bindings)) = self.any_bytes_checked_receiver(member, property.sym.as_ref())? {
            let mut synthetic_call = call.clone();
            synthetic_call.callee = Callee::Expr(Box::new(Expr::Member(synthetic_member.clone())));
            let result = self.lower_native_instance_builtin(&synthetic_member, property, &synthetic_call)?;
            return self.wrap_call_argument_bindings(result, &bindings);
        }
        // A view over a resizable `ArrayBuffer` can fall out of bounds; its typed-array and DataView methods then throw
        // a TypeError (only programs naming `maxByteLength` pay for the check).
        if PROGRAM_USES_RESIZABLE.with(Cell::get)
            && Self::bytes_method_validates_view(property.sym.as_ref())
            && !matches!(member.obj.as_ref(), Expr::Ident(name) if name.sym.starts_with("__thaw_bytes_checked_"))
            && matches!(self.peek_type_without_lowering(&member.obj), Some(HirType::Bytes))
        {
            let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
            let name = format!("__thaw_bytes_checked_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::Bytes);
            let check_name = format!("__thaw_bytes_check_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(check_name.clone(), HirType::F64);
            let check = Self::bytes_view_check(&HirExpr::Var(name.clone()));
            let mut synthetic_member = member.clone();
            *synthetic_member.obj =
                Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), member.span));
            let mut synthetic_call = call.clone();
            synthetic_call.callee = Callee::Expr(Box::new(Expr::Member(synthetic_member.clone())));
            let result = self.lower_native_instance_builtin(&synthetic_member, property, &synthetic_call)?;
            return self.wrap_call_argument_bindings(
                result,
                &[(name, HirType::Bytes, receiver), (check_name, HirType::F64, check)],
            );
        }
        if let Some(result) = self.lower_bytes_generic_array_method(member, property, call)? {
            return Ok(result);
        }
        if let Some(result) = self.lower_json_array_method(member, property, call)? {
            return Ok(result);
        }
        if let Some(result) = self.lower_json_collection_method(member, property, call)? {
            return Ok(result);
        }
        // The private Date field layout is not proof of a native Date.
        // Capture arguments before the internal-slot check, then pass only
        // a verified allocation to every Date getter/setter/converter.
        if matches!(property.sym.as_ref(),
            "getTime" | "setTime" | "getYear" | "setYear" | "toISOString"
            | "getFullYear" | "getMonth" | "getDate" | "getDay"
            | "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds"
            | "getTimezoneOffset" | "getUTCFullYear" | "getUTCMonth"
            | "getUTCDate" | "getUTCDay" | "getUTCHours" | "getUTCMinutes"
            | "getUTCSeconds" | "getUTCMilliseconds" | "setFullYear"
            | "setMonth" | "setDate" | "setHours" | "setMinutes"
            | "setSeconds" | "setMilliseconds" | "setUTCFullYear"
            | "setUTCMonth" | "setUTCDate" | "setUTCHours"
            | "setUTCMinutes" | "setUTCSeconds" | "setUTCMilliseconds"
            | "toJSON" | "toDateString" | "toTimeString" | "toUTCString"
            | "toString" | "valueOf" | "toLocaleString" | "__thawNumberParts"
            | "toLocaleDateString" | "toLocaleTimeString") {
            let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
            // Preserve Bytes here: normalizing it to Array would change
            // the unrelated `Buffer.toString(encoding)` dispatch.
            let receiver_type = self.infer_expr_type_inner(&receiver)?;
            let receiver_name = format!("__thaw_date_method_receiver_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(receiver_name.clone(), receiver_type.clone());
            let mut bindings = vec![(receiver_name.clone(), receiver_type.clone(), receiver)];
            // The locale methods read their options object literal's source properties,
            // so their arguments must reach `lower_intl_arguments` unlowered.
            let keep_arguments = property.sym.starts_with("toLocale") || property.sym == *"__thawNumberParts";
            let (arguments, spread_bindings) = if keep_arguments {
                (Vec::new(), Vec::new())
            } else {
                self.lower_native_spread_values(
                    &call.args, &format!("{}.{}", "native receiver", property.sym),
                )?
            };
            bindings.extend(spread_bindings);
            let mut synthetic_call = call.clone();
            if !keep_arguments {
                synthetic_call.args.clear();
            }
            for argument in arguments {
                let ty = self.infer_expr_type(&argument)?;
                let name = format!("__thaw_date_method_arg_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                bindings.push((name.clone(), ty, argument));
                synthetic_call.args.push(swc_ecma_ast::ExprOrSpread {
                    spread: None,
                    expr: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                        name.into(), member.span,
                    ))),
                });
            }
            let checked_name = format!("__thaw_date_method_checked_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(checked_name.clone(), receiver_type.clone());
            let checked = if receiver_type == date_object_type() {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_date_assert_native_identity".into())),
                    vec![HirExpr::Var(receiver_name)],
                )
            } else {
                HirExpr::Var(receiver_name)
            };
            bindings.push((checked_name.clone(), receiver_type, checked));
            let synthetic_member = MemberExpr {
                obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                    checked_name.into(), member.span,
                ))),
                ..member.clone()
            };
            let result = self.lower_native_instance_builtin_unchecked(
                &synthetic_member, property, &synthetic_call,
            )?;
            return self.wrap_call_argument_bindings(result, &bindings);
        }
        match self.lower_native_instance_builtin_unchecked(member, property, call) {
            // A string/number/... method on an `any` receiver that the typed lowering cannot
            // take is a live dynamic call on the value.
            Err(error) if self.json_receiver_candidate(&member.obj) => self
                .lower_json_dynamic_method_call(member, property.sym.as_ref(), call)
                .map_err(|_| error),
            result => result,
        }
    }

    /// `receiver.name(..args)` on an `any` value as a live dynamic call.
    pub(in crate::lower) fn lower_json_dynamic_method_call(
        &mut self,
        member: &MemberExpr,
        name: &str,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let receiver = self.lower_required_member_receiver(&member.obj, name)?;
        self.lower_json_dynamic_method_call_with_receiver(receiver, member.span, name, &call.args)
    }

    fn lower_json_dynamic_method_call_with_receiver(
        &mut self,
        receiver: HirExpr,
        span: swc_common::Span,
        name: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<HirExpr, String> {
        if self.infer_expr_type(&receiver)? != HirType::Json {
            return Err(format!("`.{name}()` receiver is not an `any` value"));
        }
        let json_name = format!("__thaw_json_dynamic_json_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(json_name.clone(), HirType::Json);
        let result = self.lower_dynamic_call_on_json_binding(&json_name, name, args, span)?;
        self.wrap_call_argument_bindings(result, &[(json_name, HirType::Json, receiver)])
    }

    /// The dynamic call of `name` on the `Json` binding `json_name`. A live host wrapper
    /// yields its handle; a plain decoded value (a string, number, object copy) is lifted
    /// into a fresh host value so the method runs on it. The result is `Json`.
    fn lower_dynamic_call_on_json_binding(
        &mut self,
        json_name: &str,
        name: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
        span: swc_common::Span,
    ) -> Result<HirExpr, String> {
        let handle_name = format!("__thaw_json_dynamic_handle_{}", self.next_binding);
        let live_name = format!("__thaw_json_dynamic_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(handle_name.clone(), HirType::I64);
        self.scope.insert(live_name.clone(), HirType::JsValue);
        let json = HirExpr::Var(json_name.to_string());
        let borrowed_handle = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_borrowed_handle_id".into())),
            vec![json.clone()],
        );
        let live = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(handle_name.clone())),
                Box::new(HirExpr::Lit(HirLit::I64(0))),
            )),
            Box::new(HirExpr::Call(Box::new(HirExpr::Var("retainDynamicJson".into())), vec![json.clone()])),
            Box::new(HirExpr::JsonAsNative(Box::new(json), HirType::JsValue)),
            HirType::JsValue,
        );
        let result = if name == "exec" && args.len() == 1 && args[0].spread.is_none() {
            // Keep the raw live result so `.groups` / `.index` / `.input` can be read off it.
            let argument = self.lower_expr(&args[0].expr)?;
            let arguments = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![argument]))?;
            HirExpr::Call(
                Box::new(HirExpr::Var("callDynamicMethodHandle".into())),
                vec![
                    HirExpr::Var(live_name.clone()),
                    HirExpr::Lit(HirLit::Str(name.to_string())),
                    arguments,
                ],
            )
        } else {
            self.lower_dynamic_value_method_call(
                &Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(live_name.clone().into(), span)),
                name,
                args,
                None,
            )?
        };
        let result = if self.infer_expr_type(&result)? == HirType::Void {
            let undefined = HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new());
            HirExpr::EvalThen(Box::new(result), Box::new(undefined))
        } else if name == "exec" && self.infer_expr_type(&result)? == HirType::JsValue {
            self.live_exec_result_with_metadata(result)?
        } else {
            self.coerce_to_declared(&HirType::Json, result)?
        };
        let fallback = self.wrap_call_argument_bindings(
            result,
            &[(handle_name, HirType::I64, borrowed_handle), (live_name, HirType::JsValue, live)],
        )?;
        match buffer_method_mutates(name) {
            Some(mutates) => self.buffer_aware_select(json_name, name, args, span, mutates, fallback),
            None => Ok(fallback),
        }
    }

    /// The typed `Buffer` lowering of `name(..args)` on the Buffer-shaped `any` binding
    /// `json_name`: the wrapper's bytes are copied into a `Bytes` local, the method runs on that
    /// local that aliases the `Bytes` value, so a mutator already writes through. The result is `Json`.
    fn buffer_aware_json_call(
        &mut self,
        json_name: &str,
        name: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
        span: swc_common::Span,
        mutates: bool,
    ) -> Result<HirExpr, String> {
        let id = self.next_binding;
        self.next_binding += 1;
        let bytes_name = format!("__thaw_buffer_recv_{id}");
        let result_name = format!("__thaw_buffer_result_{id}");
        self.scope.insert(bytes_name.clone(), HirType::Bytes);
        self.scope.insert(result_name.clone(), HirType::Json);
        let member = swc_ecma_ast::MemberExpr {
            span,
            obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(bytes_name.clone().into(), span))),
            prop: swc_ecma_ast::MemberProp::Ident(swc_ecma_ast::IdentName::new(name.into(), span)),
        };
        let call = swc_ecma_ast::CallExpr {
            span,
            ctxt: swc_common::SyntaxContext::empty(),
            callee: Callee::Expr(Box::new(Expr::Member(member.clone()))),
            args: args.to_vec(),
            type_args: None,
        };
        let property = swc_ecma_ast::IdentName::new(name.into(), span);
        let typed = if matches!(name, "swap16" | "swap32" | "swap64") && args.is_empty() {
            // The snippet lowering wants byte-buffer syntax on the receiver: `(recv as Buffer)`.
            let module = thaw_parser::parse_typescript(&format!("({bytes_name} as Buffer).{name}();"))?;
            let Some(swc_ecma_ast::ModuleItem::Stmt(swc_ecma_ast::Stmt::Expr(statement))) = module.body.first() else {
                return Err("internal: swap call did not parse".into());
            };
            let Expr::Call(swap_call) = statement.expr.as_ref() else {
                return Err("internal: swap call shape".into());
            };
            self.try_lower_snippet_builtin(swap_call)?.ok_or("swap snippet unavailable")?
        } else {
            self.lower_native_instance_builtin(&member, &property, &call)?
        };
        let typed_type = self.infer_expr_type(&typed)?;
        let json = HirExpr::Var(json_name.to_string());
        // A detached copy of the wrapper's `data`, as `Buffer.from(number[])` makes.
        let data = self.coerce_to_declared(
            &HirType::Array(Box::new(HirType::F64)),
            HirExpr::JsonGet(Box::new(json.clone()), "data".to_string()),
        )?;
        // A `Bytes` wrapper aliases its view; a legacy Buffer-shaped object is copied.
        let data = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_as_bytes".into())), vec![data]);
        let bytes = HirExpr::Call(Box::new(HirExpr::Var("__thaw_bytes_from_array".into())), vec![data]);
        let result = if matches!(typed_type, HirType::Void | HirType::Undefined) {
            let undefined = HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new());
            HirExpr::EvalThen(Box::new(typed), Box::new(undefined))
        } else if mutates && typed_type.is_bytes() {
            // `fill` / `reverse` / `copyWithin` return the receiver itself.
            HirExpr::EvalThen(Box::new(typed), Box::new(json.clone()))
        } else {
            self.coerce_to_declared(&HirType::Json, typed)?
        };
        let bindings = vec![(bytes_name.clone(), HirType::Bytes, bytes), (result_name.clone(), HirType::Json, result)];
        self.wrap_call_argument_bindings(HirExpr::Var(result_name), &bindings)
    }

    /// Whether the arguments of Buffer method `name` have a type a Buffer method takes: `set` and
    /// `copy` a byte source or target, `fill` a value, `write*` a number/bigint/string. Other
    /// names (search, slice, swap, reverse) take what the typed lowering accepts, so they pass.
    fn buffer_args_fit(&mut self, name: &str, args: &[swc_ecma_ast::ExprOrSpread]) -> Result<bool, String> {
        if args.iter().any(|argument| argument.spread.is_some()) {
            return Ok(false);
        }
        let accepted: &[HirType] = match name {
            "set" | "copy" => &[HirType::Bytes, HirType::Json, HirType::JsValue],
            "fill" => &[HirType::F64, HirType::Str, HirType::Bytes, HirType::Json, HirType::JsValue],
            _ if name.starts_with("write") => &[HirType::F64, HirType::Str, HirType::BigInt, HirType::Json, HirType::JsValue],
            _ => return Ok(true),
        };
        let Some(first) = args.first() else {
            return Ok(name == "fill");
        };
        if name == "set" && args.len() > 2 {
            return Ok(false);
        }
        let lowered = self.lower_expr(&first.expr)?;
        let ty = self.infer_expr_type_inner(&lowered)?;
        Ok(accepted.contains(&ty) || matches!(ty, HirType::Array(ref element) if **element == HirType::F64) && matches!(name, "set" | "copy"))
    }

    /// Selects the Buffer lowering of a Json-receiver call when the receiver is Buffer-shaped
    /// at run time, else `fallback` (the existing string/array/live lowering). A Buffer lowering
    /// that cannot be built falls back too, so only Buffer receivers change behaviour.
    fn buffer_aware_select(
        &mut self,
        json_name: &str,
        name: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
        span: swc_common::Span,
        mutates: bool,
        fallback: HirExpr,
    ) -> Result<HirExpr, String> {
        // Only a call whose arguments can be Buffer-method arguments gets the Buffer branch:
        // a Map's `set(key, value)` with a scalar key keeps its Map lowering alone.
        if !self.buffer_args_fit(name, args)? {
            return Ok(fallback);
        }
        let result_type = self.infer_expr_type(&fallback)?;
        let buffer = match self.buffer_aware_json_call(json_name, name, args, span, mutates) {
            // `set` / `copy` answer `undefined`: run the buffer call, then the `undefined` result.
            Ok(buffer) if result_type == HirType::Undefined => HirExpr::EvalThen(
                Box::new(buffer),
                Box::new(HirExpr::Lit(HirLit::Undefined)),
            ),
            Ok(buffer) => match self.coerce_to_declared(&result_type, buffer) {
                Ok(buffer) => buffer,
                Err(_) => return Ok(fallback),
            },
            Err(_) => return Ok(fallback),
        };
        let shape = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_is_bytes".into())),
            vec![HirExpr::Var(json_name.to_string())],
        );
        Ok(HirExpr::Conditional(Box::new(shape), Box::new(buffer), Box::new(fallback), result_type))
    }

    /// Whether `expr` is probably an `any` (Json) value, decided without lowering it: a
    /// binding or property chain typed `any`, a call to a function returning `any` (or its
    /// `await`), a dynamic method call on an `any` receiver, `JSON.parse(..)`, and the
    /// `?.`/`?:`/`||`/`??`/`&&` forms of those. A wrong guess is harmless: the caller lowers
    /// the receiver once and re-checks its real type.
    /// An `any` variable's method that a detached or out-of-bounds byte view must reject: binds the receiver and a
    /// check ahead of the call, and returns the synthetic receiver identifier plus the bindings.
    fn any_bytes_checked_receiver(
        &mut self,
        member: &MemberExpr,
        property: &str,
    ) -> Result<Option<(MemberExpr, Vec<LoweredBinding>)>, String> {
        if !PROGRAM_USES_RESIZABLE.with(Cell::get)
            || !Self::bytes_method_validates_view(property)
            || matches!(member.obj.as_ref(), Expr::Ident(name) if name.sym.starts_with("__thaw_any_bytes_checked_"))
            || !matches!(member.obj.as_ref(), Expr::Ident(_) | Expr::Member(_))
            || self.peek_type_without_lowering(&member.obj) != Some(HirType::Json)
        {
            return Ok(None);
        }
        let receiver = self.lower_required_member_receiver(&member.obj, property)?;
        let name = format!("__thaw_any_bytes_checked_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let check_name = format!("__thaw_any_bytes_check_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(check_name.clone(), HirType::F64);
        let check = Self::any_bytes_view_check(&HirExpr::Var(name.clone()));
        let mut synthetic = member.clone();
        *synthetic.obj = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), member.span));
        Ok(Some((synthetic, vec![(name, HirType::Json, receiver), (check_name, HirType::F64, check)])))
    }

    fn json_receiver_candidate(&self, expr: &Expr) -> bool {
        // `(x as any)` is a dynamic receiver whatever `x` is.
        if let Expr::TsAs(assertion) = expr {
            if matches!(assertion.type_ann.as_ref(), swc_ecma_ast::TsType::TsKeywordType(keyword)
                if matches!(keyword.kind, swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword | swc_ecma_ast::TsKeywordTypeKind::TsUnknownKeyword)) {
                return true;
            }
        }
        if matches!(expr, Expr::Array(_) | Expr::Object(_) | Expr::Call(_) | Expr::OptChain(_)) && has_dynamic_storage(expr.span()) { return true; }
        // `(data.list ||= []).push(x)`: the assigned member of a dynamic value is dynamic too.
        if let Expr::Paren(inner) = expr {
            if let Expr::Assign(assign) = inner.expr.as_ref() {
                if let swc_ecma_ast::AssignTarget::Simple(swc_ecma_ast::SimpleAssignTarget::Member(member)) = &assign.left {
                    // only adds to the rules below: a typed dictionary's `(m[k] ??= []).push(x)` is decided there
                    if self.peek_type_without_lowering(&member.obj) == Some(HirType::Json) {
                        return true;
                    }
                }
            }
        }
        if let Some(ty) = self.peek_type_without_lowering(expr) {
            return ty == HirType::Json;
        }
        let call_returns_json = |call: &CallExpr, awaited: bool| -> bool {
            // `(await import('m'))` is a dynamic module namespace.
            if matches!(call.callee, Callee::Import(_)) {
                return awaited;
            }
            let Callee::Expr(callee) = &call.callee else { return false };
            // `await Promise.resolve(__thaw_dynamic_import_*)`: the namespace a builtin `import()` was rewritten to.
            if awaited {
                if let (Expr::Member(member), [argument]) = (callee.as_ref(), call.args.as_slice()) {
                    if matches!(member.obj.as_ref(), Expr::Ident(object) if object.sym == *"Promise")
                        && matches!(&member.prop, MemberProp::Ident(property) if property.sym == *"resolve")
                        && matches!(argument.expr.as_ref(), Expr::Ident(name) if name.sym.contains("__thaw_dynamic_import_"))
                    {
                        return true;
                    }
                }
            }
            match callee.as_ref() {
                Expr::Ident(ident) => {
                    self.signatures
                        .get(&self.resolve_binding(ident.sym.as_ref()))
                        .is_some_and(|sig| match (&sig.ret, awaited) {
                            (HirType::Json, _) => !sig.is_async || awaited,
                            (HirType::Promise(inner), true) => **inner == HirType::Json,
                            _ => false,
                        })
                        // calling a Json-typed value (`$("li")` on a loaded cheerio API) yields Json
                        || (!awaited && self.peek_type_without_lowering(callee) == Some(HirType::Json))
                }
                Expr::Member(callee) if !awaited => match (callee.obj.as_ref(), &callee.prop) {
                    (Expr::Ident(object), MemberProp::Ident(property)) if object.sym == *"JSON" => {
                        property.sym == *"parse"
                    }
                    _ => self.json_receiver_candidate(&callee.obj),
                },
                _ => false,
            }
        };
        match expr {
            // `this` outside a lowered method body (an unbound/extracted context) has no
            // type to peek; its fields are verified once the receiver is lowered.
            Expr::This(_) => true,
            Expr::Paren(paren) => self.json_receiver_candidate(&paren.expr),
            Expr::TsNonNull(assertion) => self.json_receiver_candidate(&assertion.expr),
            // A property of a caught `catch (e: any)` value is dynamic (Json), as is a Json value
            // asserted to a class type: its string methods dispatch on the live value.
            Expr::Member(member) => {
                self.json_receiver_candidate(&member.obj)
                    || self.peek_type_without_lowering(&member.obj).is_some_and(|ty| {
                        ty == crate::caught_exception_carrier_type()
                            || ty == HirType::Dictionary(Box::new(HirType::Json))
                    })
            }
            // `(d[k] ??= [])` / `(d[k] ||= [])` evaluates to the dictionary slot's Json value.
            Expr::Assign(assign) if matches!(
                assign.op,
                swc_ecma_ast::AssignOp::NullishAssign | swc_ecma_ast::AssignOp::OrAssign
            ) => match &assign.left {
                swc_ecma_ast::AssignTarget::Simple(swc_ecma_ast::SimpleAssignTarget::Member(member)) => {
                    self.peek_type_without_lowering(&member.obj)
                        .is_some_and(|ty| ty == HirType::Dictionary(Box::new(HirType::Json)))
                }
                _ => false,
            },
            Expr::TsAs(assertion) => self.json_receiver_candidate(&assertion.expr),
            Expr::Call(call) => call_returns_json(call, false),
            Expr::Await(awaited) => match awaited.arg.as_ref() {
                Expr::Call(call) => call_returns_json(call, true),
                other => self.json_receiver_candidate(other),
            },
            Expr::OptChain(chain) => match chain.base.as_ref() {
                swc_ecma_ast::OptChainBase::Member(member) => self.json_receiver_candidate(&member.obj),
                swc_ecma_ast::OptChainBase::Call(_) => false,
            },
            Expr::Cond(cond) => self.json_receiver_candidate(&cond.cons) && self.json_receiver_candidate(&cond.alt),
            Expr::Bin(bin) if matches!(
                bin.op,
                swc_ecma_ast::BinaryOp::LogicalOr
                    | swc_ecma_ast::BinaryOp::LogicalAnd
                    | swc_ecma_ast::BinaryOp::NullishCoalescing
            ) => {
                // `dynamic ?? []` / `dynamic || {}`: an empty literal default keeps the value dynamic.
                let empty_default = matches!(
                    bin.right.as_ref(),
                    Expr::Array(array) if array.elems.is_empty()
                ) || matches!(
                    bin.right.as_ref(),
                    Expr::Object(object) if object.props.is_empty()
                );
                self.json_receiver_candidate(&bin.left)
                    && (empty_default || self.json_receiver_candidate(&bin.right))
            }
            _ => false,
        }
    }

    /// `receiver.push(a, b, ..)` on a plain Json array (the array branch of `lower_json_array_method`): every
    /// argument is evaluated first, in order, then pushed onto the live array, and the result is the new length.
    /// A spread argument or no argument keeps the copy-and-write-back lowering. `None` for those and other methods.
    fn lower_json_array_push_in_place(
        &mut self,
        name: &str,
        call: &CallExpr,
        receiver_name: &str,
    ) -> Result<Option<HirExpr>, String> {
        // `pop()` removes the last element in place and evaluates to it (`undefined` for an empty array)
        // (`shift()` likewise from the front; the rest of the elements move down by one)
        if (name == "pop" || name == "shift") && call.args.is_empty() {
            let intrinsic = if name == "pop" { "__thaw_json_array_pop" } else { "__thaw_json_array_shift" };
            return Ok(Some(HirExpr::Call(
                Box::new(HirExpr::Var(intrinsic.into())),
                vec![HirExpr::Var(receiver_name.to_string())],
            )));
        }
        // `at` and `slice` with numbers read the array where it is, instead of copying all of it first
        if let Some(read) = self.lower_json_array_read_in_place(name, call, receiver_name)? {
            return Ok(Some(read));
        }
        if name != "push" || call.args.is_empty() || call.args.iter().any(|argument| argument.spread.is_some()) {
            return Ok(None);
        }
        let (arguments, spread_bindings) =
            self.lower_native_spread_array_values_for(&call.args, "Array.push", Some(&HirType::Json))?;
        // no spread argument here, so these are only the evaluation bindings of the argument expressions
        let mut bindings = spread_bindings;
        let mut chain: Option<HirExpr> = None;
        for (position, value) in arguments.into_iter().enumerate() {
            let value = self.coerce_array_insert_value(value, &HirType::Json)?;
            let value = self.coerce_to_declared(&HirType::Json, value)?;
            let value_type = self.infer_expr_type(&value)?;
            let id = self.next_binding;
            self.next_binding += 1;
            let value_name = format!("__thaw_json_push_value_{position}_{id}");
            self.scope.insert(value_name.clone(), value_type.clone());
            bindings.push((value_name.clone(), value_type, value));
            let push = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_array_push".into())),
                vec![HirExpr::Var(receiver_name.to_string()), HirExpr::Var(value_name)],
            );
            chain = Some(match chain {
                None => push,
                Some(previous) => HirExpr::EvalThen(Box::new(previous), Box::new(push)),
            });
        }
        let Some(chain) = chain else {
            return Ok(None);
        };
        let result = self.coerce_to_declared(&HirType::Json, chain)?;
        Ok(Some(self.wrap_call_argument_bindings(result, &bindings)?))
    }

    /// `any.at(number)` and `any.slice(number?, number?)`; other argument types keep the general lowering.
    fn lower_json_array_read_in_place(
        &mut self,
        name: &str,
        call: &CallExpr,
        receiver_name: &str,
    ) -> Result<Option<HirExpr>, String> {
        let (intrinsic, defaults): (&str, &[f64]) = match name {
            "at" => ("__thaw_json_array_at", &[0.0]),
            "slice" => ("__thaw_json_array_slice_range", &[0.0, f64::INFINITY]),
            _ => return Ok(None),
        };
        if call.args.len() > defaults.len() || call.args.iter().any(|argument| argument.spread.is_some()) {
            return Ok(None);
        }
        let mut arguments = vec![HirExpr::Var(receiver_name.to_string())];
        for argument in &call.args {
            let value = self.lower_expr(&argument.expr)?;
            if self.infer_expr_type(&value)? != HirType::F64 {
                return Ok(None);
            }
            arguments.push(value);
        }
        arguments.extend(defaults[call.args.len()..].iter().map(|value| HirExpr::Lit(HirLit::F64(*value))));
        Ok(Some(HirExpr::Call(Box::new(HirExpr::Var(intrinsic.into())), arguments)))
    }

    /// An `Array.prototype` method on an `any` (Json) receiver: when the value
    /// is an array at run time, decode it to a native `Array<Json>` copy, run
    /// the ordinary native method on the copy, and write a mutated copy back
    /// into the same Json array (so every alias of it sees the change);
    /// otherwise call the method on the live value like any other `any` method.
    /// `None` when the property or receiver is not covered.
    fn lower_json_array_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<Option<HirExpr>, String> {
        let name = property.sym.as_ref();
        let mutates = matches!(
            name,
            "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "fill" | "copyWithin"
        );
        // These return the receiver array itself, not the copy.
        let returns_receiver = matches!(name, "sort" | "reverse" | "fill" | "copyWithin");
        if !(mutates
            || matches!(
                name,
                "map" | "filter" | "reduce" | "reduceRight" | "some" | "every" | "find" | "findIndex"
                    | "findLast" | "findLastIndex" | "flat" | "flatMap" | "toSorted" | "toReversed"
                    | "toSpliced" | "with" | "forEach" | "slice" | "concat" | "at"
            ))
        {
            return Ok(None);
        }
        // Array-only names are not also string/Map/Set methods, so an awaited or call-returned
        // Json array (`(await fs.promises.readdir(d)).sort()`) may take this path even though the
        // syntactic check misses it. A receiver whose type is already known is left alone.
        let array_only = matches!(
            name,
            "sort" | "reverse" | "fill" | "copyWithin" | "flat" | "flatMap" | "toSorted" | "toReversed"
                | "toSpliced" | "with" | "findLast" | "findLastIndex"
        );
        // `this` can peek as something narrower than what it lowers to (`any` in a function assigned to an
        // object property); the lowered type is checked below.
        if !matches!(member.obj.as_ref(), Expr::This(_))
            && !self.json_receiver_candidate(&member.obj)
            && (!array_only || self.peek_type_without_lowering(&member.obj).is_some())
        {
            return Ok(None);
        }
        let Ok(receiver) = self.lower_required_member_receiver(&member.obj, name) else {
            return Ok(None);
        };
        if self.infer_expr_type(&receiver)? != HirType::Json {
            return Ok(None);
        }
        let id = self.next_binding;
        self.next_binding += 1;
        let receiver_name = format!("__thaw_json_array_receiver_{id}");
        let copy_name = format!("__thaw_json_array_copy_{id}");
        let result_name = format!("__thaw_json_array_result_{id}");
        // A comparator over an array declared `number[]`/`string[]` sees its real element type;
        // `Json` parameters would reject arithmetic and compare strings wrongly.
        let declared_element = match member.obj.as_ref() {
            Expr::Ident(ident) if matches!(name, "sort" | "toSorted") && !call.args.is_empty() => {
                match self.source_scope.get(&self.resolve_binding(ident.sym.as_ref())) {
                    Some(HirType::Array(element)) if matches!(**element, HirType::F64 | HirType::Str | HirType::Object(_)) => {
                        (**element).clone()
                    }
                    _ => HirType::Json,
                }
            }
            _ => HirType::Json,
        };
        let array_type = HirType::Array(Box::new(declared_element.clone()));
        self.scope.insert(receiver_name.clone(), HirType::Json);
        self.scope.insert(copy_name.clone(), array_type.clone());
        let ident = |name: &str| {
            Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.into(), member.span)))
        };
        let mut copy_member = member.clone();
        copy_member.obj = ident(&copy_name);
        let mut copy_call = call.clone();
        copy_call.callee = Callee::Expr(Box::new(Expr::Member(copy_member.clone())));
        // a callback that does not take the array itself can read the `any` array in place
        let searches_in_place = matches!(name, "some" | "every" | "find" | "findIndex" | "findLast" | "findLastIndex")
            && call.args.first().is_some_and(|argument| match argument.expr.as_ref() {
                Expr::Arrow(arrow) => {
                    arrow.params.len() <= 2 && !arrow.params.iter().any(|param| param.is_rest())
                }
                _ => false,
            });
        let outer_source = std::mem::replace(
            &mut self.any_predicate_source,
            searches_in_place.then(|| (copy_name.clone(), receiver_name.clone(), false)),
        );
        let lowered = self.lower_native_instance_builtin_unchecked(&copy_member, property, &copy_call);
        let read_in_place = std::mem::replace(&mut self.any_predicate_source, outer_source)
            .is_some_and(|(_, _, used)| used);
        let native = match lowered {
            Ok(native) => native,
            // An annotated `forEach` callback that does not fit `Array<Json>` elements (a Map's
            // `(v: number, k: string)`) has no array branch: call the method live.
            Err(_) if name == "forEach" => {
                let live = self.lower_dynamic_call_on_json_binding(&receiver_name, name, &call.args, member.span)?;
                let live = if self.infer_expr_type(&live)? == HirType::Void {
                    let undefined = HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new());
                    HirExpr::EvalThen(Box::new(live), Box::new(undefined))
                } else {
                    self.coerce_to_declared(&HirType::Json, live)?
                };
                return Ok(Some(self.wrap_call_argument_bindings(live, &[(receiver_name, HirType::Json, receiver)])?));
            }
            Err(error) => return Err(error),
        };
        let native_type = self.infer_expr_type(&native)?;
        let mut bindings = vec![(
            copy_name.clone(),
            array_type.clone(),
            self.coerce_to_declared(&array_type, HirExpr::Var(receiver_name.clone()))?,
        )];
        // A callback that returns promises makes a native `Promise` array, which a Json value cannot hold (the join with
        // the non-array branch would be a compile error): the result stays that native array, with no run-time array test.
        if !mutates
            && matches!(&native_type, HirType::Array(element) if matches!(element.as_ref(), HirType::Promise(_)))
        {
            let result = self.wrap_call_argument_bindings(native, &bindings)?;
            return Ok(Some(self.wrap_call_argument_bindings(result, &[(receiver_name, HirType::Json, receiver)])?));
        }
        if read_in_place {
            bindings.clear();
        }
        let void = native_type == HirType::Void;
        let undefined = HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new());
        let mut tail = HirExpr::Var(receiver_name.clone());
        if !returns_receiver {
            if void {
                tail = HirExpr::EvalThen(Box::new(native.clone()), Box::new(undefined.clone()));
            } else {
                self.scope.insert(result_name.clone(), native_type.clone());
                bindings.push((result_name.clone(), native_type.clone(), native));
                tail = self.coerce_to_declared(&HirType::Json, HirExpr::Var(result_name.clone()))?;
            }
        } else {
            self.scope.insert(result_name.clone(), native_type.clone());
            bindings.push((result_name.clone(), native_type, native));
        }
        if mutates {
            let written = format!("__thaw_json_array_written_{id}");
            self.scope.insert(written.clone(), HirType::Json);
            let copy_json = self.coerce_to_declared(&HirType::Json, HirExpr::Var(copy_name.clone()))?;
            bindings.push((
                written,
                HirType::Json,
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_array_assign".into())),
                    vec![HirExpr::Var(receiver_name.clone()), copy_json],
                ),
            ));
        }
        // `push` on a plain Json array appends in place (no decode to a native copy and write-back per call)
        let array_branch = match self.lower_json_array_push_in_place(name, call, &receiver_name)? {
            Some(in_place) => in_place,
            None => self.wrap_call_argument_bindings(tail, &bindings)?,
        };
        // Names that are also string/Map/Set methods keep their existing
        // lowering for a non-array value; the rest use a live dynamic call.
        // A Map/Set `forEach` callback is lowered for Json parameters, so an
        // annotated callback takes the live dynamic call instead.
        let loose = |pat: &swc_ecma_ast::Pat| match pat {
            swc_ecma_ast::Pat::Ident(ident) => ident.type_ann.as_ref().is_none_or(|ann| {
                matches!(ann.type_ann.as_ref(), swc_ecma_ast::TsType::TsKeywordType(keyword)
                    if keyword.kind == swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword)
            }),
            _ => false,
        };
        let annotated_callback = call.args.first().is_some_and(|argument| match argument.expr.as_ref() {
            Expr::Arrow(arrow) => !arrow.params.iter().all(loose),
            Expr::Fn(function) => !function.function.params.iter().all(|param| loose(&param.pat)),
            _ => true,
        });
        let non_array = if matches!(name, "slice" | "concat" | "at") || (name == "forEach" && !annotated_callback) {
            self.lower_native_instance_builtin_unchecked(member, property, call).ok()
        } else {
            None
        };
        let native_non_array = non_array.is_some();
        let non_array = match non_array {
            Some(expr) => expr,
            None => {
                self.dynamic_callback_parameter = (declared_element != HirType::Json).then(|| declared_element.clone());
                let live = self.lower_dynamic_call_on_json_binding(&receiver_name, name, &call.args, member.span);
                self.dynamic_callback_parameter = None;
                live?
            }
        };
        let non_array = if self.infer_expr_type(&non_array)? == HirType::Void {
            HirExpr::EvalThen(Box::new(non_array), Box::new(undefined.clone()))
        } else {
            self.coerce_to_declared(&HirType::Json, non_array)?
        };
        // The native non-array lowering reads Json wrappers and strings; a host-owned value
        // (a JS array or collection) is called live.
        let non_array = if native_non_array {
            let live = self.lower_dynamic_call_on_json_binding(&receiver_name, name, &call.args, member.span)?;
            let live = if self.infer_expr_type(&live)? == HirType::Void {
                HirExpr::EvalThen(Box::new(live), Box::new(undefined))
            } else {
                self.coerce_to_declared(&HirType::Json, live)?
            };
            let has_handle = Self::strict_has_handle(Self::strict_json_handle(HirExpr::Var(receiver_name.clone())));
            HirExpr::Conditional(Box::new(has_handle), Box::new(live), Box::new(non_array), HirType::Json)
        } else {
            non_array
        };
        // A Buffer-shaped wrapper is an object, so it lands in the non-array branch: give the
        // byte mutators (`sort`, `reverse`, `fill`, `copyWithin`) their Buffer lowering there.
        let non_array = match buffer_method_mutates(name) {
            Some(mutates) => self.buffer_aware_select(&receiver_name, name, &call.args, member.span, mutates, non_array)?,
            None => non_array,
        };
        let (array_branch, dynamic, ty) = (array_branch, non_array, HirType::Json);
        // A host-owned array (a live view of a native array, or a JS array) is mutated in place
        // by the live dynamic call; only a plain JSON array takes the copy-and-write-back path.
        let is_array = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_is_array".into())),
            vec![HirExpr::Var(receiver_name.clone())],
        );
        let has_handle = Self::strict_has_handle(Self::strict_json_handle(HirExpr::Var(receiver_name.clone())));
        let condition = Self::strict_if(
            is_array,
            Self::strict_if(has_handle, HirExpr::Lit(HirLit::Bool(false)), HirExpr::Lit(HirLit::Bool(true))),
            HirExpr::Lit(HirLit::Bool(false)),
        );
        let result = HirExpr::Conditional(Box::new(condition), Box::new(array_branch), Box::new(dynamic), ty);
        Ok(Some(self.wrap_call_argument_bindings(result, &[(receiver_name, HirType::Json, receiver)])?))
    }

    /// An `any` object's own method outranks the builtin of the same name (`{ test: (v) => .. }.test(s)`
    /// is not `RegExp.test`): call it live when the value has that own property, else lower the builtin.
    /// The result is `Json`. `None` when the program cannot create such a property (see
    /// `module_own_method_names`), so other programs keep the typed builtin results.
    fn lower_own_method_override(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<Option<HirExpr>, String> {
        let name = property.sym.as_ref();
        if !PROGRAM_OWN_METHODS.with(|names| names.borrow().contains(name))
            || OWN_METHOD_CHECKED.with(|checked| checked.borrow().contains(&member.span.lo))
            || !self.json_receiver_candidate(&member.obj)
        {
            return Ok(None);
        }
        let Ok(receiver) = self.lower_required_member_receiver(&member.obj, name) else {
            return Ok(None);
        };
        if self.infer_expr_type(&receiver)? != HirType::Json {
            return Ok(None);
        }
        let receiver_name = format!("__thaw_own_method_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(receiver_name.clone(), HirType::Json);
        // The builtin arm keeps a side-effect free receiver as written, so `lastIndex` and mutations write
        // back to it; only one that would run twice (`mk().has(k)`) is read from the binding.
        fn repeatable(expr: &Expr) -> bool {
            match expr {
                Expr::Ident(_) | Expr::This(_) | Expr::Lit(_) => true,
                Expr::Paren(inner) => repeatable(&inner.expr),
                Expr::TsAs(inner) => repeatable(&inner.expr),
                Expr::TsNonNull(inner) => repeatable(&inner.expr),
                Expr::Member(member) => {
                    repeatable(&member.obj)
                        && match &member.prop {
                            MemberProp::Computed(computed) => repeatable(&computed.expr),
                            _ => true,
                        }
                }
                _ => false,
            }
        }
        let mut builtin_member = member.clone();
        let mut builtin_call = call.clone();
        if !repeatable(&member.obj) {
            *builtin_member.obj =
                Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(receiver_name.as_str().into(), member.span));
            builtin_call.callee = Callee::Expr(Box::new(Expr::Member(builtin_member.clone())));
        }
        OWN_METHOD_CHECKED.with(|checked| checked.borrow_mut().insert(member.span.lo));
        let builtin = self
            .lower_native_instance_builtin(&builtin_member, property, &builtin_call)
            .and_then(|value| self.coerce_to_declared(&HirType::Json, value));
        OWN_METHOD_CHECKED.with(|checked| checked.borrow_mut().remove(&member.span.lo));
        let own = self.lower_json_dynamic_method_call_with_receiver(
            HirExpr::Var(receiver_name.clone()),
            member.span,
            name,
            &call.args,
        )?;
        // A call shape the builtin rejects can only be the object's own method.
        let result = match builtin {
            Ok(builtin) => HirExpr::Conditional(
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_has_own".into())),
                    vec![HirExpr::Var(receiver_name.clone()), HirExpr::Lit(HirLit::Str(name.to_string()))],
                )),
                Box::new(own),
                Box::new(builtin),
                HirType::Json,
            ),
            Err(_) => own,
        };
        Ok(Some(self.wrap_call_argument_bindings(result, &[(receiver_name, HirType::Json, receiver)])?))
    }

    /// `get`/`set`/`add`/`has`/`delete` (and RegExp `test`/`exec`) on an `any` receiver: a branded Json `Map`/`Set` wrapper
    /// takes the native wrapper lowering, but a host-owned collection (a real JS `Map`/`Set` from
    /// an `any` literal field or an npm package) must be called live or the mutation is lost.
    fn lower_json_collection_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<Option<HirExpr>, String> {
        let name = property.sym.as_ref();
        let arity = match name {
            "clear" | "keys" | "values" | "entries" => 0,
            "get" | "add" | "has" | "delete" | "test" | "exec" => 1,
            "set" => 2,
            _ => return Ok(None),
        };
        if call.args.len() != arity
            || call.args.iter().any(|argument| argument.spread.is_some())
            || !self.json_receiver_candidate(&member.obj)
        {
            return Ok(None);
        }
        // `exec` on a plain local keeps the native path and its typed result (`index`/`groups`).
        if name == "exec" && matches!(member.obj.as_ref(), Expr::Ident(_)) {
            return Ok(None);
        }
        let Ok(receiver) = self.lower_required_member_receiver(&member.obj, name) else {
            return Ok(None);
        };
        if self.infer_expr_type(&receiver)? != HirType::Json {
            return Ok(None);
        }
        let id = self.next_binding;
        self.next_binding += 1;
        // A local tested for a match is not copied: the native branch writes `lastIndex` back onto it.
        let in_place = match &receiver {
            HirExpr::Var(local) if name == "test" => Some(local.clone()),
            _ => None,
        };
        let mut copy_member = member.clone();
        let receiver_name = in_place.clone().unwrap_or_else(|| {
            let temporary = format!("__thaw_json_collection_receiver_{id}");
            *copy_member.obj = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(temporary.as_str().into(), member.span));
            temporary
        });
        self.scope.insert(receiver_name.clone(), HirType::Json);
        let mut copy_call = call.clone();
        copy_call.callee = Callee::Expr(Box::new(Expr::Member(copy_member.clone())));
        let native = self.lower_native_instance_builtin_unchecked(&copy_member, property, &copy_call)?;
        let native_type = self.infer_expr_type(&native)?;
        // A Buffer-shaped wrapper has no live handle, so it takes the `native` (Map/Set) branch
        // here: select the Buffer method there too.
        let native = match buffer_method_mutates(name) {
            Some(mutates) => {
                self.buffer_aware_select(&receiver_name, name, &call.args, member.span, mutates, native)?
            }
            None => native,
        };
        let live = self.lower_dynamic_call_on_json_binding(&receiver_name, name, &call.args, member.span)?;
        if matches!(name, "keys" | "values" | "entries" | "exec") {
            let native = if name == "exec" {
                self.json_exec_result_with_metadata(native)?
            } else {
                self.coerce_to_declared(&HirType::Json, native)?
            };
            let has_handle = Self::strict_has_handle(Self::strict_json_handle(HirExpr::Var(receiver_name.clone())));
            let result = HirExpr::Conditional(Box::new(has_handle), Box::new(live), Box::new(native), HirType::Json);
            return Ok(Some(self.wrap_call_argument_bindings(result, &[(receiver_name, HirType::Json, receiver)])?));
        }
        let live = if native_type == HirType::Undefined {
            // `clear()`: run the live call for its effect and answer `undefined`.
            HirExpr::Block(vec![HirStmt::Expr(live), HirStmt::Return(Some(HirExpr::Lit(HirLit::Undefined)))])
        } else if self.infer_expr_type(&live)? == native_type {
            live
        } else {
            self.coerce_to_declared(&native_type, live)?
        };
        let has_handle = Self::strict_has_handle(Self::strict_json_handle(HirExpr::Var(receiver_name.clone())));
        let result = HirExpr::Conditional(Box::new(has_handle), Box::new(live), Box::new(native), native_type);
        Ok(Some(match in_place {
            Some(_) => result,
            None => self.wrap_call_argument_bindings(result, &[(receiver_name, HirType::Json, receiver)])?,
        }))
    }

    /// A live (engine) `exec` result as a Json array that keeps `.groups` / `.index` / `.input`
    /// on its prototype record (a copied Json array has no named properties).
    fn live_exec_result_with_metadata(&mut self, live: HirExpr) -> Result<HirExpr, String> {
        let name = format!("__thaw_live_exec_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::JsValue);
        let mut fields = Vec::new();
        for key in ["groups", "index", "input"] {
            let read = HirExpr::Call(
                Box::new(HirExpr::Var("getDynamicProperty".into())),
                vec![HirExpr::Var(name.clone()), HirExpr::Lit(HirLit::Str(key.into()))],
            );
            fields.push((key.to_string(), self.coerce_to_declared(&HirType::Json, read)?));
        }
        let json_name = format!("__thaw_live_exec_json_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(json_name.clone(), HirType::Json);
        let with_metadata = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_set_prototype".into())),
            vec![HirExpr::Var(json_name.clone()), HirExpr::JsonObjectLit(fields, HirType::Json)],
        );
        // Only a match array gets the metadata: an object's own `exec` may answer anything.
        let is_match = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_is_array".into())),
            vec![HirExpr::Var(json_name.clone())],
        );
        let selected = HirExpr::Conditional(
            Box::new(is_match),
            Box::new(with_metadata),
            Box::new(HirExpr::Var(json_name.clone())),
            HirType::Json,
        );
        let json = self.coerce_to_declared(&HirType::Json, HirExpr::Var(name.clone()))?;
        let selected = self.wrap_call_argument_bindings(selected, &[(json_name, HirType::Json, json)])?;
        self.wrap_call_argument_bindings(selected, &[(name, HirType::JsValue, live)])
    }

    /// A native `exec` result as a Json array that also answers `.groups` / `.index` / `.input`: the
    /// Json array cannot hold named properties, so they sit on its prototype record.
    fn json_exec_result_with_metadata(&mut self, native: HirExpr) -> Result<HirExpr, String> {
        let ty = self.infer_expr_type(&native)?;
        let HirType::Nullable(payload) = &ty else {
            return self.coerce_to_declared(&HirType::Json, native);
        };
        let payload = payload.as_ref().clone();
        let name = format!("__thaw_exec_result_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        let array = || HirExpr::NullableValue(Box::new(HirExpr::Var(name.clone())), payload.clone());
        let helper = |function: &str| HirExpr::Call(Box::new(HirExpr::Var(function.into())), vec![array()]);
        let mut fields = Vec::new();
        for (key, function) in [
            ("groups", "__thaw_regex_exec_groups"),
            ("index", "__thaw_regex_exec_index"),
            ("input", "__thaw_regex_exec_input"),
        ] {
            fields.push((key.to_string(), self.coerce_to_declared(&HirType::Json, helper(function))?));
        }
        let prototype = HirExpr::JsonObjectLit(fields, HirType::Json);
        let json_array = self.coerce_to_declared(&HirType::Json, array())?;
        let with_metadata = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_set_prototype".into())),
            vec![json_array, prototype],
        );
        let null = self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Null))?;
        let result = HirExpr::Conditional(
            Box::new(HirExpr::NullableIsNone(Box::new(HirExpr::Var(name.clone())), payload)),
            Box::new(null),
            Box::new(with_metadata),
            HirType::Json,
        );
        self.wrap_call_argument_bindings(result, &[(name, ty, native)])
    }

    fn lower_native_instance_builtin_unchecked(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        match property.sym.as_ref() {
            "charAt" | "charCodeAt" | "localeCompare" | "normalize" | "split" => {
                self.lower_native_text_method(member, property, call)
            }
            "replace" | "replaceAll" | "test" | "exec" | "match" | "matchAll" | "search" => {
                self.lower_native_regex_method(member, property, call)
            }
            "codePointAt" | "concat" | "trim" | "trimStart" | "trimEnd" | "trimLeft" | "trimRight" | "repeat"
            | "padStart" | "padEnd" | "toFixed" | "toPrecision" | "toExponential"
                            | "toLowerCase" | "toUpperCase" | "toLocaleLowerCase" | "toLocaleUpperCase"
                | "isWellFormed" | "toWellFormed" => {
                self.lower_native_scalar_method(member, property, call)
            }
            "toReversed" | "sort" | "toSorted" | "some" | "every" | "find" | "findIndex"
            | "findLast" | "findLastIndex" | "reduce" | "reduceRight" | "toSpliced" | "at"
            | "with" | "flat" | "flatMap" | "map" | "filter" => {
                // `arr.sort(collator.compare)`: a dynamic (`JsValue`) method value used as the
                // comparator is forwarded through a synthesized arrow.
                if matches!(property.sym.as_ref(), "sort" | "toSorted") && call.args.len() == 1 && call.args[0].spread.is_none() {
                    if let Expr::Member(callback) = call.args[0].expr.as_ref() {
                        if matches!(callback.obj.as_ref(), Expr::Ident(_))
                            && matches!(callback.prop, swc_ecma_ast::MemberProp::Ident(_))
                        {
                            let value = self.lower_expr(&call.args[0].expr)?;
                            if matches!(self.infer_expr_type(&value)?, HirType::JsValue | HirType::Json | HirType::Dynamic) {
                                let mut forwarded = call.clone();
                                *forwarded.args[0].expr = Expr::Arrow(member_forwarder(callback, 2));
                                return self.lower_native_array_transform_method(member, property, &forwarded);
                            }
                        }
                    }
                }
                self.lower_native_array_transform_method(member, property, call)
            }
            "forEach" | "slice" | "subarray" | "substring" | "substr" | "copyWithin" | "fill"
            | "reverse" | "join" | "push" | "pop" | "shift" | "unshift" | "splice" | "indexOf"
            | "lastIndexOf" | "includes" | "startsWith" | "endsWith" | "next" | "return"
            | "throw" => self.lower_native_array_mutation_method(member, property, call),
            "hasOwnProperty" | "propertyIsEnumerable" => {
                self.lower_native_has_own_property(member, call)
            }
            "isPrototypeOf" => {
                if call.args.len() != 1 {
                    return Err("native `.isPrototypeOf()` expects exactly one argument".into());
                }
                // `C.prototype.isPrototypeOf(x)` / a live value: ask the realm.
                let live_prototype = matches!(member.obj.as_ref(), Expr::Member(inner)
                    if matches!(&inner.prop, MemberProp::Ident(prop) if prop.sym == *"prototype"));
                if live_prototype
                    || matches!(self.peek_type_without_lowering(&member.obj), Some(HirType::Json | HirType::JsValue))
                {
                    return self.lower_dynamic_value_method_call(&member.obj, "isPrototypeOf", &call.args, None);
                }
                Err("native `.isPrototypeOf()` is unavailable without a prototype chain".into())
            }
            "deref" => self.lower_native_weakref_deref(member, call),
            "group" | "groupToMap" => self.lower_native_array_group(member, property, call),
            "getTime" | "setTime" | "toISOString" | "getFullYear" | "getYear" | "setYear"
            | "getMonth" | "getDate"
            | "getDay" | "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds" | "getTimezoneOffset"
            | "getUTCFullYear" | "getUTCMonth" | "getUTCDate" | "getUTCDay" | "getUTCHours"
            | "getUTCMinutes" | "getUTCSeconds" | "getUTCMilliseconds" | "setFullYear"
            | "setMonth" | "setDate" | "setHours" | "setMinutes" | "setSeconds"
            | "setMilliseconds" | "setUTCFullYear" | "setUTCMonth" | "setUTCDate"
            | "setUTCHours" | "setUTCMinutes" | "setUTCSeconds" | "setUTCMilliseconds" => {
                self.lower_native_date_method(member, property, call)
            }
            "get" | "set" | "add" | "has" | "delete" | "clear" | "getOrInsert"
            | "getOrInsertComputed" | "union" | "intersection"
            | "difference" | "symmetricDifference" | "isSubsetOf" | "isSupersetOf"
            | "isDisjointFrom" | "keys" | "values" | "entries" => {
                self.lower_native_map_set_method(member, property, call)
            }
            "toJSON" | "toDateString" | "toTimeString" | "toUTCString" | "toString"
            | "valueOf" | "equals" | "toLocaleString" | "toLocaleDateString"
            | "toLocaleTimeString" | "__thawNumberParts" => {
                self.lower_native_conversion_method(member, property, call)
            }
            "copy" => self.lower_native_bytes_copy(member, call),
            "write" => self.lower_native_bytes_write_string(member, call),
            "toHex" | "toBase64" | "setFromHex" | "setFromBase64" => {
                self.lower_native_bytes_encoding_method(member, property, call)
            }
            other if Self::bytes_numeric_accessor(other).is_some() => {
                self.lower_native_bytes_accessor(member, property, call)
            }
            other if Self::bytes_variable_width_accessor(other).is_some() => {
                self.lower_native_bytes_variable_width_accessor(member, property, call)
            }
            other if Self::bytes_bigint_accessor(other).is_some() => {
                self.lower_native_bytes_bigint_accessor(member, property, call)
            }
            "compare" => self.lower_native_bytes_compare(member, call),
            "transfer" | "transferToFixedLength" => self.lower_native_arraybuffer_transfer(member, property, call),
            "resize" | "grow" => self.lower_native_arraybuffer_resize(member, property, call),
            other if Self::dataview_accessor(other).is_some() => {
                self.lower_native_dataview_access(member, property, call)
            }
            // Lowered by `try_lower_snippet_builtin` on a byte-buffer receiver; any other receiver
            // (an `any` value) takes the Buffer-aware dynamic call.
            "swap16" | "swap32" | "swap64" => Err(format!("`.{}()` needs a Buffer receiver", property.sym)),
            _ => unreachable!("native instance builtin dispatch was checked before lowering"),
        }
    }

    /// `WeakRef<T>.deref()`: the constructor is modeled as a one-element
    /// array holding a *strong* reference (see `lower/expressions/lowering.rs`),
    /// so `deref()` is an index-0 read that always yields the target.
    fn lower_native_weakref_deref(
        &mut self,
        member: &MemberExpr,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        if !call.args.is_empty() {
            return Err("native `.deref()` expects no arguments".into());
        }
        let receiver = self.lower_required_member_receiver(&member.obj, "deref")?;
        let receiver_type = self.infer_expr_type(&receiver)?;
        let element = match &receiver_type {
            HirType::Array(element) => element.as_ref().clone(),
            HirType::Tuple(elements) => elements
                .first()
                .cloned()
                .ok_or("native `.deref()` expects a non-empty `WeakRef`")?,
            _ => return Err("native `.deref()` expects a `WeakRef`".into()),
        };
        Ok(HirExpr::TypedIndex(
            Box::new(receiver),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            element,
        ))
    }
}

/// Buffer methods that a Buffer-shaped `any` receiver runs on a typed copy (`Some(true)` for
/// the mutators, whose bytes are written back); `None` for every other name.
fn buffer_method_mutates(name: &str) -> Option<bool> {
    match name {
        "fill" | "set" | "copy" | "reverse" | "sort" | "copyWithin" | "swap16" | "swap32" | "swap64" => Some(true),
        // `ArrayBuffer.prototype` methods on an `ArrayBuffer` held in `any`.
        "slice" | "transfer" | "transferToFixedLength" => Some(false),
        // A native view has no live handle to call `compare` on.
        "compare" => Some(false),
        "resize" => Some(true),
        _ if name.starts_with("write") => Some(true),
        // `DataView.prototype.get*` / `set*` on a `DataView` held in `any`.
        _ => FnLowerer::dataview_accessor(name).map(|(_, _, write)| write),
    }
}
