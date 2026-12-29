impl<'ctx> HirCompiler<'ctx> {
    fn is_owned_inline_dynamic_callee(expression: &HirExpr) -> bool {
        matches!(expression,
            HirExpr::Call(callee, _)
                if matches!(callee.as_ref(), HirExpr::Var(name)
                    if matches!(name.as_str(), "getDynamicValue" | "registerNativeCallback" | "registerNativeCallbackGraph"))
        )
    }

    /// Inline `getDynamicValue(...)` callees create a fresh registry handle.
    /// Keep that handle live through argument evaluation and the call, then
    /// release it on both exception and success edges. A variable callee is
    /// borrowed and deliberately bypasses this ownership scope.
    pub(super) fn compile_with_owned_inline_dynamic_callee<T>(
        &mut self,
        expression: &HirExpr,
        cleanup_label: &str,
        compile: impl FnOnce(&mut Self, BasicValueEnum<'ctx>) -> Result<T, String>,
    ) -> Result<T, String> {
        let owned = Self::is_owned_inline_dynamic_callee(expression);
        let callee = match self.compile_borrowed_json_receiver(expression)? {
            Some(handle) => handle,
            None => self.compile_expr(expression)?,
        };
        if !owned {
            return compile(self, callee);
        }

        let handle = callee.into_int_value();
        let cleanup = self.context.append_basic_block(self.current_function(), cleanup_label);
        self.push_catch_target(cleanup);
        let result = compile(self, handle.into());
        self.pop_catch_target();
        let success = self.builder.get_insert_block()
            .ok_or_else(|| format!("missing {cleanup_label} success block"))?;

        self.builder.position_at_end(cleanup);
        self.builder.build_call(
            self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[handle.into()],
            "release_inline_dynamic_callee_on_error",
        ).map_err(|error| error.to_string())?;
        self.branch_on_pending_exception()?;
        self.builder.build_unreachable().map_err(|error| error.to_string())?;

        self.builder.position_at_end(success);
        let result = result?;
        self.builder.build_call(
            self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[handle.into()],
            "release_inline_dynamic_callee_after_call",
        ).map_err(|error| error.to_string())?;
        Ok(result)
    }

    /// `loadScript(source): boolean`, via thaw-js's `thaw_js_load`.
    /// Same `i8` -> `i1` conversion as `compile_json_as_bool` and for the
    /// same reason (the extern function avoids relying on `bool`'s C ABI
    /// shape).
    fn compile_load_script(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [source] = args else {
            return Err("loadScript expects exactly one argument".to_string());
        };
        self.js_mark_handles_used();
        let source_val = self.compile_expr(source)?;
        let function = self.module.get_function("thaw_tjs_load_script").unwrap();
        let call = self
            .builder
            .build_call(function, &[source_val.into()], "load_script_u8")
            .map_err(|e| e.to_string())?;
        let u8_val = call
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_tjs_load_script did not return a value")?
            .into_int_value();
        let zero = self.context.i8_type().const_int(0, false);
        self.builder
            .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "load_script_ok")
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

    /// `loadThawJs(package, bundleSource): boolean`, via thaw-js's `thaw_tjs_register`.
    fn compile_load_thaw_js(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_thaw_js = true;
        let [name, source] = args else {
            return Err("loadThawJs expects a package name and a bundle source".to_string());
        };
        if let (HirExpr::Lit(HirLit::Str(name)), HirExpr::Lit(HirLit::Str(source))) = (name, source) {
            self.thaw_js_bundles.push((name.to_string(), source.to_string()));
        }
        let name = self.compile_expr(name)?;
        let source = self.compile_expr(source)?;
        let loaded = self
            .builder
            .build_call(
                self.module.get_function("thaw_tjs_register").unwrap(),
                &[name.into(), source.into()],
                "load_thaw_js_u8",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_tjs_register did not return a value")?
            .into_int_value();
        let zero = self.context.i8_type().const_int(0, false);
        self.builder
            .build_int_compare(inkwell::IntPredicate::NE, loaded, zero, "load_thaw_js_ok")
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

    /// `declareThawJs(package, bundleSource): boolean` (`--lazy-packages`): `thaw_tjs_declare`, the bundle
    /// loads on the program's first use of the package.
    fn compile_declare_thaw_js(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_thaw_js = true;
        let [name, source] = args else {
            return Err("declareThawJs expects a package name and a bundle source".to_string());
        };
        let name = self.compile_expr(name)?;
        let source = self.compile_expr(source)?;
        let declared = self
            .builder
            .build_call(
                self.module.get_function("thaw_tjs_declare").unwrap(),
                &[name.into(), source.into()],
                "declare_thaw_js_u8",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_tjs_declare did not return a value")?
            .into_int_value();
        let zero = self.context.i8_type().const_int(0, false);
        self.builder
            .build_int_compare(inkwell::IntPredicate::NE, declared, zero, "declare_thaw_js_ok")
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

    fn compile_load_native_addon(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        if !(1..=3).contains(&args.len()) {
            return Err("loadNativeAddon expects a path, optional root export name, and optional package name".to_string());
        }
        let path = self.compile_expr(&args[0])?;
        let mut call_args = vec![path.into()];
        let symbol = if args.len() >= 2 {
            call_args.push(self.compile_expr(&args[1])?.into());
            if args.len() == 3 {
                call_args.push(self.compile_expr(&args[2])?.into());
                "thaw_napi_load_named_qualified"
            } else {
                "thaw_napi_load_named"
            }
        } else {
            "thaw_napi_load"
        };
        let function = self.module.get_function(symbol).unwrap();
        let loaded = self
            .builder
            .build_call(function, &call_args, "load_napi_u8")
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_napi_load did not return a value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                loaded,
                self.context.i8_type().const_zero(),
                "load_napi_ok",
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_load_embedded_native_addon(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        if !(2..=3).contains(&args.len()) {
            return Err(
                "loadNativeAddonEmbedded expects addon bytes and a root export name".into(),
            );
        }
        let bytes = self.compile_expr(&args[0])?;
        let root = self.compile_expr(&args[1])?;
        let package = args.get(2).map(|package| self.compile_expr(package)).transpose()?;
        let function = self
            .module
            .get_function(if package.is_some() { "thaw_napi_load_embedded_hex_qualified" } else { "thaw_napi_load_embedded_hex" })
            .unwrap();
        let loaded = self
            .builder
            .build_call(
                function,
                &if let Some(package) = package { vec![bytes.into(), root.into(), package.into()] } else { vec![bytes.into(), root.into()] },
                "load_embedded_napi_u8",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_napi_load_embedded_hex did not return a value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                loaded,
                self.context.i8_type().const_zero(),
                "load_embedded_napi_ok",
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_embed_executable(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        let [bytes] = args else {
            return Err("embedExecutable expects executable bytes".into());
        };
        let bytes = self.compile_expr(bytes)?;
        self.builder
            .build_call(
                self.module
                    .get_function("thaw_napi_embed_executable_hex")
                    .unwrap(),
                &[bytes.into()],
                "embedded_executable_path",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_napi_embed_executable_hex returned no value".into())
    }

    fn compile_set_process_env(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [name, value] = args else {
            return Err("setProcessEnv expects a name and value".into());
        };
        let name = self.compile_expr(name)?;
        let value = self.compile_expr(value)?;
        self.builder
            .build_call(
                self.module.get_function("thaw_tjs_set_process_env").unwrap(),
                &[name.into(), value.into()],
                "set_process_env",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_js_set_process_env returned no value".into())
    }

    fn compile_load_embedded_native_dependency(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        if args.len() != 1 {
            return Err("loadNativeSharedLibraryEmbedded expects shared library bytes".into());
        }
        let bytes = self.compile_expr(&args[0])?;
        let loaded = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_napi_load_embedded_shared_hex")
                    .unwrap(),
                &[bytes.into()],
                "load_embedded_native_dependency_u8",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_napi_load_embedded_shared_hex did not return a value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                loaded,
                self.context.i8_type().const_zero(),
                "load_embedded_native_dependency_ok",
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_load_native_dependency(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        let [path] = args else {
            return Err("loadNativeSharedLibrary expects a path".into());
        };
        let path = self.compile_expr(path)?;
        let loaded = self
            .builder
            .build_call(
                self.module.get_function("thaw_napi_load_shared").unwrap(),
                &[path.into()],
                "load_native_dependency_u8",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_napi_load_shared did not return a value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                loaded,
                self.context.i8_type().const_zero(),
                "load_native_dependency_ok",
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    /// `callDynamic(name, args): Json` -- the thaw-js fallback path
    /// (docs/design/bridge.md section 7). Composes thaw-std's
    /// `thaw_json_stringify`/`thaw_json_parse` with thaw-js's
    /// `thaw_js_call` so a `Json` value flows in and out without this
    /// module needing to know thaw-js's internals (or vice versa).
    fn compile_call_dynamic(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_json_backend_call(args, "thaw_tjs_call_graph_result", "callDynamic")
    }

    fn compile_get_dynamic_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        self.compile_single_arg_call("thaw_tjs_get_global", args, "getDynamicValue")
    }

    fn compile_call_dynamic_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_json_backend_call(args, "thaw_tjs_call_handle_graph_result", "callDynamicValue")
    }

    /// `newDynamicFunction(args_json): JsValue` -- `new Function(...)` via
    /// the JS realm, with a source-keyed cache in `thaw_js_new_function`.
    fn compile_new_dynamic_function(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let [call_args] = args else {
            return Err("newDynamicFunction expects exactly one argument".into());
        };
        let call_args = self.compile_expr(call_args)?;
        // Under thaw-js this is `thaw_tjs_new_function`, so its arguments take the same serializer as every
        // other thaw-js JSON argument (a JsValue argument crosses as a handle marker, not a copy).
        let new_function_symbol = "thaw_tjs_new_function";
        let args_json = self
            .builder
            .build_call(
                self.module
                    .get_function(json_argument_stringifier(new_function_symbol))
                    .unwrap(),
                &[call_args.into()],
                "new_function_args",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let args_json = self.compile_check_json_stringify_error_with_cleanup(args_json, &[call_args])?;
        let result = self
            .builder
            .build_call(
                self.module.get_function("thaw_tjs_new_function").unwrap(),
                &[args_json.into()],
                "new_function_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "new_function_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "new_function_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_new_function_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_new_function_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_call_native_addon_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.uses_napi = true;
        self.compile_json_backend_call(
            args,
            "thaw_napi_call_handle_typed_graph_result",
            "callNativeAddonValue",
        )
    }

    fn compile_call_dynamic_value_handle(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [handle, call_args] = args else {
            return Err("callDynamicValueHandle expects exactly two arguments".into());
        };
        self.compile_with_owned_inline_dynamic_callee(
            handle,
            "dynamic_handle_callee_cleanup",
            |this, handle| this.compile_call_dynamic_value_handle_body(handle, call_args),
        )
    }

    fn compile_call_dynamic_value_handle_body(
        &mut self,
        handle: BasicValueEnum<'ctx>,
        call_args: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Arguments may carry live handles; encoding/decoding them needs the host operations.
        self.compile_register_js_callback_host_operations()?;
        let outer_compiling_js_dynamic_arguments = self.compiling_js_dynamic_arguments;
        self.compiling_js_dynamic_arguments = true;
        let call_args = self.compile_expr(call_args);
        self.compiling_js_dynamic_arguments = outer_compiling_js_dynamic_arguments;
        let call_args = call_args?;
        let args_json = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[call_args.into()],
                "dynamic_handle_args",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let args_json = self.compile_check_json_stringify_error_with_cleanup(args_json, &[call_args])?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_handle_handle_graph_args_result")
                    .unwrap(),
                &[
                    handle.into(),
                    args_json.into(),
                    self.context.bool_type().const_zero().into(),
                ],
                "dynamic_handle_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_handle_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_handle_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_dynamic_handle_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_dynamic_handle_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_call_dynamic_value_with_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [callable, argument] = args else {
            return Err("callDynamicValueWithValue expects exactly two arguments".into());
        };
        self.compile_with_owned_inline_dynamic_callee(
            callable,
            "dynamic_value_argument_callee_cleanup",
            |this, callable| this.compile_call_dynamic_value_with_value_body(callable, argument),
        )
    }

    fn compile_call_dynamic_value_with_value_body(
        &mut self,
        callable: BasicValueEnum<'ctx>,
        argument: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let argument = self.compile_expr(argument)?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_handle_value_graph_result")
                    .unwrap(),
                &[callable.into(), argument.into()],
                "dynamic_value_argument_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_value_argument_json")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_value_argument_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        self.compile_decode_js_graph(value)
    }

    fn compile_release_dynamic_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let [arg] = args else {
            return Err("`releaseDynamicValue` expects exactly one argument".into());
        };
        let handle = self.compile_expr(arg)?.into_int_value();
        let released = self
            .builder
            .build_call(
                self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[handle.into()],
                "release_dynamic_handle",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_js_release_handle returned no value")?
            .into_int_value();
        let released = self
            .builder
            .build_int_compare(
                IntPredicate::NE,
                released,
                self.context.i8_type().const_zero(),
                "released_dynamic_value",
            )
            .map_err(|error| error.to_string())?;
        // Handle 0 is `undefined` on thaw-js: it holds no reference, so releasing it is a success (thaw-js
        // keeps a real handle for `undefined` and reports the same).
        let undefined = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                handle,
                handle.get_type().const_zero(),
                "dynamic_value_is_undefined",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_or(released, undefined, "released_or_undefined")
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_dynamic_handle_operation(
        &mut self,
        symbol: &str,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let values = args
            .iter()
            .map(|argument| self.compile_expr(argument).map(Into::into))
            .collect::<Result<Vec<_>, _>>()?;
        let result = self
            .builder
            .build_call(self.module.get_function(symbol).unwrap(), &values, symbol)
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_operation_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_operation_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    /// Compiles a `.method()` call's receiver expression, used by both
    /// `compile_call_dynamic_method` and `compile_call_dynamic_method_handle`.
    /// A receiver that is itself a `.method()` call is always lowered as
    /// the `"callDynamicMethodHandle"` intrinsic (`lower_dynamic_value_
    /// method_call` always requests `JsValue` for a receiver, regardless
    /// of what the *outer* call's own dispatch ends up being) -- so this
    /// structurally detects "I am not the terminal link in this chain" and
    /// compiles that inner call with `chain_intermediate: true`, meaning
    /// its own result must not have a pending thenable resolved early
    /// (see `compile_call_dynamic_method_handle`'s doc comment and the
    /// plan this fix came from: eagerly resolving every chain link, not
    /// just the terminal one, invokes a lazy query-builder's `.then` --
    /// e.g. drizzle-orm's -- before later links like `.where(...)` apply).
    fn compile_dynamic_method_receiver(
        &mut self,
        handle: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        match handle {
            HirExpr::Call(callee, inner_args)
                if matches!(callee.as_ref(), HirExpr::Var(n) if n == "__thaw_call_selected_dynamic_method_handle") =>
            {
                self.compile_selected_call_dynamic_method_handle(inner_args, true)
            }
            HirExpr::Call(callee, inner_args)
                if matches!(callee.as_ref(), HirExpr::Var(n) if n == "callDynamicMethodHandle") =>
            {
                self.compile_call_dynamic_method_handle(inner_args, true)
            }
            _ => match self.compile_borrowed_json_receiver(handle)? {
                Some(handle) => Ok(handle),
                None => self.compile_expr(handle),
            },
        }
    }

    /// A call receiver/callee that is a `Json` variable read as a `JsValue` (`cb(...)` for an `any` callback
    /// parameter): its live handle is the variable's own lease, borrowed for the call. `JsonAsNative(_, JsValue)`
    /// would retain a second lease (`thaw_json_handle_id`) that nothing releases.
    fn compile_borrowed_json_receiver(
        &mut self,
        expression: &HirExpr,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let HirExpr::JsonAsNative(inner, HirType::JsValue) = expression else { return Ok(None) };
        if !matches!(inner.as_ref(), HirExpr::Var(_)) || self.expr_hir_type(inner) != Some(HirType::Json) {
            return Ok(None);
        }
        let json = self.compile_expr(inner)?;
        Ok(Some(self.compile_borrowed_handle_id(json)?))
    }

    // Capture the member before evaluating argument expressions. The returned
    // registry reference remains owned until invocation or an argument failure.
    fn compile_select_dynamic_method(
        &mut self, receiver: BasicValueEnum<'ctx>, name: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // Keep the receiver's original value alive even if an argument
        // releases the caller's own handle after the member has been read.
        let retained = self.builder.build_call(self.module.get_function("thaw_tjs_retain_handle").unwrap(),
            &[receiver.into()], "retain_selected_method_receiver")
            .map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("receiver retain returned no value")?.into_int_value();
        let valid = self.builder.build_int_compare(inkwell::IntPredicate::NE,
            retained, self.context.i8_type().const_zero(), "selected_receiver_retained")
            .map_err(|error| error.to_string())?;
        let ready = self.context.append_basic_block(self.current_function(), "selected_receiver_ready");
        let invalid = self.context.append_basic_block(self.current_function(), "selected_receiver_invalid");
        self.builder.build_conditional_branch(valid, ready, invalid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(invalid);
        self.compile_throw_type_error("Invalid JavaScript method receiver")?;
        self.builder.position_at_end(ready);
        let result = self.builder.build_call(
            self.module.get_function("thaw_tjs_get_property_result").unwrap(),
            &[receiver.into(), name.into()], "selected_method",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap().into_struct_value();
        let selected = self.builder.build_extract_value(result, 0, "selected_method_handle")
            .map_err(|error| error.to_string())?;
        let error = self.builder.build_extract_value(result, 1, "selected_method_error")
            .map_err(|error| error.to_string())?;
        let failed = self.builder.build_is_not_null(error.into_pointer_value(), "selected_lookup_failed")
            .map_err(|error| error.to_string())?;
        let release = self.context.append_basic_block(self.current_function(), "release_selected_receiver_on_lookup_failure");
        let continue_block = self.context.append_basic_block(self.current_function(), "selected_lookup_checked");
        self.builder.build_conditional_branch(failed, release, continue_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(release);
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[receiver.into()], "release_failed_selected_receiver")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(continue_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(continue_block);
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(selected)
    }

    // A getter's result is retained across arbitrary argument expressions.
    // Intercept their pending-exception branches locally so it is released
    // before propagation to an enclosing catch or async completion.
    fn compile_selected_dynamic_arguments(
        &mut self, expression: &HirExpr, selected: BasicValueEnum<'ctx>,
        receiver: BasicValueEnum<'ctx>, label: &str, rt_defer: Option<BasicValueEnum<'ctx>>,
    ) -> Result<(BasicValueEnum<'ctx>, BasicValueEnum<'ctx>), String> {
        let cleanup = self.context.append_basic_block(self.current_function(), "selected_method_arg_cleanup");
        self.push_catch_target(cleanup);
        let outer = self.compiling_js_dynamic_arguments;
        self.compiling_js_dynamic_arguments = true;
        let compiled = (|| -> Result<_, String> {
            let array = if let HirExpr::Call(callee, values) = expression {
                if matches!(callee.as_ref(), HirExpr::Var(name)
                    if name == "__thaw_json_argument_array")
                {
                    self.compile_owned_json_argument_array(values)?
                } else {
                    self.compile_expr(expression)?
                }
            } else {
                self.compile_expr(expression)?
            };
            let encoded = self.builder.build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(), &[array.into()], label,
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap();
            let encoded = self.compile_check_json_stringify_error_with_cleanup(encoded, &[array])?;
            Ok((array, encoded))
        })();
        self.compiling_js_dynamic_arguments = outer;
        self.pop_catch_target();
        let success = self.builder.get_insert_block().unwrap();
        self.builder.position_at_end(cleanup);
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[selected.into()], "release_selected_method_on_argument_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[receiver.into()], "release_selected_receiver_on_argument_error")
            .map_err(|error| error.to_string())?;
        // registrations already made by the arguments evaluated before the failure
        self.rt_defer_drain(rt_defer)?;
        self.branch_on_pending_exception()?;
        // Entered only with an exception pending, so `call_ok` is never reached;
        // branching it into `success` would add an edge that breaks dominance.
        self.builder.build_unreachable().map_err(|error| error.to_string())?;
        self.builder.position_at_end(success);
        compiled
    }

    /// Builds the selected-method argument graph while preserving the one
    /// compiler-designated owned Box per fresh fixed-object projection.
    /// Each Box is cloned into the graph and destroyed immediately; the
    /// array itself is guarded across later argument evaluation failures.
    fn compile_owned_json_argument_array(
        &mut self,
        values: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let array = self.builder.build_call(
            self.module.get_function("thaw_json_array_new").unwrap(),
            &[],
            "owned_dynamic_argument_array",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("thaw_json_array_new returned no owned argument array")?;
        let array_slot = self.builder.build_alloca(
            self.context.ptr_type(AddressSpace::default()),
            "owned_dynamic_argument_array_slot",
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(array_slot, array)
            .map_err(|error| error.to_string())?;

        let failed = self.context.append_basic_block(
            self.current_function(), "owned_dynamic_argument_array_failed",
        );
        let done = self.context.append_basic_block(
            self.current_function(), "owned_dynamic_argument_array_done",
        );
        self.push_catch_target(failed);
        let result = (|| -> Result<(), String> {
            for value in values {
                let owned = matches!(value,
                    HirExpr::Call(callee, args)
                        if matches!(callee.as_ref(), HirExpr::Var(name)
                            if name == "__thaw_json_from_consumed_dynamic")
                            && args.len() == 1
                );
                let child = self.compile_expr(value)?;
                if owned {
                    // `thaw_json_array_push_json` only clones the Value and
                    // its Host lease; no user callback runs between clone
                    // and destruction of the temporary Box.
                    self.compile_json_array_push_owned(array, child)?;
                } else {
                    self.builder.build_call(
                        self.module.get_function("thaw_json_array_push_json").unwrap(),
                        &[array.into(), child.into()],
                        "borrowed_dynamic_argument_push",
                    ).map_err(|error| error.to_string())?;
                }
            }
            Ok(())
        })();
        self.pop_catch_target();
        result?;
        self.builder.build_store(array_slot, self.context.ptr_type(AddressSpace::default()).const_null())
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        let guarded_array = self.builder.build_load(
            self.context.ptr_type(AddressSpace::default()), array_slot,
            "failed_owned_dynamic_argument_array",
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(array_slot, self.context.ptr_type(AddressSpace::default()).const_null())
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[guarded_array.into()], "destroy_failed_owned_dynamic_argument_array",
        ).map_err(|error| error.to_string())?;
        self.branch_on_pending_exception()?;
        self.builder.build_unreachable().map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        Ok(array)
    }

    /// `__thaw_js_defer_release(handle)`: evaluates to `handle` and remembers it (in a zeroed entry slot) so the
    /// enclosing dynamic call releases it once its arguments are encoded and the call ran.
    pub(super) fn compile_js_defer_release(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [operand] = args else {
            return Err("__thaw_js_defer_release expects one handle".into());
        };
        let handle = self.compile_expr(operand)?;
        let i64_ty = self.context.i64_type();
        // a thread-local cell per site: the argument may be evaluated inside a closure body, in a different
        // LLVM function than the call that drains it
        let global = self.module.add_global(i64_ty, None, "__thaw_deferred_release_slot");
        global.set_linkage(Linkage::Internal);
        global.set_initializer(&i64_ty.const_zero());
        global.set_thread_local(true);
        let slot = global.as_pointer_value();
        self.builder.build_store(slot, handle).map_err(|e| e.to_string())?;
        self.deferred_arg_releases.push(slot);
        if std::env::var_os("THAW_HIR_DUMP").is_some() {
            eprintln!("DEFER push len={} in {:?}", self.deferred_arg_releases.len(), self.current_function().get_name());
        }
        Ok(handle)
    }

    /// `__thaw_js_defer_release_rt(handle)`: like `__thaw_js_defer_release`, for a registration that may be compiled
    /// inside a wrapper lambda after the call that drains it, so the deferral is a runtime stack
    /// (`thaw_tjs_defer_push`) rather than a compile-time slot list.
    pub(super) fn compile_js_defer_release_rt(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [operand] = args else {
            return Err("__thaw_js_defer_release_rt expects one handle".into());
        };
        let handle = self.compile_expr(operand)?;
        self.builder
            .build_call(self.module.get_function("thaw_tjs_defer_push").unwrap(), &[handle.into()], "defer_release_rt")
            .map_err(|e| e.to_string())?;
        Ok(handle)
    }

    /// The runtime deferred-release depth before a dynamic method call's arguments run, when they contain a
    /// `__thaw_js_defer_release_rt` registration.
    fn rt_defer_mark(&mut self, args: &[HirExpr]) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let Some(call_args) = args.get(2) else { return Ok(None) };
        if !format!("{call_args:?}").contains("__thaw_js_defer_release_rt") {
            return Ok(None);
        }
        let mark = self.builder
            .build_call(self.module.get_function("thaw_tjs_defer_mark").unwrap(), &[], "defer_mark")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_tjs_defer_mark returned no value")?;
        Ok(Some(mark))
    }

    fn rt_defer_drain(&mut self, mark: Option<BasicValueEnum<'ctx>>) -> Result<(), String> {
        if let Some(mark) = mark {
            self.builder
                .build_call(self.module.get_function("thaw_tjs_defer_drain").unwrap(), &[mark.into()], "defer_drain")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Releases (and clears) the handles deferred since `start` by `compile_js_defer_release`.
    fn drain_deferred_arg_releases(&mut self, start: usize) -> Result<(), String> {
        let i64_ty = self.context.i64_type();
        if std::env::var_os("THAW_HIR_DUMP").is_some() {
            eprintln!("DRAIN start={start} len={} in {:?}", self.deferred_arg_releases.len(), self.current_function().get_name());
        }
        for slot in self.deferred_arg_releases.split_off(start) {
            let handle = self.builder.build_load(i64_ty, slot, "deferred_release_handle").map_err(|e| e.to_string())?;
            self.builder
                .build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(), &[handle.into()], "release_deferred_argument")
                .map_err(|e| e.to_string())?;
            self.builder.build_store(slot, i64_ty.const_zero()).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// A receiver that is itself a fresh call/property-read result (`c.req.param()`'s `c.req`) is a +1 temporary
    /// nobody else owns: drop it once the call has used it.
    fn release_fresh_receiver(&mut self, expr: &HirExpr, handle: BasicValueEnum<'ctx>) -> Result<(), String> {
        // A callback registration is a +1 too. An open argument scope of this function already releases it
        // (`track_fresh_event_key_handle`); without one, nothing else would.
        let registration = matches!(expr, HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(n) if n.starts_with("registerNativeCallback")))
            && {
                let function = self.current_function().get_name().to_string_lossy().into_owned();
                !self.fresh_event_key_argument_scopes.iter().any(|scope| scope.function_name == function)
            };
        let fresh = registration
            || jsvalue_expr_is_fresh(expr)
            || matches!(expr, HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(n) if n == "getDynamicProperty"));
        if fresh && handle.is_int_value() {
            self.builder
                .build_call(
                    self.module.get_function("thaw_tjs_release_handle").unwrap(),
                    &[handle.into()],
                    "release_fresh_receiver",
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn compile_call_dynamic_method(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let deferred_start = self.deferred_arg_releases.len();
        let rt_defer = self.rt_defer_mark(args)?;
        self.js_mark_handles_used();
        // May be the first thaw-js operation on the thread; Json arguments can
        // carry Host leases, so install the retained-value callbacks first
        // (same reasoning as compile_call_dynamic_value_mixed_exact).
        self.compile_register_js_callback_host_operations()?;
        let [handle, name, call_args] = args else {
            return Err("callDynamicMethod expects exactly three arguments".into());
        };
        let handle = self.compile_dynamic_method_receiver(handle)?;
        let name = self.compile_expr(name)?;
        // Set for the same reason `compile_typed_dynamic_call` sets it
        // around its own args-marshaling: `call_args` (the pre-built
        // `HirExpr::ArrayLit` of already-Json-coerced arguments -- see
        // `lower_dynamic_value_method_call`) can itself contain a
        // `JsValue`-typed element (a live handle nested in the arg array,
        // not just a bare top-level arg -- real example: zod's `.refine(
        // (n: number) => n > 0, ...)`, whose predicate becomes a `JsValue`
        // via `registerNativeCallback`), and `compile_dynamic_value_
        // placeholder` refuses to encode one unless this flag is set.
        // Method-call args previously never set it at all (only the typed
        // ambient-declaration dispatch path did), so a `JsValue` nested in
        // a method call's own arguments -- as opposed to a top-level
        // function call's -- failed outright until now.
        let outer_compiling_js_dynamic_arguments = self.compiling_js_dynamic_arguments;
        self.compiling_js_dynamic_arguments = true;
        let call_args = self.compile_expr(call_args);
        self.compiling_js_dynamic_arguments = outer_compiling_js_dynamic_arguments;
        let call_args = call_args?;
        let args_json = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[call_args.into()],
                "dynamic_method_args",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let args_json = self.compile_check_json_stringify_error_with_cleanup(args_json, &[call_args])?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_method_graph_result")
                    .unwrap(),
                &[handle.into(), name.into(), args_json.into()],
                "dynamic_method_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_method_json")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_method_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_dynamic_method_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_dynamic_method_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.drain_deferred_arg_releases(deferred_start)?;
        self.rt_defer_drain(rt_defer)?;
        self.release_fresh_receiver(&args[0], handle)?;
        self.branch_on_pending_exception()?;
        let parsed = self.compile_decode_js_graph(value)?;

        Ok(parsed)
    }

    fn compile_selected_call_dynamic_method(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let deferred_start = self.deferred_arg_releases.len();
        let rt_defer = self.rt_defer_mark(args)?;
        self.js_mark_handles_used();
        // May be the first thaw-js operation on the thread; Json arguments can
        // carry Host leases, so install the retained-value callbacks first
        // (same reasoning as compile_call_dynamic_value_mixed_exact).
        self.compile_register_js_callback_host_operations()?;
        let [handle, name, call_args] = args else {
            return Err("callDynamicMethod expects exactly three arguments".into());
        };
        let handle = self.compile_dynamic_method_receiver(handle)?;
        let name = self.compile_expr(name)?;
        let selected = self.compile_select_dynamic_method(handle, name)?;
        let (call_args, args_json) =
            self.compile_selected_dynamic_arguments(call_args, selected, handle, "dynamic_method_args", rt_defer)?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_selected_method_graph_result")
                    .unwrap(),
                &[handle.into(), selected.into(), name.into(), args_json.into()],
                "dynamic_method_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_method_json")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_method_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_dynamic_method_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_dynamic_method_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[selected.into()], "release_selected_method",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[handle.into()], "release_selected_receiver")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.drain_deferred_arg_releases(deferred_start)?;
        self.rt_defer_drain(rt_defer)?;
        self.release_fresh_receiver(&args[0], handle)?;
        self.branch_on_pending_exception()?;
        let parsed = self.compile_decode_js_graph(value)?;

        Ok(parsed)
    }

    /// Like `compile_call_dynamic_method`, but for a method whose own
    /// result is itself a `JsValue` (e.g. a schema instance's chained
    /// method returning another schema instance) rather than plain data:
    /// retains the result as a handle via `thaw_js_call_method_handle_result`
    /// instead of JSON-decoding it. See `callDynamicMethodHandle`'s doc
    /// comment (thaw-hir's `inference/types.rs`) for how a call chooses
    /// between the two.
    fn compile_call_dynamic_method_handle(
        &mut self,
        args: &[HirExpr],
        chain_intermediate: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let deferred_start = self.deferred_arg_releases.len();
        let rt_defer = self.rt_defer_mark(args)?;
        self.js_mark_handles_used();
        // May be the first thaw-js operation on the thread; Json arguments can
        // carry Host leases, so install the retained-value callbacks first
        // (same reasoning as compile_call_dynamic_value_mixed_exact).
        self.compile_register_js_callback_host_operations()?;
        let [handle, name, call_args] = args else {
            return Err("callDynamicMethodHandle expects exactly three arguments".into());
        };
        let handle = self.compile_dynamic_method_receiver(handle)?;
        let name = self.compile_expr(name)?;
        // See the matching comment in `compile_call_dynamic_method`.
        let outer_compiling_js_dynamic_arguments = self.compiling_js_dynamic_arguments;
        self.compiling_js_dynamic_arguments = true;
        let call_args = self.compile_expr(call_args);
        self.compiling_js_dynamic_arguments = outer_compiling_js_dynamic_arguments;
        let call_args = call_args?;
        let args_json = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[call_args.into()],
                "dynamic_method_handle_args",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let args_json = self.compile_check_json_stringify_error_with_cleanup(args_json, &[call_args])?;
        let chain_intermediate_flag = self
            .context
            .bool_type()
            .const_int(chain_intermediate as u64, false);
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_method_handle_graph_args_result")
                    .unwrap(),
                &[
                    handle.into(),
                    name.into(),
                    args_json.into(),
                    chain_intermediate_flag.into(),
                ],
                "dynamic_method_handle_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_method_handle_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_method_handle_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_dynamic_method_handle_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_dynamic_method_handle_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.drain_deferred_arg_releases(deferred_start)?;
        self.rt_defer_drain(rt_defer)?;
        self.release_fresh_receiver(&args[0], handle)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_selected_call_dynamic_method_handle(
        &mut self,
        args: &[HirExpr],
        chain_intermediate: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let deferred_start = self.deferred_arg_releases.len();
        let rt_defer = self.rt_defer_mark(args)?;
        self.js_mark_handles_used();
        // May be the first thaw-js operation on the thread; Json arguments can
        // carry Host leases, so install the retained-value callbacks first
        // (same reasoning as compile_call_dynamic_value_mixed_exact).
        self.compile_register_js_callback_host_operations()?;
        let [handle, name, call_args] = args else {
            return Err("callDynamicMethodHandle expects exactly three arguments".into());
        };
        let handle = self.compile_dynamic_method_receiver(handle)?;
        let name = self.compile_expr(name)?;
        let selected = self.compile_select_dynamic_method(handle, name)?;
        let (call_args, args_json) =
            self.compile_selected_dynamic_arguments(call_args, selected, handle, "dynamic_method_handle_args", rt_defer)?;
        let chain_intermediate_flag = self.context.bool_type()
            .const_int(chain_intermediate as u64, false);
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_selected_method_handle_graph_args_result")
                    .unwrap(),
                &[
                    handle.into(),
                    selected.into(),
                    name.into(),
                    args_json.into(),
                    chain_intermediate_flag.into(),
                ],
                "dynamic_method_handle_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "dynamic_method_handle_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "dynamic_method_handle_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[args_json.into()],
                "destroy_dynamic_method_handle_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[call_args.into()],
                "destroy_dynamic_method_handle_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[selected.into()], "release_selected_method",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[handle.into()], "release_selected_receiver")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.drain_deferred_arg_releases(deferred_start)?;
        self.rt_defer_drain(rt_defer)?;
        self.release_fresh_receiver(&args[0], handle)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_read_dynamic_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let [handle] = args else {
            return Err("readDynamicValue expects exactly one argument".into());
        };
        let handle_expr = handle;
        let handle = self.compile_expr(handle)?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_resolve_handle_graph_result")
                    .unwrap(),
                &[handle.into()],
                "read_dynamic_value",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "read_dynamic_json")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "read_dynamic_error")
            .map_err(|error| error.to_string())?;
        self.release_fresh_receiver(handle_expr, handle)?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        self.compile_decode_js_graph(value)
    }

    fn compile_call_dynamic_value_mixed_exact(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let [callable, json_args, handles] = args else {
            return Err("callDynamicValueMixedExact expects callable, JSON arguments, and owned handle array".into());
        };
        // This path can be the first thaw-js operation on the thread. Json
        // arguments may carry Host/function/Symbol leases, so install the
        // retained-value callbacks before graph encoding or decoding them.
        self.compile_register_js_callback_host_operations()?;
        let HirExpr::ArrayLit(direct) = handles else {
            return Err("callDynamicValueMixedExact requires a compiler-built direct-handle array".into());
        };
        // A regular ArrayLit evaluates every element before publishing its
        // buffer. If a later element throws, earlier owned JS handles are
        // invisible to the consuming FFI and leak. Stage them separately in
        // local cells so the pending-exception path can retire exactly those
        // already acquired. The final raw array exists only for this call.
        let i64_type = self.context.i64_type();
        let ptr_type = self.context.ptr_type(inkwell::AddressSpace::default());
        let direct_cells = direct.iter().map(|_| {
            let cell = self.builder.build_alloca(i64_type, "exact_mixed_direct_cell")
                .map_err(|error| error.to_string())?;
            self.builder.build_store(cell, i64_type.const_zero())
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(cell)
        }).collect::<Result<Vec<_>, _>>()?;
        let json_cell = self.builder.build_alloca(ptr_type, "exact_mixed_json_cell")
            .map_err(|error| error.to_string())?;
        self.builder.build_store(json_cell, ptr_type.const_null())
            .map_err(|error| error.to_string())?;
        let callable_cell = self.builder.build_alloca(i64_type, "exact_mixed_callable_cell")
            .map_err(|error| error.to_string())?;
        self.builder.build_store(callable_cell, i64_type.const_zero())
            .map_err(|error| error.to_string())?;
        let cleanup = self.context.append_basic_block(self.current_function(),
            "exact_mixed_staging_failed");
        self.push_catch_target(cleanup);
        let staged = (|| -> Result<_, String> {
            let callable = self.compile_expr(callable)?.into_int_value();
            self.builder.build_store(callable_cell, callable)
                .map_err(|error| error.to_string())?;
            let json = self.compile_expr(json_args)?.into_pointer_value();
            self.builder.build_store(json_cell, json)
                .map_err(|error| error.to_string())?;
            for (expression, cell) in direct.iter().zip(&direct_cells) {
                let value = self.compile_expr(expression)?.into_int_value();
                self.builder.build_store(*cell, value)
                    .map_err(|error| error.to_string())?;
            }
            Ok((callable, json))
        })();
        self.pop_catch_target();
        let success = self.builder.get_insert_block().unwrap();
        self.builder.position_at_end(cleanup);
        for cell in &direct_cells {
            let value = self.builder.build_load(i64_type, *cell, "failed_direct_handle")
                .map_err(|error| error.to_string())?.into_int_value();
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[value.into()], "release_staged_direct_handle")
                .map_err(|error| error.to_string())?;
        }
        let staged_callable = self.builder.build_load(i64_type, callable_cell,
            "failed_mixed_callable").map_err(|error| error.to_string())?.into_int_value();
        self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
            &[staged_callable.into()], "release_staged_callable")
            .map_err(|error| error.to_string())?;
        let staged_json = self.builder.build_load(ptr_type, json_cell, "failed_mixed_json")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let has_json = self.builder.build_is_not_null(staged_json, "has_staged_mixed_json")
            .map_err(|error| error.to_string())?;
        let destroy_json = self.context.append_basic_block(self.current_function(),
            "destroy_staged_mixed_json");
        let propagate = self.context.append_basic_block(self.current_function(),
            "propagate_exact_mixed_staging_failure");
        self.builder.build_conditional_branch(has_json, destroy_json, propagate)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(destroy_json);
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[staged_json.into()], "destroy_staged_mixed_json")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(propagate)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(propagate);
        self.branch_on_pending_exception()?;
        // Exception-only path (see compile_selected_dynamic_arguments).
        self.builder.build_unreachable().map_err(|error| error.to_string())?;
        self.builder.position_at_end(success);
        let (callable, json_args) = staged?;
        let raw = self.builder.build_alloca(i64_type.array_type((direct.len() + 1) as u32),
            "exact_mixed_direct_array").map_err(|error| error.to_string())?;
        self.builder.build_store(raw, i64_type.const_int(direct.len() as u64, false))
            .map_err(|error| error.to_string())?;
        for (index, cell) in direct_cells.iter().enumerate() {
            let value = self.builder.build_load(i64_type, *cell, "exact_mixed_direct")
                .map_err(|error| error.to_string())?;
            let slot = unsafe { self.builder.build_in_bounds_gep(i64_type, raw,
                &[i64_type.const_int((index + 1) as u64, false)], "exact_mixed_direct_slot") }
                .map_err(|error| error.to_string())?;
            self.builder.build_store(slot, value).map_err(|error| error.to_string())?;
        }
        let handles = raw;
        let text = self.builder.build_call(
            self.module.get_function("thaw_json_graph_encode").unwrap(),
            &[json_args.into()], "exact_mixed_args_json",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic().unwrap();
        // Before the consuming call, an encoder failure must retire every
        // staged JS reference as well as the temporary Json graph.
        let text = self.compile_check_json_stringify_error_with_inputs_and_handles(
            text, &[json_args.into()], &[], &[handles], &[callable],
        )?;
        let result = self.call_exact_mixed_result(
            "thaw_tjs_call_handle_mixed_exact_consuming_result",
            &[callable.into(), text.into(), handles.into()], "exact_mixed_result",
        )?;
        self.builder.build_call(
            self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[text.into()], "destroy_exact_mixed_args_string",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[json_args.into()], "destroy_exact_mixed_args_json",
        ).map_err(|error| error.to_string())?;
        let value = self.compile_exact_iterator_handle_result(result, "exact_mixed_call")?;
        self.compile_original_js_exception_handle(value, true)
    }

    fn compile_call_dynamic_value_mixed(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [callable, json_args, handles] = args else {
            return Err(
                "callDynamicValueMixed expects callable, JSON arguments, and handle array".into(),
            );
        };
        self.compile_with_owned_inline_dynamic_callee(
            callable,
            "mixed_dynamic_callee_cleanup",
            |this, callable| {
                this.compile_call_dynamic_value_mixed_body(callable, json_args, handles)
            },
        )
    }

    fn compile_call_dynamic_value_mixed_body(
        &mut self,
        callable: BasicValueEnum<'ctx>,
        json_args: &HirExpr,
        handles: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Arguments may carry live handles; encoding/decoding them needs the host operations.
        self.compile_register_js_callback_host_operations()?;
        let json_args = self.compile_expr(json_args)?;
        let handles = self.compile_expr(handles)?.into_pointer_value();
        let handles = self.compile_array_data(handles)?;
        let text = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[json_args.into()],
                "mixed_args_json",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let text = self.compile_check_json_stringify_error_with_cleanup(text, &[json_args])?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_call_handle_mixed_graph_result")
                    .unwrap(),
                &[callable.into(), text.into(), handles.into()],
                "mixed_dynamic_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "mixed_dynamic_json")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "mixed_dynamic_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[text.into()], "destroy_mixed_args_string",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[json_args.into()], "destroy_mixed_args_json",
        ).map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        self.compile_decode_js_graph(value)
    }

    fn compile_call_dynamic_value_mixed_native_json(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [callable, value, space, handles] = args else {
            return Err(
                "callDynamicValueMixedNativeJson expects callable, value, space, and handles".into(),
            );
        };
        self.compile_with_owned_inline_dynamic_callee(
            callable,
            "mixed_native_json_callee_cleanup",
            |this, callable| {
                this.compile_call_dynamic_value_mixed_native_json_body(
                    callable, value, space, handles,
                )
            },
        )
    }

    fn compile_call_dynamic_value_mixed_native_json_body(
        &mut self,
        callable: BasicValueEnum<'ctx>,
        value: &HirExpr,
        space: &HirExpr,
        handles: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Arguments may carry live handles; encoding/decoding them needs the host operations.
        self.compile_register_js_callback_host_operations()?;
        let value = self.compile_expr(value)?;
        let space = self.compile_expr(space)?;
        let handles = self.compile_expr(handles)?.into_pointer_value();
        let handles = self.compile_array_data(handles)?;
        let graph = self.builder.build_call(
            self.module.get_function("thaw_json_graph_encode").unwrap(),
            &[value.into()], "replacer_native_graph",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native JSON graph encoder returned no value")?;
        let space_text = self.builder.build_call(
            self.module.get_function("thaw_json_stringify").unwrap(),
            &[space.into()], "replacer_space_json",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("replacer space serializer returned no value")?;
        let space_text = self.compile_check_json_stringify_error_with_inputs(space_text, &[space], &[graph])?;
        let result = self.builder.build_call(
            self.module.get_function("thaw_js_call_handle_mixed_native_json_graph_result").unwrap(),
            &[callable.into(), graph.into(), space_text.into(), handles.into()],
            "mixed_native_json_result",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("mixed native JSON call returned no value")?.into_struct_value();
        let result_text = self.builder.build_extract_value(result, 0, "mixed_native_json_text")
            .map_err(|error| error.to_string())?;
        let error = self.builder.build_extract_value(result, 1, "mixed_native_json_error")
            .map_err(|error| error.to_string())?;
        for text in [graph, space_text] {
            self.builder.build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[text.into()], "destroy_mixed_native_json_input",
            ).map_err(|error| error.to_string())?;
        }
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[space.into()], "destroy_replacer_space_json",
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        let parsed = self.compile_decode_js_graph(result_text)?;

        Ok(parsed)
    }

    fn compile_call_dynamic_value_mixed_handle(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_call_dynamic_value_mixed_handle_impl(args, false)
    }

    fn compile_build_native_object_wrapper(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_call_dynamic_value_mixed_handle_impl(args, true)
    }

    fn compile_call_dynamic_value_mixed_handle_impl(
        &mut self,
        args: &[HirExpr],
        consume_handles: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [callable, json_args, handles] = args else {
            return Err(
                "callDynamicValueMixedHandle expects callable, JSON arguments, and handle array"
                    .into(),
            );
        };
        if consume_handles {
            let callable = self.compile_expr(callable)?;
            return self.compile_call_dynamic_value_mixed_handle_body(
                callable, json_args, handles, true,
            );
        }
        self.compile_with_owned_inline_dynamic_callee(
            callable,
            "mixed_handle_callee_cleanup",
            |this, callable| {
                this.compile_call_dynamic_value_mixed_handle_body(
                    callable, json_args, handles, false,
                )
            },
        )
    }

    fn compile_call_dynamic_value_mixed_handle_body(
        &mut self,
        callable: BasicValueEnum<'ctx>,
        json_args: &HirExpr,
        handles: &HirExpr,
        consume_handles: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Arguments may carry live handles; encoding/decoding them needs the host operations.
        self.compile_register_js_callback_host_operations()?;
        let callable = callable.into_int_value();
        let json_args = self.compile_expr(json_args)?;
        let handles = self.compile_expr(handles)?.into_pointer_value();
        let handles = self.compile_array_data(handles)?;
        let text = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[json_args.into()],
                "mixed_handle_args_json",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let text = if consume_handles {
            self.compile_check_json_stringify_error_with_inputs_and_handles(
                text, &[json_args], &[], &[handles], &[callable],
            )?
        } else {
            self.compile_check_json_stringify_error_with_cleanup(text, &[json_args])?
        };
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function(if consume_handles {
                        "thaw_tjs_call_handle_mixed_handle_graph_args_consuming_result"
                    } else { "thaw_tjs_call_handle_mixed_handle_graph_args_result" })
                    .unwrap(),
                &[callable.into(), text.into(), handles.into()],
                "mixed_handle_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "mixed_handle_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "mixed_handle_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[text.into()], "destroy_mixed_args_string",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[json_args.into()], "destroy_mixed_args_json",
        ).map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_construct_dynamic_value(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [constructor, json_args] = args else {
            return Err("constructDynamicValue expects constructor and JSON arguments".into());
        };
        self.compile_with_owned_inline_dynamic_callee(
            constructor,
            "construct_dynamic_callee_cleanup",
            |this, constructor| {
                this.compile_construct_dynamic_value_body(constructor, json_args, None)
            },
        )
    }

    /// `__thaw_construct_derived(base, json_args, new_target, this)`: `super(...)` of an AOT class with a JS
    /// base (`thaw_tjs_construct_derived`). The result is the pair's own lease on the base instance.
    pub(super) fn compile_construct_derived(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [constructor, json_args, new_target, aot] = args else {
            return Err("__thaw_construct_derived expects base, arguments, new.target and the object".into());
        };
        self.compile_with_owned_inline_dynamic_callee(
            constructor,
            "construct_derived_callee_cleanup",
            |this, constructor| {
                let new_target = this.compile_expr(new_target)?;
                let aot = this.compile_expr(aot)?;
                this.compile_construct_dynamic_value_body(
                    constructor, json_args, Some((new_target, aot)),
                )
            },
        )
    }

    /// `__thaw_register_aot_class(base, name, layout, (kind, key, thunk)...)`: builds `C'`
    /// (`thaw_tjs_register_aot_class`) and releases the thunk handles it was given.
    pub(super) fn compile_register_aot_class(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [base, name, layout, members @ ..] = args else {
            return Err("__thaw_register_aot_class expects base, name and layout".into());
        };
        if members.len() % 3 != 0 {
            return Err("__thaw_register_aot_class members come in (kind, key, thunk) triples".into());
        }
        let literal = |expr: &HirExpr| match expr {
            HirExpr::Lit(HirLit::Str(text)) => Ok(text.clone()),
            _ => Err("__thaw_register_aot_class expects literal names".to_string()),
        };
        self.js_mark_handles_used();
        let name = literal(name)?;
        let layout = literal(layout)?;
        self.compile_with_owned_inline_dynamic_callee(
            base,
            "register_aot_class_base_cleanup",
            |this, base| {
                let i64_type = this.context.i64_type();
                let i8_type = this.context.i8_type();
                let ptr_type = this.context.ptr_type(AddressSpace::default());
                let count = members.len() / 3;
                let slots = count.max(1) as u32;
                let names = this.builder.build_alloca(ptr_type.array_type(slots), "aot_member_names")
                    .map_err(|error| error.to_string())?;
                let kinds = this.builder.build_alloca(i8_type.array_type(slots), "aot_member_kinds")
                    .map_err(|error| error.to_string())?;
                let fns = this.builder.build_alloca(i64_type.array_type(slots), "aot_member_fns")
                    .map_err(|error| error.to_string())?;
                let mut handles = Vec::new();
                for (index, member) in members.chunks(3).enumerate() {
                    let HirExpr::Lit(HirLit::F64(kind)) = &member[0] else {
                        return Err("__thaw_register_aot_class member kind must be a literal".into());
                    };
                    let key = this.intern_string(&literal(&member[1])?, "aot_member_name")
                        .map_err(|error| error.to_string())?;
                    let thunk = this.compile_expr(&member[2])?.into_int_value();
                    handles.push(thunk);
                    let at = |this: &mut Self, array, element, label: &str| unsafe {
                        this.builder.build_in_bounds_gep(
                            element, array,
                            &[i64_type.const_zero(), i64_type.const_int(index as u64, false)],
                            label,
                        )
                    }.map_err(|error| error.to_string());
                    let slot = at(this, names, ptr_type.array_type(slots), "aot_member_name_slot")?;
                    this.builder.build_store(slot, key.as_pointer_value()).map_err(|error| error.to_string())?;
                    let slot = at(this, kinds, i8_type.array_type(slots), "aot_member_kind_slot")?;
                    this.builder.build_store(slot, i8_type.const_int(*kind as u64, false))
                        .map_err(|error| error.to_string())?;
                    let slot = at(this, fns, i64_type.array_type(slots), "aot_member_fn_slot")?;
                    this.builder.build_store(slot, thunk).map_err(|error| error.to_string())?;
                }
                let name = this.intern_string(&name, "aot_class_name").map_err(|error| error.to_string())?;
                let layout = this.intern_string(&layout, "aot_class_layout").map_err(|error| error.to_string())?;
                let result = this.builder.build_call(
                    this.module.get_function("thaw_tjs_register_aot_class").unwrap(),
                    &[
                        base.into(), name.as_pointer_value().into(), layout.as_pointer_value().into(),
                        i64_type.const_int(count as u64, false).into(),
                        names.into(), kinds.into(), fns.into(),
                    ],
                    "register_aot_class_result",
                ).map_err(|error| error.to_string())?
                    .try_as_basic_value().basic().unwrap().into_struct_value();
                for handle in handles {
                    this.builder.build_call(
                        this.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[handle.into()],
                        "release_aot_member_thunk",
                    ).map_err(|error| error.to_string())?;
                }
                this.finish_handle_result(result, "register_aot_class")
            },
        )
    }

    /// `__thaw_aot_class_handle("C")`: the handle of `C'`, built once by the class's registration function.
    pub(super) fn compile_aot_class_handle(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [HirExpr::Lit(HirLit::Str(class))] = args else {
            return Err("__thaw_aot_class_handle expects a class name literal".into());
        };
        self.js_mark_handles_used();
        let i64_type = self.context.i64_type();
        let global_name = format!("__thaw_aot_class_handle_{class}");
        let cache = match self.module.get_global(&global_name) {
            Some(global) => global,
            None => {
                let global = self.module.add_global(i64_type, None, &global_name);
                global.set_initializer(&i64_type.const_zero());
                global.set_linkage(Linkage::Internal);
                global
            }
        };
        let cached = self.builder.build_load(i64_type, cache.as_pointer_value(), "aot_class_cached")
            .map_err(|error| error.to_string())?.into_int_value();
        let missing = self.builder.build_int_compare(
            IntPredicate::EQ, cached, i64_type.const_zero(), "aot_class_missing",
        ).map_err(|error| error.to_string())?;
        let function = self.current_function();
        let build = self.context.append_basic_block(function, "aot_class_register");
        let done = self.context.append_basic_block(function, "aot_class_ready");
        let from = self.builder.get_insert_block().unwrap();
        self.builder.build_conditional_branch(missing, build, done).map_err(|error| error.to_string())?;
        self.builder.position_at_end(build);
        let registration = HirExpr::Call(
            Box::new(HirExpr::Var(thaw_hir::compiler_helpers::aot_class_registration_symbol(class))),
            Vec::new(),
        );
        let built = self.compile_expr(&registration)?.into_int_value();
        self.builder.build_store(cache.as_pointer_value(), built).map_err(|error| error.to_string())?;
        let built_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        let phi = self.builder.build_phi(i64_type, "aot_class_handle").map_err(|error| error.to_string())?;
        phi.add_incoming(&[(&cached, from), (&built, built_end)]);
        Ok(phi.as_basic_value())
    }

    /// `__thaw_aot_eval_class_handle("C", token)`: a new lease on the JS class of one evaluation of `C`.
    pub(super) fn compile_aot_eval_class_handle(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [class, token] = args else {
            return Err("__thaw_aot_eval_class_handle expects a class name literal and a token".into());
        };
        let shared = self.compile_aot_class_handle(std::slice::from_ref(class))?;
        let token = self.compile_expr(token)?;
        Ok(self.builder.build_call(
            self.module.get_function("thaw_tjs_aot_eval_class").unwrap(),
            &[shared.into(), token.into()],
            "aot_eval_class",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap())
    }

    /// `__thaw_aot_base_handle(object)`: a new lease on the base instance of an AOT object.
    pub(super) fn compile_aot_base_handle(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [object] = args else {
            return Err("__thaw_aot_base_handle expects the object".into());
        };
        self.js_mark_handles_used();
        let object = self.compile_expr(object)?;
        Ok(self.builder.build_call(
            self.module.get_function("thaw_tjs_aot_base_handle").unwrap(),
            &[object.into()],
            "aot_base_handle",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap())
    }

    /// `__thaw_aot_constructed(object)`: whether `super()` has returned.
    pub(super) fn compile_aot_constructed(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [object] = args else {
            return Err("__thaw_aot_constructed expects the object".into());
        };
        self.js_mark_handles_used();
        let object = self.compile_expr(object)?;
        let flag = self.builder.build_call(
            self.module.get_function("thaw_tjs_aot_constructed").unwrap(),
            &[object.into()],
            "aot_constructed",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap().into_int_value();
        self.builder.build_int_compare(
            IntPredicate::NE, flag, self.context.i8_type().const_zero(), "aot_constructed_bool",
        ).map(Into::into).map_err(|error| error.to_string())
    }

    /// `__thaw_aot_mark_written(object, key)` / `__thaw_aot_is_written(object, key)`: the fields an override wrote
    /// while `super()` was still running (see `thaw_tjs_aot_written`).
    pub(super) fn compile_aot_written(
        &mut self,
        args: &[HirExpr],
        mark: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [object, key] = args else {
            return Err("__thaw_aot_*_written expects the object and the field key".into());
        };
        self.js_mark_handles_used();
        let object = self.compile_expr(object)?;
        let key = self.compile_expr(key)?;
        let flag = self.builder.build_call(
            self.module.get_function("thaw_tjs_aot_written").unwrap(),
            &[object.into(), key.into(), self.context.i8_type().const_int(u64::from(mark), false).into()],
            "aot_written",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap().into_int_value();
        self.builder.build_int_compare(
            IntPredicate::NE, flag, self.context.i8_type().const_zero(), "aot_written_bool",
        ).map(Into::into).map_err(|error| error.to_string())
    }

    /// Unpacks a `{handle, error}` host result: stores the error as the pending exception and branches to the
    /// handler when set; returns the handle.
    fn finish_handle_result(
        &mut self,
        result: StructValue<'ctx>,
        label: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let value = self.builder.build_extract_value(result, 0, &format!("{label}_handle"))
            .map_err(|error| error.to_string())?;
        let error = self.builder.build_extract_value(result, 1, &format!("{label}_error"))
            .map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

    fn compile_construct_dynamic_value_body(
        &mut self,
        constructor: BasicValueEnum<'ctx>,
        json_args: &HirExpr,
        derived: Option<(BasicValueEnum<'ctx>, BasicValueEnum<'ctx>)>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Arguments may carry live handles; encoding/decoding them needs the host operations.
        self.compile_register_js_callback_host_operations()?;
        let outer_compiling_js_dynamic_arguments = self.compiling_js_dynamic_arguments;
        self.compiling_js_dynamic_arguments = true;
        let json_args = self.compile_expr(json_args);
        self.compiling_js_dynamic_arguments = outer_compiling_js_dynamic_arguments;
        let json_args = json_args?;
        let text = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[json_args.into()],
                "constructor_args_json",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        let text = self.compile_check_json_stringify_error_with_cleanup(text, &[json_args])?;
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function(if derived.is_some() {
                        "thaw_tjs_construct_derived"
                    } else {
                        "thaw_tjs_construct_handle_graph_args_result"
                    })
                    .unwrap(),
                &match derived {
                    Some((new_target, aot)) => {
                        vec![constructor.into(), text.into(), new_target.into(), aot.into()]
                    }
                    None => vec![constructor.into(), text.into()],
                },
                "construct_dynamic_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "constructed_dynamic_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "construct_dynamic_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[text.into()],
                "destroy_constructor_args_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[json_args.into()],
                "destroy_constructor_args",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        Ok(value)
    }

}
