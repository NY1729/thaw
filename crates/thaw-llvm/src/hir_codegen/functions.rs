impl<'ctx> HirCompiler<'ctx> {
    /// LLVM symbols the runtime declares with external C linkage (libc,
    /// libm, and thaw-runtime's own `thaw_*` set, which never starts with
    /// a plain libc name). A HIR function that happens to share one of
    /// these names -- real trigger: a package exporting a function
    /// literally named `printf` (logform's own `format.printf`, reached
    /// through winston's `winston.format.printf(...)`) -- must not be
    /// emitted under that same symbol, or LLVM reuses the existing
    /// external declaration for it and the body's own return type
    /// disagrees with libc's ("Function return type does not match
    /// operand type of return inst"). Mangled instead, consistently,
    /// everywhere `llvm_symbol_for` maps a HIR name to its LLVM symbol.
    const RESERVED_EXTERNAL_SYMBOLS: &'static [&'static str] = &[
        "acos", "acosh", "asin", "asinh", "atan", "atan2", "atanh", "cbrt", "cosh", "dprintf",
        "expm1", "fflush", "getenv", "hypot", "log1p", "memcpy", "pow", "printf", "puts", "sinh",
        "strcmp", "strlen", "tan", "tanh",
    ];

    fn llvm_symbol_for(name: &str) -> String {
        if name == "main" {
            USER_MAIN_SYMBOL.to_string()
        } else if Self::RESERVED_EXTERNAL_SYMBOLS.contains(&name) {
            format!("__thaw_user_{name}")
        } else {
            name.to_string()
        }
    }

    fn basic_type(&self, ty: &HirType) -> Result<BasicTypeEnum<'ctx>, String> {
        match ty {
            HirType::F64 => Ok(self.context.f64_type().into()),
            HirType::I64 | HirType::BigInt => Ok(self.context.i64_type().into()),
            HirType::Bool => Ok(self.context.bool_type().into()),
            // `void` has no top-level return value, but tagged containers
            // such as `void | T` still need a physical placeholder slot.
            HirType::Void => Ok(self.context.i32_type().into()),
            HirType::Undefined => Ok(self.context.bool_type().into()),
            // Strings and arrays are both represented as a single opaque
            // pointer at the LLVM level; what they point to differs (a
            // C string vs. a [len][elements...] buffer).
            HirType::Str | HirType::StrLiteral(_) | HirType::Symbol => {
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::Array(elem) => {
                self.basic_type(elem)?;
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::Bytes => Ok(self.context.ptr_type(AddressSpace::default()).into()),
            // `Map`/`Set` are both a single opaque pointer to an
            // arena-allocated hash-table header (see `thaw-runtime`'s
            // `thaw_map_new`); `basic_type` on the key/value types just
            // validates they're representable at all, the same way it
            // does for array elements.
            HirType::Map(key, value) | HirType::WeakMap(key, value) => {
                self.basic_type(key)?;
                self.basic_type(value)?;
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::Set(element) | HirType::WeakSet(element) => {
                self.basic_type(element)?;
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::Tuple(elements) => {
                for element in elements {
                    self.basic_type(element)?;
                }
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            // Objects are represented the same way: a single opaque pointer
            // to an arena-allocated buffer of contiguous `f64` fields (see
            // `compile_object_lit`). Unlike arrays there's no length
            // header -- field count/order is static, part of the type.
            // Scalar and pointer fields use one word; nested tagged fields
            // use the checked arena stride derived from their LLVM value
            // size. A field can be any type
            // `basic_type` itself accepts -- including another `Object`,
            // recursively. This call validates each field is representable
            // at all (erroring on e.g. `Promise`); it doesn't need to
            // guard against cycles itself since a self-referential
            // interface is already rejected at lowering time
            // (`thaw_hir::lower::resolve_interface`), so a genuinely
            // cyclic `HirType::Object` should never reach codegen.
            // A back-edge to a class layout: same pointer representation as `Object`.
            HirType::Recursive(_) => Ok(self.context.ptr_type(AddressSpace::default()).into()),
            HirType::Object(fields) => {
                for (name, ty) in fields {
                    self.basic_type(ty)
                        .map_err(|e| format!("object field `{name}`: {e}"))?;
                }
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            // A `Json` value is an opaque pointer to a boxed, dynamically-
            // typed `serde_json::Value` (thaw-std), same representation
            // family as everything else -- only `thaw_json_*` (thaw-std)
            // ever dereferences it.
            HirType::Json | HirType::Dictionary(_) => {
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::NativeException => Ok(self.context.ptr_type(AddressSpace::default()).into()),
            HirType::NonArrowReceiver(receiver) => {
                self.basic_type(receiver)?;
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::JsValue => Ok(self.context.i64_type().into()),
            HirType::Null => Ok(self.context.bool_type().into()),
            // A `this`-taking closure is the same closure pointer; the tagged
            // receiver entry lives in its environment.
            HirType::Function(_, _) | HirType::CallableFunction(..) | HirType::FunctionWithThis(..) => {
                Ok(self.context.ptr_type(AddressSpace::default()).into())
            }
            HirType::OverloadedFunction(_, physical) => self.basic_type(physical),
            HirType::Promise(_) => Ok(self.context.ptr_type(AddressSpace::default()).into()),
            HirType::Optional(payload) => {
                let payload = self.basic_type(payload)?;
                Ok(self
                    .context
                    .struct_type(&[self.context.bool_type().into(), payload], false)
                    .into())
            }
            HirType::Nullable(payload) => {
                let payload = self.basic_type(payload)?;
                Ok(self
                    .context
                    .struct_type(&[self.context.bool_type().into(), payload], false)
                    .into())
            }
            HirType::Nullish(payload) => {
                let payload = self.basic_type(payload)?;
                Ok(self
                    .context
                    .struct_type(&[self.context.i8_type().into(), payload], false)
                    .into())
            }
            HirType::Union(elements) => {
                if elements.is_empty() {
                    return Err("empty union type is not supported".into());
                }
                for element in elements {
                    self.basic_type(element)?;
                }
                Ok(self
                    .context
                    .struct_type(
                        &[
                            self.context.i8_type().into(),
                            self.context.i64_type().into(),
                        ],
                        false,
                    )
                    .into())
            }
            other => Err(format!(
                "Phase 1/2 codegen does not support type {other:?} yet"
            )),
        }
    }

    fn function_type(
        &self,
        params: &[HirType],
        ret: &HirType,
    ) -> Result<FunctionType<'ctx>, String> {
        let mut lowered = vec![BasicMetadataTypeEnum::from(
            self.context.ptr_type(AddressSpace::default()),
        )];
        lowered.extend(
            params
                .iter()
                .map(|ty| self.basic_type(ty).map(BasicMetadataTypeEnum::from))
                .collect::<Result<Vec<_>, _>>()?,
        );
        if *ret == HirType::Void {
            Ok(self.context.void_type().fn_type(&lowered, false))
        } else {
            Ok(self.basic_type(ret)?.fn_type(&lowered, false))
        }
    }

    fn compile_ignored_this_adapter(
        &mut self,
        target: FunctionValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        name: &str,
    ) -> Result<FunctionValue<'ctx>, String> {
        let adapter = self.module.add_function(
            name,
            self.this_entry_function_type(params, ret)?,
            Some(Linkage::Internal),
        );
        let parent = self
            .builder
            .get_insert_block()
            .ok_or("this-aware adapter must be emitted inside a function")?;
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let mut arguments = vec![BasicMetadataValueEnum::from(
            adapter.get_nth_param(0).unwrap(),
        )];
        arguments.extend(
            adapter
                .get_param_iter()
                .skip(2)
                .map(BasicMetadataValueEnum::from),
        );
        let call = self
            .builder
            .build_call(target, &arguments, "invoke_ignoring_this")
            .map_err(|error| error.to_string())?;
        if *ret == HirType::Void {
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
        } else {
            let value = call
                .try_as_basic_value()
                .basic()
                .ok_or("this-aware adapter target returned no value")?;
            self.builder
                .build_return(Some(&value))
                .map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(parent);
        Ok(adapter)
    }

    fn allocate_variable_cell(
        &self,
        ty: BasicTypeEnum<'ctx>,
        name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let function = self.current_function();
        let entry = function
            .get_first_basic_block()
            .ok_or("variable allocation requires a function entry")?;
        let builder = self.context.create_builder();
        if let Some(first) = entry.get_first_instruction() {
            builder.position_before(&first);
        } else {
            builder.position_at_end(entry);
        }
        builder
            .build_alloca(ty, &format!("{name}_cell"))
            .map_err(|error| error.to_string())
    }

    fn allocate_arena_cell(
        &self,
        ty: BasicTypeEnum<'ctx>,
        name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let entry = self
            .current_function()
            .get_first_basic_block()
            .ok_or("arena allocation requires a function entry")?;
        let builder = self.context.create_builder();
        if let Some(first) = entry.get_first_instruction() {
            builder.position_before(&first);
        } else {
            builder.position_at_end(entry);
        }
        self.build_arena_cell(&builder, ty, name)
    }

    fn build_arena_cell(
        &self,
        builder: &Builder<'ctx>,
        ty: BasicTypeEnum<'ctx>,
        name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let alloc = self.module.get_function("thaw_arena_alloc").unwrap();
        let size = ty
            .size_of()
            .ok_or_else(|| format!("variable `{name}` has an unsized LLVM type"))?;
        let cell = builder
            .build_call(
                alloc,
                &[size.into(), i64_type.const_int(8, false).into()],
                &format!("{name}_cell"),
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_arena_alloc did not return a variable cell")?
            .into_pointer_value();
        Ok(cell)
    }

    fn declare_function(&mut self, func: &HirFunction) -> Result<FunctionValue<'ctx>, String> {
        let capture_count = self
            .async_lambda_captures
            .get(&func.name)
            .map_or(0, Vec::len);
        let param_types = func
            .params
            .iter()
            .enumerate()
            .map(|(index, p)| {
                if index < capture_count {
                    Ok(BasicMetadataTypeEnum::from(
                        self.context.ptr_type(AddressSpace::default()),
                    ))
                } else {
                    self.basic_type(&p.ty).map(BasicMetadataTypeEnum::from)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        let frame_split = self.frame_await_plan(func)?.is_some();
        let fn_type = if frame_split {
            self.context
                .ptr_type(AddressSpace::default())
                .fn_type(&param_types, false)
        } else {
            match &func.ret {
                HirType::Void => self.context.void_type().fn_type(&param_types, false),
                ret => self.basic_type(ret)?.fn_type(&param_types, false),
            }
        };

        let symbol = Self::llvm_symbol_for(&func.name);
        let function = self.module.add_function(&symbol, fn_type, Some(Linkage::Internal));
        self.mark_for_stack_frames(function, &func.name);
        Ok(function)
    }

    /// Makes `function` visible to `Error.stack`: it keeps a frame pointer (so the runtime can walk
    /// the call chain) and lives in `STACK_FRAME_SECTION` (so a return address is attributed to
    /// compiled code only). Linux and macOS; elsewhere errors keep the single anonymous frame.
    fn mark_for_stack_frames(&mut self, function: FunctionValue<'ctx>, hir_name: &str) {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            // A function without a recorded definition (a lifted lambda) takes its parent's file.
            let loc = self.fn_locs.get(hir_name).cloned().or_else(|| {
                let parent = self.builder.get_insert_block()?.get_parent()?;
                let inherited = self.stack_locs.get(parent.get_name().to_str().ok()?)?;
                Some(SourceLoc { file: inherited.file.clone(), line: 0, col: 0 })
            });
            if let Some(loc) = loc {
                self.stack_locs.insert(function.get_name().to_string_lossy().into_owned(), loc);
            }
            function.add_attribute(
                inkwell::attributes::AttributeLoc::Function,
                self.context.create_string_attribute("frame-pointer", "all"),
            );
            function.set_section(Some(STACK_FRAME_SECTION));
            // Stack traces walk native frame pointers over this section, so a frame must survive the mid-end:
            // an inlined callee, or a caller whose call became a tail call, would drop out of `Error.stack`
            // (and `main` inlined into the C entry point would lose its frame, that code is not in the section).
            let noinline = inkwell::attributes::Attribute::get_named_enum_kind_id("noinline");
            function.add_attribute(
                inkwell::attributes::AttributeLoc::Function,
                self.context.create_enum_attribute(noinline, 0),
            );
            function.add_attribute(
                inkwell::attributes::AttributeLoc::Function,
                self.context.create_string_attribute("disable-tail-calls", "true"),
            );
        }
    }

    fn in_stack_frame_section(function: FunctionValue<'ctx>) -> bool {
        function.get_section().is_some_and(|section| section.to_bytes() == STACK_FRAME_SECTION.as_bytes())
    }

    /// `Class.method` / `new Class` for a lowered class member symbol (`__thaw_class_<C>_method_<m>`,
    /// `_static_<m>`, `_initialize`); `Some("\u{1}")` marks the constructor's allocating wrapper,
    /// which the runtime leaves out of a stack.
    fn class_member_frame_name(symbol: &str) -> Option<String> {
        let rest = symbol.strip_prefix("__thaw_class_")?;
        let rest = rest.strip_suffix("__thaw_unbound").unwrap_or(rest);
        let plain = |class: &str| {
            class
                .strip_prefix("__thawmod")
                .and_then(|rest| rest.split_once('_'))
                .filter(|(index, _)| index.bytes().all(|byte| byte.is_ascii_digit()))
                .map_or(class, |(_, name)| name)
                .to_string()
        };
        if rest.ends_with("_constructor") {
            return Some("\u{1}".to_string());
        }
        if let Some(class) = rest.strip_suffix("_initialize").or_else(|| rest.strip_suffix(COLD_INITIALIZER_SUFFIX)) {
            return Some(format!("new {}", plain(class)));
        }
        for (marker, prefix) in [("_getter_", "get"), ("_setter_", "set")] {
            if let Some((owner, property)) = rest.rsplit_once(marker) {
                if owner.ends_with("_instance") || owner.ends_with("_static") {
                    return Some(format!("{prefix} {property}"));
                }
            }
        }
        let (class, member) = rest
            .rsplit_once("_method_")
            .or_else(|| rest.rsplit_once("_static_"))?;
        (!member.is_empty() && !member.contains("getter_") && !member.contains("setter_") && !member.starts_with("field_"))
            .then(|| format!("{}.{member}", plain(class)))
    }

    /// At process start: hands the runtime the names of the compiled functions.
    fn emit_stack_table_registration(&self) -> Result<(), String> {
        // Hand the runtime the one-byte "object metadata used" slot the field accessors read.
        if let Some(slot) = self.module.get_global("__thaw_object_meta_slot") {
            let pointer = self.context.ptr_type(AddressSpace::default());
            let register = self.module.get_function("thaw_object_meta_register").unwrap_or_else(|| {
                self.module.add_function("thaw_object_meta_register",
                    self.context.void_type().fn_type(&[pointer.into()], false), Some(inkwell::module::Linkage::External))
            });
            self.builder.build_call(register, &[slot.as_pointer_value().into()], "register_object_meta_slot")
                .map_err(|error| error.to_string())?;
        }
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            // Adapters and wrappers the compiler emits between source functions must keep the
            // frame-pointer chain unbroken, or the frames above them vanish from a stack.
            let frame_pointer = self.context.create_string_attribute("frame-pointer", "all");
            for function in self.module.get_functions().filter(|function| function.count_basic_blocks() > 0) {
                if function.get_string_attribute(inkwell::attributes::AttributeLoc::Function, "frame-pointer").is_none() {
                    function.add_attribute(inkwell::attributes::AttributeLoc::Function, frame_pointer);
                }
            }
        }
        let pointer = self.context.ptr_type(AddressSpace::default());
        let mut files: HashMap<String, PointerValue<'ctx>> = HashMap::new();
        let entries = self
            .module
            .get_functions()
            .filter(|function| Self::in_stack_frame_section(*function) && function.count_basic_blocks() > 0)
            .map(|function| {
                let symbol = function.get_name().to_string_lossy().into_owned();
                let symbol = symbol.strip_suffix(".resume").unwrap_or(&symbol).to_string();
                // Bundled modules prefix their functions `__thawmod<N>_`.
                let symbol = symbol
                    .strip_prefix("__thawmod")
                    .and_then(|rest| rest.split_once('_'))
                    .filter(|(index, _)| index.bytes().all(|byte| byte.is_ascii_digit()))
                    .map_or(symbol.as_str(), |(_, name)| name);
                let name = symbol
                    .strip_prefix("__thaw_user_")
                    .or_else(|| symbol.strip_prefix("thaw_user_"))
                    .unwrap_or(symbol);
                // Class members read `Class.member` (`new Class` for the constructor body; its
                // allocating wrapper is hidden); other compiler-made functions are anonymous like V8's.
                let class_member = Self::class_member_frame_name(name);
                let name = match class_member.as_deref().or(self.lambda_frame_names.get(name).map(String::as_str)) {
                    Some(member) => member,
                    None if name.starts_with("__") || name.starts_with("thaw_") => "",
                    None => name,
                };
                let loc = self.stack_locs.get(function.get_name().to_string_lossy().as_ref());
                let name = self.intern_string(name, "stack_fn_name").map_err(|e| e.to_string())?;
                let file = match loc {
                    Some(loc) => *match files.entry(loc.file.clone()) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                            self.intern_string(&loc.file, "stack_fn_file").map_err(|e| e.to_string())?.as_pointer_value(),
                        ),
                    },
                    None => pointer.const_null(),
                };
                let via = match self.frame_vias.get(function.get_name().to_string_lossy().as_ref()) {
                    Some(via) => self.intern_string(via, "stack_fn_via").map_err(|e| e.to_string())?.as_pointer_value(),
                    None => pointer.const_null(),
                };
                let i32_type = self.context.i32_type();
                let (line, col) = loc.map_or((0, 0), |loc| (loc.line, loc.col));
                Ok(self.context.const_struct(
                    &[
                        function.as_global_value().as_pointer_value().into(),
                        name.as_pointer_value().into(),
                        file.into(),
                        i32_type.const_int(line.into(), false).into(),
                        i32_type.const_int(col.into(), false).into(),
                        via.into(),
                    ],
                    false,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        if entries.is_empty() {
            return Ok(());
        }
        let i32_type = self.context.i32_type();
        let entry_type = self.context.struct_type(
            &[pointer.into(), pointer.into(), pointer.into(), i32_type.into(), i32_type.into(), pointer.into()],
            false,
        );
        let table = self.module.add_global(entry_type.array_type(entries.len() as u32), None, "thaw_stack_table");
        table.set_constant(true);
        table.set_linkage(Linkage::Internal);
        table.set_initializer(&entry_type.const_array(&entries));
        let bound = |name| {
            let global = self.module.get_global(name).unwrap_or_else(|| {
                self.module.add_global(self.context.i8_type(), None, name)
            });
            global.as_pointer_value()
        };
        let file = self.intern_string(&self.module.get_name().to_string_lossy(), "stack_file")
            .map_err(|e| e.to_string())?;
        let register = self.module.get_function("thaw_register_fn_table").unwrap();
        self.builder
            .build_call(
                register,
                &[
                    table.as_pointer_value().into(),
                    self.context.i64_type().const_int(entries.len() as u64, false).into(),
                    bound(STACK_FRAME_START).into(),
                    bound(STACK_FRAME_END).into(),
                    file.as_pointer_value().into(),
                ],
                "register_stack_table",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Declares an ambient (`declare function`) signature as an `extern
    /// "C"` symbol -- see docs/design/bridge.md sections 5/6. The final
    /// link step must resolve it from somewhere else (a real native
    /// library today; thaw-registry eventually).
    ///
    /// The declared LLVM parameter list is *not* simply one slot per HIR
    /// parameter: `Array`/`Object` params are expanded into the real C ABI
    /// shape a native library actually expects (see `ffi_param_types`),
    /// matching the argument list `compile_ffi_call` builds at each call
    /// site. Aggregate returns use an explicit, portable C shape and are
    /// copied into Thaw's arena representation after the call:
    /// `number[]` is `{ const double *data; int64_t len; }`, while an object
    /// is a value struct whose fields remain in declaration order.
    fn declare_extern_function(
        &mut self,
        sig: &FfiSignature,
    ) -> Result<FunctionValue<'ctx>, String> {
        let supports_owned_return =
            Self::supports_owned_ffi_return(&sig.ret, sig.aggregate_return_abi);
        if sig.return_ownership != FfiOwnership::Borrowed && !supports_owned_return {
            return Err(format!(
                "FFI function `{}` uses non-borrowed return ownership, which is currently supported only for string, primitive arrays, and portable/packed object returns containing supported string or primitive-array leaves",
                sig.symbol
            ));
        }
        if sig.error_abi == FfiErrorAbi::Direct && sig.error_ownership != FfiOwnership::Borrowed {
            return Err(format!(
                "FFI function `{}` cannot configure error ownership with the direct error ABI",
                sig.symbol
            ));
        }
        for ownership in [&sig.return_ownership, &sig.error_ownership] {
            let destroy = match ownership {
                FfiOwnership::Owned { destroy } => Some(destroy),
                FfiOwnership::ArenaCopy {
                    destroy: Some(destroy),
                } => Some(destroy),
                _ => None,
            };
            if let Some(destroy) = destroy {
                if self.module.get_function(destroy).is_none() {
                    let ptr_ty = self.context.ptr_type(AddressSpace::default());
                    let fn_ty = self.context.void_type().fn_type(&[ptr_ty.into()], false);
                    self.module
                        .add_function(destroy, fn_ty, Some(Linkage::External));
                }
            }
        }
        let param_types = self.ffi_param_types(&sig.params, &sig.param_string_abis)?;

        let return_type = self.ffi_call_return_type(sig)?;
        let fn_type = if Self::uses_indirect_ffi_return(sig) {
            let mut indirect_params = Vec::with_capacity(param_types.len() + 1);
            indirect_params.push(
                self.context
                    .ptr_type(AddressSpace::default())
                    .as_basic_type_enum()
                    .into(),
            );
            indirect_params.extend(param_types);
            self.context
                .void_type()
                .fn_type(&indirect_params, sig.variadic.is_some())
        } else if let Some(return_type) = return_type {
            return_type.fn_type(&param_types, sig.variadic.is_some())
        } else {
            self.context
                .void_type()
                .fn_type(&param_types, sig.variadic.is_some())
        };

        let function = self
            .module
            .add_function(&sig.symbol, fn_type, Some(Linkage::External));
        function.set_call_conventions(Self::ffi_calling_convention(sig.calling_convention));
        Ok(function)
    }
}

/// Suffix of the cold half of a split class initializer; `class_member_frame_name` gives both halves the same
/// `new <Class>` frame.
const COLD_INITIALIZER_SUFFIX: &str = "_initialize_cold";

impl<'ctx> HirCompiler<'ctx> {
    /// The cold half of a class initializer that is only plain stores of numeric parameters or literals into `this`
    /// (nothing in its hot path can throw, call out, or capture): the full body, unchanged, under another symbol.
    /// The initializer itself then becomes a metadata check plus those stores, small enough to inline into the
    /// constructor wrapper. Initializers with a base call, closures, strings or anything else stay whole.
    fn cold_initializer(func: &HirFunction) -> Option<HirFunction> {
        let class = func.name.strip_suffix("_initialize")?;
        let numeric = |ty: &HirType| matches!(ty, HirType::F64 | HirType::Bool);
        let (last, stores) = func.body.split_last()?;
        let returns_this = matches!(last, HirStmt::Return(Some(HirExpr::Var(name))) if name == "__thaw_this");
        let simple = |statement: &HirStmt| match statement {
            HirStmt::Expr(HirExpr::PropAssign(object, _, _, value)) => {
                matches!(object.as_ref(), HirExpr::Var(name) if name == "__thaw_this")
                    && match value.as_ref() {
                        HirExpr::Var(name) => func.params.iter().any(|param| &param.name == name && numeric(&param.ty)),
                        HirExpr::Lit(HirLit::F64(_)) | HirExpr::Lit(HirLit::Bool(_)) => true,
                        _ => false,
                    }
            }
            _ => false,
        };
        if func.is_async || !returns_this || stores.is_empty() || !stores.iter().all(simple) || class.is_empty() {
            return None;
        }
        let mut cold = func.clone();
        cold.name = format!("{class}{COLD_INITIALIZER_SUFFIX}");
        Some(cold)
    }

    /// Entry of the hot half: when object metadata is in use anywhere, run the cold half (the original body) and
    /// return its result; otherwise fall through to the stores, which then skip every metadata lookup.
    fn emit_split_initializer_entry(&mut self, function: FunctionValue<'ctx>, cold: &str) -> Result<(), String> {
        let cold_function = self
            .module
            .get_function(&Self::llvm_symbol_for(cold))
            .ok_or("cold initializer was declared in the prior pass")?;
        self.assume_meta_unused = false;
        let used = self.object_meta_used();
        self.assume_meta_unused = true;
        let used = used?;
        let slow = self.context.append_basic_block(function, "initializer_cold");
        let fast = self.context.append_basic_block(function, "initializer_hot");
        self.builder.build_conditional_branch(used, slow, fast).map_err(|e| e.to_string())?;
        self.builder.position_at_end(slow);
        let arguments: Vec<_> = function.get_param_iter().map(Into::into).collect();
        let result = self
            .builder
            .build_call(cold_function, &arguments, "initializer_cold_result")
            .map_err(|e| e.to_string())?;
        match result.try_as_basic_value().basic() {
            Some(value) => self.builder.build_return(Some(&value)),
            None => self.builder.build_return(None),
        }
        .map_err(|e| e.to_string())?;
        self.builder.position_at_end(fast);
        Ok(())
    }
}

impl<'ctx> HirCompiler<'ctx> {
    /// After the hot half is compiled: it is now a metadata check, a call to the cold half and plain stores, which
    /// `relax_leaf_function` has released from `noinline` and the stack guard; inline it into its callers (the
    /// constructor wrapper). Kept out-of-line if anything kept it `noinline`.
    fn inline_hot_initializer(&self, function: FunctionValue<'ctx>) {
        let noinline = inkwell::attributes::Attribute::get_named_enum_kind_id("noinline");
        if function.get_enum_attribute(inkwell::attributes::AttributeLoc::Function, noinline).is_none() {
            function.add_attribute(
                inkwell::attributes::AttributeLoc::Function,
                self.context
                    .create_enum_attribute(inkwell::attributes::Attribute::get_named_enum_kind_id("alwaysinline"), 0),
            );
        }
    }
}

impl<'ctx> HirCompiler<'ctx> {
    /// The blocks of `function` reachable from its entry, following only the taken edge of a conditional branch
    /// whose condition is a constant.
    fn blocks_reachable_past_constant_branches(function: FunctionValue<'ctx>) -> HashSet<inkwell::basic_block::BasicBlock<'ctx>> {
        let mut seen = HashSet::new();
        let mut pending: Vec<_> = function.get_first_basic_block().into_iter().collect();
        while let Some(block) = pending.pop() {
            if !seen.insert(block) {
                continue;
            }
            let Some(terminator) = block.get_terminator() else { continue };
            let operand_block = |index: u32| terminator.get_operand(index).and_then(|operand| match operand {
                inkwell::values::Operand::Block(block) => Some(block),
                inkwell::values::Operand::Value(_) => None,
            });
            if terminator.get_opcode() == inkwell::values::InstructionOpcode::Br && terminator.get_num_operands() == 3 {
                // operands of a conditional `br`: condition, false target, true target
                let constant = terminator
                    .get_operand(0)
                    .and_then(|operand| match operand {
                        inkwell::values::Operand::Value(value) => Some(value),
                        inkwell::values::Operand::Block(_) => None,
                    })
                    .and_then(|value| match value {
                        BasicValueEnum::IntValue(int) => int.get_zero_extended_constant(),
                        _ => None,
                    });
                match constant {
                    Some(0) => pending.extend(operand_block(1)),
                    Some(_) => pending.extend(operand_block(2)),
                    None => pending.extend(operand_block(1).into_iter().chain(operand_block(2))),
                }
            } else {
                pending.extend((0..terminator.get_num_operands()).filter_map(operand_block));
            }
        }
        seen
    }
}
