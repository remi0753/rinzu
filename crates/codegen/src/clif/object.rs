//! Emit native objects from the shared managed lowering.
use super::*;
use crate::baseline::{AotFunctionMetadata, BaselineAotObject};
use cranelift_object::{ObjectBuilder, ObjectModule};
use rinzu_runtime::failure::SourcePosition;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AotMode {
    Baseline,
    SyncDescriptor,
    AsyncDescriptor,
}

type NativePlanner<'a> =
    dyn Fn(&BaselineAotObject) -> Result<Option<crate::aot_native::NativeAot>, String> + 'a;

pub(crate) fn emit_async_plans(
    target: Target,
    ir: &IrModule,
    entry: &str,
) -> Result<BaselineAotObject> {
    program_metadata(
        target,
        ir,
        entry,
        &crate::data_schema::DataSchema::new(ir)?,
        &crate::function_reference::ReferenceTargets::new(ir)?,
        crate::native_call::NativeCallPlans::new(ir)?.records,
        false,
    )
}

pub(crate) fn emit_aot(
    target: Target,
    module_ir: &IrModule,
    entry: &str,
    mode: AotMode,
    plan_native: Option<&NativePlanner<'_>>,
) -> Result<BaselineAotObject> {
    let source_async = mode == AotMode::AsyncDescriptor;
    let descriptor = matches!(mode, AotMode::SyncDescriptor | AotMode::AsyncDescriptor);
    let isa = isa::aot_isa(target)?;
    let builder = ObjectBuilder::new(isa, "rinzu-baseline-aot", default_libcall_names())
        .context("create baseline AOT object backend")?;
    let mut module = ObjectModule::new(builder);
    let runtime_functions = declare_runtime_functions(
        &mut module,
        module_ir,
        source_async,
        true,
        uses_direct_c_context(target),
        descriptor,
    )?;
    // The descriptor reaches private managed code through relocations.
    let linkage = if descriptor {
        Linkage::Local
    } else {
        Linkage::Import
    };
    let functions = declare_managed_functions(&mut module, module_ir, linkage)?;
    let mut result = program_metadata(
        target,
        module_ir,
        entry,
        &runtime_functions.data_schema,
        &runtime_functions.reference_targets,
        runtime_functions.native_plans.records.clone(),
        !descriptor,
    )?;
    let mut compile = CompileEvidence {
        stack_map_count: 0,
        stack_map_entry_count: 0,
        code_size: 0,
    };
    let mut cold_calls = (mode == AotMode::SyncDescriptor && uses_direct_c_context(target))
        .then(|| cold_calls::ColdCalls::new(&runtime_functions, &functions));
    for (function_index, function) in module_ir.functions.iter().enumerate() {
        define_function(
            &mut module,
            function,
            function_index,
            &functions,
            &runtime_functions,
            true,
            cold_calls.as_mut(),
            &mut compile,
            None,
            None,
        )?;
        if let Some(entry) = runtime_functions.options.returns.get(&function.name) {
            define_function(
                &mut module,
                function,
                function_index,
                &functions,
                &runtime_functions,
                true,
                cold_calls.as_mut(),
                &mut compile,
                None,
                Some(*entry),
            )?;
        }
    }
    if descriptor {
        let native = plan_native
            .map(|plan| plan(&result).map_err(anyhow::Error::msg))
            .transpose()?
            .flatten();
        app_descriptor::emit(
            &mut module,
            module_ir,
            &runtime_functions.data_schema,
            &functions,
            &result,
            source_async,
            native.as_ref(),
            &runtime_functions.native_stubs,
            &mut compile,
        )?;
    }
    result.object = module
        .finish()
        .emit()
        .context("emit baseline AOT object bytes")?;
    ensure!(!result.object.is_empty(), "baseline AOT object is empty");
    result.compile = compile;
    Ok(result)
}

fn program_metadata(
    target: Target,
    ir: &IrModule,
    entry: &str,
    data_schema: &crate::data_schema::DataSchema,
    references: &crate::function_reference::ReferenceTargets,
    native_call_plans: Vec<crate::NativeCallPlan>,
    emit_c_tables: bool,
) -> Result<BaselineAotObject> {
    let (source_ids, source_files) = source_identities(ir);
    let functions = ir
        .functions
        .iter()
        .enumerate()
        .map(|(index, function)| {
            let range = function.range;
            Ok(AotFunctionMetadata {
                source: SourcePosition {
                    file: source_ids
                        .get(&range.file_id.0)
                        .copied()
                        .unwrap_or(u64::from(range.file_id.0)),
                    start_byte: range.start_byte,
                    end_byte: range.end_byte,
                },
                index,
                name: function.name.clone(),
                symbol: managed_symbol(index, &function.name),
                parameter_count: parameter_count(function)?,
                parameter_types: function.parameter_types.clone(),
                result_type: function.result_type.clone(),
                is_async: function.is_async,
                callback_fallback: function.callback_fallback.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let entry = functions
        .iter()
        .find(|function| function.name == entry)
        .ok_or_else(|| anyhow!("missing AOT entry function {entry}"))?;
    ensure!(
        entry.parameter_count == 0,
        "AOT entry must not take arguments"
    );
    Ok(BaselineAotObject {
        target,
        object: Vec::new(),
        entry_index: entry.index,
        entry_symbol: entry.symbol.clone(),
        functions,
        source_files,
        source_locations_c: if emit_c_tables {
            crate::error_sources::c_source(ir)
        } else {
            String::new()
        },
        data_schema_c: if emit_c_tables {
            data_schema.c_source()
        } else {
            String::new()
        },
        uses_json: data_schema.json.is_some(),
        data_types: data_schema.metadata(),
        reference_targets: references.metadata(),
        native_call_plans,
        native_signatures: ir.source_native_signatures.clone(),
        native_record_schemas: ir.native_records.clone(),
        compile: CompileEvidence {
            stack_map_count: 0,
            stack_map_entry_count: 0,
            code_size: 0,
        },
    })
}
