impl<'ctx> HirCompiler<'ctx> {
    fn expression_returns_promise_union(&self, expression: &HirExpr) -> bool {
        matches!(self.expr_hir_type(expression), Some(HirType::Union(members))
            if members.iter().any(|member| matches!(member, HirType::Promise(_))))
    }

    pub(super) fn promise_expression_needs_discard(&self, expression: &HirExpr) -> bool {
        matches!(self.expr_hir_type(expression), Some(HirType::Promise(_)))
            || self.expression_returns_promise_union(expression)
    }

    pub(super) fn split_promise_conditional(
        &self,
        expression: &HirExpr,
    ) -> Option<(HirExpr, HirExpr, HirExpr)> {
        match expression {
            HirExpr::Conditional(test, consequent, alternate, _) => Some((
                (**test).clone(), (**consequent).clone(), (**alternate).clone(),
            )),
            HirExpr::TypedClosure(ty, inner) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::TypedClosure(ty.clone(), Box::new(consequent)),
                    HirExpr::TypedClosure(ty.clone(), Box::new(alternate)),
                )),
            HirExpr::UnionInject(inner, index, members) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::UnionInject(Box::new(consequent), *index, members.clone()),
                    HirExpr::UnionInject(Box::new(alternate), *index, members.clone()),
                )),
            HirExpr::UnionValue(inner, index, members) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::UnionValue(Box::new(consequent), *index, members.clone()),
                    HirExpr::UnionValue(Box::new(alternate), *index, members.clone()),
                )),
            HirExpr::OptionalValue(inner, payload) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::OptionalValue(Box::new(consequent), payload.clone()),
                    HirExpr::OptionalValue(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullableValue(inner, payload) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullableValue(Box::new(consequent), payload.clone()),
                    HirExpr::NullableValue(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullishValue(inner, payload) => self
                .split_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullishValue(Box::new(consequent), payload.clone()),
                    HirExpr::NullishValue(Box::new(alternate), payload.clone()),
                )),
            _ => None,
        }
    }

    pub(super) fn promise_expression_returns_owned(&self, expression: &HirExpr) -> bool {
        match expression {
            HirExpr::PromiseAll(..)
            | HirExpr::PromiseAllArray(..)
            | HirExpr::PromiseAllTuple(..)
            | HirExpr::PromiseRace(..)
            | HirExpr::PromiseRaceArray(..)
            | HirExpr::PromiseAny(..)
            | HirExpr::PromiseAnyArray(..)
            | HirExpr::PromiseAllSettled(..)
            | HirExpr::PromiseAllSettledArray(..)
            | HirExpr::PromiseNew(..)
            | HirExpr::PromiseNewMixed(..)
            | HirExpr::PromiseThen(..)
            | HirExpr::PromiseThenBoth(..)
            | HirExpr::PromiseFinally(..) => true,
            HirExpr::Call(_, _) if matches!(self.expr_hir_type(expression), Some(HirType::Promise(_)))
                || self.expression_returns_promise_union(expression) => {
                true
            }
            HirExpr::FunctionCallWithThis(_, _, _, _, result) => {
                matches!(result, HirType::Promise(_))
                    || matches!(result, HirType::Union(members)
                        if members.iter().any(|member| matches!(member, HirType::Promise(_))))
            }
            HirExpr::UnionInject(value, _, _)
            | HirExpr::UnionValue(value, _, _)
            | HirExpr::OptionalValue(value, _)
            | HirExpr::NullableValue(value, _)
            | HirExpr::NullishValue(value, _)
            | HirExpr::TypedClosure(_, value) => self.promise_expression_returns_owned(value),
            HirExpr::Conditional(_, consequent, alternate, _) => {
                self.promise_expression_returns_owned(consequent)
                    && self.promise_expression_returns_owned(alternate)
            }
            _ => false,
        }
    }

    pub(super) fn retain_borrowed_promise_for_consumption(
        &mut self,
        expression: &HirExpr,
        promise: PointerValue<'ctx>,
    ) -> Result<PointerValue<'ctx>, String> {
        if self.promise_expression_returns_owned(expression) { return Ok(promise); }
        let retained = self.builder.build_call(
            self.module.get_function("thaw_promise_retain").unwrap(),
            &[promise.into()], "retain_borrowed_await_promise",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native Promise retain returned no value")?.into_int_value();
        let failed = self.builder.build_int_compare(
            IntPredicate::EQ, retained, self.context.i8_type().const_zero(),
            "borrowed_await_retain_failed",
        ).map_err(|error| error.to_string())?;
        let function = self.current_function();
        let failed_block = self.context.append_basic_block(function, "borrowed_await_retain_error");
        let ready_block = self.context.append_basic_block(function, "borrowed_await_retain_ready");
        self.builder.build_conditional_branch(failed, failed_block, ready_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed_block);
        self.compile_throw_type_error("Unable to retain borrowed Promise for await")?;
        self.builder.position_at_end(ready_block);
        Ok(promise)
    }

    fn compile_promise_for_consumption(
        &mut self,
        expression: &HirExpr,
    ) -> Result<PointerValue<'ctx>, String> {
        if let Some((test, consequent, alternate)) = self.split_promise_conditional(expression) {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "await_promise_then");
            let alternate_block = self.context.append_basic_block(function, "await_promise_else");
            let merge_block = self.context.append_basic_block(function, "await_promise_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(consequent_block);
            let consequent = self.compile_promise_for_consumption(&consequent)?;
            let consequent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(alternate_block);
            let alternate = self.compile_promise_for_consumption(&alternate)?;
            let alternate_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(merge_block);
            let phi = self.builder.build_phi(self.context.ptr_type(AddressSpace::default()),
                "await_owned_promise").map_err(|error| error.to_string())?;
            phi.add_incoming(&[(&consequent, consequent_end), (&alternate, alternate_end)]);
            return Ok(phi.as_basic_value().into_pointer_value());
        }
        let promise = self.compile_expr(expression)?.into_pointer_value();
        self.retain_borrowed_promise_for_consumption(expression, promise)
    }

    fn split_discard_promise_conditional(
        &self,
        expression: &HirExpr,
    ) -> Option<(HirExpr, HirExpr, HirExpr)> {
        match expression {
            HirExpr::Conditional(test, consequent, alternate, _) => Some((
                (**test).clone(), (**consequent).clone(), (**alternate).clone(),
            )),
            HirExpr::TypedClosure(ty, inner) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::TypedClosure(ty.clone(), Box::new(consequent)),
                    HirExpr::TypedClosure(ty.clone(), Box::new(alternate)),
                )),
            HirExpr::UnionInject(inner, index, members) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::UnionInject(Box::new(consequent), *index, members.clone()),
                    HirExpr::UnionInject(Box::new(alternate), *index, members.clone()),
                )),
            HirExpr::UnionValue(inner, index, members) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::UnionValue(Box::new(consequent), *index, members.clone()),
                    HirExpr::UnionValue(Box::new(alternate), *index, members.clone()),
                )),
            HirExpr::OptionalValue(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::OptionalValue(Box::new(consequent), payload.clone()),
                    HirExpr::OptionalValue(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullableValue(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullableValue(Box::new(consequent), payload.clone()),
                    HirExpr::NullableValue(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullishValue(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullishValue(Box::new(consequent), payload.clone()),
                    HirExpr::NullishValue(Box::new(alternate), payload.clone()),
                )),
            HirExpr::OptionalSome(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::OptionalSome(Box::new(consequent), payload.clone()),
                    HirExpr::OptionalSome(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullableSome(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullableSome(Box::new(consequent), payload.clone()),
                    HirExpr::NullableSome(Box::new(alternate), payload.clone()),
                )),
            HirExpr::NullishSome(inner, payload) => self
                .split_discard_promise_conditional(inner)
                .map(|(test, consequent, alternate)| (
                    test,
                    HirExpr::NullishSome(Box::new(consequent), payload.clone()),
                    HirExpr::NullishSome(Box::new(alternate), payload.clone()),
                )),
            _ => None,
        }
    }

    fn split_discard_eval_then_prefix(
        &self,
        expression: &HirExpr,
    ) -> Option<(HirExpr, HirExpr)> {
        match expression {
            HirExpr::EvalThen(first, second) => Some(((**first).clone(), (**second).clone())),
            HirExpr::TypedClosure(ty, inner) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::TypedClosure(ty.clone(), Box::new(rest)),
                )),
            HirExpr::UnionInject(inner, index, members) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::UnionInject(Box::new(rest), *index, members.clone()),
                )),
            HirExpr::UnionValue(inner, index, members) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::UnionValue(Box::new(rest), *index, members.clone()),
                )),
            HirExpr::OptionalValue(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::OptionalValue(Box::new(rest), payload.clone()),
                )),
            HirExpr::NullableValue(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::NullableValue(Box::new(rest), payload.clone()),
                )),
            HirExpr::NullishValue(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::NullishValue(Box::new(rest), payload.clone()),
                )),
            HirExpr::OptionalSome(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::OptionalSome(Box::new(rest), payload.clone()),
                )),
            HirExpr::NullableSome(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::NullableSome(Box::new(rest), payload.clone()),
                )),
            HirExpr::NullishSome(inner, payload) => self
                .split_discard_eval_then_prefix(inner)
                .map(|(first, rest)| (
                    first,
                    HirExpr::NullishSome(Box::new(rest), payload.clone()),
                )),
            _ => None,
        }
    }

    fn discard_explicit_some_value_is_owned(
        &self,
        expression: &HirExpr,
        container_type: &HirType,
    ) -> bool {
        match expression {
            HirExpr::OptionalSome(value, payload)
                if matches!(container_type, HirType::Optional(inner) if inner.as_ref() == payload) =>
            {
                self.discard_expression_returns_owned(value)
            }
            HirExpr::NullableSome(value, payload)
                if matches!(container_type, HirType::Nullable(inner) if inner.as_ref() == payload) =>
            {
                self.discard_expression_returns_owned(value)
            }
            HirExpr::NullishSome(value, payload)
                if matches!(container_type, HirType::Nullish(inner) if inner.as_ref() == payload) =>
            {
                self.discard_expression_returns_owned(value)
            }
            HirExpr::TypedClosure(ty, inner) if ty == container_type => {
                self.discard_explicit_some_value_is_owned(inner, container_type)
            }
            HirExpr::UnionValue(union, index, members)
                if members.get(*index) == Some(container_type) =>
            {
                self.discard_explicit_some_union_value_is_owned(
                    union,
                    *index,
                    members,
                    container_type,
                )
            }
            _ => false,
        }
    }

    fn discard_explicit_some_union_value_is_owned(
        &self,
        expression: &HirExpr,
        index: usize,
        members: &[HirType],
        container_type: &HirType,
    ) -> bool {
        match expression {
            HirExpr::UnionInject(value, injected_index, injected_members)
                if *injected_index == index
                    && injected_members == members
                    && self.expr_hir_type(value).as_ref() == Some(container_type) =>
            {
                self.discard_explicit_some_value_is_owned(value, container_type)
            }
            HirExpr::TypedClosure(ty, inner)
                if ty == &HirType::Union(members.to_vec()) =>
            {
                self.discard_explicit_some_union_value_is_owned(
                    inner,
                    index,
                    members,
                    container_type,
                )
            }
            _ => false,
        }
    }

    fn discard_expression_returns_owned(&self, expression: &HirExpr) -> bool {
        if self.promise_expression_returns_owned(expression) {
            return true;
        }
        match expression {
            HirExpr::TypedClosure(_, inner)
            | HirExpr::UnionInject(inner, _, _)
            | HirExpr::UnionValue(inner, _, _) => {
                self.discard_expression_returns_owned(inner)
            }
            HirExpr::EvalThen(_, second) => self.discard_expression_returns_owned(second),
            HirExpr::OptionalValue(optional, payload) => self
                .discard_explicit_some_value_is_owned(
                    optional,
                    &HirType::Optional(Box::new(payload.clone())),
                ),
            HirExpr::NullableValue(nullable, payload) => self
                .discard_explicit_some_value_is_owned(
                    nullable,
                    &HirType::Nullable(Box::new(payload.clone())),
                ),
            HirExpr::NullishValue(nullish, payload) => self
                .discard_explicit_some_value_is_owned(
                    nullish,
                    &HirType::Nullish(Box::new(payload.clone())),
                ),
            HirExpr::Conditional(_, consequent, alternate, _) => {
                self.discard_expression_returns_owned(consequent)
                    && self.discard_expression_returns_owned(alternate)
            }
            _ => false,
        }
    }

    pub(super) fn compile_and_store_arena_promise_expression(
        &mut self,
        owner: PointerValue<'ctx>,
        slot: PointerValue<'ctx>,
        ty: &HirType,
        expression: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if !matches!(ty, HirType::Promise(_)) {
            let value = self.compile_expr(expression)?;
            self.store_arena_promise_slot(owner, slot, ty, value)?;
            return Ok(value);
        }
        if let Some((test, consequent, alternate)) = self.split_promise_conditional(expression) {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "promise_store_then");
            let alternate_block = self.context.append_basic_block(function, "promise_store_else");
            let merge_block = self.context.append_basic_block(function, "promise_store_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(consequent_block);
            let consequent_value = self.compile_and_store_arena_promise_expression(
                owner, slot, ty, &consequent,
            )?;
            let consequent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(alternate_block);
            let alternate_value = self.compile_and_store_arena_promise_expression(
                owner, slot, ty, &alternate,
            )?;
            let alternate_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(merge_block);
            let phi = self.builder.build_phi(self.basic_type(ty)?, "stored_promise_value")
                .map_err(|error| error.to_string())?;
            phi.add_incoming(&[(&consequent_value, consequent_end), (&alternate_value, alternate_end)]);
            return Ok(phi.as_basic_value());
        }
        let value = self.compile_expr(expression)?;
        self.store_arena_promise_slot_with_token(
            owner,
            slot,
            ty,
            value,
            self.promise_expression_returns_owned(expression),
        )?;
        Ok(value)
    }

    pub(super) fn compile_and_discard_promise_expression(
        &mut self,
        expression: &HirExpr,
    ) -> Result<(), String> {
        let parent_block = self.builder.get_insert_block();
        let saved_variables = self.variables.clone();
        let saved_scope_context = CodegenScopeContext {
            catches: CatchContext { scopes: self.catch_stack.clone() },
            stack_promise_slots: self.stack_promise_slots.clone(),
            loops: self.loop_scopes.clone(),
            loop_promotions: self.loop_promotion_scopes.clone(),
            active_async_completion: self.active_async_completion,
            thaw_js_call_arguments: self.thaw_js_call_arguments,
            compiling_js_dynamic_arguments: self.compiling_js_dynamic_arguments,
        };
        let saved_for_iteration_frame_slots = self.for_iteration_frame_slots.clone();
        let saved_catch_native_text = self.catch_native_text.clone();
        let saved_variable_hir_types = self.variable_hir_types.clone();
        let saved_arena_variables = self.arena_variables.clone();
        let result = self.compile_and_discard_promise_expression_inner(expression);
        if result.is_err() {
            self.variables = saved_variables;
            self.replace_codegen_scope_context(saved_scope_context);
            self.for_iteration_frame_slots = saved_for_iteration_frame_slots;
            self.catch_native_text = saved_catch_native_text;
            self.variable_hir_types = saved_variable_hir_types;
            self.arena_variables = saved_arena_variables;
            if let Some(parent_block) = parent_block {
                self.builder.position_at_end(parent_block);
            }
        }
        result
    }

    fn compile_and_discard_promise_expression_inner(
        &mut self,
        expression: &HirExpr,
    ) -> Result<(), String> {
        if let Some((first, rest)) = self.split_discard_eval_then_prefix(expression) {
            self.compile_and_discard_promise_expression(&first)?;
            return self.compile_and_discard_promise_expression(&rest);
        }
        if let Some((test, consequent, alternate)) =
            self.split_discard_promise_conditional(expression)
        {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "discard_promise_then");
            let alternate_block = self.context.append_basic_block(function, "discard_promise_else");
            let merge_block = self.context.append_basic_block(function, "discard_promise_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(consequent_block);
            self.compile_and_discard_promise_expression(&consequent)?;
            let consequent_end = self.builder.get_insert_block()
                .ok_or("discarded Promise conditional has no consequent block")?;
            if consequent_end.get_terminator().is_some() {
                return Err("discarded Promise conditional consequent has no live continuation".into());
            }
            self.builder.position_at_end(consequent_end);
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(alternate_block);
            self.compile_and_discard_promise_expression(&alternate)?;
            let alternate_end = self.builder.get_insert_block()
                .ok_or("discarded Promise conditional has no alternate block")?;
            if alternate_end.get_terminator().is_some() {
                return Err("discarded Promise conditional alternate has no live continuation".into());
            }
            self.builder.position_at_end(alternate_end);
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(merge_block);
            return Ok(());
        }
        let value = self.compile_expr(expression)?;
        if !self.discard_expression_returns_owned(expression) {
            return Ok(());
        }
        match self.expr_hir_type(expression) {
            Some(HirType::Promise(_)) => {
                self.builder.build_call(
                    self.module.get_function("thaw_promise_destroy").unwrap(),
                    &[value.into_pointer_value().into()],
                    "release_discarded_promise",
                ).map_err(|error| error.to_string())?;
            }
            Some(HirType::Union(members))
                if members.iter().any(|member| matches!(member, HirType::Promise(_))) =>
            {
                let union = value.into_struct_value();
                let tag = self.builder.build_extract_value(union, 0, "discarded_union_tag")
                    .map_err(|error| error.to_string())?.into_int_value();
                let function = self.current_function();
                let merge_block = self.context.append_basic_block(function, "discarded_union_end");
                let mut test_block = self.builder.get_insert_block()
                    .ok_or("discarded Promise union has no current insertion block")?;
                for (index, member) in members.iter().enumerate() {
                    let HirType::Promise(resolved) = member else { continue; };
                    self.builder.position_at_end(test_block);
                    let selected = self.builder.build_int_compare(
                        IntPredicate::EQ,
                        tag,
                        tag.get_type().const_int(index as u64, false),
                        "discarded_union_is_promise",
                    ).map_err(|error| error.to_string())?;
                    let selected_block = self.context.append_basic_block(function, "discard_union_promise");
                    let next_block = self.context.append_basic_block(function, "discard_union_next");
                    self.builder.build_conditional_branch(selected, selected_block, next_block)
                        .map_err(|error| error.to_string())?;

                    self.builder.position_at_end(selected_block);
                    let payload = self.builder.build_extract_value(
                        union, 1, "discarded_union_payload",
                    ).map_err(|error| error.to_string())?.into_int_value();
                    let promise = self.unpack_union_payload(
                        payload, &HirType::Promise(resolved.clone()),
                    )?.into_pointer_value();
                    self.builder.build_call(
                        self.module.get_function("thaw_promise_destroy").unwrap(),
                        &[promise.into()],
                        "release_discarded_union_promise",
                    ).map_err(|error| error.to_string())?;
                    let selected_end = self.builder.get_insert_block()
                        .ok_or("discarded Promise tag has no selected block")?;
                    if selected_end.get_terminator().is_some() {
                        return Err("discarded Promise tag has no live continuation".into());
                    }
                    self.builder.position_at_end(selected_end);
                    self.builder.build_unconditional_branch(merge_block)
                        .map_err(|error| error.to_string())?;
                    test_block = next_block;
                }
                self.builder.position_at_end(test_block);
                self.builder.build_unconditional_branch(merge_block)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(merge_block);
            }
            _ => {}
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn compile_promise_union_for_escape(
        &mut self,
        expression: &HirExpr,
        members: &[HirType],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some((test, consequent, alternate)) = self.split_promise_conditional(expression) {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "escape_union_then");
            let alternate_block = self.context.append_basic_block(function, "escape_union_else");
            let merge_block = self.context.append_basic_block(function, "escape_union_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(consequent_block);
            let consequent_value = self.compile_promise_union_for_escape(&consequent, members)?;
            let consequent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(alternate_block);
            let alternate_value = self.compile_promise_union_for_escape(&alternate, members)?;
            let alternate_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(merge_block);
            let union_ty = HirType::Union(members.to_vec());
            let phi = self.builder.build_phi(self.basic_type(&union_ty)?, "escaped_promise_union")
                .map_err(|error| error.to_string())?;
            phi.add_incoming(&[(&consequent_value, consequent_end), (&alternate_value, alternate_end)]);
            return Ok(phi.as_basic_value());
        }
        if let HirExpr::UnionInject(value, index, _) = expression {
            if matches!(members.get(*index), Some(HirType::Promise(_))) {
                let promise = self.compile_promise_for_consumption(value)?;
                return self.build_union_value(promise.into(), *index, members);
            }
            return self.compile_expr(expression);
        }

        let has_promise = members.iter().any(|member| matches!(member, HirType::Promise(_)));
        let union_value = self.compile_expr(expression)?;
        if !has_promise || self.promise_expression_returns_owned(expression) {
            return Ok(union_value);
        }
        let union = union_value.into_struct_value();
        let tag = self.builder.build_extract_value(union, 0, "escaped_union_tag")
            .map_err(|error| error.to_string())?.into_int_value();
        let mut incoming = Vec::new();
        let function = self.current_function();
        let merge_block = self.context.append_basic_block(function, "escaped_union_merge");
        let mut test_block = self.builder.get_insert_block().unwrap();
        for (index, member) in members.iter().enumerate() {
            let HirType::Promise(resolved) = member else { continue; };
            self.builder.position_at_end(test_block);
            let selected = self.builder.build_int_compare(
                IntPredicate::EQ, tag, tag.get_type().const_int(index as u64, false),
                "escaped_union_is_promise",
            ).map_err(|error| error.to_string())?;
            let selected_block = self.context.append_basic_block(function, "escape_union_promise");
            let next_block = self.context.append_basic_block(function, "escape_union_next");
            self.builder.build_conditional_branch(selected, selected_block, next_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(selected_block);
            let payload = self.builder.build_extract_value(union, 1, "escaped_union_payload")
                .map_err(|error| error.to_string())?.into_int_value();
            let promise = self.unpack_union_payload(
                payload, &HirType::Promise(resolved.clone()),
            )?.into_pointer_value();
            let promise = self.retain_borrowed_promise_for_consumption(expression, promise)?;
            let rebuilt = self.build_union_value(promise.into(), index, members)?;
            let rebuilt_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            incoming.push((rebuilt, rebuilt_end));
            test_block = next_block;
        }
        self.builder.position_at_end(test_block);
        self.builder.build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;
        incoming.push((union_value, test_block));
        self.builder.position_at_end(merge_block);
        let union_ty = HirType::Union(members.to_vec());
        let phi = self.builder.build_phi(self.basic_type(&union_ty)?, "escaped_union")
            .map_err(|error| error.to_string())?;
        let incoming_refs = incoming.iter()
            .map(|(value, block)| (value as &dyn BasicValue<'ctx>, *block))
            .collect::<Vec<_>>();
        phi.add_incoming(&incoming_refs);
        Ok(phi.as_basic_value())
    }

    pub(super) fn compile_native_promise_result_for_return(
        &mut self,
        expression: &HirExpr,
        result_type: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let parent_block = self.builder.get_insert_block();
        let saved_variables = self.variables.clone();
        let saved_scope_context = CodegenScopeContext {
            catches: CatchContext { scopes: self.catch_stack.clone() },
            stack_promise_slots: self.stack_promise_slots.clone(),
            loops: self.loop_scopes.clone(),
            loop_promotions: self.loop_promotion_scopes.clone(),
            active_async_completion: self.active_async_completion,
            thaw_js_call_arguments: self.thaw_js_call_arguments,
            compiling_js_dynamic_arguments: self.compiling_js_dynamic_arguments,
        };
        let saved_for_iteration_frame_slots = self.for_iteration_frame_slots.clone();
        let saved_catch_native_text = self.catch_native_text.clone();
        let saved_variable_hir_types = self.variable_hir_types.clone();
        let saved_arena_variables = self.arena_variables.clone();
        let result = self.compile_native_promise_result_for_return_inner(expression, result_type)
            .and_then(|value| match value {
                Some(value) => Ok(value),
                None => {
                    let function = self.current_function();
                    let return_sink = self.context.append_basic_block(
                        function,
                        "return_promise_no_normal_value",
                    );
                    self.builder.position_at_end(return_sink);
                    Ok(self.basic_type(result_type)?.const_zero())
                }
            });
        if result.is_err() {
            self.variables = saved_variables;
            self.replace_codegen_scope_context(saved_scope_context);
            self.for_iteration_frame_slots = saved_for_iteration_frame_slots;
            self.catch_native_text = saved_catch_native_text;
            self.variable_hir_types = saved_variable_hir_types;
            self.arena_variables = saved_arena_variables;
            if let Some(parent_block) = parent_block {
                self.builder.position_at_end(parent_block);
            }
        }
        result
    }

    fn return_block_reachable_from_entry(&self, target: BasicBlock<'ctx>) -> bool {
        let function = self.current_function();
        let Some(entry) = function.get_first_basic_block() else { return false; };
        let mut pending = vec![entry];
        let mut visited = HashSet::new();
        while let Some(block) = pending.pop() {
            if block == target { return true; }
            if !visited.insert(block) { continue; }
            let Some(terminator) = block.get_terminator() else { continue; };
            for index in 0..terminator.get_num_operands() {
                if let Some(successor) = terminator
                    .get_operand(index)
                    .and_then(|operand| operand.block())
                {
                    if successor.get_parent() == Some(function) {
                        pending.push(successor);
                    }
                }
            }
        }
        false
    }

    fn return_expression_always_throws(&self, expression: &HirExpr) -> bool {
        match expression {
            HirExpr::ThrowValue(..) => true,
            HirExpr::EvalThen(first, rest) => {
                self.return_expression_always_throws(first)
                    || self.return_expression_always_throws(rest)
            }
            HirExpr::Conditional(test, consequent, alternate, _) => {
                self.return_expression_always_throws(test)
                    || (self.return_expression_always_throws(consequent)
                        && self.return_expression_always_throws(alternate))
            }
            HirExpr::TypedClosure(_, inner)
            | HirExpr::UnionInject(inner, _, _)
            | HirExpr::UnionValue(inner, _, _)
            | HirExpr::OptionalValue(inner, _)
            | HirExpr::NullableValue(inner, _)
            | HirExpr::NullishValue(inner, _)
            | HirExpr::OptionalSome(inner, _)
            | HirExpr::NullableSome(inner, _)
            | HirExpr::NullishSome(inner, _) => {
                self.return_expression_always_throws(inner)
            }
            _ => false,
        }
    }

    fn close_return_normalizer_block(&mut self, block: BasicBlock<'ctx>) -> Result<(), String> {
        if block.get_terminator().is_none() {
            self.builder.position_at_end(block);
            self.builder.build_unreachable().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn finish_return_normalizer_value(
        &mut self,
        value: BasicValueEnum<'ctx>,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let block = self.builder.get_insert_block()
            .ok_or("return Promise value has no completion block")?;
        if block.get_terminator().is_none() && self.return_block_reachable_from_entry(block) {
            Ok(Some(value))
        } else {
            self.close_return_normalizer_block(block)?;
            Ok(None)
        }
    }

    fn compile_return_promise_union_value_for_escape(
        &mut self,
        expression: &HirExpr,
        union_value: BasicValueEnum<'ctx>,
        members: &[HirType],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let has_promise = members.iter().any(|member| matches!(member, HirType::Promise(_)));
        if !has_promise || self.promise_expression_returns_owned(expression) {
            return Ok(union_value);
        }
        let union = union_value.into_struct_value();
        let tag = self.builder.build_extract_value(union, 0, "return_union_tag")
            .map_err(|error| error.to_string())?.into_int_value();
        let mut incoming = Vec::new();
        let function = self.current_function();
        let merge_block = self.context.append_basic_block(
            function,
            "return_union_escape_merge",
        );
        let mut test_block = self.builder.get_insert_block()
            .ok_or("return Promise union has no current insertion block")?;
        for (index, member) in members.iter().enumerate() {
            let HirType::Promise(resolved) = member else { continue; };
            self.builder.position_at_end(test_block);
            let selected = self.builder.build_int_compare(
                IntPredicate::EQ,
                tag,
                tag.get_type().const_int(index as u64, false),
                "return_union_is_promise",
            ).map_err(|error| error.to_string())?;
            let selected_block = self.context.append_basic_block(
                function,
                "return_union_promise",
            );
            let next_block = self.context.append_basic_block(
                function,
                "return_union_next",
            );
            self.builder.build_conditional_branch(selected, selected_block, next_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(selected_block);
            let payload = self.builder.build_extract_value(
                union,
                1,
                "return_union_payload",
            ).map_err(|error| error.to_string())?.into_int_value();
            let promise = self.unpack_union_payload(
                payload,
                &HirType::Promise(resolved.clone()),
            )?.into_pointer_value();
            let promise = self.retain_borrowed_promise_for_consumption(expression, promise)?;
            let rebuilt = self.build_union_value(promise.into(), index, members)?;
            let rebuilt_end = self.builder.get_insert_block()
                .ok_or("return Promise union retain has no ready block")?;
            if rebuilt_end.get_terminator().is_some()
                || !self.return_block_reachable_from_entry(rebuilt_end)
            {
                self.close_return_normalizer_block(rebuilt_end)?;
                test_block = next_block;
                continue;
            }
            self.builder.position_at_end(rebuilt_end);
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            incoming.push((rebuilt, rebuilt_end));
            test_block = next_block;
        }
        self.builder.position_at_end(test_block);
        self.builder.build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;
        incoming.push((union_value, test_block));
        self.builder.position_at_end(merge_block);
        let union_ty = HirType::Union(members.to_vec());
        let phi = self.builder.build_phi(
            self.basic_type(&union_ty)?,
            "returned_promise_union",
        ).map_err(|error| error.to_string())?;
        let incoming_refs = incoming.iter()
            .map(|(value, block)| (value as &dyn BasicValue<'ctx>, *block))
            .collect::<Vec<_>>();
        phi.add_incoming(&incoming_refs);
        Ok(phi.as_basic_value())
    }

    fn compile_native_promise_result_for_return_inner(
        &mut self,
        expression: &HirExpr,
        result_type: &HirType,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let has_direct_promise_output = matches!(result_type, HirType::Promise(_))
            || matches!(result_type, HirType::Union(members)
                if members.iter().any(|member| matches!(member, HirType::Promise(_))));
        if !has_direct_promise_output {
            return self.compile_expr(expression).map(Some);
        }

        if let Some((first, rest)) = self.split_discard_eval_then_prefix(expression) {
            if self.promise_expression_needs_discard(&first) {
                self.compile_and_discard_promise_expression(&first)?;
            } else {
                self.compile_expr(&first)?;
            }
            let first_end = self.builder.get_insert_block()
                .ok_or("return Promise EvalThen prefix has no completion block")?;
            if first_end.get_terminator().is_some()
                || !self.return_block_reachable_from_entry(first_end)
            {
                self.close_return_normalizer_block(first_end)?;
                return Ok(None);
            }
            return self.compile_native_promise_result_for_return_inner(&rest, result_type);
        }

        if let Some((test, consequent, alternate)) =
            self.split_discard_promise_conditional(expression)
        {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let condition = self.compile_expr(&test)?.into_int_value();
            let test_end = self.builder.get_insert_block()
                .ok_or("return Promise conditional has no test block")?;
            if test_end.get_terminator().is_some()
                || !self.return_block_reachable_from_entry(test_end)
            {
                self.close_return_normalizer_block(test_end)?;
                return Ok(None);
            }
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(
                function,
                "return_promise_normalize_then",
            );
            let alternate_block = self.context.append_basic_block(
                function,
                "return_promise_normalize_else",
            );
            let merge_block = self.context.append_basic_block(
                function,
                "return_promise_normalize_end",
            );
            self.builder.position_at_end(test_end);
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;

            let mut incoming = Vec::with_capacity(2);
            self.builder.position_at_end(consequent_block);
            let consequent_value = self.compile_native_promise_result_for_return_inner(
                &consequent,
                result_type,
            )?;
            if let Some(consequent_value) = consequent_value {
                let consequent_end = self.builder.get_insert_block()
                    .ok_or("return Promise conditional has no consequent block")?;
                if consequent_end.get_terminator().is_none()
                    && self.return_block_reachable_from_entry(consequent_end)
                {
                    self.builder.position_at_end(consequent_end);
                    self.builder.build_unconditional_branch(merge_block)
                        .map_err(|error| error.to_string())?;
                    incoming.push((consequent_value, consequent_end));
                } else {
                    self.close_return_normalizer_block(consequent_end)?;
                }
            }

            self.builder.position_at_end(alternate_block);
            let alternate_value = self.compile_native_promise_result_for_return_inner(
                &alternate,
                result_type,
            )?;
            if let Some(alternate_value) = alternate_value {
                let alternate_end = self.builder.get_insert_block()
                    .ok_or("return Promise conditional has no alternate block")?;
                if alternate_end.get_terminator().is_none()
                    && self.return_block_reachable_from_entry(alternate_end)
                {
                    self.builder.position_at_end(alternate_end);
                    self.builder.build_unconditional_branch(merge_block)
                        .map_err(|error| error.to_string())?;
                    incoming.push((alternate_value, alternate_end));
                } else {
                    self.close_return_normalizer_block(alternate_end)?;
                }
            }

            if incoming.is_empty() {
                self.builder.position_at_end(merge_block);
                self.builder.build_unreachable().map_err(|error| error.to_string())?;
                return Ok(None);
            }
            self.builder.position_at_end(merge_block);
            let phi = self.builder.build_phi(
                self.basic_type(result_type)?,
                "returned_promise_result",
            ).map_err(|error| error.to_string())?;
            let incoming_refs = incoming.iter()
                .map(|(value, block)| (value as &dyn BasicValue<'ctx>, *block))
                .collect::<Vec<_>>();
            phi.add_incoming(&incoming_refs);
            return Ok(Some(phi.as_basic_value()));
        }

        if self.return_expression_always_throws(expression) {
            self.compile_expr(expression)?;
            let block = self.builder.get_insert_block()
                .ok_or("return Promise throw has no fallback continuation")?;
            self.close_return_normalizer_block(block)?;
            return Ok(None);
        }

        if self.discard_expression_returns_owned(expression) {
            let value = self.compile_expr(expression)?;
            return self.finish_return_normalizer_value(value);
        }
        match result_type {
            HirType::Promise(_) => {
                let value = self.compile_expr(expression)?;
                let block = self.builder.get_insert_block()
                    .ok_or("return Promise leaf has no completion block")?;
                if block.get_terminator().is_some()
                    || !self.return_block_reachable_from_entry(block)
                {
                    self.close_return_normalizer_block(block)?;
                    return Ok(None);
                }
                let promise = self.retain_borrowed_promise_for_consumption(
                    expression,
                    value.into_pointer_value(),
                )?;
                self.finish_return_normalizer_value(promise.into())
            }
            HirType::Union(members)
                if members.iter().any(|member| matches!(member, HirType::Promise(_))) =>
            {
                if let HirExpr::UnionInject(value, index, _) = expression {
                    let injected = self.compile_expr(value)?;
                    let block = self.builder.get_insert_block()
                        .ok_or("return Promise union injection has no completion block")?;
                    if block.get_terminator().is_some()
                        || !self.return_block_reachable_from_entry(block)
                    {
                        self.close_return_normalizer_block(block)?;
                        return Ok(None);
                    }
                    let injected = if matches!(members.get(*index), Some(HirType::Promise(_))) {
                        self.retain_borrowed_promise_for_consumption(
                            value,
                            injected.into_pointer_value(),
                        )?.into()
                    } else {
                        injected
                    };
                    let union = self.build_union_value(injected, *index, members)?;
                    return self.finish_return_normalizer_value(union);
                }

                let union_value = self.compile_expr(expression)?;
                let block = self.builder.get_insert_block()
                    .ok_or("return Promise union leaf has no completion block")?;
                if block.get_terminator().is_some()
                    || !self.return_block_reachable_from_entry(block)
                {
                    self.close_return_normalizer_block(block)?;
                    return Ok(None);
                }
                let escaped = self.compile_return_promise_union_value_for_escape(
                    expression,
                    union_value,
                    members,
                )?;
                self.finish_return_normalizer_value(escaped)
            }
            _ => {
                let value = self.compile_expr(expression)?;
                self.finish_return_normalizer_value(value)
            }
        }
    }

    pub(super) fn compile_and_store_stack_promise_expression(
        &mut self,
        slot: PointerValue<'ctx>,
        expression: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some((test, consequent, alternate)) = self.split_promise_conditional(expression) {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "stack_promise_then");
            let alternate_block = self.context.append_basic_block(function, "stack_promise_else");
            let merge_block = self.context.append_basic_block(function, "stack_promise_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(consequent_block);
            let consequent_value = self.compile_and_store_stack_promise_expression(slot, &consequent)?;
            let consequent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(alternate_block);
            let alternate_value = self.compile_and_store_stack_promise_expression(slot, &alternate)?;
            let alternate_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(merge_block);
            let phi = self.builder.build_phi(self.context.ptr_type(AddressSpace::default()),
                "stack_stored_promise").map_err(|error| error.to_string())?;
            phi.add_incoming(&[(&consequent_value, consequent_end), (&alternate_value, alternate_end)]);
            return Ok(phi.as_basic_value());
        }
        let flag = *self.stack_promise_slots.get(&slot)
            .ok_or("Promise stack slot was not registered as an owner")?;
        let value = self.compile_expr(expression)?.into_pointer_value();
        let value = self.retain_borrowed_promise_for_consumption(expression, value)?;
        let previous_owned = self.builder.build_load(self.context.bool_type(), flag, "old_stack_promise_owned")
            .map_err(|error| error.to_string())?.into_int_value();
        let function = self.current_function();
        let release_old = self.context.append_basic_block(function, "release_replaced_stack_promise");
        let replace_without_old = self.context.append_basic_block(function, "replace_unowned_stack_promise");
        let store_done = self.context.append_basic_block(function, "stack_promise_replace_done");
        self.builder.build_conditional_branch(previous_owned, release_old, replace_without_old)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(release_old);
        let old = self.builder.build_load(self.context.ptr_type(AddressSpace::default()),
            slot, "replaced_stack_promise").map_err(|error| error.to_string())?.into_pointer_value();
        self.builder.build_store(slot, value).map_err(|error| error.to_string())?;
        self.builder.build_store(flag, self.context.bool_type().const_all_ones())
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_promise_destroy").unwrap(),
            &[old.into()], "release_replaced_stack_promise_owner")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(store_done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(replace_without_old);
        self.builder.build_store(slot, value).map_err(|error| error.to_string())?;
        self.builder.build_store(flag, self.context.bool_type().const_all_ones())
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(store_done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(store_done);
        Ok(value.into())
    }

    fn compile_promise_resolver(
        &mut self,
        resolved: &HirType,
        reject: bool,
        assimilates: bool,
        typed_rejection: bool,
        mixed: bool,
    ) -> Result<FunctionValue<'ctx>, String> {
        let name = format!(
            "__thaw_promise_{}_{}",
            if reject { "reject" } else { "resolve" },
            self.next_lambda
        );
        self.next_lambda += 1;
        let param = if reject {
            HirType::Str
        } else if mixed && matches!(resolved, HirType::Void | HirType::Undefined) {
            HirType::Optional(Box::new(HirType::Promise(Box::new(resolved.clone()))))
        } else if mixed && resolved == &HirType::Null {
            HirType::Nullable(Box::new(HirType::Promise(Box::new(HirType::Null))))
        } else if mixed {
            HirType::Union(vec![
                resolved.clone(),
                HirType::Promise(Box::new(resolved.clone())),
            ])
        } else if assimilates {
            HirType::Promise(Box::new(resolved.clone()))
        } else {
            resolved.clone()
        };
        let params = if !reject && !assimilates && !mixed && resolved == &HirType::Void {
            &[][..]
        } else {
            std::slice::from_ref(&param)
        };
        let function_type = self.function_type(params, &HirType::Void)?;
        let function = self
            .module
            .add_function(&name, function_type, Some(Linkage::Internal));
        let return_block = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let environment = function.get_nth_param(0).unwrap().into_pointer_value();
        let offset = self
            .context
            .i64_type()
            .const_int(CLOSURE_CAPTURE_BASE, false);
        let state_slot = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    environment,
                    &[offset],
                    "resolver_state_capture",
                )
                .map_err(|error| error.to_string())?
        };
        let state = self
            .builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                state_slot,
                "resolver_state",
            )
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let called_slot = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    state,
                    &[self.context.i64_type().const_int(8, false)],
                    "resolver_called_slot",
                )
                .map_err(|error| error.to_string())?
        };
        let called = self
            .builder
            .build_load(self.context.i8_type(), called_slot, "resolver_called")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let first_call = self
            .context
            .append_basic_block(function, "resolver_first_call");
        let complete = self.context.append_basic_block(function, "resolver_complete");
        let uncalled = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                called,
                self.context.i8_type().const_zero(),
                "resolver_uncalled",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(uncalled, first_call, complete)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(first_call);
        self.builder
            .build_store(called_slot, self.context.i8_type().const_int(1, false))
            .map_err(|error| error.to_string())?;
        let promise = self
            .builder
            .build_load(self.context.ptr_type(AddressSpace::default()), state, "promise")
            .map_err(|error| error.to_string())?;
        if mixed && !reject {
            self.compile_mixed_promise_settlement(function, promise.into_pointer_value(), resolved)?;
            self.builder
                .build_unconditional_branch(complete)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(complete);
            self.builder.build_return(None).map_err(|error| error.to_string())?;
            self.builder.position_at_end(return_block);
            return Ok(function);
        }
        let payload = if !reject && !assimilates && resolved == &HirType::Void {
            self.context.ptr_type(AddressSpace::default()).const_null()
        } else if reject || assimilates {
            function.get_nth_param(1).unwrap().into_pointer_value()
        } else {
            let value = function.get_nth_param(1).unwrap();
            let value_type = self.basic_type(resolved)?;
            let slot = self.build_arena_cell(&self.builder, value_type, "promise_result")?;
            self.builder
                .build_store(slot, value)
                .map_err(|error| error.to_string())?;
            slot
        };
        let settle = if assimilates {
            self.module.get_function("thaw_promise_adopt").unwrap()
        } else {
            self.promise_resolve_function(resolved)
        };
        if reject {
            // The reject closure's argument is declared HirType::Str. Record
            // that producer-proven NativeStr before settlement, including
            // computed strings and values converted by Promise.reject.
            // Public runtime rejection pointers remain opaque.
            if !typed_rejection {
                // This resolver owns only a string packet. It must not attach
                // a native descriptor left by an earlier typed producer.
                self.clear_pending_native_text()?;
                self.builder.build_store(self.pending_exception_aggregate_errors().as_pointer_value(),
                    self.context.ptr_type(AddressSpace::default()).const_null())
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_store(
                        self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL)
                            .as_pointer_value(),
                        self.context.i64_type().const_int(4, false),
                    )
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_store(
                        self.pending_exception_object().as_pointer_value(),
                        self.context.ptr_type(AddressSpace::default()).const_null(),
                    )
                    .map_err(|error| error.to_string())?;
            }
            self.mark_pending_native_text(payload)?;
            self.reject_promise_with_pending_exception(
                promise.into_pointer_value(),
                payload,
                "settle_promise",
            )?;
        } else {
            self.builder
                .build_call(
                    settle,
                    &[promise.into(), payload.into()],
                    "settle_promise",
                )
                .map_err(|error| error.to_string())?;
        }
        self.builder
            .build_unconditional_branch(complete)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(complete);
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.builder.position_at_end(return_block);
        Ok(function)
    }

    /// What fulfils a native promise with a `resolved` value in a payload cell (`(promise, cell)`).
    /// An `any`/`JsValue` may hold a thaw-js Promise or thenable, which the promise follows instead.
    /// Those helpers get their bodies in `emit_dynamic_resolve_bodies`, once it is known whether the
    /// program uses thaw-js.
    pub(super) fn promise_resolve_function(&self, resolved: &HirType) -> FunctionValue<'ctx> {
        let name = match resolved {
            HirType::Json => DYNAMIC_RESOLVE_JSON,
            HirType::JsValue => DYNAMIC_RESOLVE_JS_VALUE,
            _ => "thaw_promise_resolve",
        };
        self.module.get_function(name).unwrap_or_else(|| {
            let pointer = self.context.ptr_type(AddressSpace::default());
            let signature = self
                .context
                .void_type()
                .fn_type(&[pointer.into(), pointer.into()], false);
            self.module
                .add_function(name, signature, Some(Linkage::Internal))
        })
    }

    pub(super) fn emit_dynamic_resolve_bodies(&mut self) -> Result<(), String> {
        for (name, resolved) in [
            (DYNAMIC_RESOLVE_JSON, HirType::Json),
            (DYNAMIC_RESOLVE_JS_VALUE, HirType::JsValue),
        ] {
            let Some(function) = self.module.get_function(name) else {
                continue;
            };
            isolated_codegen_scope!(self, {
                self.emit_dynamic_resolve_body(function, &resolved)
            })?;
        }
        Ok(())
    }

    fn emit_dynamic_resolve_body(
        &mut self,
        function: FunctionValue<'ctx>,
        resolved: &HirType,
    ) -> Result<(), String> {
        let promise = function.get_nth_param(0).unwrap().into_pointer_value();
        let cell = function.get_nth_param(1).unwrap().into_pointer_value();
        let entry = self.context.append_basic_block(function, "entry");
        let plain = self.context.append_basic_block(function, "resolve_plain");
        self.builder.position_at_end(entry);
        if self.uses_thaw_js {
            let value = self
                .builder
                .build_load(self.basic_type(resolved)?, cell, "resolved_value")
                .map_err(|error| error.to_string())?;
            let handle = if *resolved == HirType::Json {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_borrowed_handle_id").unwrap(),
                        &[value.into()],
                        "resolved_handle",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_borrowed_handle_id returned no value")?
                    .into_int_value()
            } else {
                value.into_int_value()
            };
            let held = self.context.append_basic_block(function, "resolve_held");
            let follow = self.context.append_basic_block(function, "resolve_follow");
            let unused = self.context.append_basic_block(function, "resolve_unfollowed");
            let has_handle = self
                .builder
                .build_int_compare(
                    IntPredicate::NE,
                    handle,
                    handle.get_type().const_zero(),
                    "resolved_has_handle",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(has_handle, held, plain)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(held);
            let adopted = self
                .builder
                .build_call(self.module.get_function("thaw_promise_new").unwrap(), &[], "adopted")
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_promise_new returned no value")?
                .into_pointer_value();
            // the watch holds its own reference until it settles
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_retain").unwrap(),
                    &[adopted.into()],
                    "adopted_watch_retain",
                )
                .map_err(|error| error.to_string())?;
            let settler = self.compile_thaw_js_pending_settler(resolved, true)?;
            self.builder.position_at_end(held);
            let watched = self
                .builder
                .build_call(
                    self.module.get_function("thaw_tjs_watch_thenable").unwrap(),
                    &[handle.into(), adopted.into(), settler.into()],
                    "watch_thenable",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_tjs_watch_thenable returned no value")?
                .into_int_value();
            let is_thenable = self
                .builder
                .build_int_compare(
                    IntPredicate::NE,
                    watched,
                    watched.get_type().const_zero(),
                    "resolved_is_thenable",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(is_thenable, follow, unused)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(follow);
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_adopt").unwrap(),
                    &[promise.into(), adopted.into()],
                    "adopt_dynamic",
                )
                .map_err(|error| error.to_string())?;
            self.builder.build_return(None).map_err(|error| error.to_string())?;

            self.builder.position_at_end(unused);
            for release in ["release_unused_watch", "release_unused"] {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_promise_destroy").unwrap(),
                        &[adopted.into()],
                        release,
                    )
                    .map_err(|error| error.to_string())?;
            }
            self.builder
                .build_unconditional_branch(plain)
                .map_err(|error| error.to_string())?;
        } else {
            self.builder
                .build_unconditional_branch(plain)
                .map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(plain);
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_resolve").unwrap(),
                &[promise.into(), cell.into()],
                "resolve_dynamic_plain",
            )
            .map_err(|error| error.to_string())?;
        self.builder.build_return(None).map_err(|error| error.to_string())?;
        Ok(())
    }

    fn compile_mixed_promise_settlement(
        &mut self,
        function: FunctionValue<'ctx>,
        promise: PointerValue<'ctx>,
        resolved: &HirType,
    ) -> Result<(), String> {
        let argument = function.get_nth_param(1).unwrap().into_struct_value();
        let discriminator = self.builder
            .build_extract_value(argument, 0, "resolve_kind")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let is_adoption = if matches!(resolved, HirType::Void | HirType::Undefined | HirType::Null) {
            discriminator
        } else {
            self.builder
                .build_int_compare(
                    IntPredicate::EQ,
                    discriminator,
                    discriminator.get_type().const_int(1, false),
                    "resolve_is_adoption",
                )
                .map_err(|error| error.to_string())?
        };
        let adopt = self.context.append_basic_block(function, "resolve_adopt");
        let plain = self.context.append_basic_block(function, "resolve_plain");
        let done = self.context.append_basic_block(function, "resolve_done");
        self.builder
            .build_conditional_branch(is_adoption, adopt, plain)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(adopt);
        let adopted = if matches!(resolved, HirType::Void | HirType::Undefined | HirType::Null) {
            self.builder
                .build_extract_value(argument, 1, "resolve_promise")
                .map_err(|error| error.to_string())?
                .into_pointer_value()
        } else {
            let bits = self.builder
                .build_extract_value(argument, 1, "resolve_promise_bits")
                .map_err(|error| error.to_string())?
                .into_int_value();
            self.unpack_union_payload(bits, &HirType::Promise(Box::new(resolved.clone())))?
                .into_pointer_value()
        };
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_adopt").unwrap(),
                &[promise.into(), adopted.into()],
                "adopt_resolve_value",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(plain);
        let payload = if resolved == &HirType::Void {
            self.context.ptr_type(AddressSpace::default()).const_null()
        } else if matches!(resolved, HirType::Undefined | HirType::Null) {
            let slot = self.build_arena_cell(
                &self.builder, self.basic_type(resolved)?, "mixed_undefined",
            )?;
            let absence = if resolved == &HirType::Null {
                self.context.bool_type().const_int(1, false).into()
            } else {
                self.compile_zero_value(resolved)?
            };
            self.builder
                .build_store(slot, absence)
                .map_err(|error| error.to_string())?;
            slot
        } else {
            let bits = self.builder
                .build_extract_value(argument, 1, "resolve_value_bits")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let value = self.unpack_union_payload(bits, resolved)?;
            let slot = self.build_arena_cell(&self.builder, self.basic_type(resolved)?, "mixed_result")?;
            self.builder
                .build_store(slot, value)
                .map_err(|error| error.to_string())?;
            slot
        };
        self.builder
            .build_call(
                self.promise_resolve_function(resolved),
                &[promise.into(), payload.into()],
                "settle_resolve_value",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        Ok(())
    }

    fn compile_promise_new(
        &mut self,
        executor_expr: &HirExpr,
        resolved: &HirType,
        assimilates: bool,
        typed_rejection: bool,
        mixed_resolver: Option<&HirType>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // `new Promise(nonCallable)` throws synchronously. Evaluate the
        // executor expression once before allocating the Promise, and do not
        // dereference an absent Function closure.
        let retains_start = self.captured_js_retains.len();
        let async_arrow = async_arrow_executor(executor_expr);
        let executor = self.compile_expr(executor_expr)?.into_pointer_value();
        let current = self.current_function();
        let retained: Vec<BasicMetadataValueEnum<'ctx>> = self
            .captured_js_retains
            .split_off(retains_start)
            .into_iter()
            .filter(|(function, _)| *function == current && async_arrow)
            .map(|(_, handle)| handle.into())
            .collect();
        self.guard_callable_closure(executor, "Promise executor is not a function")?;
        let promise = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_new").unwrap(),
                &[],
                "promise_new",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_pointer_value();
        let function = self.current_function();
        let missing_promise = self.context.append_basic_block(function, "promise_new_failed");
        let have_promise = self.context.append_basic_block(function, "promise_new_ready");
        let promise_is_null = self.builder.build_is_null(promise, "promise_new_missing")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(promise_is_null, missing_promise, have_promise)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(missing_promise);
        self.compile_throw_builtin_error("Error", "Promise allocation failed")?;
        self.builder.position_at_end(have_promise);
        // The two escaping resolver closures and the executor's thrown-error path
        // must share the same first-call decision while adoption is still pending.
        let resolver_state = self
            .builder
            .build_call(
                self.module.get_function("thaw_arena_alloc").unwrap(),
                &[
                    self.context.i64_type().const_int(16, false).into(),
                    self.context.i64_type().const_int(8, false).into(),
                ],
                "resolver_state",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("resolver state allocation returned no value")?
            .into_pointer_value();
        let missing_state = self.context.append_basic_block(function, "resolver_state_failed");
        let have_state = self.context.append_basic_block(function, "resolver_state_ready");
        let state_is_null = self.builder.build_is_null(resolver_state, "resolver_state_missing")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(state_is_null, missing_state, have_state)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(missing_state);
        self.builder.build_call(
            self.module.get_function("thaw_promise_destroy").unwrap(),
            &[promise.into()], "destroy_unescaped_promise",
        ).map_err(|error| error.to_string())?;
        self.compile_throw_builtin_error("Error", "Promise resolver allocation failed")?;
        self.builder.position_at_end(have_state);
        // The resolver closures can outlive every other owner of the Promise (`new Promise(r => setTimeout(r, 1))`
        // whose Promise is never used): store it as an arena Promise slot so the resolvers' reachable state holds
        // an internal reference (and a tracing edge) instead of a raw pointer the last `thaw_promise_destroy` frees.
        self.builder
            .build_store(resolver_state, self.context.ptr_type(AddressSpace::default()).const_null())
            .map_err(|error| error.to_string())?;
        self.store_arena_promise_slot(
            resolver_state,
            resolver_state,
            &HirType::Promise(Box::new(resolved.clone())),
            promise.into(),
        )?;
        let called_slot = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    resolver_state,
                    &[self.context.i64_type().const_int(8, false)],
                    "resolver_called_slot",
                )
                .map_err(|error| error.to_string())?
        };
        self.builder
            .build_store(called_slot, self.context.i8_type().const_zero())
            .map_err(|error| error.to_string())?;
        let resolve_fn = self.compile_promise_resolver(
            resolved, false, assimilates, false, mixed_resolver.is_some(),
        )?;
        let reject_fn =
            self.compile_promise_resolver(resolved, true, false, typed_rejection, false)?;
        let resolve_params = if let Some(resolver) = mixed_resolver {
            match resolver {
                HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _) => {
                    params.clone()
                }
                _ => return Err("mixed Promise resolver must be a function".into()),
            }
        } else if assimilates {
            vec![HirType::Promise(Box::new(resolved.clone()))]
        } else if resolved == &HirType::Void {
            Vec::new()
        } else {
            vec![resolved.clone()]
        };
        let resolve = self.allocate_special_closure(resolve_fn, resolver_state, &resolve_params, "resolve_closure")?;
        let missing_resolve = self.builder.build_is_null(resolve, "missing_resolve_closure")
            .map_err(|error| error.to_string())?;
        let resolve_failed = self.context.append_basic_block(function, "promise_resolve_closure_failed");
        let resolve_ready = self.context.append_basic_block(function, "promise_resolve_closure_ready");
        self.builder.build_conditional_branch(missing_resolve, resolve_failed, resolve_ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(resolve_failed);
        self.builder.build_call(self.module.get_function("thaw_promise_destroy").unwrap(),
            &[promise.into()], "destroy_failed_resolve_promise")
            .map_err(|error| error.to_string())?;
        self.compile_throw_builtin_error("Error", "Promise resolve closure allocation failed")?;
        self.builder.position_at_end(resolve_ready);
        let reject = self.allocate_special_closure(reject_fn, resolver_state, &[HirType::Str], "reject_closure")?;
        let missing_reject = self.builder.build_is_null(reject, "missing_reject_closure")
            .map_err(|error| error.to_string())?;
        let reject_failed = self.context.append_basic_block(function, "promise_reject_closure_failed");
        let reject_ready = self.context.append_basic_block(function, "promise_reject_closure_ready");
        self.builder.build_conditional_branch(missing_reject, reject_failed, reject_ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(reject_failed);
        self.builder.build_call(self.module.get_function("thaw_promise_destroy").unwrap(),
            &[promise.into()], "destroy_failed_reject_promise")
            .map_err(|error| error.to_string())?;
        self.compile_throw_builtin_error("Error", "Promise reject closure allocation failed")?;
        self.builder.position_at_end(reject_ready);
        let code = self
            .builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                executor,
                "executor_code",
            )
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let resolve_ty = mixed_resolver.cloned().unwrap_or_else(|| {
            HirType::Function(resolve_params, Box::new(HirType::Void))
        });
        let reject_ty = HirType::Function(vec![HirType::Str], Box::new(HirType::Void));
        let executor_type = self.function_type(&[resolve_ty, reject_ty], &HirType::Void)?;
        self.builder
            .build_indirect_call(
                executor_type,
                code,
                &[executor.into(), resolve.into(), reject.into()],
                "invoke_promise_executor",
            )
            .map_err(|error| error.to_string())?;
        // The executor closure is not kept (no inner closure captures its JsValue variables), so the handles it
        // retained at creation are released once the executor has finished.
        if !retained.is_empty() {
            // The executor may have suspended: then its JsValue captures go when the Promise settles, else now.
            let state = self
                .builder
                .build_call(self.module.get_function("thaw_promise_state").unwrap(), &[promise.into()], "executor_promise_state")
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_promise_state returned no value")?
                .into_int_value();
            let still_pending = self
                .builder
                .build_int_compare(IntPredicate::EQ, state, state.get_type().const_zero(), "executor_promise_pending")
                .map_err(|error| error.to_string())?;
            let function = self.current_function();
            let on_settle = self.context.append_basic_block(function, "executor_release_on_settle");
            let now = self.context.append_basic_block(function, "executor_release_now");
            let joined = self.context.append_basic_block(function, "executor_release_done");
            self.builder
                .build_conditional_branch(still_pending, on_settle, now)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(on_settle);
            self.compile_release_handles_on_settle(promise, &retained, false)?;
            self.builder.build_unconditional_branch(joined).map_err(|error| error.to_string())?;
            self.builder.position_at_end(now);
            for handle in &retained {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[*handle],
                        "release_executor_captured_js_handle",
                    )
                    .map_err(|error| error.to_string())?;
            }
            self.builder.build_unconditional_branch(joined).map_err(|error| error.to_string())?;
            self.builder.position_at_end(joined);
        }
        let pending_slot = self.pending_exception().as_pointer_value();
        let pending = self
            .builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                pending_slot,
                "executor_error",
            )
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let function = self
            .builder
            .get_insert_block()
            .unwrap()
            .get_parent()
            .unwrap();
        let rejected = self
            .context
            .append_basic_block(function, "executor_rejected");
        let complete = self
            .context
            .append_basic_block(function, "executor_complete");
        let has_error = self
            .builder
            .build_is_not_null(pending, "executor_has_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(has_error, rejected, complete)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(rejected);
        let called = self
            .builder
            .build_load(self.context.i8_type(), called_slot, "executor_resolver_called")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let reject_first = self.context.append_basic_block(function, "executor_reject_first");
        let clear_error = self.context.append_basic_block(function, "executor_clear_error");
        let uncalled = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                called,
                self.context.i8_type().const_zero(),
                "executor_resolver_uncalled",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(uncalled, reject_first, clear_error)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(reject_first);
        self.builder
            .build_store(called_slot, self.context.i8_type().const_int(1, false))
            .map_err(|error| error.to_string())?;
        self.reject_promise_with_pending_exception(promise, pending, "reject_executor_throw")?;
        self.builder
            .build_unconditional_branch(clear_error)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(clear_error);
        self.builder
            .build_store(
                pending_slot,
                self.context.ptr_type(AddressSpace::default()).const_null(),
            )
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.builder
            .build_store(
                self.pending_exception_object().as_pointer_value(),
                self.context.ptr_type(AddressSpace::default()).const_null(),
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(
                self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL)
                    .as_pointer_value(),
                self.context.i64_type().const_zero(),
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(complete)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(complete);
        Ok(promise.into())
    }

    fn compile_promise_then(
        &mut self,
        source: &HirExpr,
        callback: &HirExpr,
        input: &HirType,
        output: &HirType,
        on_rejected: bool,
        flatten: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // The chain consumes its input handle: a borrowed source (a field or
        // variable) must be retained first.
        let source_promise = self.compile_expr(source)?.into_pointer_value();
        let source = self.retain_borrowed_promise_for_consumption(source, source_promise)?;
        let closure = self.compile_expr(callback)?.into_pointer_value();
        let adapter = self.compile_promise_chain_adapter(input, output, on_rejected, flatten)?;
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_chain").unwrap(),
                &[
                    source.into(),
                    adapter.as_global_value().as_pointer_value().into(),
                    closure.into(),
                    self.context
                        .i8_type()
                        .const_int(u64::from(on_rejected), false)
                        .into(),
                ],
                "promise_chain",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_chain returned no value".to_string())
    }

    /// Emits the selected settlement adapter without subscribing a source.
    /// Both-handler `.then` uses this twice, then makes one native chain.
    fn compile_promise_chain_adapter(
        &mut self,
        input: &HirType,
        output: &HirType,
        on_rejected: bool,
        flatten: bool,
    ) -> Result<FunctionValue<'ctx>, String> {
        let adapter_name = format!("__thaw_promise_chain_{}", self.next_lambda);
        self.next_lambda += 1;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let adapter_type = self
            .context
            .void_type()
            .fn_type(&[ptr.into(), ptr.into(), ptr.into(), ptr.into()], false);
        let adapter =
            self.module
                .add_function(&adapter_name, adapter_type, Some(Linkage::Internal));
        let return_block = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let context = adapter.get_nth_param(0).unwrap().into_pointer_value();
        let promise = adapter.get_nth_param(1).unwrap();
        let source_promise = adapter.get_nth_param(2).unwrap().into_pointer_value();
        let result = adapter.get_nth_param(3).unwrap().into_pointer_value();
        if on_rejected {
            for (getter, target) in [
                ("thaw_promise_exception_tag", self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL)),
                ("thaw_promise_exception_f64", self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL)),
                ("thaw_promise_exception_i64", self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL)),
                ("thaw_promise_exception_bool", self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL)),
                ("thaw_promise_exception_object", self.pending_exception_object()),
                ("thaw_promise_exception_aggregate_errors", self.pending_exception_aggregate_errors()),
            ] {
                let value = self.builder
                    .build_call(
                        self.module.get_function(getter).unwrap(),
                        &[source_promise.into()],
                        "catch_exception_value",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{getter} returned no value"))?;
                self.builder
                    .build_store(target.as_pointer_value(), value)
                    .map_err(|error| error.to_string())?;
            }
        }
        let rejected_text = if on_rejected {
            let native_text = self.builder.build_call(
                self.module.get_function("thaw_promise_exception_native_text_copy").unwrap(),
                &[source_promise.into()], "chain_native_text",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("native text copy returned no value")?.into_pointer_value();
            let has_text = self.builder.build_is_not_null(native_text, "chain_has_native_text")
                .map_err(|error| error.to_string())?;
            let text = self.builder.build_select(has_text, native_text, result, "chain_rejection_text")
                .map_err(|error| error.to_string())?;
            self.mark_pending_native_text(native_text)?;
            Some(text)
        } else { None };
        let callback_input = if on_rejected { &HirType::Str } else { input };
        let rejection_text = if on_rejected {
            Some(rejected_text.expect("rejection text was captured").into_pointer_value())
        } else {
            None
        };
        let value = if !on_rejected && callback_input == &HirType::Void {
            None
        } else if let Some(text) = rejection_text {
            Some(text.into())
        } else {
            Some(
                self.builder
                    .build_load(self.basic_type(callback_input)?, result, "chain_input")
                    .map_err(|error| error.to_string())?,
            )
        };
        let code = self
            .builder
            .build_load(ptr, context, "chain_code")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let callback_return = if flatten {
            HirType::Promise(Box::new(output.clone()))
        } else {
            output.clone()
        };
        let callback_params = if callback_input == &HirType::Void {
            &[][..]
        } else {
            std::slice::from_ref(callback_input)
        };
        let callback_type = self.function_type(callback_params, &callback_return)?;
        let mut callback_args = vec![context.into()];
        if let Some(value) = value {
            callback_args.push(value.into());
        }
        let previous_active_rejection = if let Some(text) = rejection_text {
            let slot = self.active_rejection_text().as_pointer_value();
            let previous = self
                .builder
                .build_load(ptr, slot, "previous_active_rejection_text")
                .map_err(|error| error.to_string())?;
            self.builder
                .build_store(slot, text)
                .map_err(|error| error.to_string())?;
            Some(previous)
        } else {
            None
        };
        let callback_call = self
            .builder
            .build_indirect_call(callback_type, code, &callback_args, "invoke_chain_callback")
            .map_err(|error| error.to_string())?;
        if let Some(previous) = previous_active_rejection {
            self.builder
                .build_store(self.active_rejection_text().as_pointer_value(), previous)
                .map_err(|error| error.to_string())?;
        }
        let transformed = callback_call.try_as_basic_value().basic();
        if transformed.is_none() && (flatten || output != &HirType::Void) {
            return Err("Promise callback must return a value".into());
        }
        let pending_slot = self.pending_exception().as_pointer_value();
        let pending = self
            .builder
            .build_load(ptr, pending_slot, "chain_error")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let failed = self.context.append_basic_block(adapter, "callback_failed");
        let succeeded = self
            .context
            .append_basic_block(adapter, "callback_succeeded");
        let has_error = self
            .builder
            .build_is_not_null(pending, "callback_has_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(has_error, failed, succeeded)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        self.reject_promise_with_pending_exception(
            promise.into_pointer_value(),
            pending,
            "reject_chain",
        )?;
        self.builder
            .build_store(pending_slot, ptr.const_null())
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.builder.position_at_end(succeeded);
        if on_rejected {
            self.clear_pending_native_text()?;
        }
        if flatten {
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_adopt").unwrap(),
                    &[promise.into(), transformed.unwrap().into()],
                    "adopt_chain",
                )
                .map_err(|error| error.to_string())?;
        } else if output == &HirType::Void {
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_resolve").unwrap(),
                    &[promise.into(), ptr.const_null().into()],
                    "resolve_void_chain",
                )
                .map_err(|error| error.to_string())?;
        } else {
            let output_type = self.basic_type(output)?;
            let output_slot = self.allocate_arena_cell(output_type, "chain_output")?;
            self.builder
                .build_store(output_slot, transformed.unwrap())
                .map_err(|error| error.to_string())?;
            self.builder
                .build_call(
                    self.promise_resolve_function(output),
                    &[promise.into(), output_slot.into()],
                    "resolve_chain",
                )
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.builder.position_at_end(return_block);
        Ok(adapter)
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_promise_then_both(
        &mut self,
        source: &HirExpr,
        fulfilled: Option<&HirExpr>,
        rejected: &HirExpr,
        input: &HirType,
        output: &HirType,
        flatten_fulfilled: bool,
        flatten_rejected: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // These source-visible expressions run once, in member-call order,
        // before either adapter subscribes to the original promise.
        let source_promise = self.compile_expr(source)?.into_pointer_value();
        let source = self.retain_borrowed_promise_for_consumption(source, source_promise)?;
        let fulfilled_closure = fulfilled
            .map(|callback| self.compile_expr(callback).map(BasicValueEnum::into_pointer_value))
            .transpose()?;
        let rejected_closure = self.compile_expr(rejected)?.into_pointer_value();
        let fulfilled_adapter = if fulfilled_closure.is_some() {
            Some(self.compile_promise_chain_adapter(input, output, false, flatten_fulfilled)?)
        } else {
            None
        };
        let rejected_adapter =
            self.compile_promise_chain_adapter(input, output, true, flatten_rejected)?;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let fulfilled_code = fulfilled_adapter
            .map(|adapter| adapter.as_global_value().as_pointer_value())
            .unwrap_or(ptr.const_null());
        let fulfilled_context = fulfilled_closure.unwrap_or(ptr.const_null());
        self.builder.build_call(
            self.module.get_function("thaw_promise_chain_both").unwrap(),
            &[
                source.into(),
                fulfilled_code.into(),
                fulfilled_context.into(),
                rejected_adapter.as_global_value().as_pointer_value().into(),
                rejected_closure.into(),
            ],
            "promise_chain_both",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or_else(|| "thaw_promise_chain_both returned no value".to_string())
    }

    fn compile_promise_finally(
        &mut self,
        source: &HirExpr,
        callback: &HirExpr,
        _input: &HirType,
        callback_return: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let source_promise = self.compile_expr(source)?.into_pointer_value();
        let source_promise = self.retain_borrowed_promise_for_consumption(source, source_promise)?;
        let closure = self.compile_expr(callback)?.into_pointer_value();
        let name = format!("__thaw_promise_finally_{}", self.next_lambda);
        self.next_lambda += 1;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let i8_type = self.context.i8_type();
        let adapter_type = self
            .context
            .void_type()
            .fn_type(
                &[
                    ptr.into(),
                    ptr.into(),
                    ptr.into(),
                    ptr.into(),
                    i8_type.into(),
                ],
                false,
            );
        let adapter = self
            .module
            .add_function(&name, adapter_type, Some(Linkage::Internal));
        let return_block = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let context = adapter.get_nth_param(0).unwrap().into_pointer_value();
        let output = adapter.get_nth_param(1).unwrap();
        let source = adapter.get_nth_param(2).unwrap().into_pointer_value();
        let original = adapter.get_nth_param(3).unwrap();
        let original_rejected = adapter.get_nth_param(4).unwrap().into_int_value();
        let code = self
            .builder
            .build_load(ptr, context, "finally_code")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let callback_type = self.function_type(&[], callback_return)?;
        let call = self
            .builder
            .build_indirect_call(callback_type, code, &[context.into()], "invoke_finally")
            .map_err(|error| error.to_string())?;
        let returned = call.try_as_basic_value().basic();
        let pending_slot = self.pending_exception().as_pointer_value();
        let pending = self
            .builder
            .build_load(ptr, pending_slot, "finally_error")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let failed = self.context.append_basic_block(adapter, "finally_failed");
        let succeeded = self
            .context
            .append_basic_block(adapter, "finally_succeeded");
        let has_error = self
            .builder
            .build_is_not_null(pending, "finally_has_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(has_error, failed, succeeded)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        self.reject_promise_with_pending_exception(
            output.into_pointer_value(),
            pending,
            "reject_finally",
        )?;
        self.builder
            .build_store(pending_slot, ptr.const_null())
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.builder.position_at_end(succeeded);
        if matches!(callback_return, HirType::Promise(_)) {
            let returned = returned
                .ok_or("Promise-returning finally callback produced no value")?
                .into_pointer_value();
            let mut args: Vec<BasicMetadataValueEnum<'ctx>> = vec![
                output.into(),
                returned.into(),
                original.into(),
                original_rejected.into(),
            ];
            for getter in [
                "thaw_promise_exception_tag",
                "thaw_promise_exception_f64",
                "thaw_promise_exception_i64",
                "thaw_promise_exception_bool",
                "thaw_promise_exception_object",
            ] {
                args.push(
                    self.builder
                        .build_call(
                            self.module.get_function(getter).unwrap(),
                            &[source.into()],
                            "finally_exception_value",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or_else(|| format!("{getter} returned no value"))?
                        .into(),
                );
            }
            args.push(source.into());
            self.builder
                .build_call(
                    self.module
                        .get_function("thaw_promise_finally_adopt_with_source")
                        .unwrap(),
                    &args,
                    "wait_finally_promise",
                )
                .map_err(|error| error.to_string())?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else {
            let reject = self
                .context
                .append_basic_block(adapter, "forward_rejection");
            let resolve = self
                .context
                .append_basic_block(adapter, "forward_fulfillment");
            let rejected = self
                .builder
                .build_int_compare(
                    IntPredicate::NE,
                    original_rejected,
                    i8_type.const_zero(),
                    "original_rejected",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(rejected, reject, resolve)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(reject);
            self.reject_promise_with_source_exception(
                output.into_pointer_value(),
                original.into_pointer_value(),
                source,
                "forward_finally_rejection",
            )?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
            self.builder.position_at_end(resolve);
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_resolve").unwrap(),
                    &[output.into(), original.into()],
                    "forward_finally_fulfillment",
                )
                .map_err(|error| error.to_string())?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        self.builder.position_at_end(return_block);
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_finally").unwrap(),
                &[
                    source_promise.into(),
                    adapter.as_global_value().as_pointer_value().into(),
                    closure.into(),
                ],
                "promise_finally",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_finally returned no value".to_string())
    }

    fn compile_sleep(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [milliseconds] = args else {
            return Err("sleep expects exactly one millisecond argument".to_string());
        };
        // `sleep(0)` is the back-edge yield of an async loop: it is a promise-job hop, not a timer turn, so
        // nextTick callbacks and timers wait until the loop's microtask chain drains (Node's `await` in a loop).
        if matches!(milliseconds, HirExpr::Lit(HirLit::F64(zero)) if *zero == 0.0) {
            let promise = self
                .builder
                .build_call(self.module.get_function("thaw_promise_new").unwrap(), &[], "yield_promise")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or_else(|| "thaw_promise_new returned no value".to_string())?;
            // a non-null sentinel payload, as the timer queue resolves a sleep
            let sentinel = self
                .context
                .i64_type()
                .const_int(8, false)
                .const_to_pointer(self.context.ptr_type(AddressSpace::default()));
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_resolve").unwrap(),
                    &[promise.into(), sentinel.into()],
                    "yield_resolve",
                )
                .map_err(|e| e.to_string())?;
            return Ok(promise);
        }
        let milliseconds = self.compile_expr(milliseconds)?.into_float_value();
        let milliseconds = self
            .builder
            .build_float_to_unsigned_int(milliseconds, self.context.i64_type(), "sleep_ms")
            .map_err(|e| e.to_string())?;
        let sleep = self.module.get_function("thaw_sleep_ms").unwrap();
        self.builder
            .build_call(sleep, &[milliseconds.into()], "sleep_promise")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_sleep_ms did not return a promise".to_string())
    }

    fn compile_promise_input_words(
        &mut self, words: usize, name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let pointer = self.context.ptr_type(AddressSpace::default());
        if words == 0 { return Ok(pointer.const_null()); }
        let bytes = words.checked_mul(8).ok_or("Promise input storage size overflow")?;
        let i64_type = self.context.i64_type();
        let storage = self.builder.build_call(
            self.module.get_function("thaw_arena_alloc").unwrap(),
            &[i64_type.const_int(bytes as u64, false).into(), i64_type.const_int(8, false).into()],
            name,
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("Promise input allocation returned void")?.into_pointer_value();
        let function = self.current_function();
        let failed = self.context.append_basic_block(function, "promise_input_allocation_failed");
        let ready = self.context.append_basic_block(function, "promise_input_allocation_ready");
        let missing = self.builder.build_is_null(storage, "promise_input_missing")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(missing, failed, ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        self.compile_throw_builtin_error("Error", "Promise input allocation failed")?;
        self.builder.position_at_end(ready);
        Ok(storage)
    }

    // Array elements are arena-tracked (not counted per use), so each one a
    // combinator consumes needs its own retain, mirroring the borrowed-variable
    // path. A null element makes the retain return 0; the runtime then reports
    // the invalid input itself, as it did before.
    fn retain_promise_array_elements(
        &mut self,
        promises: PointerValue<'ctx>,
        len: IntValue<'ctx>,
    ) -> Result<(), String> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let function = self.current_function();
        let entry = self.builder.get_insert_block().unwrap();
        let check = self.context.append_basic_block(function, "promise_array_retain_check");
        let body = self.context.append_basic_block(function, "promise_array_retain_body");
        let done = self.context.append_basic_block(function, "promise_array_retain_done");
        self.builder.build_unconditional_branch(check).map_err(|error| error.to_string())?;

        self.builder.position_at_end(check);
        let index = self.builder.build_phi(i64_type, "promise_array_retain_index")
            .map_err(|error| error.to_string())?;
        index.add_incoming(&[(&i64_type.const_zero(), entry)]);
        let index_value = index.as_basic_value().into_int_value();
        let more = self.builder
            .build_int_compare(IntPredicate::ULT, index_value, len, "promise_array_retain_more")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(more, body, done).map_err(|error| error.to_string())?;

        self.builder.position_at_end(body);
        let slot = unsafe {
            self.builder
                .build_in_bounds_gep(ptr_type, promises, &[index_value], "promise_array_retain_slot")
                .map_err(|error| error.to_string())?
        };
        let promise = self.builder
            .build_load(ptr_type, slot, "promise_array_retain_element")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_promise_retain").unwrap(),
            &[promise.into()], "promise_array_retain",
        ).map_err(|error| error.to_string())?;
        let next = self.builder
            .build_int_add(index_value, i64_type.const_int(1, false), "promise_array_retain_next")
            .map_err(|error| error.to_string())?;
        let body_end = self.builder.get_insert_block().unwrap();
        index.add_incoming(&[(&next, body_end)]);
        self.builder.build_unconditional_branch(check).map_err(|error| error.to_string())?;

        self.builder.position_at_end(done);
        Ok(())
    }

    fn compile_promise_all(
        &mut self,
        args: &[HirExpr],
        element: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let promises = if args.is_empty() {
            ptr_type.const_null()
        } else {
            let storage = self.compile_promise_input_words(args.len(), "promise_all_storage")?;
            for (index, arg) in args.iter().enumerate() {
                let promise = self.compile_promise_for_consumption(arg)?;
                let slot = unsafe {
                    self.builder
                        .build_in_bounds_gep(
                            ptr_type,
                            storage,
                            &[i64_type.const_int(index as u64, false)],
                            "promise_all_slot",
                        )
                        .map_err(|error| error.to_string())?
                };
                self.builder
                    .build_store(slot, promise)
                    .map_err(|error| error.to_string())?;
            }
            storage
        };
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_all_slots").unwrap(),
                &[
                    promises.into(),
                    i64_type.const_int(args.len() as u64, false).into(),
                    i64_type
                        .const_int(array_element_storage_bytes(element)?, false)
                        .into(),
                ],
                "promise_all",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_all_slots did not return a promise".to_string())
    }

    fn compile_promise_all_array(
        &mut self,
        array: &HirExpr,
        element: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let handle = self.compile_expr(array)?.into_pointer_value();
        let base = self.compile_array_data(handle)?;
        let len = self
            .builder
            .build_load(i64_type, base, "promise_all_len")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let promises = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    base,
                    &[i64_type.const_int(ARRAY_HEADER_BYTES, false)],
                    "promise_all_values",
                )
                .map_err(|error| error.to_string())?
        };
        self.retain_promise_array_elements(promises, len)?;
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_all_slots").unwrap(),
                &[
                    promises.into(),
                    len.into(),
                    i64_type
                        .const_int(
                            if *element == HirType::Void {
                                ARRAY_ELEM_BYTES
                            } else {
                                array_element_storage_bytes(element)?
                            },
                            false,
                        )
                        .into(),
                ],
                "promise_all_array",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_all_slots did not return a promise".to_string())
    }

    fn compile_promise_all_tuple(
        &mut self,
        args: &[HirExpr],
        elements: &[HirType],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if args.len() != elements.len() {
            return Err("Promise.all tuple value/type arity mismatch".into());
        }
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let promises = self.compile_promise_input_words(args.len(), "promise_all_tuple_promises")?;
        let sizes = self.compile_promise_input_words(elements.len(), "promise_all_tuple_sizes")?;
        for (index, (arg, element)) in args.iter().zip(elements).enumerate() {
            let offset = i64_type.const_int(index as u64, false);
            let promise_slot = unsafe {
                self.builder
                    .build_in_bounds_gep(ptr_type, promises, &[offset], "promise_tuple_slot")
                    .map_err(|error| error.to_string())?
            };
            let promise = self.compile_promise_for_consumption(arg)?;
            self.builder
                .build_store(promise_slot, promise)
                .map_err(|error| error.to_string())?;
            let size_slot = unsafe {
                self.builder
                    .build_in_bounds_gep(i64_type, sizes, &[offset], "promise_tuple_size")
                    .map_err(|error| error.to_string())?
            };
            self.builder
                .build_store(
                    size_slot,
                    i64_type.const_int(array_element_storage_bytes(element)?, false),
                )
                .map_err(|error| error.to_string())?;
        }
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_all_typed").unwrap(),
                &[
                    promises.into(),
                    sizes.into(),
                    i64_type.const_int(args.len() as u64, false).into(),
                ],
                "promise_all_tuple",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_all_typed did not return a promise".to_string())
    }

    fn compile_promise_all_settled(
        &mut self,
        args: &[HirExpr],
        element: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let promises = if args.is_empty() {
            ptr_type.const_null()
        } else {
            let storage = self.compile_promise_input_words(args.len(), "promise_all_settled_storage")?;
            for (index, arg) in args.iter().enumerate() {
                let slot = unsafe {
                    self.builder
                        .build_in_bounds_gep(
                            ptr_type,
                            storage,
                            &[i64_type.const_int(index as u64, false)],
                            "promise_all_settled_slot",
                        )
                        .map_err(|error| error.to_string())?
                };
                let promise = self.compile_promise_for_consumption(arg)?;
                self.builder
                    .build_store(slot, promise)
                    .map_err(|error| error.to_string())?;
            }
            storage
        };
        self.build_promise_all_settled_call(
            promises,
            i64_type.const_int(args.len() as u64, false),
            element,
            "promise_all_settled",
        )
    }

    fn compile_promise_all_settled_array(
        &mut self,
        array: &HirExpr,
        element: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let handle = self.compile_expr(array)?.into_pointer_value();
        let base = self.compile_array_data(handle)?;
        let len = self
            .builder
            .build_load(i64_type, base, "promise_all_settled_len")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let promises = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    base,
                    &[i64_type.const_int(ARRAY_HEADER_BYTES, false)],
                    "promise_all_settled_values",
                )
                .map_err(|error| error.to_string())?
        };
        self.retain_promise_array_elements(promises, len)?;
        self.build_promise_all_settled_call(promises, len, element, "promise_all_settled_array")
    }

    fn build_promise_all_settled_call(
        &mut self,
        promises: PointerValue<'ctx>,
        len: IntValue<'ctx>,
        element: &HirType,
        name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64_type = self.context.i64_type();
        self.builder
            .build_call(
                self.module
                    .get_function("thaw_promise_all_settled")
                    .unwrap(),
                &[
                    promises.into(),
                    len.into(),
                    i64_type
                        .const_int(array_element_storage_bytes(element)?, false)
                        .into(),
                ],
                name,
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_promise_all_settled did not return a promise".to_string())
    }

    fn compile_promise_race(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_first_settled_combinator(args, "thaw_promise_race", "promise_race")
    }

    fn compile_promise_any(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_first_settled_combinator(args, "thaw_promise_any", "promise_any")
    }

    fn compile_first_settled_combinator(
        &mut self,
        args: &[HirExpr],
        runtime_symbol: &str,
        label: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let storage = self.compile_promise_input_words(args.len(), &format!("{label}_storage"))?;
        for (index, arg) in args.iter().enumerate() {
            let slot = unsafe {
                self.builder
                    .build_in_bounds_gep(
                        ptr_type,
                        storage,
                        &[i64_type.const_int(index as u64, false)],
                        &format!("{label}_slot"),
                    )
                    .map_err(|error| error.to_string())?
            };
            let promise = self.compile_promise_for_consumption(arg)?;
            self.builder
                .build_store(slot, promise)
                .map_err(|error| error.to_string())?;
        }
        self.builder
            .build_call(
                self.module.get_function(runtime_symbol).unwrap(),
                &[
                    storage.into(),
                    i64_type.const_int(args.len() as u64, false).into(),
                ],
                label,
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("{runtime_symbol} did not return a promise"))
    }

    fn compile_promise_race_array(
        &mut self,
        array: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_first_settled_array(array, "thaw_promise_race", "promise_race")
    }

    fn compile_promise_any_array(
        &mut self,
        array: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_first_settled_array(array, "thaw_promise_any", "promise_any")
    }

    fn compile_first_settled_array(
        &mut self,
        array: &HirExpr,
        runtime_symbol: &str,
        label: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let handle = self.compile_expr(array)?.into_pointer_value();
        let base = self.compile_array_data(handle)?;
        let len = self
            .builder
            .build_load(i64_type, base, &format!("{label}_len"))
            .map_err(|error| error.to_string())?
            .into_int_value();
        let promises = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    base,
                    &[i64_type.const_int(ARRAY_HEADER_BYTES, false)],
                    &format!("{label}_values"),
                )
                .map_err(|error| error.to_string())?
        };
        self.retain_promise_array_elements(promises, len)?;
        self.builder
            .build_call(
                self.module.get_function(runtime_symbol).unwrap(),
                &[promises.into(), len.into()],
                &format!("{label}_array"),
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("{runtime_symbol} did not return a promise"))
    }

    fn compile_await(&mut self, inner: &HirExpr) -> Result<BasicValueEnum<'ctx>, String> {
        let is_sleep = matches!(
            inner,
            HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "sleep")
        );
        // `await` on a `Union` where exactly one member is `Promise<T>`
        // and the other is already plain `T` (round25's own union-return-
        // type inference lets an unannotated function return a `Promise`
        // on one branch, a plain value on another -- e.g. `function pick
        // (flag: boolean) { return flag ? Promise.resolve(5) : 10; }`)
        // reaches this ordinary/blocking fallback because the async-frame
        // planner's own `is_frame_await_source` only recognizes a value
        // *known* to always be a `Promise<T>`, never "maybe a Promise" --
        // so it's never hoisted into a real coroutine suspend, and this
        // function's own "just return the value unchanged" behavior
        // below is only correct for an operand that provably never *is*
        // a Promise. Confirmed empirically: this genuinely was wrong,
        // printing the live `Promise` object itself instead of its
        // resolved payload. Blocking-drive it, exactly like `sleep`
        // already does just below -- not a true coroutine suspend, but a
        // real, narrow, already-accepted trade-off (this shape means the
        // *whole* enclosing async function blocks the thread while
        // waiting, rather than cooperatively yielding), matching `sleep`'s
        // own existing strategy precisely. A union with more than one
        // non-`Promise` member, or a non-`Promise` member that isn't
        // exactly the resolved payload type, falls through unchanged --
        // not attempted this round, no tracked case needs it.
        if let Some(HirType::Union(members)) = self.expr_hir_type(inner) {
            let promise_member = members.iter().enumerate().find_map(|(index, member)| {
                if let HirType::Promise(resolved) = member {
                    Some((index, resolved.as_ref().clone()))
                } else {
                    None
                }
            });
            if let Some((promise_index, resolved)) = promise_member {
                let other_members = members
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != promise_index)
                    .map(|(_, member)| member)
                    .collect::<Vec<_>>();
                if other_members.len() == 1 && other_members[0] == &resolved {
                    return self.compile_await_promise_union(inner, promise_index, &resolved);
                }
            }
        }
        // `await <Promise<void>>` outside an async frame (top level, a plain closure) has no
        // suspension point to hoist into: drive the event loop until it settles, like the typed
        // `AwaitPromise` does for a value-carrying promise.
        let void_promise = match inner {
            HirExpr::PromiseNew(_, resolved, _, _) | HirExpr::PromiseNewMixed(_, resolved, _, _) => *resolved == HirType::Void,
            _ => matches!(self.expr_hir_type(inner), Some(HirType::Promise(resolved)) if *resolved == HirType::Void),
        };
        if void_promise {
            let promise = self.compile_promise_for_consumption(inner)?;
            self.drive_promise_to_completion(promise)?;
            return Ok(self.context.ptr_type(AddressSpace::default()).const_null().into());
        }
        let value = self.compile_expr(inner)?;
        if !is_sleep {
            // User-defined async functions still use the V1 synchronous ABI.
            return Ok(value);
        }

        let promise = value.into_pointer_value();
        let run_until = self
            .module
            .get_function("thaw_runtime_run_until_resolved")
            .unwrap();
        let result = self
            .builder
            .build_call(run_until, &[promise.into()], "await_result")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_runtime_run_until_resolved did not return a value")?
            .into_pointer_value();
        let resolved = self
            .builder
            .build_is_not_null(result, "await_resolved")
            .map_err(|e| e.to_string())?;
        Ok(resolved.into())
    }

    /// `compile_await`'s own `Union` case: `inner` is a tagged-union value
    /// (the same `{tag, payload}` struct `HirExpr::UnionInject`/`UnionTag`/
    /// `UnionValue` already build/read) whose `promise_index`'th member is
    /// `Promise<resolved>` and whose one remaining member is already plain
    /// `resolved`. Evaluated once, then a genuine *runtime* branch on the
    /// union's own discriminant: the `Promise` arm blocking-drives it to
    /// completion (`drive_promise_to_resolved_value`, the same helper a
    /// statically-known `Promise<T>` await already uses outside a real
    /// coroutine frame); the other arm decodes the already-resolved payload
    /// directly (`unpack_union_payload`, the same decode `UnionValue`'s own
    /// codegen uses). Both arms merge into one native value of `resolved`'s
    /// own type via a phi node.
    fn compile_await_promise_union(
        &mut self,
        inner: &HirExpr,
        promise_index: usize,
        resolved: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some((test, consequent, alternate)) = self.split_promise_conditional(inner) {
            self.prepromote_branch_captures(&test, &[
                HirStmt::Expr(consequent.clone()),
                HirStmt::Expr(alternate.clone()),
            ])?;
            let function = self.current_function();
            let consequent_block = self.context.append_basic_block(function, "await_union_then");
            let alternate_block = self.context.append_basic_block(function, "await_union_else");
            let merge_block = self.context.append_basic_block(function, "await_union_conditional_end");
            let condition = self.compile_expr(&test)?.into_int_value();
            self.builder.build_conditional_branch(condition, consequent_block, alternate_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(consequent_block);
            let consequent = self.compile_await_promise_union(&consequent, promise_index, resolved)?;
            let consequent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(alternate_block);
            let alternate = self.compile_await_promise_union(&alternate, promise_index, resolved)?;
            let alternate_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(merge_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(merge_block);
            let phi = self.builder.build_phi(self.basic_type(resolved)?, "await_union_conditional_result")
                .map_err(|error| error.to_string())?;
            phi.add_incoming(&[(&consequent, consequent_end), (&alternate, alternate_end)]);
            return Ok(phi.as_basic_value());
        }

        if let HirExpr::UnionInject(value, index, _) = inner {
            if *index == promise_index {
                let promise = self.compile_promise_for_consumption(value)?;
                return self.drive_promise_to_resolved_value(promise, resolved);
            }
            return self.compile_expr(value);
        }

        let union = self.compile_expr(inner)?.into_struct_value();
        let tag = self
            .builder
            .build_extract_value(union, 0, "await_union_tag")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let payload = self
            .builder
            .build_extract_value(union, 1, "await_union_payload")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let is_promise = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                tag,
                tag.get_type().const_int(promise_index as u64, false),
                "await_union_is_promise",
            )
            .map_err(|error| error.to_string())?;

        let function = self.current_function();
        let promise_bb = self.context.append_basic_block(function, "await_union_promise");
        let value_bb = self.context.append_basic_block(function, "await_union_value");
        let merge_bb = self.context.append_basic_block(function, "await_union_merge");
        self.builder
            .build_conditional_branch(is_promise, promise_bb, value_bb)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(promise_bb);
        let promise_ptr = self
            .unpack_union_payload(payload, &HirType::Promise(Box::new(resolved.clone())))?
            .into_pointer_value();
        let promise_ptr = self.retain_borrowed_promise_for_consumption(inner, promise_ptr)?;
        let promise_result = self.drive_promise_to_resolved_value(promise_ptr, resolved)?;
        let promise_bb_end = self.builder.get_insert_block().unwrap();
        self.builder
            .build_unconditional_branch(merge_bb)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(value_bb);
        let plain_result = self.unpack_union_payload(payload, resolved)?;
        let value_bb_end = self.builder.get_insert_block().unwrap();
        self.builder
            .build_unconditional_branch(merge_bb)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(merge_bb);
        let result_type = self.basic_type(resolved)?;
        let phi = self
            .builder
            .build_phi(result_type, "await_union_result")
            .map_err(|error| error.to_string())?;
        phi.add_incoming(&[
            (&promise_result, promise_bb_end),
            (&plain_result, value_bb_end),
        ]);
        Ok(phi.as_basic_value())
    }

    /// Drives a typed Promise that remains inside a synchronous closure (for
    /// example the selected branch of a short-circuit expression) and loads
    /// its native payload. Ordinary async-function awaits are frame-split
    /// before reaching this fallback.
    fn compile_typed_blocking_await(
        &mut self,
        inner: &HirExpr,
        resolved: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let promise = self.compile_promise_for_consumption(inner)?;
        self.drive_promise_to_resolved_value(promise, resolved)
    }

    /// Preserve the full rejection reason before the settled Promise is destroyed.
    /// Both value-taking and void blocking awaits enter this only on failure.
    fn copy_blocking_promise_exception_metadata(
        &mut self,
        promise: PointerValue<'ctx>,
    ) -> Result<(), String> {
        for (getter, target) in [
            ("thaw_promise_exception_tag", self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL)),
            ("thaw_promise_exception_f64", self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL)),
            ("thaw_promise_exception_i64", self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL)),
            ("thaw_promise_exception_bool", self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL)),
            ("thaw_promise_exception_object", self.pending_exception_object()),
            ("thaw_promise_exception_aggregate_errors", self.pending_exception_aggregate_errors()),
            ("thaw_promise_exception_native", self.pending_exception_native()),
        ] {
            let value = self.builder
                .build_call(
                    self.module.get_function(getter).unwrap(),
                    &[promise.into()],
                    "blocking_await_exception_value",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or_else(|| format!("{getter} returned no value"))?;
            self.builder
                .build_store(target.as_pointer_value(), value)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// The value-taking half of `compile_typed_blocking_await`, for a
    /// caller that already has a compiled `Promise<T>` pointer in hand
    /// (rather than an `HirExpr` to compile) -- e.g. a native callback's
    /// raw return value from an indirect call
    /// (`compile_napi_value_callback`). Drives it to completion, checks
    /// fulfilled/rejected state, loads the resolved payload as
    /// `resolved`'s native representation (propagating a rejection as a
    /// pending thaw exception the same way an ordinary `await` does), and
    /// destroys the promise.
    fn drive_promise_to_resolved_value(
        &mut self,
        promise: PointerValue<'ctx>,
        resolved: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let result = self.call_await_blocking(promise)?;
        let state = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_state").unwrap(),
                &[promise.into()],
                "blocking_await_state",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("typed Promise has no state")?
            .into_int_value();
        let rejected = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                state,
                self.context.i8_type().const_int(2, false),
                "blocking_await_rejected",
            )
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let failed = self
            .context
            .append_basic_block(function, "blocking_await_failed");
        let succeeded = self
            .context
            .append_basic_block(function, "blocking_await_succeeded");
        let merge = self
            .context
            .append_basic_block(function, "blocking_await_merge");
        self.builder
            .build_conditional_branch(rejected, failed, succeeded)
            .map_err(|error| error.to_string())?;

        let llvm_type = self.basic_type(resolved)?;
        self.builder.position_at_end(failed);
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), result)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        let native_text = self.builder.build_call(
            self.module.get_function("thaw_promise_exception_native_text_copy").unwrap(),
            &[promise.into()], "blocking_await_native_text",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native text copy returned no value")?.into_pointer_value();
        let has_native_text = self.builder.build_is_not_null(native_text, "blocking_await_native_text_present")
            .map_err(|error| error.to_string())?;
        let pending_value = self.builder.build_select(
            has_native_text, native_text, result, "blocking_await_native_text_pending",
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), pending_value)
            .map_err(|error| error.to_string())?;
        self.mark_pending_native_text(native_text)?;
        self.copy_blocking_promise_exception_metadata(promise)?;
        let default = llvm_type.const_zero();
        self.builder
            .build_unconditional_branch(merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(succeeded);
        let value = self
            .builder
            .build_load(llvm_type, result, "await_typed_value")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge);
        let phi = self
            .builder
            .build_phi(llvm_type, "blocking_await_value")
            .map_err(|error| error.to_string())?;
        phi.add_incoming(&[(&default, failed), (&value, succeeded)]);
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[promise.into()],
                "destroy_blocking_await",
            )
            .map_err(|error| error.to_string())?;
        self.branch_on_pending_exception()?;
        Ok(phi.as_basic_value())
    }

    /// `thaw_runtime_await_blocking`, plus the thaw-js event loop when it is linked: a timer or worker
    /// callback that settles `promise` through a dynamic (thaw-js) call runs only inside that loop
    /// (as in the async `main` entry), so a pending promise gets one idle drain and a second wait.
    fn call_await_blocking(&mut self, promise: PointerValue<'ctx>) -> Result<PointerValue<'ctx>, String> {
        let result = self.call_await_blocking_idle(promise)?;
        // Nothing can settle it any more (no timer, fd, server or thaw-js work): Node ends a program stuck on an
        // unsettled top-level await with a warning and exit code 13.
        let state = self.builder
            .build_call(self.module.get_function("thaw_promise_state").unwrap(), &[promise.into()], "await_blocking_final_state")
            .map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("typed Promise has no state")?
            .into_int_value();
        let pending = self.builder
            .build_int_compare(IntPredicate::EQ, state, self.context.i8_type().const_zero(), "await_blocking_unsettled")
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let unsettled = self.context.append_basic_block(function, "await_blocking_unsettled_exit");
        let settled = self.context.append_basic_block(function, "await_blocking_settled_continue");
        self.builder.build_conditional_branch(pending, unsettled, settled).map_err(|error| error.to_string())?;
        self.builder.position_at_end(unsettled);
        self.builder
            .build_call(self.module.get_function("thaw_runtime_unsettled_await").unwrap(), &[], "unsettled_top_level_await")
            .map_err(|error| error.to_string())?;
        self.builder.build_unreachable().map_err(|error| error.to_string())?;
        self.builder.position_at_end(settled);
        Ok(result)
    }

    fn call_await_blocking_idle(&mut self, promise: PointerValue<'ctx>) -> Result<PointerValue<'ctx>, String> {
        let await_blocking = self.module.get_function("thaw_runtime_await_blocking").unwrap();
        let first = self.builder
            .build_call(await_blocking, &[promise.into()], "await_blocking_result")
            .map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("typed Promise did not settle")?
            .into_pointer_value();
        if !self.uses_thaw_js {
            return Ok(first);
        }
        let state = self.builder
            .build_call(self.module.get_function("thaw_promise_state").unwrap(), &[promise.into()], "await_blocking_state")
            .map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("typed Promise has no state")?
            .into_int_value();
        let pending = self.builder
            .build_int_compare(IntPredicate::EQ, state, self.context.i8_type().const_zero(), "await_blocking_pending")
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let first_end = self.builder.get_insert_block().unwrap();
        let drain = self.context.append_basic_block(function, "await_blocking_drain_js");
        let merge = self.context.append_basic_block(function, "await_blocking_drained");
        self.builder.build_conditional_branch(pending, drain, merge).map_err(|error| error.to_string())?;
        self.builder.position_at_end(drain);
        self.builder
            .build_call(self.module.get_function("thaw_tjs_run_event_loop").unwrap(), &[], "await_blocking_js_loop")
            .map_err(|error| error.to_string())?;
        let second = self.builder
            .build_call(await_blocking, &[promise.into()], "await_blocking_result_after_js")
            .map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("typed Promise did not settle")?
            .into_pointer_value();
        let drain_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(merge).map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge);
        let phi = self.builder
            .build_phi(self.context.ptr_type(AddressSpace::default()), "await_blocking_settled")
            .map_err(|error| error.to_string())?;
        phi.add_incoming(&[(&first, first_end), (&second, drain_end)]);
        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// The `Promise<void>` counterpart to `drive_promise_to_resolved_value`,
    /// for a resolved type with no native representation to `build_load`
    /// (`void` carries no payload). Drives the promise to completion,
    /// propagates a rejection as a pending thaw exception the same way,
    /// and destroys the promise -- without attempting to load a value.
    fn drive_promise_to_completion(&mut self, promise: PointerValue<'ctx>) -> Result<(), String> {
        let result = self.call_await_blocking(promise)?;
        let state = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_state").unwrap(),
                &[promise.into()],
                "blocking_await_void_state",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("typed Promise has no state")?
            .into_int_value();
        let rejected = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                state,
                self.context.i8_type().const_int(2, false),
                "blocking_await_void_rejected",
            )
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let failed = self
            .context
            .append_basic_block(function, "blocking_await_void_failed");
        let merge = self
            .context
            .append_basic_block(function, "blocking_await_void_merge");
        self.builder
            .build_conditional_branch(rejected, failed, merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), result)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        let native_text = self.builder.build_call(
            self.module.get_function("thaw_promise_exception_native_text_copy").unwrap(),
            &[promise.into()], "blocking_await_void_native_text",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native text copy returned no value")?.into_pointer_value();
        let has_native_text = self.builder.build_is_not_null(native_text, "blocking_await_void_native_text_present")
            .map_err(|error| error.to_string())?;
        let pending_value = self.builder.build_select(
            has_native_text, native_text, result, "blocking_await_void_native_text_pending",
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), pending_value)
            .map_err(|error| error.to_string())?;
        self.mark_pending_native_text(native_text)?;
        self.copy_blocking_promise_exception_metadata(promise)?;
        self.builder
            .build_unconditional_branch(merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge);
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[promise.into()],
                "destroy_blocking_await_void",
            )
            .map_err(|error| error.to_string())?;
        self.branch_on_pending_exception()
    }
}

/// Whether `executor` is the `new Promise` executor an `async` arrow lowers to, and no closure inside it captures one
/// of its JsValue variables (such a closure could keep the executor's captured handles alive past the Promise).
fn async_arrow_executor(executor: &HirExpr) -> bool {
    let HirExpr::Lambda(captures, params, _, body) = executor else { return false };
    let [param] = params.as_slice() else { return false };
    let inner = thaw_hir::closure_captured_names_in_while(body, &[]);
    param.name.starts_with("__thaw_async_arrow_resolve_")
        && !captures.iter().any(|capture| capture.ty == HirType::JsValue && inner.contains(&capture.name))
}
