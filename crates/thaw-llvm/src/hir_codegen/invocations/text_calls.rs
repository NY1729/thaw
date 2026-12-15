impl<'ctx> HirCompiler<'ctx> {
    fn compile_text_named_call(
        &mut self,
        name: &str,
        args: &[HirExpr],
    ) -> Option<Result<BasicValueEnum<'ctx>, String>> {
        let text_call = name.starts_with("__thaw_string_")
            || name.starts_with("__thaw_intl_")
            || name.starts_with("__thaw_regex_")
            || name.starts_with("__thaw_encode_uri")
            || name.starts_with("__thaw_decode_uri")
            || matches!(
                name,
                "__thaw_bool_to_string"
                    | "__thaw_console_inspect_text"
                    | "__thaw_number_to_string"
                    | "__thaw_bool_to_number"
                    | "__thaw_parse_float"
                    | "__thaw_parse_int"
                    | "__thaw_array_is_null"
                    | "__thaw_number_to_fixed"
                    | "__thaw_number_to_precision"
                    | "__thaw_number_to_exponential"
                    | "__thaw_number_to_radix_string"
                    | "__thaw_atob"
                    | "__thaw_btoa"
                    | "__thaw_escape"
                    | "__thaw_unescape"
                    | "__thaw_template_strings_register"
                    | "__thaw_template_strings_raw"
                    | "__thaw_template_site"
            );
        if !text_call {
            return None;
        }
        Some(self.compile_text_call(name, args))
    }

    fn compile_text_call(
        &mut self,
        name: &str,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        match name {
            "__thaw_string_concat" => return self.compile_string_concat(args),
            "__thaw_string_from_char_code" => {
                return self.compile_single_arg_call(
                    "thaw_string_from_char_code",
                    args,
                    "String.fromCharCode",
                )
            }
            "__thaw_string_from_code_point" => {
                return self.compile_single_arg_call(
                    "thaw_string_from_code_point",
                    args,
                    "String.fromCodePoint",
                )
            }
            "__thaw_bool_to_string" => return self.compile_bool_to_string(args),
            "__thaw_console_inspect_text" => {
                return self.compile_single_arg_call(
                    "thaw_json_console_string",
                    args,
                    "console inspect",
                )
            }
            "__thaw_number_to_string" => {
                return self.compile_single_arg_call(
                    "thaw_number_to_string",
                    args,
                    "String(number)",
                )
            }
            "__thaw_bool_to_number" => return self.compile_bool_to_number(args),
            "__thaw_string_to_number" => {
                return self.compile_single_arg_call(
                    "thaw_string_to_number",
                    args,
                    "Number(string)",
                )
            }
            "__thaw_parse_float" => {
                return self.compile_single_arg_call("thaw_parse_float", args, "parseFloat")
            }
            "__thaw_parse_int" => {
                let [text, radix] = args else {
                    return Err("parseInt expects text and radix operands".to_string());
                };
                let text = self.compile_expr(text)?;
                let radix = self.compile_expr(radix)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_parse_int").unwrap(),
                        &[text.into(), radix.into()],
                        "parseInt",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("parseInt returned no value".to_string());
            }
            "__thaw_string_lt" => return self.compile_string_comparison(args, IntPredicate::SLT),
            "__thaw_string_gt" => return self.compile_string_comparison(args, IntPredicate::SGT),
            "__thaw_string_lte" => return self.compile_string_comparison(args, IntPredicate::SLE),
            "__thaw_string_gte" => return self.compile_string_comparison(args, IntPredicate::SGE),
            "__thaw_string_index_of"
            | "__thaw_string_last_index_of"
            | "__thaw_string_includes"
            | "__thaw_string_starts_with"
            | "__thaw_string_ends_with" => {
                if args.len() != 3 {
                    return Err("string search expects three operands".to_string());
                }
                let mut arguments = Vec::with_capacity(3);
                for argument in args {
                    arguments.push(self.compile_expr(argument)?.into());
                }
                let runtime = name.trim_start_matches("__thaw_");
                let runtime = format!("thaw_{runtime}");
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function(&runtime).unwrap(),
                        &arguments,
                        "string_search",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string search returned no value".to_string())?;
                if !matches!(
                    name,
                    "__thaw_string_index_of" | "__thaw_string_last_index_of"
                ) {
                    return self
                        .builder
                        .build_int_compare(
                            IntPredicate::NE,
                            result.into_int_value(),
                            self.context.i8_type().const_zero(),
                            "string_search_bool",
                        )
                        .map(Into::into)
                        .map_err(|error| error.to_string());
                }
                return Ok(result);
            }
            "__thaw_string_slice" | "__thaw_string_substring" | "__thaw_string_substr" => {
                let runtime = match name {
                    "__thaw_string_slice" => "thaw_string_slice",
                    "__thaw_string_substring" => "thaw_string_substring",
                    _ => "thaw_string_substr",
                };
                let arguments = args
                    .iter()
                    .map(|argument| self.compile_expr(argument).map(Into::into))
                    .collect::<Result<Vec<_>, _>>()?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function(runtime).unwrap(),
                        &arguments,
                        "string_slice",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string slice returned no value".to_string());
            }
            "__thaw_string_trim"
            | "__thaw_string_trim_start"
            | "__thaw_string_trim_end"
            | "__thaw_string_to_lower_case"
            | "__thaw_string_to_upper_case"
            | "__thaw_string_to_well_formed"
            | "__thaw_string_is_well_formed"
            | "__thaw_atob"
            | "__thaw_btoa"
            | "__thaw_escape"
            | "__thaw_unescape" => {
                let runtime = format!("thaw_{}", name.trim_start_matches("__thaw_"));
                return self.compile_single_arg_call(&runtime, args, "string transform");
            }
            "__thaw_string_to_locale_lower_case" | "__thaw_string_to_locale_upper_case" => {
                let [value, locale] = args else {
                    return Err("locale string case expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let locale = self.compile_expr(locale)?;
                let runtime = format!("thaw_{}", name.trim_start_matches("__thaw_"));
                return self
                    .builder
                    .build_call(
                        self.module.get_function(&runtime).unwrap(),
                        &[value.into(), locale.into()],
                        "locale_string_case",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("locale string case returned no value".into());
            }
            "__thaw_string_to_array" => {
                let result = self
                    .compile_single_arg_call("thaw_string_to_array", args, "string iterator array")?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_string_split" => {
                let [value, separator, limit] = args else {
                    return Err("string split expects three operands".into());
                };
                let value = self.compile_expr(value)?;
                let separator = self.compile_expr(separator)?;
                let limit = self.compile_expr(limit)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_split").unwrap(),
                        &[value.into(), separator.into(), limit.into()],
                        "string_split",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string split returned no value")?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap(result)?.into());
            }
            "__thaw_string_replace" | "__thaw_string_replace_all" => {
                let [value, search, replacement] = args else {
                    return Err("string replace expects three operands".into());
                };
                let value = self.compile_expr(value)?;
                let search = self.compile_expr(search)?;
                let replacement = self.compile_expr(replacement)?;
                let runtime = if name == "__thaw_string_replace" {
                    "thaw_string_replace"
                } else {
                    "thaw_string_replace_all"
                };
                return self
                    .builder
                    .build_call(
                        self.module.get_function(runtime).unwrap(),
                        &[value.into(), search.into(), replacement.into()],
                        "string_replace",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string replace returned no value".into());
            }
            "__thaw_regex_test" => {
                let [source, flags, value] = args else {
                    return Err("RegExp.test expects three operands".into());
                };
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let value = self.compile_expr(value)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_test").unwrap(),
                        &[source.into(), flags.into(), value.into()],
                        "regex_test",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp.test returned no value")?
                    .into_int_value();
                return self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        result,
                        self.context.i8_type().const_zero(),
                        "regex_test_bool",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_regex_search" => {
                let [value, source, flags] = args else {
                    return Err("RegExp search expects three operands".into());
                };
                let value = self.compile_expr(value)?;
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_search").unwrap(),
                        &[value.into(), source.into(), flags.into()],
                        "regex_search",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp search returned no value".into());
            }
            "__thaw_regex_exec" => {
                let [source, flags, value, last_index] = args else {
                    return Err("RegExp.exec expects four operands".into());
                };
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let value = self.compile_expr(value)?;
                let last_index = self.compile_expr(last_index)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_exec").unwrap(),
                        &[source.into(), flags.into(), value.into(), last_index.into()],
                        "regex_exec",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp.exec returned no value")?
                    .into_pointer_value();
                return Ok(result.into());
            }
            "__thaw_regex_check" => {
                let [source, flags] = args else {
                    return Err("RegExp check expects two operands".into());
                };
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_check").unwrap(),
                        &[source.into(), flags.into()],
                        "regex_check",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp check returned no value".into());
            }
            "__thaw_regex_exec_groups" => {
                let [matches] = args else {
                    return Err("RegExp groups expects one operand".into());
                };
                let matches = self.compile_expr(matches)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_exec_groups").unwrap(),
                        &[matches.into()],
                        "regex_exec_groups",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp groups returned no value".into());
            }
            "__thaw_regex_exec_index" => {
                let [matches] = args else {
                    return Err("RegExp index expects one operand".into());
                };
                let matches = self.compile_expr(matches)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_exec_index").unwrap(),
                        &[matches.into()],
                        "regex_exec_index",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp index returned no value".into());
            }
            "__thaw_regex_exec_input" => {
                let [matches] = args else {
                    return Err("RegExp input expects one operand".into());
                };
                let matches = self.compile_expr(matches)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_exec_input").unwrap(),
                        &[matches.into()],
                        "regex_exec_input",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp input returned no value".into());
            }
            "__thaw_template_strings_register" => {
                let [cooked, raw] = args else {
                    return Err("template strings registration expects two operands".into());
                };
                let cooked = self.compile_expr(cooked)?;
                let raw = self.compile_expr(raw)?;
                self.builder
                    .build_call(
                        self.module
                            .get_function("thaw_template_strings_register")
                            .unwrap(),
                        &[cooked.into(), raw.into()],
                        "template_strings_register",
                    )
                    .map_err(|error| error.to_string())?;
                return Ok(self.context.f64_type().const_zero().into());
            }
            "__thaw_template_site" => {
                let [site, cooked, raw] = args else {
                    return Err("template site expects three operands".into());
                };
                let site = self.compile_expr(site)?;
                let cooked = self.compile_expr(cooked)?;
                let raw = self.compile_expr(raw)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_template_site").unwrap(),
                        &[site.into(), cooked.into(), raw.into()],
                        "template_site",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("template site returned no value".into());
            }
            "__thaw_template_strings_raw" => {
                let [cooked] = args else {
                    return Err("template strings .raw expects one operand".into());
                };
                let cooked = self.compile_expr(cooked)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_template_strings_raw").unwrap(),
                        &[cooked.into()],
                        "template_strings_raw",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("template strings .raw returned no value")?
                    .into_pointer_value();
                // The runtime returns the original array handle, preserving .raw identity.
                return Ok(result.into());
            }
            "__thaw_regex_exec_advance" => {
                let [value, source, flags, last_index] = args else {
                    return Err("RegExp.exec lastIndex advance expects four operands".into());
                };
                let value = self.compile_expr(value)?;
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let last_index = self.compile_expr(last_index)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_exec_advance").unwrap(),
                        &[value.into(), source.into(), flags.into(), last_index.into()],
                        "regex_exec_advance",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("RegExp.exec lastIndex advance returned no value".into());
            }
            "__thaw_regex_match" | "__thaw_regex_match_all" => {
                let [value, source, flags, last_index] = args else {
                    return Err(format!("{name} expects four operands"));
                };
                let value = self.compile_expr(value)?;
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let last_index = self.compile_expr(last_index)?;
                let runtime = name.trim_start_matches("__thaw_").to_string();
                let runtime = format!("thaw_{runtime}");
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function(&runtime).unwrap(),
                        &[value.into(), source.into(), flags.into(), last_index.into()],
                        "regex_call",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{name} returned no value"))?
                    .into_pointer_value();
                return Ok(result.into());
            }
            "__thaw_regex_split" => {
                let [value, source, flags, limit] = args else {
                    return Err(format!("{name} expects four operands"));
                };
                let value = self.compile_expr(value)?;
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let limit = self.compile_expr(limit)?;
                let result = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_regex_split").unwrap(),
                        &[value.into(), source.into(), flags.into(), limit.into()],
                        "regex_call",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{name} returned no value"))?
                    .into_pointer_value();
                return Ok(self.compile_array_wrap_nullable(result)?.into());
            }
            "__thaw_regex_replace" | "__thaw_regex_replace_all" => {
                let [value, source, flags, replacement] = args else {
                    return Err("regex replace expects four operands".into());
                };
                let value = self.compile_expr(value)?;
                let source = self.compile_expr(source)?;
                let flags = self.compile_expr(flags)?;
                let replacement = self.compile_expr(replacement)?;
                let runtime = if name == "__thaw_regex_replace" {
                    "thaw_regex_replace"
                } else {
                    "thaw_regex_replace_all"
                };
                return self
                    .builder
                    .build_call(
                        self.module.get_function(runtime).unwrap(),
                        &[value.into(), source.into(), flags.into(), replacement.into()],
                        "regex_replace",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("regex replace returned no value".into());
            }
            "__thaw_encode_uri_component" => {
                return self.compile_single_arg_call(
                    "thaw_encode_uri_component",
                    args,
                    "encodeURIComponent",
                )
            }
            "__thaw_encode_uri" => {
                return self.compile_single_arg_call("thaw_encode_uri", args, "encodeURI")
            }
            "__thaw_decode_uri_component" => {
                return self.compile_single_arg_call(
                    "thaw_decode_uri_component",
                    args,
                    "decodeURIComponent",
                )
            }
            "__thaw_decode_uri" => {
                return self.compile_single_arg_call("thaw_decode_uri", args, "decodeURI")
            }
            "__thaw_string_is_null" => {
                let [value] = args else {
                    return Err("string null check expects one operand".into());
                };
                let value = self.compile_expr(value)?.into_pointer_value();
                return self
                    .builder
                    .build_is_null(value, "string_is_null")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_array_is_null" => {
                let [value] = args else {
                    return Err("array null check expects one operand".into());
                };
                let value = self.compile_expr(value)?.into_pointer_value();
                return self
                    .builder
                    .build_is_null(value, "array_is_null")
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_string_repeat" => {
                let [value, count] = args else {
                    return Err("string repeat expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let count = self.compile_expr(count)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_repeat").unwrap(),
                        &[value.into(), count.into()],
                        "string_repeat",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string repeat returned no value".into());
            }
            "__thaw_string_at" => {
                let [value, index] = args else {
                    return Err("string at expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let index = self.compile_expr(index)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_at").unwrap(),
                        &[value.into(), index.into()],
                        "string_at",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string at returned no value".into());
            }
            "__thaw_string_pad_start" | "__thaw_string_pad_end" => {
                let [value, pad, length] = args else {
                    return Err("string pad expects three operands".into());
                };
                let value = self.compile_expr(value)?;
                let pad = self.compile_expr(pad)?;
                let length = self.compile_expr(length)?;
                let runtime = if name == "__thaw_string_pad_start" {
                    "thaw_string_pad_start"
                } else {
                    "thaw_string_pad_end"
                };
                return self
                    .builder
                    .build_call(
                        self.module.get_function(runtime).unwrap(),
                        &[value.into(), pad.into(), length.into()],
                        "string_pad",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string pad returned no value".into());
            }
            "__thaw_number_to_fixed" => {
                let [value, digits] = args else {
                    return Err("number toFixed expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let digits = self.compile_expr(digits)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_number_to_fixed").unwrap(),
                        &[value.into(), digits.into()],
                        "number_to_fixed",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("number toFixed returned no value".into());
            }
            "__thaw_number_to_precision" | "__thaw_number_to_exponential" => {
                let runtime = if name == "__thaw_number_to_precision" {
                    "thaw_number_to_precision"
                } else {
                    "thaw_number_to_exponential"
                };
                let [value, digits] = args else {
                    return Err("number precision format expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let digits = self.compile_expr(digits)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function(runtime).unwrap(),
                        &[value.into(), digits.into()],
                        "number_precision_format",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("number precision format returned no value".into());
            }
            "__thaw_number_to_radix_string" => {
                let [value, radix] = args else {
                    return Err("number toString radix expects two operands".into());
                };
                let value = self.compile_expr(value)?;
                let radix = self.compile_expr(radix)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_number_to_radix_string").unwrap(),
                        &[value.into(), radix.into()],
                        "number_to_radix_string",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("number toString radix returned no value".into());
            }
            "__thaw_string_length" => {
                let [value] = args else {
                    return Err("string length expects one operand".into());
                };
                let value = self.compile_expr(value)?.into_pointer_value();
                let is_null = self
                    .builder
                    .build_is_null(value, "string_length_is_undefined")
                    .map_err(|error| error.to_string())?;
                let function = self.current_function();
                let error_block = self.context.append_basic_block(function, "string_length_type_error");
                let continuation = self.context.append_basic_block(function, "string_length_ready");
                self.builder
                    .build_conditional_branch(is_null, error_block, continuation)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(error_block);
                self.compile_throw_builtin_error(
                    "TypeError",
                    "Cannot read properties of undefined (reading 'length')",
                )?;
                self.builder.position_at_end(continuation);
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_length").unwrap(),
                        &[value.into()],
                        "string_length",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string length returned no value".into());
            }
            "__thaw_string_char_code_at" => {
                let [value, index] = args else {
                    return Err("string charCodeAt expects two operands".to_string());
                };
                let value = self.compile_expr(value)?;
                let index = self.compile_expr(index)?;
                return self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_string_char_code_at")
                            .unwrap(),
                        &[value.into(), index.into()],
                        "string_char_code_at",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("charCodeAt returned no value".to_string());
            }
            "__thaw_intl_compare" | "__thaw_intl_number" | "__thaw_intl_number_text" | "__thaw_intl_number_parts" | "__thaw_intl_date" => {
                // Implemented by the optional thaw-intl archive (linked only when this
                // flag is set); the operands are already typed by HIR inference.
                self.uses_intl = true;
                let mut runtime = format!("thaw_{}", name.trim_start_matches("__thaw_"));
                // A number call whose options literal has a `unit` key takes the entry point that links the unit
                // data; every other program keeps that table out of its binary.
                if matches!(name, "__thaw_intl_number" | "__thaw_intl_number_text" | "__thaw_intl_number_parts")
                    && args.last().is_some_and(intl_options_name_a_unit)
                {
                    runtime.push_str("_unit");
                }
                let operands = args
                    .iter()
                    .map(|operand| self.compile_expr(operand).map(Into::into))
                    .collect::<Result<Vec<inkwell::values::BasicMetadataValueEnum>, _>>()?;
                let value = self
                    .builder
                    .build_call(self.module.get_function(&runtime).unwrap(), &operands, "intl_call")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("locale call returned no value")?;
                if name == "__thaw_intl_compare" {
                    return self
                        .builder
                        .build_signed_int_to_float(value.into_int_value(), self.context.f64_type(), "intl_compare_f64")
                        .map(Into::into)
                        .map_err(|error| error.to_string());
                }
                return Ok(value);
            }
            "__thaw_string_locale_compare" => {
                let [receiver, other] = args else {
                    return Err("string localeCompare expects two operands".to_string());
                };
                let receiver = self.compile_expr(receiver)?;
                let other = self.compile_expr(other)?;
                let compared = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_compare").unwrap(),
                        &[receiver.into(), other.into()],
                        "locale_compare",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("localeCompare returned no value")?
                    .into_int_value();
                return self
                    .builder
                    .build_signed_int_to_float(
                        compared,
                        self.context.f64_type(),
                        "locale_compare_f64",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string());
            }
            "__thaw_string_normalize" => {
                let [value, form] = args else {
                    return Err("string normalize expects two operands".to_string());
                };
                let value = self.compile_expr(value)?;
                let form = self.compile_expr(form)?;
                return self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_string_normalize").unwrap(),
                        &[value.into(), form.into()],
                        "string_normalize",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("normalize returned no value".into());
            }
            "__thaw_string_code_point_at" => {
                let [value, index] = args else {
                    return Err("string codePointAt expects two operands".to_string());
                };
                let value = self.compile_expr(value)?;
                let index = self.compile_expr(index)?;
                return self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_string_code_point_at")
                            .unwrap(),
                        &[value.into(), index.into()],
                        "string_code_point_at",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("codePointAt returned no value".to_string());
            }
            _ => {}
        }
        unreachable!("text call name was checked before dispatch")
    }
}

/// Whether a native Intl number options string (built by concatenating `key=value` pieces) has a `unit` key.
fn intl_options_name_a_unit(options: &HirExpr) -> bool {
    match options {
        HirExpr::Lit(HirLit::Str(text)) => text.ends_with("unit="),
        HirExpr::Call(_, operands) => operands.iter().any(intl_options_name_a_unit),
        _ => false,
    }
}
