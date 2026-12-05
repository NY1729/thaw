//! Win64 C ABI for runtime functions that return a struct larger than 8 bytes.
//!
//! The runtime's `extern "C"` functions (written in Rust) return such structs through a hidden `sret` pointer on
//! Windows x64, while LLVM lowers a first-class aggregate return of the same IR type into `rax:rdx`. This pass
//! rewrites every call to an *external* function with a large aggregate return into the explicit `sret` form, so
//! generated code matches the C ABI of the runtime archives. It is a no-op on targets where nothing needs it, and
//! callers only run it for Windows.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::targets::TargetData;
use inkwell::types::{
    AnyType, AnyTypeEnum, BasicMetadataTypeEnum, BasicType, BasicTypeEnum, StructType,
};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValue, CallSiteValue, FunctionValue, InstructionOpcode,
    InstructionValue, Operand,
};
use inkwell::AddressSpace;

pub(crate) fn lower_aggregate_returns<'ctx>(
    context: &'ctx Context,
    module: &Module<'ctx>,
    data: &TargetData,
) -> Result<(), String> {
    let mut targets: Vec<(FunctionValue<'ctx>, StructType<'ctx>)> = Vec::new();
    for function in module.get_functions() {
        if function.count_basic_blocks() != 0
            || function.get_name().to_string_lossy().starts_with("llvm.")
        {
            continue;
        }
        if let Some(BasicTypeEnum::StructType(ty)) = function.get_type().get_return_type() {
            if data.get_abi_size(&ty) > 8 {
                targets.push((function, ty));
            }
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let pointer = context.ptr_type(AddressSpace::default());
    let builder = context.create_builder();
    let sret_kind = Attribute::get_named_enum_kind_id("sret");
    for (old, ty) in targets {
        let name = old.get_name().to_string_lossy().into_owned();
        let mut params: Vec<BasicMetadataTypeEnum<'ctx>> = vec![pointer.into()];
        params.extend(old.get_type().get_param_types());
        let new = module.add_function(
            &format!("{name}.sret"),
            context.void_type().fn_type(&params, false),
            Some(old.get_linkage()),
        );
        let attribute = context.create_type_attribute(sret_kind, ty.as_any_type_enum());
        new.add_attribute(AttributeLoc::Param(0), attribute);
        // Collect first: rewriting mutates the instruction lists being walked.
        let mut calls: Vec<(FunctionValue<'ctx>, InstructionValue<'ctx>)> = Vec::new();
        for function in module.get_functions() {
            for block in function.get_basic_blocks() {
                let mut next = block.get_first_instruction();
                while let Some(instruction) = next {
                    next = instruction.get_next_instruction();
                    if instruction.get_opcode() == InstructionOpcode::Call {
                        if let Ok(call) = CallSiteValue::try_from(instruction) {
                            if call
                                .get_called_fn_value()
                                .is_some_and(|callee| callee == old)
                            {
                                calls.push((function, instruction));
                            }
                        }
                    }
                }
            }
        }
        for (caller, instruction) in calls {
            let call = CallSiteValue::try_from(instruction)
                .map_err(|_| "lost a call instruction".to_string())?;
            let entry = caller
                .get_first_basic_block()
                .ok_or("function without a body")?;
            match entry.get_first_instruction() {
                Some(first) => builder.position_before(&first),
                None => builder.position_at_end(entry),
            }
            let slot = builder
                .build_alloca(ty, "sret_slot")
                .map_err(|e| e.to_string())?;
            builder.position_before(&instruction);
            let mut arguments: Vec<BasicMetadataValueEnum<'ctx>> = vec![slot.into()];
            for index in 0..call.count_arguments() {
                match instruction.get_operand(index) {
                    Some(Operand::Value(value)) => arguments.push(value.into()),
                    _ => {
                        return Err(format!(
                            "call to `{name}` has an unreadable argument {index}"
                        ))
                    }
                }
            }
            let replacement = builder
                .build_call(new, &arguments, "")
                .map_err(|e| e.to_string())?;
            replacement.add_attribute(AttributeLoc::Param(0), attribute);
            let loaded = builder
                .build_load(ty, slot, "sret_value")
                .map_err(|e| e.to_string())?;
            let loaded = loaded
                .as_instruction_value()
                .ok_or("load is not an instruction")?;
            instruction.replace_all_uses_with(&loaded);
            instruction.erase_from_basic_block();
        }
        if old
            .as_global_value()
            .as_pointer_value()
            .get_first_use()
            .is_some()
        {
            return Err(format!(
                "`{name}` is used other than by a direct call; cannot lower its aggregate return"
            ));
        }
        // SAFETY: no uses remain (checked above).
        unsafe { old.delete() };
        new.as_global_value().set_name(&name);
    }
    Ok(())
}

#[allow(dead_code)]
fn _assert_any(_: AnyTypeEnum<'_>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::context::Context;

    #[test]
    fn large_aggregate_returns_become_sret() {
        let context = Context::create();
        let module = context.create_module("t");
        let pointer = context.ptr_type(AddressSpace::default());
        let pair = context.struct_type(&[context.i64_type().into(), pointer.into()], false);
        let external = module.add_function(
            "runtime_pair",
            pair.fn_type(&[context.i64_type().into()], false),
            None,
        );
        let builder = context.create_builder();
        let caller = module.add_function("caller", context.i64_type().fn_type(&[], false), None);
        builder.position_at_end(context.append_basic_block(caller, "entry"));
        let result = builder
            .build_call(
                external,
                &[context.i64_type().const_int(7, false).into()],
                "r",
            )
            .unwrap()
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = builder.build_extract_value(result, 0, "v").unwrap();
        builder.build_return(Some(&value)).unwrap();
        let data = TargetData::create(
            "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128",
        );
        lower_aggregate_returns(&context, &module, &data).unwrap();
        module.verify().unwrap();
        let ir = module.print_to_string().to_string();
        assert!(
            ir.contains("declare void @runtime_pair(ptr sret({ i64, ptr })"),
            "{ir}"
        );
        assert!(
            ir.contains("call void @runtime_pair(ptr sret({ i64, ptr })"),
            "{ir}"
        );
        assert!(!ir.contains("= call { i64, ptr }"), "{ir}");
    }
}
