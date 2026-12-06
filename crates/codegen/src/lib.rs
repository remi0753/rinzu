//! Shared Cranelift lowering used by the baseline JIT and AOT object emitter.

#[cfg(feature = "test-allocation-probe")]
pub mod allocation_probe;
mod baseline;
mod clif;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod compiled_runtime;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub use compiled_runtime::CompiledRuntimeLibrary;
mod data_schema;
mod error_sources;
#[cfg(unix)]
mod json_schema;
pub use error_sources::format_error_traces;
mod function_reference;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod jit_memory;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod native_binding;
mod native_call;
#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod native_library;
mod native_record;
pub use native_call::NativeCallPlan;
pub use native_record::source_native_record_layouts;
mod scalar_backend;
mod source_async;
mod source_failure;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub use clif::native_abi as source_native_abi;
pub mod source_package;
mod task_error_origin;
#[cfg(test)]
#[path = "../test-support/library.rs"]
mod test_library;

pub mod aot_native;
mod async_dispatch;
pub use async_dispatch::{AsyncDispatch, async_dispatch};
#[cfg(feature = "test-c-lowering-probe")]
pub use baseline::inspect_source_async_clif;
pub use baseline::{
    AotDataType, AotFunctionMetadata, BaselineAotObject, BaselineFailure, BaselineOptions,
    BaselineRun, emit_baseline_aot_object, emit_baseline_aot_object_for_target,
    emit_static_sync_aot_object_for_target, run_baseline_jit, run_baseline_jit_with_arguments,
    run_baseline_jit_with_options, run_baseline_jit_with_package_bindings,
    run_baseline_jit_with_startup, uses_async_runtime,
};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub use baseline::{CompiledAsyncJit, source_async_jit_plans};
pub use baseline::{
    emit_static_async_aot_object_for_target, emit_static_async_native_aot_object_for_target,
    emit_sync_aot_object_for_target,
};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub use clif::{
    AsyncJitCode, AsyncJitCompiler, AsyncJitFunctionCache, AsyncJitImage, PreparedAsyncJit,
};
#[cfg(all(
    feature = "test-dispatcher-probe",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub use source_async::configure_foreign_return_probe;
pub use source_async::{
    CallbackReturnEvidence, ForeignInvocationEvidence, FutureAdmission, SourceAsyncEvent,
    SourceAsyncOptions, SourceAsyncRun, SourceHeapEvidence, SourceNativeCallEvidence,
    SourceWorkerHeapEvidence, run_source_async, run_source_async_report,
    run_source_async_report_with_startup, run_source_async_with_startup,
};
mod native_resources;
pub use native_resources::{CallbackPoolEvidence, NativeProcessEvidence};

/// Private generated object/runtime contract; public native ABI versions are separate.
pub const BASELINE_RUNTIME_ABI_REVISION: &str = "rinzu-baseline-0.5-r195";
/// Internal object descriptor version for the precompiled AOT runtime.
pub const AOT_APP_ABI_VERSION: u32 = 6;

/// Private macOS arm64 C Context contract; generated C asserts this field offset.
pub const C_CONTEXT_PENDING_PRIMARY_OFFSET: i32 = 200;
/// The same private C Context contract used by direct Source stores.
pub const C_CONTEXT_FAILURE_ORIGIN_OFFSET: i32 = 904;
/// Kept equal to the generated runtime's Future handle base by a C assertion.
pub const C_ASYNC_HANDLE_BASE: i64 = 1 << 61;

use clif::isa::native_isa;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CompileEvidence {
    pub stack_map_count: usize,
    pub stack_map_entry_count: usize,
    pub code_size: usize,
}

/// The same identities used by generated source diagnostics and callback sites.
pub fn resource_source_files(
    module: &rinzu_compiler::IrModule,
) -> std::collections::BTreeMap<u64, String> {
    baseline::source_identities(module).1
}
fn ensure_scalar_backend(
    module: &rinzu_compiler::IrModule,
    scalar_values: bool,
) -> anyhow::Result<()> {
    ensure_backend(module, scalar_values, false)
}

fn ensure_source_async_backend(module: &rinzu_compiler::IrModule) -> anyhow::Result<()> {
    ensure_backend(
        module,
        true,
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
    )
}

fn ensure_backend(
    module: &rinzu_compiler::IrModule,
    scalar_values: bool,
    supplant: bool,
) -> anyhow::Result<()> {
    fn pending(ty: &rinzu_compiler::Type, scalar_values: bool) -> bool {
        use rinzu_compiler::Type;
        match ty {
            Type::Error => !scalar_values,
            Type::FixedBytes(_) => !scalar_values,
            Type::FunctionReference(_) => !scalar_values,
            Type::List(element) | Type::Future(element) => pending(element, scalar_values),
            Type::Map(key, value) => pending(key, scalar_values) || pending(value, scalar_values),
            _ => false,
        }
    }
    for function in &module.functions {
        anyhow::ensure!(
            !pending(&function.result_type, scalar_values),
            "ABI scalar execution requires the R3 scalar backend"
        );
        for operation in function.blocks.iter().flat_map(|block| &block.operations) {
            anyhow::ensure!(
                !matches!(&operation.kind, rinzu_compiler::OperationKind::LoadLocal { name } if name.contains('.'))
                    && (scalar_values
                        || !matches!(
                            operation.kind,
                            rinzu_compiler::OperationKind::Field { .. }
                                | rinzu_compiler::OperationKind::UpdateRecordField { .. }
                                | rinzu_compiler::OperationKind::ListElement { .. }
                                | rinzu_compiler::OperationKind::EnumPayload { .. }
                        ))
                    && (scalar_values
                        || !matches!(
                            operation.kind,
                            rinzu_compiler::OperationKind::ErrorMessage { .. }
                        )),
                "data field projection execution requires the R3 data backend"
            );
            if let rinzu_compiler::OperationKind::Field { identity, .. }
            | rinzu_compiler::OperationKind::Construct {
                target: identity, ..
            } = &operation.kind
            {
                anyhow::ensure!(
                    !module
                        .source_types
                        .get(identity)
                        .is_some_and(|schema| schema.kind == "opaque"
                            || (!scalar_values && schema.kind == "native-record")),
                    "native data execution requires the R3 native layout backend"
                );
            }
            anyhow::ensure!(
                scalar_values
                    || !matches!(
                        operation.kind,
                        rinzu_compiler::OperationKind::CatchError { .. }
                    ),
                "Error/catch execution requires R3 failure backend"
            );
            anyhow::ensure!(
                supplant
                    || !matches!(
                        operation.kind,
                        rinzu_compiler::OperationKind::ReserveSupplant { .. }
                            | rinzu_compiler::OperationKind::StartSupplant { .. }
                            | rinzu_compiler::OperationKind::SettleSupplant { .. }
                    ),
                "supplant execution requires R4 reservation backend"
            );
            anyhow::ensure!(
                !matches!(
                    operation.kind,
                    rinzu_compiler::OperationKind::SourceNativeCall { ref signature, .. }
                        if signature.is_supplant || (signature.is_async
                            && !(scalar_values && matches!(&signature.binding,
                                rinzu_compiler::ast::NativeBinding::Runtime(_))))
                ),
                "source native execution requires the R4 physical ABI backend"
            );
            anyhow::ensure!(
                (scalar_values
                    || !matches!(
                        operation.kind,
                        rinzu_compiler::OperationKind::NumericConvert { .. }
                    ))
                    && !operation
                        .result
                        .as_ref()
                        .is_some_and(|result| pending(&result.ty, scalar_values)),
                "ABI scalar/conversion execution requires the R3 scalar backend"
            );
        }
    }
    Ok(())
}
