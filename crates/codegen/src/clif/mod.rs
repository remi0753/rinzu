//! Cranelift lowering shared by AOT objects and the host JIT.
use std::collections::{BTreeMap, HashMap, HashSet};

mod app_descriptor;
mod cold_calls;
mod integer_ranges;
pub(crate) mod isa;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod jit;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod jit_runtime;
mod link_values;
mod list_access;
mod list_bounds;
mod lowering;
pub mod native_abi;
mod native_bytes;
mod native_field;
mod native_list;
mod native_lookup;
mod native_map;
mod native_number;
mod native_poll;
mod object;
mod options;

use anyhow::{Context, Result, anyhow, bail, ensure};
use rinzu_abi::target::Target;
use rinzu_compiler::{
    BasicBlock, BinaryOperator, BlockId, ConstantValue, IrFunction, IrModule, OperationKind,
    StackRoot, Terminator, Type, UnaryOperator, ValueId,
};

use cranelift_codegen::ir::{AbiParam, InstBuilder, UserFuncName, Value, condcodes::IntCC, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{DataDescription, FuncId, Linkage, Module, default_libcall_names};
use lowering::define_function;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use crate::baseline::{BaselineFailure, BaselineOptions, BaselineRun, CompiledAsyncJit};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use crate::jit_memory::JitMemory;
use crate::{CompileEvidence, baseline::source_identities};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub use jit::{
    AsyncJitCode, AsyncJitCompiler, AsyncJitFunctionCache, AsyncJitImage, PreparedAsyncJit,
};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub(crate) use jit_runtime::run;
pub(crate) use object::{AotMode, emit_aot, emit_async_plans};
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use rinzu_runtime::failure::{ErrorKind, Failure, SourcePosition};

pub(crate) fn uses_direct_c_context(target: Target) -> bool {
    match target {
        Target::Aarch64AppleDarwin | Target::X86_64UnknownLinuxGnu => true,
    }
}

const SOURCE_SYMBOL: &str = "rinzu_baseline_set_source_packed";
const OBSERVE_SOURCE_SYMBOL: &str = "rinzu_baseline_observe_source";
const FAILURE_SYMBOL: &str = "rinzu_baseline_has_failure";
const ROOTS_SYMBOL: &str = "rinzu_baseline_publish_roots_poll";
const PREPARE_ROOTS_SYMBOL: &str = "rinzu_baseline_prepare_roots";
const COMMIT_ROOTS_SYMBOL: &str = "rinzu_baseline_commit_roots_poll";
const ENTRY_SYMBOL: &str = "rinzu_baseline_function_entry";
const CONSTRUCT_SYMBOL: &str = "rinzu_baseline_construct";
const UPDATE_RECORD_FIELD_SYMBOL: &str = "rinzu_baseline_update_record_field";
const DATA_OPERATION_SYMBOL: &str = "rinzu_baseline_data_operation";
const BYTES_SLICE_PAYLOAD_SYMBOL: &str = "rinzu_baseline_bytes_slice_payload";
const INDEXED_OPTION_SYMBOL: &str = "rinzu_baseline_indexed_option";
const BYTES_READ_INT64_LE_SYMBOL: &str = "rinzu_baseline_bytes_read_int64_le";
const BYTES_FIND_OPTION_SYMBOL: &str = "rinzu_baseline_bytes_find_option";
const MAP_GET_OPTION_SYMBOL: &str = "rinzu_baseline_map_get_option";
const BYTES_INT_LENGTH_SYMBOL: &str = "rinzu_baseline_bytes_int_length";
const STRING_SCALAR_LENGTH_SYMBOL: &str = "rinzu_baseline_string_scalar_length";
const COLLECTION_LENGTH_SYMBOL: &str = "rinzu_baseline_collection_length";
const BYTES_SYMBOL: &str = "rinzu_baseline_bytes";
const BYTES_PAD_SYMBOL: &str = "rinzu_baseline_bytes_pad";
const BYTES_LENGTH_SYMBOL: &str = "rinzu_baseline_bytes_length";
const STORE_FIELD_SYMBOL: &str = "rinzu_baseline_store_field";
const PROJECT_SYMBOL: &str = "rinzu_baseline_project";
const ENUM_VARIANT_SYMBOL: &str = "rinzu_baseline_enum_variant";
const VALUE_COMPARE_SYMBOL: &str = "rinzu_baseline_value_compare";
const SCALAR_ARITHMETIC_SYMBOL: &str = "rinzu_baseline_scalar_arithmetic";
const SCALAR_CONVERT_SYMBOL: &str = "rinzu_baseline_scalar_convert";
const HAS_ERROR_SYMBOL: &str = "rinzu_baseline_has_error";
const CATCH_ERROR_SYMBOL: &str = "rinzu_baseline_catch_error";
const STRING_SYMBOL: &str = "rinzu_baseline_string";
const ERROR_MESSAGE_SYMBOL: &str = "rinzu_baseline_error_message";
const ERROR_DATA_SYMBOL: &str = "rinzu_baseline_error_data";
const STDOUT_SYMBOL: &str = "rinzu_baseline_stdout";
const FORMAT_STRING_SYMBOL: &str = "rinzu_baseline_format_string";
const TASK_CONTROL_SYMBOL: &str = "rinzu_baseline_task_control";
const UTF8_LENGTH_SYMBOL: &str = "rinzu_baseline_utf8_length";
const STRING_COMPARE_SYMBOL: &str = "rinzu_baseline_string_compare";
const SCALAR_COMPARE_SYMBOL: &str = "rinzu_baseline_scalar_compare";
const ARITHMETIC_SYMBOL: &str = "rinzu_baseline_checked_arithmetic";
const BEGIN_CLEANUP_SYMBOL: &str = "rinzu_baseline_begin_cleanup";
const END_CLEANUP_SYMBOL: &str = "rinzu_baseline_end_cleanup";
const RESOLVE_DISPATCH_SYMBOL: &str = "rinzu_baseline_resolve_dispatch";
const LEAVE_DISPATCH_SYMBOL: &str = "rinzu_baseline_leave_dispatch";

const OP_NEGATE: i64 = 0;
const OP_ADD: i64 = 1;
const OP_SUBTRACT: i64 = 2;
const OP_MULTIPLY: i64 = 3;
const OP_DIVIDE: i64 = 4;
const OP_REMAINDER: i64 = 5;

struct AsyncRuntimeFunctions {
    task_error_origin: FuncId,
    spawn: FuncId,
    await_value: FuncId,
    call: FuncId,
    service: FuncId,
    supplant_reserve: FuncId,
    supplant_start: FuncId,
    supplant_settle: FuncId,
}

struct RuntimeFunctions {
    options: options::NativeOptions,
    list_accessors: HashMap<String, rinzu_compiler::SourceRange>,
    link_values: bool,
    direct_c_context: bool,
    fixed_dispatch: bool,
    owned_imports: HashSet<FuncId>,
    proven_owner_operations: HashMap<String, HashSet<(BlockId, usize)>>,
    owner_helpers: BTreeMap<&'static str, FuncId>,
    proven_frame_roots: HashMap<String, HashSet<(BlockId, usize)>>,
    proven_frame_memberships: HashMap<String, HashMap<(BlockId, usize), u64>>,
    frame_preserving_calls: HashSet<String>,
    fresh_return_consuming_awaits: HashMap<String, HashSet<(BlockId, usize)>>,
    data_schema: crate::data_schema::DataSchema,
    reference_targets: crate::function_reference::ReferenceTargets,
    native_plans: crate::native_call::NativeCallPlans,
    native_helpers: BTreeMap<&'static str, FuncId>,
    native_stubs: BTreeMap<String, FuncId>,
    source_async: Option<AsyncRuntimeFunctions>,
    set_source: FuncId,
    observe_source: FuncId,
    failure: FuncId,
    entry: FuncId,
    entry_roots: Option<FuncId>,
    publish_roots: FuncId,
    prepare_roots: FuncId,
    root_frame: Option<FuncId>,
    reserve_root_frame: Option<FuncId>,
    publish_root_frame: Option<FuncId>,
    commit_roots: FuncId,
    construct: FuncId,
    construct_option: Option<FuncId>,
    unpack_option: Option<FuncId>,
    update_record_field: FuncId,
    data_operation: FuncId,
    bytes_slice_payload: Option<FuncId>,
    indexed_option: Option<FuncId>,
    bytes_read_int64_le: Option<FuncId>,
    bytes_find_option: Option<FuncId>,
    map_get_option: Option<FuncId>,
    bytes_int_length: FuncId,
    string_scalar_length: FuncId,
    collection_length: FuncId,
    bytes: FuncId,
    bytes_pad: FuncId,
    bytes_length: FuncId,
    store_field: FuncId,
    project: FuncId,
    project_field: Option<FuncId>,
    enum_variant: FuncId,
    value_compare: FuncId,
    arithmetic: FuncId,
    scalar_arithmetic: FuncId,
    scalar_compare: FuncId,
    scalar_convert: FuncId,
    has_error: FuncId,
    catch_error: FuncId,
    source_ids: HashMap<u32, u64>,
    string: FuncId,
    error_message: FuncId,
    error_data: FuncId,
    stdout: FuncId,
    format_string: FuncId,
    utf8_length: FuncId,
    task_control: FuncId,
    string_compare: FuncId,
    begin_cleanup: FuncId,
    end_cleanup: FuncId,
    resolve_dispatch: FuncId,
    leave_dispatch: FuncId,
    retain_return: FuncId,
}

struct FunctionInfo {
    id: FuncId,
    index: usize,
    symbol: String,
    parameter_count: usize,
    is_async: bool,
    signature: cranelift_codegen::ir::Signature,
}

fn declare_managed_functions<M: Module>(
    module: &mut M,
    module_ir: &IrModule,
    linkage: Linkage,
) -> Result<HashMap<String, FunctionInfo>> {
    let mut functions = HashMap::new();
    for (index, function) in module_ir.functions.iter().enumerate() {
        let parameter_count = parameter_count(function)?;
        let signature = managed_signature(module, parameter_count);
        let symbol = managed_symbol(index, &function.name);
        let id = module
            .declare_function(&symbol, linkage, &signature)
            .with_context(|| format!("declare baseline function {}", function.name))?;
        functions.insert(
            function.name.clone(),
            FunctionInfo {
                id,
                index,
                symbol,
                parameter_count,
                is_async: function.is_async,
                signature,
            },
        );
    }
    Ok(functions)
}

fn managed_signature<M: Module>(module: &M, arity: usize) -> cranelift_codegen::ir::Signature {
    let mut signature = module.make_signature();
    signature.call_conv = module.target_config().default_call_conv;
    signature
        .params
        .push(AbiParam::new(module.isa().pointer_type()));
    signature
        .params
        .extend((0..arity).map(|_| AbiParam::new(types::I64)));
    signature.returns.push(AbiParam::new(types::I64));
    signature
}

fn managed_symbol(index: usize, name: &str) -> String {
    let name = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("rinzu_managed_{index}_{name}")
}

fn declare_runtime_functions<M: Module>(
    module: &mut M,
    ir: &IrModule,
    source_async: bool,
    c_runtime: bool,
    direct_c_context: bool,
    fixed_dispatch: bool,
) -> Result<RuntimeFunctions> {
    let frame_proofs = if c_runtime {
        rinzu_compiler::proven_frame_plans(ir)
    } else {
        rinzu_compiler::FrameProofs::default()
    };
    let mut owned_imports = HashSet::new();
    let mut declare =
        |module: &mut M, name: &str, parameters: usize, returns: bool| -> Result<FuncId> {
            let mut signature = module.make_signature();
            signature.call_conv = module.target_config().default_call_conv;
            signature
                .params
                .extend((0..parameters).map(|_| AbiParam::new(types::I64)));
            if returns {
                signature.returns.push(AbiParam::new(types::I64));
            }
            let id = module
                .declare_function(name, Linkage::Import, &signature)
                .with_context(|| format!("declare runtime function {name}"))?;
            owned_imports.insert(id);
            Ok(id)
        };
    let source_async = if source_async {
        Some(AsyncRuntimeFunctions {
            task_error_origin: declare(module, "rinzu_baseline_task_error_origin", 2, false)?,
            spawn: declare(module, "rinzu_baseline_async_spawn", 4, true)?,
            await_value: declare(module, "rinzu_baseline_async_await", 3, true)?,
            call: declare(module, "rinzu_baseline_async_call", 5, true)?,
            service: declare(module, "rinzu_baseline_async_service", 3, true)?,
            supplant_reserve: declare(module, "rinzu_baseline_supplant_reserve", 3, true)?,
            supplant_start: declare(module, "rinzu_baseline_supplant_start", 2, false)?,
            supplant_settle: declare(module, "rinzu_baseline_supplant_settle", 2, true)?,
        })
    } else {
        None
    };
    let options = if c_runtime {
        options::declare(module, ir, fixed_dispatch)?
    } else {
        options::NativeOptions::default()
    };
    let list_accessors = if direct_c_context && fixed_dispatch && source_async.is_none() {
        list_access::success_paths(ir, &options)
    } else {
        HashMap::new()
    };
    Ok(RuntimeFunctions {
        options,
        list_accessors,
        link_values: false,
        direct_c_context,
        fixed_dispatch,
        proven_owner_operations: if c_runtime {
            rinzu_compiler::proven_data_owner_operations(ir)
        } else {
            HashMap::new()
        },
        owner_helpers: if c_runtime {
            [
                ("commit_roots_poll", 2),
                ("publish_roots_poll", 3),
                ("publish_root_frame", 3),
                ("project", 5),
                ("project_field", 4),
                ("store_field", 5),
                ("state_word_slots", 4),
                ("construct", 5),
                ("construct_option", 5),
                ("data_operation", 6),
                ("bytes_slice_payload", 5),
                ("indexed_option", 5),
                ("bytes_read_int64_le", 5),
                ("bytes_find_option", 6),
                ("map_get_option", 5),
                ("polled_indexed_option", 6),
                ("polled_bytes_read_int64_le", 6),
                ("polled_bytes_find_option", 7),
                ("polled_map_get_option", 6),
                ("polled_bytes_slice", 6),
                ("bytes_int_length", 2),
                ("string_scalar_length", 2),
                ("collection_length", 3),
            ]
            .into_iter()
            .map(|(name, count)| {
                Ok((
                    name,
                    declare(
                        module,
                        &format!("rinzu_baseline_{name}_owner_proven"),
                        count,
                        true,
                    )?,
                ))
            })
            .collect::<Result<_>>()?
        } else {
            BTreeMap::new()
        },
        fresh_return_consuming_awaits: if c_runtime {
            rinzu_compiler::fresh_return_consuming_awaits(ir)
        } else {
            HashMap::new()
        },
        proven_frame_roots: frame_proofs.roots,
        proven_frame_memberships: frame_proofs.memberships,
        frame_preserving_calls: if fixed_dispatch && source_async.is_none() {
            frame_proofs.frame_preserving_calls
        } else {
            HashSet::new()
        },
        data_schema: crate::data_schema::DataSchema::new(ir)?,
        reference_targets: crate::function_reference::ReferenceTargets::new(ir)?,
        native_plans: crate::native_call::NativeCallPlans::new(ir)?,
        native_helpers: [
            ("prepare", 3, false),
            ("address", 2, true),
            ("words", 2, true),
            ("returned", 3, false),
            ("close", 2, false),
            ("settle", 2, false),
            ("read", 2, true),
            ("release", 2, false),
        ]
        .into_iter()
        .map(|(name, parameters, returns)| {
            Ok((
                name,
                declare(
                    module,
                    &format!("rinzu_baseline_source_native_{name}"),
                    parameters,
                    returns,
                )?,
            ))
        })
        .collect::<Result<_>>()?,
        native_stubs: native_abi::declare(module, &ir.source_native_signatures)?
            .into_iter()
            .map(|(name, (id, _))| (name, id))
            .collect(),
        source_async,
        source_ids: source_identities(ir).0,
        set_source: declare(module, SOURCE_SYMBOL, 3, false)?,
        observe_source: declare(module, OBSERVE_SOURCE_SYMBOL, 1, false)?,
        failure: declare(module, FAILURE_SYMBOL, 1, true)?,
        entry: declare(module, ENTRY_SYMBOL, 2, true)?,
        entry_roots: direct_c_context
            .then(|| declare(module, "rinzu_baseline_function_entry_roots", 7, true))
            .transpose()?,
        publish_roots: declare(module, ROOTS_SYMBOL, 3, true)?,
        prepare_roots: declare(module, PREPARE_ROOTS_SYMBOL, 2, true)?,
        root_frame: c_runtime
            .then(|| declare(module, "rinzu_baseline_root_frame", 1, true))
            .transpose()?,
        reserve_root_frame: c_runtime
            .then(|| declare(module, "rinzu_baseline_reserve_root_frame", 2, true))
            .transpose()?,
        publish_root_frame: c_runtime
            .then(|| declare(module, "rinzu_baseline_publish_root_frame", 3, true))
            .transpose()?,
        commit_roots: declare(module, COMMIT_ROOTS_SYMBOL, 2, true)?,
        construct: declare(module, CONSTRUCT_SYMBOL, 5, true)?,
        construct_option: c_runtime
            .then(|| declare(module, "rinzu_baseline_construct_option", 5, true))
            .transpose()?,
        unpack_option: c_runtime
            .then(|| declare(module, "rinzu_baseline_unpack_option", 4, true))
            .transpose()?,

        update_record_field: declare(module, UPDATE_RECORD_FIELD_SYMBOL, 5, true)?,
        data_operation: declare(module, DATA_OPERATION_SYMBOL, 6, true)?,
        bytes_slice_payload: if c_runtime {
            Some(declare(module, BYTES_SLICE_PAYLOAD_SYMBOL, 5, true)?)
        } else {
            None
        },
        indexed_option: if c_runtime {
            Some(declare(module, INDEXED_OPTION_SYMBOL, 5, true)?)
        } else {
            None
        },
        bytes_read_int64_le: if c_runtime {
            Some(declare(module, BYTES_READ_INT64_LE_SYMBOL, 5, true)?)
        } else {
            None
        },
        bytes_find_option: if c_runtime {
            Some(declare(module, BYTES_FIND_OPTION_SYMBOL, 6, true)?)
        } else {
            None
        },
        map_get_option: if c_runtime {
            Some(declare(module, MAP_GET_OPTION_SYMBOL, 5, true)?)
        } else {
            None
        },
        bytes_int_length: declare(module, BYTES_INT_LENGTH_SYMBOL, 2, true)?,
        string_scalar_length: declare(module, STRING_SCALAR_LENGTH_SYMBOL, 2, true)?,
        collection_length: declare(module, COLLECTION_LENGTH_SYMBOL, 3, true)?,
        bytes: declare(module, BYTES_SYMBOL, 3, true)?,
        bytes_pad: declare(module, BYTES_PAD_SYMBOL, 4, true)?,
        bytes_length: declare(module, BYTES_LENGTH_SYMBOL, 3, true)?,
        store_field: declare(module, STORE_FIELD_SYMBOL, 5, true)?,
        project: declare(module, PROJECT_SYMBOL, 5, true)?,
        project_field: if c_runtime {
            Some(declare(module, "rinzu_baseline_project_field", 4, true)?)
        } else {
            None
        },
        enum_variant: declare(module, ENUM_VARIANT_SYMBOL, 3, true)?,
        value_compare: declare(module, VALUE_COMPARE_SYMBOL, 5, true)?,
        arithmetic: declare(module, ARITHMETIC_SYMBOL, 4, true)?,
        scalar_arithmetic: declare(module, SCALAR_ARITHMETIC_SYMBOL, 5, true)?,
        scalar_compare: declare(module, SCALAR_COMPARE_SYMBOL, 5, true)?,
        scalar_convert: declare(module, SCALAR_CONVERT_SYMBOL, 4, true)?,
        has_error: declare(module, HAS_ERROR_SYMBOL, 1, true)?,
        catch_error: declare(module, CATCH_ERROR_SYMBOL, 1, true)?,
        string: declare(module, STRING_SYMBOL, 3, true)?,
        error_message: declare(module, ERROR_MESSAGE_SYMBOL, 2, true)?,
        error_data: declare(module, ERROR_DATA_SYMBOL, 7, true)?,
        stdout: declare(module, STDOUT_SYMBOL, 4, true)?,
        format_string: declare(module, FORMAT_STRING_SYMBOL, 4, true)?,
        utf8_length: declare(module, UTF8_LENGTH_SYMBOL, 2, true)?,
        task_control: declare(module, TASK_CONTROL_SYMBOL, 3, true)?,
        string_compare: declare(module, STRING_COMPARE_SYMBOL, 4, true)?,
        begin_cleanup: declare(module, BEGIN_CLEANUP_SYMBOL, 2, false)?,
        end_cleanup: declare(module, END_CLEANUP_SYMBOL, 2, false)?,
        resolve_dispatch: declare(module, RESOLVE_DISPATCH_SYMBOL, 2, true)?,
        leave_dispatch: declare(module, LEAVE_DISPATCH_SYMBOL, 1, false)?,
        retain_return: declare(module, "rinzu_baseline_retain_return", 2, false)?,
        owned_imports,
    })
}

fn parameter_count(function: &IrFunction) -> Result<usize> {
    let mut indexes = function
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            OperationKind::Parameter { index } => Some(index),
            _ => None,
        })
        .collect::<Vec<_>>();
    indexes.sort_unstable();
    for (expected, actual) in indexes.iter().copied().enumerate() {
        ensure!(
            expected as u32 == actual,
            "non-contiguous parameter indexes"
        );
    }
    Ok(indexes.len())
}

#[cfg(all(
    feature = "test-c-lowering-probe",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(crate) fn inspect_clif(ir: &IrModule) -> Result<Vec<(String, String)>> {
    use cranelift_object::{ObjectBuilder, ObjectModule};

    let isa = isa::native_isa(true)?;
    let builder = ObjectBuilder::new(isa, "rinzu-c-lowering-inventory", default_libcall_names())?;
    let mut module = ObjectModule::new(builder);
    let runtime = declare_runtime_functions(&mut module, ir, true, true, true, false)?;
    let functions = declare_managed_functions(&mut module, ir, Linkage::Export)?;
    let mut compile = CompileEvidence {
        stack_map_count: 0,
        stack_map_entry_count: 0,
        code_size: 0,
    };
    let mut rows = Vec::new();
    for (index, function) in ir.functions.iter().enumerate() {
        define_function(
            &mut module,
            function,
            index,
            &functions,
            &runtime,
            true,
            None,
            &mut compile,
            Some(&mut rows),
            None,
        )?;
    }
    Ok(rows)
}

fn find_function<'a>(
    functions: &'a HashMap<String, FunctionInfo>,
    target: &str,
) -> Result<(&'a String, &'a FunctionInfo)> {
    functions
        .get_key_value(target)
        .or_else(|| {
            let short = target.rsplit("::").next()?;
            functions.get_key_value(short)
        })
        .ok_or_else(|| anyhow!("unknown managed function {target}"))
}
