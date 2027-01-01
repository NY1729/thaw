impl<'ctx> HirCompiler<'ctx> {
    fn compile_json_named_call(
        &mut self,
        name: &str,
        args: &[HirExpr],
    ) -> Option<Result<BasicValueEnum<'ctx>, String>> {
        if name != "JSON.parse"
            && name != "JSON.stringify"
            && name != "__thaw_array_keys"
            && !name.starts_with("__thaw_json_")
        {
            return None;
        }

        Some(self.compile_json_call(name, args))
    }

    fn compile_json_call(
        &mut self,
        name: &str,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        match name {
            "__thaw_json_stringify_scope" => {
                let [value] = args else {
                    return Err("JSON.stringify scope expects one operand".into());
                };
                let outer = std::mem::replace(&mut self.encoding_stringify_errors, true);
                let result = self.compile_expr(value);
                self.encoding_stringify_errors = outer;
                return result;
            }
            "__thaw_json_decode_native_argument" => {
                let [HirExpr::TypedClosure(target, value)] = args else {
                    return Err("checked native argument requires a target type".into());
                };
                let outer = std::mem::replace(&mut self.validating_native_argument, true);
                let result = self.compile_expr(&HirExpr::JsonAsNative(value.clone(), target.clone()));
                self.validating_native_argument = outer;
                return result;
            }
            "JSON.parse" => {
                let [source] = args else {
                    return Err("JSON.parse expects one argument".into());
                };
                let source = self.compile_expr(source)?;
                let result = self.builder.build_call(
                    self.module.get_function("thaw_json_parse").unwrap(),
                    &[source.into()], "json_parse",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON.parse returned no value")?;
                let error = self.builder.build_call(
                    self.module.get_function("thaw_json_take_parse_error").unwrap(),
                    &[], "json_parse_error",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON parse status returned no value")?.into_int_value();
                let function = self.current_function();
                let invalid = self.context.append_basic_block(function, "json_parse_invalid");
                let valid = self.context.append_basic_block(function, "json_parse_valid");
                let failed = self.builder.build_int_compare(
                    IntPredicate::NE, error, self.context.i8_type().const_zero(), "json_parse_failed",
                ).map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(failed, invalid, valid)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(invalid);
                self.builder.build_call(
                    self.module.get_function("thaw_json_destroy").unwrap(),
                    &[result.into()], "discard_invalid_json",
                ).map_err(|error| error.to_string())?;
                let message = self.builder.build_call(
                    self.module.get_function("thaw_json_parse_error_message").unwrap(),
                    &[source.into()], "json_parse_error_message",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON parse message returned no value")?.into_pointer_value();
                self.compile_throw_builtin_error_with("SyntaxError", message)?;
                self.builder.position_at_end(valid);
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "JSON.stringify" => {
                // The `_public` variant omits/nulls a nested napi-
                // undefined sentinel the way real `JSON.stringify`
                // treats a real `undefined` -- safe here specifically
                // *because* this is the real, user-facing call, unlike
                // the internal argument/result marshaling paths that
                // still use the plain `thaw_json_stringify` and need the
                // sentinel preserved verbatim.
                let result = self.compile_single_arg_call(
                    "thaw_json_stringify_public",
                    args,
                    "JSON.stringify",
                )?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_stringify_plain" => {
                // no host or cycle error is possible for a plain tree
                let result = self.compile_single_arg_call(
                    "thaw_json_stringify_plain",
                    args,
                    "JSON.stringify plain",
                )?;
                return self.adopt_owned_string(result);
            }
            "__thaw_json_encode" => {
                let result = self.compile_single_arg_call(
                    "thaw_json_encode_public",
                    args,
                    "JSON encode",
                )?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_typeof" => {
                let value = self.compile_single_arg_call("thaw_json_typeof", args, "JSON typeof")?;
                return self.compile_check_json_host_error(value, None);
            }
            "__thaw_json_object_tag" => {
                let value = self.compile_single_arg_call("thaw_json_object_tag", args, "JSON object tag")?;
                let value = self.compile_check_json_host_error(value, None)?;
                return self.adopt_owned_string(value);
            }
            "__thaw_json_as_bigint_i64" => {
                let [json] = args else {
                    return Err("checked Json BigInt assertion expects one operand".into());
                };
                let json = self.compile_expr(json)?;
                return self.compile_json_as_bigint(json);
            }
            "__thaw_json_prototype_unrecorded" => {
                return self.compile_single_arg_call(
                    "thaw_json_prototype_unrecorded", args, "JSON prototype probe");
            }
            "__thaw_json_borrowed_handle_id" => {
                return self.compile_single_arg_call(
                    "thaw_json_borrowed_handle_id", args, "borrowed JSON handle");
            }
            "__thaw_json_receiver_bigint" => {
                let [value] = args else {
                    return Err("JSON bigint expects one operand".into());
                };
                let value = self.compile_expr(value)?;
                return self.compile_json_bigint(value);
            }
            "__thaw_json_box_number" => {
                return self.compile_single_arg_call("thaw_json_box_number", args, "JSON number box");
            }
            "__thaw_json_receiver_number" => {
                return self.compile_single_arg_call(
                    "thaw_json_receiver_number", args, "JSON number");
            }
            "__thaw_json_error_to_string" => {
                let result = self.compile_single_arg_call(
                    "thaw_json_error_to_string", args, "caught JSON toString")?;
                return self.adopt_owned_string(result);
            }
            "__thaw_json_error_stack" => {
                return self.compile_single_arg_call(
                    "thaw_json_error_stack", args, "caught JSON stack");
            }
            "__thaw_json_receiver_string" => {
                let result = self.compile_single_arg_call(
                    "thaw_json_receiver_string", args, "JSON string")?;
                let result = self.compile_check_json_host_error(result, Some("thaw_json_destroy"))?;
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "__thaw_json_receiver_bool" => {
                let [value] = args else {
                    return Err("JSON bool expects one argument".into());
                };
                let value = self.compile_expr(value)?.into_int_value();
                let value = self.builder.build_int_z_extend(
                    value, self.context.i8_type(), "json_receiver_bool_u8",
                ).map_err(|error| error.to_string())?;
                let result = self.builder.build_call(
                    self.module.get_function("thaw_json_receiver_bool").unwrap(),
                    &[value.into()], "json_receiver_bool",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON bool constructor returned no value")?;
                let result = self.compile_check_json_host_error(result, Some("thaw_json_destroy"))?;
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "__thaw_json_undefined" | "__thaw_json_null" => {
                if !args.is_empty() {
                    return Err(format!("{name} expects no arguments"));
                }
                let symbol = if name == "__thaw_json_undefined" {
                    "thaw_json_undefined"
                } else {
                    "thaw_json_null"
                };
                let result = self.builder.build_call(
                    self.module.get_function(symbol).unwrap(), &[], "json_receiver_constant",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON constant constructor returned no value")?;
                let result = self.compile_check_json_host_error(result, Some("thaw_json_destroy"))?;
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "__thaw_json_track_owned" => {
                let result = self.compile_single_arg_call(
                    "thaw_json_track_arena_owned_root", args, "owned catch JSON root",
                )?;
                return self.compile_check_json_host_error(result, None);
            }
            "__thaw_json_argument_array" => {
                let result = self.compile_owned_json_argument_array(args)?;
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "__thaw_json_is_date_shape" => {
                let [value] = args else {
                    return Err("__thaw_json_is_date_shape expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_date_shape").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_date_shape_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_date_shape did not return a value")?
                    .into_int_value();
                self.compile_check_json_host_error(value, None)?;
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_date_shape")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_buffer_shape" => {
                let [value] = args else {
                    return Err("__thaw_json_is_buffer_shape expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_buffer_shape").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_buffer_shape_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_buffer_shape did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        u8_val,
                        zero,
                        "json_is_buffer_shape",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_primitive_operand" => {
                let [value] = args else {
                    return Err("__thaw_json_is_primitive_operand expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_primitive_operand").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_primitive_operand_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_primitive_operand did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_primitive_operand")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_bytes" => {
                let [value] = args else {
                    return Err("__thaw_json_is_bytes expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_bytes").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_bytes_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_bytes did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_bytes")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_bytes_unusable" => {
                let [value] = args else {
                    return Err("__thaw_json_bytes_unusable expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_bytes_unusable").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_bytes_unusable_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_bytes_unusable did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_bytes_unusable")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_bigint" => {
                let [value] = args else {
                    return Err("__thaw_json_is_bigint expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_bigint").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_bigint_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_bigint did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_bigint")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_not_iterable" => {
                let [value] = args else {
                    return Err("__thaw_json_is_not_iterable expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_not_iterable").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_not_iterable_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_not_iterable did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_not_iterable")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_native_iterator" => {
                let [value] = args else {
                    return Err("__thaw_json_is_native_iterator expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_native_iterator").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_native_iterator_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_native_iterator did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_native_iterator")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_live_iterable" => {
                let [value] = args else {
                    return Err("__thaw_json_is_live_iterable expects one argument".into());
                };
                let value = self.compile_expr(value)?;
                let function = self.module.get_function("thaw_json_is_live_iterable").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into()], "json_is_live_iterable_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_live_iterable did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_live_iterable")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_date_timestamp" => {
                let [value] = args else { return Err("JSON date timestamp expects one argument".into()); };
                let value = self.compile_expr(value)?;
                let timestamp = self.builder.build_call(
                    self.module.get_function("thaw_json_date_timestamp").unwrap(),
                    &[value.into()], "JSON date timestamp",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON date timestamp returned no value")?;
                self.compile_check_json_host_error(value, None)?;
                return Ok(timestamp);
            }
            "__thaw_json_date_set_timestamp" => {
                let [receiver, timestamp] = args else {
                    return Err("JSON Date setter expects receiver and timestamp".into());
                };
                let receiver = self.compile_expr(receiver)?;
                let timestamp = self.compile_expr(timestamp)?;
                let result = self.builder.build_call(
                    self.module.get_function("thaw_json_date_set_timestamp").unwrap(),
                    &[receiver.into(), timestamp.into()], "JSON Date setter",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON Date setter returned no value")?;
                self.compile_check_json_host_error(receiver, None)?;
                return Ok(result);
            }
            "__thaw_json_has_wrapper_key" => {
                let [value, key] = args else {
                    return Err("__thaw_json_has_wrapper_key expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let function = self.module.get_function("thaw_json_has_wrapper_key").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into(), key.into()], "json_has_wrapper_key_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_has_wrapper_key did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_has_wrapper_key")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_error_instance" | "__thaw_json_mark_error_projection" => {
                let [value, key] = args else {
                    return Err("__thaw_json_is_error_instance expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let function = self.module.get_function(name.trim_start_matches("__")).unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into(), key.into()], "json_is_error_instance_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_error_instance did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_is_error_instance")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_capture_stack_trace" => {
                let [target, cut] = args else {
                    return Err("JSON capture stack trace expects a target and a cut name".into());
                };
                let (target, cut) = (self.compile_expr(target)?, self.compile_expr(cut)?);
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_capture_stack_trace").unwrap(),
                        &[target.into(), cut.into()],
                        "json_capture_stack_trace",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("JSON capture stack trace returned no value".into());
            }
            "__thaw_json_map_or_set_entries" => {
                return self.compile_single_arg_call(
                    "thaw_json_map_or_set_entries",
                    args,
                    "JSON map/set entries",
                )
            }
            "__thaw_json_for_of_values" => {
                return self.compile_single_arg_call("thaw_json_for_of_values", args, "for...of values")
            }
            "__thaw_json_map_or_set_keys" => {
                let result = self
                    .compile_single_arg_call("thaw_json_map_or_set_keys", args, "Map/Set keys")?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_json_map_or_set_values" => {
                let result = self
                    .compile_single_arg_call("thaw_json_map_or_set_values", args, "Map/Set values")?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_json_map_or_set_entries_view" => {
                let result = self
                    .compile_single_arg_call(
                        "thaw_json_map_or_set_entries_view",
                        args,
                        "Map/Set entries",
                    )?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_json_map_or_set_get" => {
                let [value, key] = args else {
                    return Err("__thaw_json_map_or_set_get expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let function = self.module.get_function("thaw_json_map_or_set_get").unwrap();
                return self
                    .builder
                    .build_call(function, &[value.into(), key.into()], "json_map_or_set_get")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_map_or_set_get did not return a value".into());
            }
            "__thaw_json_map_or_set_has" => {
                let [value, key] = args else {
                    return Err("__thaw_json_map_or_set_has expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let function = self.module.get_function("thaw_json_map_or_set_has").unwrap();
                let call = self
                    .builder
                    .build_call(function, &[value.into(), key.into()], "json_map_or_set_has_u8")
                    .map_err(|error| error.to_string())?;
                let u8_val = call
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_map_or_set_has did not return a value")?
                    .into_int_value();
                let zero = self.context.i8_type().const_int(0, false);
                return self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_map_or_set_has")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_map_or_set_set" => {
                let [value, key, new_value] = args else {
                    return Err("__thaw_json_map_or_set_set expects three arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let new_value = self.compile_expr(new_value)?;
                let function = self.module.get_function("thaw_json_map_or_set_set").unwrap();
                return self
                    .builder
                    .build_call(
                        function,
                        &[value.into(), key.into(), new_value.into()],
                        "json_map_or_set_set",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_map_or_set_set did not return a value".into());
            }
            "__thaw_json_map_or_set_add" => {
                let [value, element] = args else {
                    return Err("__thaw_json_map_or_set_add expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let element = self.compile_expr(element)?;
                let function = self.module.get_function("thaw_json_map_or_set_add").unwrap();
                return self
                    .builder
                    .build_call(function, &[value.into(), element.into()], "json_map_or_set_add")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_map_or_set_add did not return a value".into());
            }
            "__thaw_json_map_or_set_delete" => {
                let [value, key] = args else {
                    return Err("__thaw_json_map_or_set_delete expects two arguments".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let function = self.module.get_function("thaw_json_map_or_set_delete").unwrap();
                return self
                    .builder
                    .build_call(function, &[value.into(), key.into()], "json_map_or_set_delete")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_map_or_set_delete did not return a value".into());
            }
            "__thaw_json_map_or_set_clear" => {
                return self.compile_single_arg_call(
                    "thaw_json_map_or_set_clear",
                    args,
                    "Map/Set clear",
                )
            }
            "__thaw_json_stringify_number_space" => {
                let [value, space] = args else {
                    return Err("JSON.stringify expects value and number space".into());
                };
                let value = self.compile_expr(value)?;
                let space = self.compile_expr(space)?;
                let result = self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_json_stringify_number_space")
                            .unwrap(),
                        &[value.into(), space.into()],
                        "json_stringify_number_space",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| String::from("JSON.stringify returned no value"))?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_stringify_string_space" => {
                let [value, space] = args else {
                    return Err("JSON.stringify expects value and string space".into());
                };
                let value = self.compile_expr(value)?;
                let space = self.compile_expr(space)?;
                let result = self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_json_stringify_string_space")
                            .unwrap(),
                        &[value.into(), space.into()],
                        "json_stringify_string_space",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| String::from("JSON.stringify returned no value"))?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_stringify_keys" => {
                let [value, keys] = args else {
                    return Err("JSON.stringify expects value and replacer keys".into());
                };
                let value = self.compile_expr(value)?;
                let keys_handle = self.compile_expr(keys)?.into_pointer_value();
                let keys = self.compile_array_data(keys_handle)?;
                let presence = self.compile_array_presence(keys_handle)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_stringify_keys").unwrap(),
                        &[value.into(), keys.into(), presence.into()],
                        "json_stringify_keys",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| String::from("JSON.stringify returned no value"))?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_stringify_keys_number_space"
            | "__thaw_json_stringify_keys_string_space" => {
                let [value, keys, space] = args else {
                    return Err("JSON.stringify expects value, replacer keys and space".into());
                };
                let value = self.compile_expr(value)?;
                let keys_handle = self.compile_expr(keys)?.into_pointer_value();
                let keys = self.compile_array_data(keys_handle)?;
                let presence = self.compile_array_presence(keys_handle)?;
                let space = self.compile_expr(space)?;
                let result = self
                    .builder
                    .build_call(
                        self.module
                            .get_function(name.trim_start_matches("__"))
                            .unwrap(),
                        &[value.into(), keys.into(), presence.into(), space.into()],
                        "json_stringify_keys_space",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| String::from("JSON.stringify returned no value"))?;
                return self.compile_json_text_result(result);
            }
            "__thaw_json_array_join" => {
                let [value, separator] = args else {
                    return Err("Array.join expects a value and separator".to_string());
                };
                let value = self.compile_expr(value)?;
                let separator = self.compile_expr(separator)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_array_join").unwrap(),
                        &[value.into(), separator.into()],
                        "json_array_join",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_array_join returned no value".to_string())?;
                return self.adopt_owned_string(result);
            }
            "__thaw_json_is_plain" => {
                let [value] = args else {
                    return Err("plain-tree check expects one operand".to_string());
                };
                let value = self.compile_expr(value)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_is_plain_tree").unwrap(),
                        &[value.into()],
                        "json_is_plain",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_plain_tree returned no value")?
                    .into_int_value();
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "json_plain_tree",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_array" => {
                let [value] = args else {
                    return Err("Array.isArray expects one operand".to_string());
                };
                let value = self.compile_expr(value)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_is_array").unwrap(),
                        &[value.into()],
                        "json_is_array",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_array returned no value")?
                    .into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "array_is_array",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            // `x instanceof Object` of an `any` value: an object, array or function (not null or a primitive).
            "__thaw_json_is_object_like" | "__thaw_json_instanceof_object" => {
                let [value] = args else {
                    return Err("`instanceof Object` expects one operand".to_string());
                };
                let value = self.compile_expr(value)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function(name.trim_start_matches("__")).unwrap(),
                        &[value.into()],
                        "json_is_object_like",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_object_like returned no value")?
                    .into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "instanceof_object",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_is_buffer" => {
                let [value] = args else {
                    return Err("Buffer.isBuffer expects one operand".to_string());
                };
                let value = self.compile_expr(value)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_is_buffer").unwrap(),
                        &[value.into()],
                        "json_is_buffer",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_is_buffer returned no value")?
                    .into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "buffer_is_buffer",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_brand_wrapper" => {
                return self.compile_single_arg_call("thaw_json_brand_wrapper", args, "JSON wrapper brand");
            }
            "__thaw_json_worker_encode" | "__thaw_json_worker_decode" => {
                let [value] = args else {
                    return Err(format!("`{name}` expects one operand"));
                };
                let value = self.compile_expr(value)?;
                let runtime = if name == "__thaw_json_worker_encode" { "thaw_worker_encode" } else { "thaw_json_graph_decode" };
                return self
                    .builder
                    .build_call(self.module.get_function(runtime).unwrap(), &[value.into()], "worker_codec")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("`{name}` returned no value"));
            }
            "__thaw_json_from_bytes" => {
                let [source] = args else {
                    return Err("`__thaw_json_from_bytes` expects one operand".into());
                };
                let BasicValueEnum::PointerValue(handle) = self.compile_expr(source)? else {
                    return Err("`__thaw_json_from_bytes` expects a byte buffer".into());
                };
                let record = self.compile_array_data(handle)?;
                return self
                    .builder
                    .build_call(self.module.get_function("thaw_json_from_bytes").unwrap(), &[record.into()], "json_from_bytes")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_from_bytes returned no value".into());
            }
            "__thaw_json_from_typed" => {
                let [source, kind] = args else {
                    return Err("`__thaw_json_from_typed` expects a typed array and a kind".into());
                };
                let BasicValueEnum::PointerValue(handle) = self.compile_expr(source)? else {
                    return Err("`__thaw_json_from_typed` expects a typed array".into());
                };
                let record = self.compile_array_data(handle)?;
                let kind = self.compile_expr(kind)?;
                return self
                    .builder
                    .build_call(self.module.get_function("thaw_json_from_typed").unwrap(), &[record.into(), kind.into()], "json_from_typed")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_from_typed returned no value".into());
            }
            "__thaw_json_as_typed" => {
                let [json, kind] = args else {
                    return Err("`__thaw_json_as_typed` expects a value and a kind".into());
                };
                let json = self.compile_expr(json)?;
                let kind = self.compile_expr(kind)?;
                let record = self
                    .builder
                    .build_call(self.module.get_function("thaw_json_as_typed").unwrap(), &[json.into(), kind.into()], "json_as_typed")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_as_typed returned no value")?
                    .into_pointer_value();
                let missing = self.builder.build_is_null(record, "typed_missing").map_err(|error| error.to_string())?;
                let function = self.current_function();
                let error_bb = self.context.append_basic_block(function, "typed_view_error");
                let continue_bb = self.context.append_basic_block(function, "typed_view_ok");
                self.builder.build_conditional_branch(missing, error_bb, continue_bb).map_err(|error| error.to_string())?;
                self.builder.position_at_end(error_bb);
                self.compile_throw_builtin_error("TypeError", "Value is not a typed array of the declared kind that can be viewed without a copy")?;
                self.builder.position_at_end(continue_bb);
                return Ok(self.compile_array_wrap(record)?.into());
            }
            "__thaw_json_as_bytes" => {
                // The next `JsonAsNative` array decode aliases a `Bytes` source instead of copying.
                let [decode] = args else {
                    return Err("`__thaw_json_as_bytes` expects one operand".into());
                };
                self.json_array_as_bytes = true;
                let result = self.compile_expr(decode);
                self.json_array_as_bytes = false;
                return result;
            }
            "__thaw_json_clone" => {
                let result = self.compile_single_arg_call(
                    "thaw_json_structured_clone",
                    args,
                    "structuredClone",
                )?;
                let result = self.compile_check_json_host_error(result, Some("thaw_json_destroy"))?;
                self.mark_fresh_owned_json_result(result)?;
                return Ok(result);
            }
            "__thaw_json_set_prototype" => {
                let [object, prototype] = args else {
                    return Err("__thaw_json_set_prototype expects two operands".into());
                };
                let object = self.compile_expr(object)?;
                let prototype = self.compile_expr(prototype)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_set_prototype").unwrap(),
                        &[object.into(), prototype.into()],
                        "json_set_prototype",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_set_prototype returned no value")?;
                let error = self.builder.build_call(
                    self.module.get_function("thaw_json_take_prototype_error").unwrap(),
                    &[], "json_prototype_error",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON prototype error status returned no value")?.into_int_value();
                let function = self.current_function();
                let invalid = self.context.append_basic_block(function, "json_prototype_invalid");
                let valid = self.context.append_basic_block(function, "json_prototype_valid");
                let failed = self.builder.build_int_compare(
                    IntPredicate::NE, error, self.context.i8_type().const_zero(), "json_prototype_failed",
                ).map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(failed, invalid, valid)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(invalid);
                self.compile_throw_type_error("Invalid prototype")?;
                self.builder.position_at_end(valid);
                return Ok(result);
            }
            "__thaw_json_get_prototype" => {
                self.compile_register_js_callback_host_operations()?;
                let result = self.compile_single_arg_call(
                    name.trim_start_matches("__"),
                    args,
                    "Object.getPrototypeOf",
                )?;
                self.compile_check_json_host_error(result, Some("thaw_json_destroy"))?;
                return Ok(result);
            }
            "__thaw_json_get_mut" => {
                let [object, key] = args else {
                    return Err("__thaw_json_get_mut expects two operands".into());
                };
                let object = self.compile_expr(object)?;
                let key = self.compile_expr(key)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_get_mut").unwrap(),
                        &[object.into(), key.into()],
                        "json_get_mut",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_get_mut returned no value".to_string());
            }
            "__thaw_json_index_get_mut" => {
                let [object, index] = args else {
                    return Err("__thaw_json_index_get_mut expects two operands".into());
                };
                let object = self.compile_expr(object)?;
                let index = self.compile_expr(index)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_index_get_mut").unwrap(),
                        &[object.into(), index.into()],
                        "json_index_get_mut",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_index_get_mut returned no value".to_string());
            }
            "__thaw_json_keys" | "__thaw_json_for_in_keys" | "__thaw_json_own_keys"
            | "__thaw_json_own_symbols" => {
                return self.compile_json_enumeration(name.trim_start_matches("__"), args);
            }
            "__thaw_array_keys" => {
                let [array, include_length] = args else {
                    return Err("array keys expects an array and length flag".into());
                };
                let handle = self.compile_expr(array)?.into_pointer_value();
                let include_length = self.compile_expr(include_length)?.into_int_value();
                let array = self.compile_array_data(handle)?;
                let presence = self.compile_array_presence(handle)?;
                let include_length = self.builder.build_int_z_extend(
                    include_length, self.context.i8_type(), "array_keys_include_length",
                ).map_err(|error| error.to_string())?;
                let result = self.builder.build_call(
                    self.module.get_function("thaw_array_keys").unwrap(),
                    &[array.into(), presence.into(), include_length.into()],
                    "array_keys",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("array keys returned no value")?.into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_json_values" => {
                return self.compile_json_enumeration("thaw_json_values", args);
            }
            "__thaw_json_number_values"
            | "__thaw_json_string_values"
            | "__thaw_json_bool_values" => {
                return self.compile_json_enumeration(name.trim_start_matches("__"), args);
            }
            "__thaw_json_entries" => {
                return self.compile_json_enumeration("thaw_json_entries", args);
            }
            "__thaw_json_number_entries"
            | "__thaw_json_string_entries"
            | "__thaw_json_bool_entries" => {
                return self.compile_json_enumeration(name.trim_start_matches("__"), args);
            }
            "__thaw_json_object_from_number_entries"
            | "__thaw_json_object_from_string_entries"
            | "__thaw_json_object_from_bool_entries"
            | "__thaw_json_object_from_json_entries" => {
                let [entries] = args else {
                    return Err("Object.fromEntries expects one argument".into());
                };
                let handle = self.compile_expr(entries)?.into_pointer_value();
                let buffer = self.compile_array_data(handle)?;
                let presence = self.compile_array_presence(handle)?;
                let result = self.builder.build_call(
                    self.module.get_function(name.trim_start_matches("__")).unwrap(),
                    &[buffer.into(), presence.into()], "object_from_entries",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("Object.fromEntries returned no value")?;
                let error = self.builder.build_call(
                    self.module.get_function("thaw_json_take_from_entries_error").unwrap(),
                    &[], "object_from_entries_error",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("Object.fromEntries error status returned no value")?.into_int_value();
                let function = self.current_function();
                let invalid = self.context.append_basic_block(function, "object_from_entries_invalid");
                let valid = self.context.append_basic_block(function, "object_from_entries_valid");
                let failed = self.builder.build_int_compare(
                    IntPredicate::NE, error, self.context.i8_type().const_zero(), "object_from_entries_failed",
                ).map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(failed, invalid, valid)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(invalid);
                self.compile_throw_type_error("Iterator value is not an entry object")?;
                self.builder.position_at_end(valid);
                return Ok(result);
            }
            "__thaw_json_object_assign" => {
                let [target, source] = args else {
                    return Err("Object.assign expects two internal operands".into());
                };
                let target = self.compile_expr(target)?;
                let source = self.compile_expr(source)?;
                self.compile_guard_json_non_nullish(target, "Cannot convert undefined or null to object")?;
                let assigned = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_object_assign").unwrap(),
                        &[target.into(), source.into()],
                        "object_assign",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("Object.assign returned no value")?;
                self.compile_check_json_host_error(assigned, None)?;
                let error = self.builder.build_call(
                    self.module.get_function("thaw_json_take_assign_error").unwrap(),
                    &[], "object_assign_error",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("Object.assign error status returned no value")?.into_int_value();
                let function = self.current_function();
                let blocked = self.context.append_basic_block(function, "object_assign_blocked");
                let allowed = self.context.append_basic_block(function, "object_assign_allowed");
                let failed = self.builder.build_int_compare(
                    IntPredicate::NE, error, self.context.i8_type().const_zero(), "object_assign_failed",
                ).map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(failed, blocked, allowed)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(blocked);
                self.compile_throw_type_error("Cannot assign to read only or non-extensible object")?;
                self.builder.position_at_end(allowed);
                return Ok(assigned);
            }
            "__thaw_json_array_pop" | "__thaw_json_array_shift" => {
                let [target] = args else {
                    return Err("array pop/shift expects one operand".into());
                };
                let symbol = if name == "__thaw_json_array_pop" {
                    "thaw_json_array_pop"
                } else {
                    "thaw_json_array_shift"
                };
                let target = self.compile_expr(target)?;
                return self
                    .builder
                    .build_call(self.module.get_function(symbol).unwrap(), &[target.into()], "json_array_pop_shift")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{symbol} returned no value"));
            }
            "__thaw_json_array_at" | "__thaw_json_array_slice_range" => {
                let symbol = &name[2..];
                let mut operands = Vec::with_capacity(args.len());
                for argument in args {
                    operands.push(self.compile_expr(argument)?.into());
                }
                return self
                    .builder
                    .build_call(self.module.get_function(symbol).unwrap(), &operands, "json_array_read")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{symbol} returned no value"));
            }
            "__thaw_json_array_push" => {
                // `array.push(value)` on a plain Json array, in place: no decode of the array to a native copy and
                // no write-back; the result is the new length
                let [target, value] = args else {
                    return Err("array push expects two operands".into());
                };
                let target = self.compile_expr(target)?;
                let mut value = self.compile_expr(value)?;
                // a Json slot may hold a live JsValue handle (an i64), as for the elements of the copy-and-write-back path
                if value.is_int_value() {
                    value = self.compile_dynamic_value_placeholder_unchecked(value)?;
                }
                // a null Json pointer is an `undefined` element: it is stored, not skipped (`push_json` skips null)
                let pointer = value.into_pointer_value();
                let is_null = self
                    .builder
                    .build_is_null(pointer, "json_array_push_value_is_null")
                    .map_err(|error| error.to_string())?;
                let function = self.current_function();
                let from = self.builder.get_insert_block().ok_or("array push has no insert block")?;
                let undefined_block = self.context.append_basic_block(function, "json_array_push_undefined");
                let joined = self.context.append_basic_block(function, "json_array_push_value");
                self.builder
                    .build_conditional_branch(is_null, undefined_block, joined)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(undefined_block);
                let undefined = self
                    .builder
                    .build_call(self.module.get_function("thaw_json_undefined").unwrap(), &[], "json_array_push_undefined_value")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_undefined returned no value")?;
                self.builder
                    .build_unconditional_branch(joined)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(joined);
                let phi = self
                    .builder
                    .build_phi(pointer.get_type(), "json_array_push_stored")
                    .map_err(|error| error.to_string())?;
                phi.add_incoming(&[(&pointer, from), (&undefined.into_pointer_value(), undefined_block)]);
                let value = phi.as_basic_value();
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_array_push_json").unwrap(),
                        &[target.into(), value.into()],
                        "json_array_push",
                    )
                    .map_err(|error| error.to_string())?;
                let length = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_array_length").unwrap(),
                        &[target.into()],
                        "json_array_push_length",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_array_length returned no value")?
                    .into_int_value();
                return self
                    .builder
                    .build_signed_int_to_float(length, self.context.f64_type(), "json_array_push_length_f64")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_array_assign" => {
                let [target, source] = args else {
                    return Err("array write-back expects two operands".into());
                };
                let target = self.compile_expr(target)?;
                let source = self.compile_expr(source)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_array_assign").unwrap(),
                        &[target.into(), source.into()],
                        "json_array_assign",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_array_assign returned no value".into());
            }
            "__thaw_json_array_slice" => {
                let [value, start] = args else {
                    return Err("dynamic array rest expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let start = self.compile_expr(start)?.into_float_value();
                let start = self
                    .builder
                    .build_float_to_signed_int(
                        start,
                        self.context.i64_type(),
                        "json_array_slice_start",
                    )
                    .map_err(|error| error.to_string())?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_array_slice").unwrap(),
                        &[value.into(), start.into()],
                        "json_array_slice",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_array_slice returned no value".to_string())?;
                return self.compile_check_json_host_error(result, Some("thaw_json_destroy"));
            }
            "__thaw_json_quote" => {
                let result = self.compile_single_arg_call("thaw_json_quote", args, "JSON quote")?;
                return self.adopt_owned_string(result);
            }
            "__thaw_json_scalar_array" => {
                let [array, kind] = args else {
                    return Err("JSON scalar array expects an array and a kind".to_string());
                };
                let handle = self.compile_expr(array)?.into_pointer_value();
                let data = self.compile_array_data(handle)?;
                let presence = self.compile_array_presence(handle)?;
                let kind = self.compile_expr(kind)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_scalar_array").unwrap(),
                        &[data.into(), presence.into(), kind.into()],
                        "json_scalar_array",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_scalar_array returned no value")?;
                return self.adopt_owned_string(result);
            }
            "__thaw_json_peek_number" => {
                return self.compile_single_arg_call("thaw_json_peek_number", args, "JSON number peek");
            }
            "__thaw_json_meta_unused" => {
                let used = self.object_meta_used()?;
                return self
                    .builder
                    .build_not(used, "object_meta_unused")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_release" => {
                let [value] = args else {
                    return Err("releasing a JSON value expects one operand".to_string());
                };
                let value = self.compile_expr(value)?;
                self.builder
                    .build_call(self.module.get_function("thaw_json_destroy").unwrap(), &[value.into()], "")
                    .map_err(|error| error.to_string())?;
                return Ok(self.context.i8_type().const_zero().into());
            }
            "__thaw_json_own_number" | "__thaw_json_field_length" | "__thaw_json_element_number" => {
                let mut operands = args
                    .iter()
                    .map(|arg| self.compile_expr(arg).map(BasicMetadataValueEnum::from))
                    .collect::<Result<Vec<_>, _>>()?;
                // the length of a literal key saves measuring it on every read; `u64::MAX` for a computed one
                let length = match args.last() {
                    Some(HirExpr::Lit(HirLit::Str(key))) => key.len() as u64,
                    _ => u64::MAX,
                };
                operands.push(self.context.i64_type().const_int(length, false).into());
                return self
                    .builder
                    .build_call(self.module.get_function(&name[2..]).unwrap(), &operands, "json_own_number")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_own_number returned no value".to_string());
            }
            "__thaw_json_has_own" | "__thaw_json_property_is_enumerable" => {
                let predicate = if name == "__thaw_json_property_is_enumerable" {
                    "thaw_json_property_is_enumerable"
                } else {
                    "thaw_json_has_own"
                };
                let [value, key] = args else {
                    return Err("Object.hasOwn expects two operands".to_string());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                self.compile_guard_json_non_nullish(value, "Cannot convert undefined or null to object")?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function(predicate).unwrap(),
                        &[value.into(), key.into()],
                        "json_has_own",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_has_own returned no value")?
                    .into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "json_has_own_bool",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_json_has" => {
                let [value, key] = args else {
                    return Err("JSON has expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                self.compile_guard_json_non_nullish(value, "Cannot use 'in' with undefined or null")?;
                let result = self.builder.build_call(
                    self.module.get_function("thaw_json_has").unwrap(),
                    &[value.into(), key.into()], "json_has",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("JSON has returned no value")?.into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self.builder.build_int_compare(
                    IntPredicate::NE, result, self.context.i8_type().const_zero(), "json_has_bool",
                ).map(Into::into).map_err(|error| error.to_string());
            }
            "__thaw_json_object_delete_reflect" => {
                let [value, key] = args else {
                    return Err("Reflect.deleteProperty expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let key = self.compile_expr(key)?;
                let is_object = self.builder.build_call(
                    self.module.get_function("thaw_json_is_object_like").unwrap(),
                    &[value.into()], "json_reflect_receiver_object",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("Reflect.deleteProperty receiver check returned no value")?.into_int_value();
                let function = self.current_function();
                let invalid = self.context.append_basic_block(function, "json_reflect_receiver_invalid");
                let valid = self.context.append_basic_block(function, "json_reflect_receiver_valid");
                let is_object = self.builder.build_int_compare(
                    IntPredicate::NE, is_object, self.context.i8_type().const_zero(), "json_reflect_is_object",
                ).map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(is_object, valid, invalid)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(invalid);
                self.compile_throw_type_error("Reflect.deleteProperty requires an object")?;
                self.builder.position_at_end(valid);
                let result = self.builder.build_call(
                    self.module.get_function("thaw_json_object_delete").unwrap(),
                    &[value.into(), key.into()], "json_reflect_delete",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("Reflect.deleteProperty returned no value")?.into_int_value();
                self.compile_check_json_host_error(result.into(), None)?;
                return self.builder.build_int_compare(
                    IntPredicate::NE, result, self.context.i8_type().const_zero(), "json_reflect_deleted",
                ).map(Into::into).map_err(|error| error.to_string());
            }
            "__thaw_json_is_null" => {
                return self.compile_i8_predicate_call(
                    "thaw_json_is_null",
                    args,
                    "json_is_null",
                );
            }
            "__thaw_json_is_nullish" => {
                return self.compile_i8_predicate_call(
                    "thaw_json_is_nullish",
                    args,
                    "json_is_nullish",
                );
            }
            "__thaw_json_is_undefined" => {
                let [value] = args else {
                    return Err("JSON undefined check expects one operand".into());
                };
                let value = self.compile_expr(value)?;
                return self.compile_json_is_napi_undefined(value).map(Into::into);
            }
            "__thaw_json_object_is"
            | "__thaw_json_object_is_number"
            | "__thaw_json_object_is_string"
            | "__thaw_json_object_is_bool" => {
                let runtime = name.trim_start_matches("__thaw_");
                return self.compile_i8_predicate_call(
                    &format!("thaw_{runtime}"),
                    args,
                    "json_object_is",
                );
            }
            _ => {}
        }
        unreachable!("JSON call name was checked before dispatch")
    }

    /// Turns an owned string a runtime call returned into an arena string that generated code may
    /// keep (null stays null).
    pub(super) fn adopt_owned_string(
        &mut self,
        owned: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_adopt").unwrap(),
                &[owned.into()],
                "adopted_string",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_cstring_adopt returned no value".to_string())
    }

    /// The text of a user-visible `JSON.stringify`.
    fn compile_json_text_result(
        &mut self,
        result: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let text = self.compile_check_json_stringify_error(result)?;
        self.adopt_owned_string(text)
    }

    fn compile_check_json_stringify_error(
        &mut self,
        result: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_check_json_stringify_error_with_cleanup(result, &[])
    }

    fn compile_check_json_stringify_error_with_cleanup(
        &mut self,
        result: BasicValueEnum<'ctx>,
        cleanup: &[BasicValueEnum<'ctx>],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_check_json_stringify_error_with_inputs(result, cleanup, &[])
    }

    fn compile_check_json_stringify_error_with_inputs(
        &mut self,
        result: BasicValueEnum<'ctx>,
        cleanup: &[BasicValueEnum<'ctx>],
        graph_strings: &[BasicValueEnum<'ctx>],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_check_json_stringify_error_with_inputs_and_handles(
            result, cleanup, graph_strings, &[], &[],
        )
    }

    pub(super) fn compile_check_json_stringify_error_with_inputs_and_handles(
        &mut self,
        result: BasicValueEnum<'ctx>,
        cleanup: &[BasicValueEnum<'ctx>],
        graph_strings: &[BasicValueEnum<'ctx>],
        handles: &[PointerValue<'ctx>],
        direct_handles: &[IntValue<'ctx>],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_check_json_stringify_error_inner(
            result, cleanup, graph_strings, handles, direct_handles, false,
        )
    }

    pub(super) fn compile_check_json_graph_result_error(
        &mut self,
        result: BasicValueEnum<'ctx>,
        cleanup: &[BasicValueEnum<'ctx>],
        handles: &[PointerValue<'ctx>],
        direct_handles: &[IntValue<'ctx>],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_check_json_stringify_error_inner(
            result, cleanup, &[], handles, direct_handles, true,
        )
    }

    fn compile_check_json_stringify_error_inner(
        &mut self,
        result: BasicValueEnum<'ctx>,
        cleanup: &[BasicValueEnum<'ctx>],
        graph_strings: &[BasicValueEnum<'ctx>],
        handles: &[PointerValue<'ctx>],
        direct_handles: &[IntValue<'ctx>],
        graph_result: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let error = self.builder.build_call(
            self.module.get_function("thaw_json_take_stringify_error").unwrap(),
            &[], "json_stringify_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON stringify status returned no value")?.into_int_value();
        let function = self.current_function();
        let invalid = self.context.append_basic_block(function, "json_stringify_invalid");
        let valid = self.context.append_basic_block(function, "json_stringify_valid");
        let failed = self.builder.build_int_compare(
            IntPredicate::NE, error, self.context.i8_type().const_zero(), "json_stringify_failed",
        ).map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(failed, invalid, valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(invalid);
        if graph_result {
            self.builder.build_call(
                self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                &[result.into()], "release_failed_graph_result_grant",
            ).map_err(|error| error.to_string())?;
        }
        self.builder.build_call(
            self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[result.into()], "discard_cyclic_json",
        ).map_err(|error| error.to_string())?;
        for value in cleanup {
            self.builder.build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[(*value).into()], "destroy_cyclic_json_input",
            ).map_err(|error| error.to_string())?;
        }
        for string in graph_strings {
            self.builder.build_call(
                self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                &[(*string).into()], "release_unsent_graph_leases",
            ).map_err(|error| error.to_string())?;
            self.builder.build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[(*string).into()], "destroy_cyclic_json_input_string",
            ).map_err(|error| error.to_string())?;
        }
        for handle_array in handles {
            self.builder.build_call(self.module.get_function("thaw_tjs_release_native_handle_array").unwrap(),
                &[(*handle_array).into()], "release_failed_projection_callbacks")
                .map_err(|error| error.to_string())?;
        }
        for handle in direct_handles {
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[(*handle).into()], "release_failed_projection_builder")
                .map_err(|error| error.to_string())?;
        }
        self.release_live_native_projection_ledgers_before_throw()?;
        let message = self.builder.build_call(
            self.module.get_function("thaw_json_stringify_error_message").unwrap(),
            &[], "json_stringify_error_message",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON stringify message returned no value")?.into_pointer_value();
        self.compile_throw_builtin_error_with("TypeError", message)?;
        self.builder.position_at_end(valid);
        let host_error = self.builder.build_call(
            self.module.get_function("thaw_json_take_host_error").unwrap(),
            &[], "json_stringify_host_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON host error query returned no value")?.into_pointer_value();
        let host_failed = self.context.append_basic_block(function, "json_stringify_host_failed");
        let host_valid = self.context.append_basic_block(function, "json_stringify_host_valid");
        let has_host_error = self.builder.build_is_not_null(host_error, "json_stringify_host_failed")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(has_host_error, host_failed, host_valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(host_failed);
        if graph_result {
            self.builder.build_call(
                self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                &[result.into()], "release_failed_graph_result_grant",
            ).map_err(|error| error.to_string())?;
        }
        self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[result.into()], "discard_failed_host_stringify")
            .map_err(|error| error.to_string())?;
        for value in cleanup {
            self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                &[(*value).into()], "destroy_failed_host_stringify_input")
                .map_err(|error| error.to_string())?;
        }
        for string in graph_strings {
            self.builder.build_call(self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                &[(*string).into()], "release_failed_host_graph_leases")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[(*string).into()], "destroy_failed_host_stringify_string")
                .map_err(|error| error.to_string())?;
        }
        for handle_array in handles {
            self.builder.build_call(self.module.get_function("thaw_tjs_release_native_handle_array").unwrap(),
                &[(*handle_array).into()], "release_failed_projection_callbacks")
                .map_err(|error| error.to_string())?;
        }
        for handle in direct_handles {
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[(*handle).into()], "release_failed_projection_builder")
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_store(self.pending_exception().as_pointer_value(), host_error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(host_error)?;
        self.branch_on_pending_exception()?;
        self.builder.build_unconditional_branch(host_valid).map_err(|error| error.to_string())?;
        self.builder.position_at_end(host_valid);
        Ok(result)
    }

    // Callback adapters return framed failures to the host instead of using
    // their caller's pending-exception slot.
    fn compile_check_json_stringify_callback_result(
        &mut self,
        result: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let error = self.builder.build_call(
            self.module.get_function("thaw_json_take_stringify_error").unwrap(),
            &[], "callback_stringify_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("callback stringify status returned no value")?.into_int_value();
        let function = self.current_function();
        let invalid = self.context.append_basic_block(function, "callback_stringify_invalid");
        let valid = self.context.append_basic_block(function, "callback_stringify_valid");
        let failed = self.builder.build_int_compare(
            IntPredicate::NE, error, self.context.i8_type().const_zero(), "callback_stringify_failed",
        ).map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(failed, invalid, valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(invalid);
        self.builder.build_call(
            self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[result.into()], "discard_cyclic_callback_json",
        ).map_err(|error| error.to_string())?;
        let message = self.intern_string(
            "\u{1}TypeError\u{1}Converting circular structure to JSON",
            "cyclic_callback_type_error",
        ).map_err(|error| error.to_string())?;
        let framed = self.builder.build_call(
            self.module.get_function("thaw_json_callback_error").unwrap(),
            &[message.as_pointer_value().into()], "cyclic_callback_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("callback error framing returned no value")?;
        self.builder.build_return(Some(&framed)).map_err(|error| error.to_string())?;
        self.builder.position_at_end(valid);
        let host_error = self.builder.build_call(
            self.module.get_function("thaw_json_take_host_error").unwrap(),
            &[], "callback_stringify_host_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("callback host error query returned no value")?.into_pointer_value();
        let host_failed = self.context.append_basic_block(function, "callback_host_failed");
        let host_valid = self.context.append_basic_block(function, "callback_host_valid");
        let has_host_error = self.builder.build_is_not_null(host_error, "callback_has_host_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(has_host_error, host_failed, host_valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(host_failed);
        self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[result.into()], "discard_failed_host_callback_json")
            .map_err(|error| error.to_string())?;
        let framed = self.builder.build_call(
            self.module.get_function("thaw_json_callback_error").unwrap(),
            &[host_error.into()], "callback_host_error_result",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("callback error framing returned no value")?;
        self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[host_error.into()], "destroy_host_callback_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_return(Some(&framed)).map_err(|error| error.to_string())?;
        self.builder.position_at_end(host_valid);
        Ok(result)
    }

    fn compile_guard_json_non_nullish(
        &mut self,
        value: BasicValueEnum<'ctx>,
        message: &str,
    ) -> Result<(), String> {
        self.compile_guard_json_non_nullish_with(value, message, None)
    }

    /// Throws V8's `Cannot read|set properties of null|undefined (reading|setting 'key')` when `value`
    /// is nullish; `key` is the NUL-terminated property key and `setting` picks the verb.
    fn compile_guard_json_nullish_access(
        &mut self,
        value: BasicValueEnum<'ctx>,
        key: PointerValue<'ctx>,
        setting: bool,
    ) -> Result<(), String> {
        self.compile_guard_json_non_nullish_with(value, "", Some((key.into(), setting)))
    }

    fn compile_guard_json_non_nullish_with(
        &mut self,
        value: BasicValueEnum<'ctx>,
        message: &str,
        // the key is its text, or a number to make the text of
        access: Option<(BasicValueEnum<'ctx>, bool)>,
    ) -> Result<(), String> {
        let nullish = self.builder.build_call(
            self.module.get_function("thaw_json_is_nullish").unwrap(),
            &[value.into()], "json_receiver_nullish",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON nullish check returned no value")?.into_int_value();
        let function = self.current_function();
        let invalid = self.context.append_basic_block(function, "json_receiver_invalid");
        let valid = self.context.append_basic_block(function, "json_receiver_valid");
        let is_nullish = self.builder.build_int_compare(
            IntPredicate::NE, nullish, self.context.i8_type().const_zero(), "json_is_nullish",
        ).map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(is_nullish, invalid, valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(invalid);
        match access {
            Some((key, setting)) => {
                let key = if key.is_float_value() {
                    self.builder.build_call(
                        self.module.get_function("thaw_number_to_string").unwrap(),
                        &[key.into()], "json_index_key",
                    ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                        .ok_or("thaw_number_to_string returned no value")?
                } else {
                    key
                };
                let text = self.builder.build_call(
                    self.module.get_function("thaw_json_nullish_access_message").unwrap(),
                    &[value.into(), key.into(), self.context.i8_type().const_int(u64::from(setting), false).into()],
                    "json_nullish_access_message",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("nullish access message returned no value")?.into_pointer_value();
                self.compile_throw_builtin_error_with("TypeError", text)?;
            }
            None => self.compile_throw_type_error(message)?,
        }
        self.builder.position_at_end(valid);
        Ok(())
    }

    fn compile_json_enumeration(
        &mut self,
        runtime: &str,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err(format!("{runtime} expects one argument"));
        };
        let value = self.compile_expr(value)?;
        self.compile_guard_json_non_nullish(value, "Cannot convert undefined or null to object")?;
        let result = self.builder.build_call(
            self.module.get_function(runtime).unwrap(), &[value.into()], "json_enumeration",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON enumeration returned no value")?.into_pointer_value();
        self.compile_check_json_host_error(result.into(), None)?;
        Ok(self.compile_array_wrap(result)?.into())
    }
}
