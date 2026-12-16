//! Lower typed IR functions, control flow and runtime calls into Cranelift IR.
use super::link_values::{LinkValue, LinkValues};
use super::*;
use cranelift_codegen::ir::{Block, Type as ClifType, condcodes::FloatCC};
use rinzu_compiler::{AbiScalar, DataOperation, RootFrameReuse};
use rinzu_runtime::scalar::{Arithmetic, ScalarKind};

// Private publication argument shared with aot_safepoint.c.
const REUSE_ROOT_WORDS: i64 = i64::MIN;

#[allow(clippy::too_many_arguments)]
pub(super) fn define_function<M: Module>(
    module: &mut M,
    function: &IrFunction,
    function_index: usize,
    functions: &HashMap<String, FunctionInfo>,
    runtime_functions: &RuntimeFunctions,
    colocate_runtime_calls: bool,
    cold_calls: Option<&mut cold_calls::ColdCalls>,
    evidence: &mut CompileEvidence,
    inspection: Option<&mut Vec<(String, String)>>,
    option_entry: Option<FuncId>,
) -> Result<usize> {
    let info = functions
        .get(&function.name)
        .expect("all functions were declared");
    let mut context = module.make_context();
    let id = option_entry.unwrap_or(info.id);
    context.func.name = UserFuncName::user(1, id.as_u32());
    context.func.signature = module
        .declarations()
        .get_function_decl(id)
        .signature
        .clone();
    let mut string_literals = HashMap::new();
    for operation in function.blocks.iter().flat_map(|block| &block.operations) {
        let bytes = match &operation.kind {
            OperationKind::Constant(ConstantValue::String(text)) => text.as_bytes(),
            OperationKind::Constant(ConstantValue::Bytes(bytes)) => bytes.as_slice(),
            _ => continue,
        };
        let address = if bytes.is_empty() {
            None
        } else {
            let data = module.declare_anonymous_data(false, false)?;
            let mut description = DataDescription::new();
            description.define(bytes.to_vec().into_boxed_slice());
            module.define_data(data, &description)?;
            Some(module.declare_data_in_func(data, &mut context.func))
        };
        string_literals.insert(operation.result.as_ref().unwrap().id, address);
    }
    let linked = runtime_functions
        .link_values
        .then(|| LinkValues::declare(module, &mut context.func))
        .transpose()?;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let target_config = module.target_config();
        let source_async =
            runtime_functions
                .source_async
                .as_ref()
                .map(|runtime| AsyncRuntimeRefs {
                    task_error_origin: module
                        .declare_func_in_func(runtime.task_error_origin, &mut context.func),
                    spawn: module.declare_func_in_func(runtime.spawn, &mut context.func),
                    await_value: module
                        .declare_func_in_func(runtime.await_value, &mut context.func),
                    call: module.declare_func_in_func(runtime.call, &mut context.func),
                    service: module.declare_func_in_func(runtime.service, &mut context.func),
                    supplant_reserve: module
                        .declare_func_in_func(runtime.supplant_reserve, &mut context.func),
                    supplant_start: module
                        .declare_func_in_func(runtime.supplant_start, &mut context.func),
                    supplant_settle: module
                        .declare_func_in_func(runtime.supplant_settle, &mut context.func),
                });
        let virtual_options = runtime_functions
            .options
            .virtuals
            .get(&function.name)
            .cloned()
            .unwrap_or_default();
        let option_calls = function
            .blocks
            .iter()
            .flat_map(|block| &block.operations)
            .filter_map(|op| {
                let OperationKind::ManagedCall { target, .. } = &op.kind else {
                    return None;
                };
                let result = op.result.as_ref()?;
                if !virtual_options.values.contains(&result.id) {
                    return None;
                }
                let &entry = runtime_functions.options.returns.get(target)?;
                Some((
                    target.clone(),
                    module.declare_func_in_func(entry, &mut context.func),
                ))
            })
            .collect();
        // Fixed AOT images have no dispatch table replacement. References
        // chosen at run time and lazily installed JIT bodies still resolve.
        let mut direct_calls = HashMap::new();
        if runtime_functions.fixed_dispatch {
            for operation in function.blocks.iter().flat_map(|block| &block.operations) {
                if let OperationKind::ManagedCall { target, .. } = &operation.kind
                    && let Some(info) = functions.get(target).filter(|info| !info.is_async)
                {
                    direct_calls
                        .entry(target.clone())
                        .or_insert_with(|| module.declare_func_in_func(info.id, &mut context.func));
                }
            }
        }
        // Frame proofs refer to indices in the pruned root vector. Targets
        // emitting the complete vector retain checked membership validation.
        let use_frame_proofs = runtime_functions.direct_c_context;
        let runtime_refs = RuntimeFunctionRefs {
            linked: linked.as_ref(),
            proven_owner_operations: runtime_functions
                .proven_owner_operations
                .get(&function.name)
                .cloned()
                .unwrap_or_default(),
            owner_helpers: runtime_functions
                .owner_helpers
                .iter()
                .map(|(name, id)| (*name, module.declare_func_in_func(*id, &mut context.func)))
                .collect(),
            fresh_return_consuming_awaits: runtime_functions
                .fresh_return_consuming_awaits
                .get(&function.name)
                .cloned()
                .unwrap_or_default(),
            direct_source: runtime_functions.direct_c_context,
            fixed_sync: runtime_functions.fixed_dispatch
                && runtime_functions.source_async.is_none(),
            virtual_options,
            option_returns: option_entry.is_some(),
            option_types: &runtime_functions.options.types,
            option_projections: HashMap::new(),
            option_switch_slots: HashMap::new(),
            option_switch_projections: runtime_functions.options.projections.get(&function.name),
            option_calls,
            direct_calls,
            frame_preserving_calls: &runtime_functions.frame_preserving_calls,
            list_accessors: &runtime_functions.list_accessors,
            proven_list_indices: if use_frame_proofs {
                list_bounds::proven_indices(function, &runtime_functions.list_accessors)
            } else {
                HashSet::new()
            },
            dead_temporary_roots: HashSet::new(),
            dead_local_roots: HashSet::new(),
            proven_frame_roots: use_frame_proofs
                .then(|| runtime_functions.proven_frame_roots.get(&function.name))
                .flatten()
                .cloned()
                .unwrap_or_default(),
            proven_frame_memberships: use_frame_proofs
                .then(|| {
                    runtime_functions
                        .proven_frame_memberships
                        .get(&function.name)
                })
                .flatten()
                .cloned()
                .unwrap_or_default(),
            function_index,
            data_schema: &runtime_functions.data_schema,
            reference_targets: &runtime_functions.reference_targets,
            native_plans: &runtime_functions.native_plans,
            supplant_values: Default::default(),
            native_helpers: runtime_functions
                .native_helpers
                .iter()
                .map(|(name, id)| (*name, module.declare_func_in_func(*id, &mut context.func)))
                .collect(),
            native_stubs: runtime_functions
                .native_stubs
                .iter()
                .map(|(name, id)| {
                    (
                        name.clone(),
                        module.declare_func_in_func(*id, &mut context.func),
                    )
                })
                .collect(),
            source_async,
            unwind: None,
            source_ids: &runtime_functions.source_ids,
            string_literals,
            set_source: module
                .declare_func_in_func(runtime_functions.set_source, &mut context.func),
            observe_source: module
                .declare_func_in_func(runtime_functions.observe_source, &mut context.func),
            failure: module.declare_func_in_func(runtime_functions.failure, &mut context.func),
            entry: module.declare_func_in_func(runtime_functions.entry, &mut context.func),
            entry_roots: runtime_functions
                .entry_roots
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            publish_roots: module
                .declare_func_in_func(runtime_functions.publish_roots, &mut context.func),
            prepare_roots: module
                .declare_func_in_func(runtime_functions.prepare_roots, &mut context.func),
            root_frame: runtime_functions
                .root_frame
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            reserve_root_frame: runtime_functions
                .reserve_root_frame
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            publish_root_frame: runtime_functions
                .publish_root_frame
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            commit_roots: module
                .declare_func_in_func(runtime_functions.commit_roots, &mut context.func),
            construct: module.declare_func_in_func(runtime_functions.construct, &mut context.func),
            construct_option: runtime_functions
                .construct_option
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            unpack_option: runtime_functions
                .unpack_option
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            update_record_field: module
                .declare_func_in_func(runtime_functions.update_record_field, &mut context.func),
            data_operation: module
                .declare_func_in_func(runtime_functions.data_operation, &mut context.func),
            bytes_slice_payload: runtime_functions
                .bytes_slice_payload
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            bytes_read_int64_le: runtime_functions
                .bytes_read_int64_le
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            indexed_option: runtime_functions
                .indexed_option
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            bytes_find_option: runtime_functions
                .bytes_find_option
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            map_get_option: runtime_functions
                .map_get_option
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            bytes_int_length: module
                .declare_func_in_func(runtime_functions.bytes_int_length, &mut context.func),
            string_scalar_length: module
                .declare_func_in_func(runtime_functions.string_scalar_length, &mut context.func),
            collection_length: module
                .declare_func_in_func(runtime_functions.collection_length, &mut context.func),
            bytes: module.declare_func_in_func(runtime_functions.bytes, &mut context.func),
            bytes_pad: module.declare_func_in_func(runtime_functions.bytes_pad, &mut context.func),
            bytes_length: module
                .declare_func_in_func(runtime_functions.bytes_length, &mut context.func),
            store_field: module
                .declare_func_in_func(runtime_functions.store_field, &mut context.func),
            project: module.declare_func_in_func(runtime_functions.project, &mut context.func),
            project_field: runtime_functions
                .project_field
                .map(|id| module.declare_func_in_func(id, &mut context.func)),
            enum_variant: module
                .declare_func_in_func(runtime_functions.enum_variant, &mut context.func),
            value_compare: module
                .declare_func_in_func(runtime_functions.value_compare, &mut context.func),
            scalar_arithmetic: module
                .declare_func_in_func(runtime_functions.scalar_arithmetic, &mut context.func),
            scalar_compare: module
                .declare_func_in_func(runtime_functions.scalar_compare, &mut context.func),
            arithmetic: module
                .declare_func_in_func(runtime_functions.arithmetic, &mut context.func),
            scalar_convert: module
                .declare_func_in_func(runtime_functions.scalar_convert, &mut context.func),
            has_error: module.declare_func_in_func(runtime_functions.has_error, &mut context.func),
            catch_error: module
                .declare_func_in_func(runtime_functions.catch_error, &mut context.func),
            string: module.declare_func_in_func(runtime_functions.string, &mut context.func),
            error_message: module
                .declare_func_in_func(runtime_functions.error_message, &mut context.func),
            error_data: module
                .declare_func_in_func(runtime_functions.error_data, &mut context.func),
            stdout: module.declare_func_in_func(runtime_functions.stdout, &mut context.func),
            format_string: module
                .declare_func_in_func(runtime_functions.format_string, &mut context.func),
            task_control: module
                .declare_func_in_func(runtime_functions.task_control, &mut context.func),
            utf8_length: module
                .declare_func_in_func(runtime_functions.utf8_length, &mut context.func),
            string_compare: module
                .declare_func_in_func(runtime_functions.string_compare, &mut context.func),
            begin_cleanup: module
                .declare_func_in_func(runtime_functions.begin_cleanup, &mut context.func),
            end_cleanup: module
                .declare_func_in_func(runtime_functions.end_cleanup, &mut context.func),
            resolve_dispatch: module
                .declare_func_in_func(runtime_functions.resolve_dispatch, &mut context.func),
            leave_dispatch: module
                .declare_func_in_func(runtime_functions.leave_dispatch, &mut context.func),
            retain_return: module
                .declare_func_in_func(runtime_functions.retain_return, &mut context.func),
        };
        let mut managed_signatures = HashMap::new();
        for operation in function.blocks.iter().flat_map(|block| &block.operations) {
            if let OperationKind::ManagedCall { arguments, .. }
            | OperationKind::Spawn { arguments, .. }
            | OperationKind::IndirectCall { arguments, .. } = &operation.kind
            {
                let arity = arguments.len();
                managed_signatures.entry(arity).or_insert_with(|| {
                    context
                        .func
                        .import_signature(managed_signature(module, arity))
                });
            }
        }
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        lower_function(
            &mut builder,
            function,
            function_index,
            functions,
            &managed_signatures,
            runtime_refs,
        )?;
        builder.finalize(target_config);
    }
    if let Some(linked) = linked {
        linked.define(module)?;
    }
    if colocate_runtime_calls {
        // AOT links these fixed helpers with their generated C runtime in
        // the same image. Keep Import declarations: C owns the definitions
        // and the async host must still be able to look up their exports.
        // JIT helper addresses can be arbitrarily far away and retain the
        // default lowering. Other external/native symbols are untouched.
        let names = context.func.params.user_named_funcs();
        for external in context.func.stencil.dfg.ext_funcs.values_mut() {
            let cranelift_codegen::ir::ExternalName::User(name) = &external.name else {
                continue;
            };
            let name = &names[*name];
            if name.namespace == 0
                && runtime_functions
                    .owned_imports
                    .contains(&FuncId::from_u32(name.index))
            {
                external.colocated = true;
            }
        }
    }
    if let Some(cold_calls) = cold_calls {
        cold_calls.lower(module, &mut context.func, evidence)?;
    }
    if let Some(rows) = inspection {
        let mut text = String::new();
        let mut opcodes = BTreeMap::<String, usize>::new();
        for block in context.func.layout.blocks() {
            for inst in context.func.layout.block_insts(block) {
                *opcodes
                    .entry(context.func.dfg.insts[inst].opcode().to_string())
                    .or_default() += 1;
            }
        }
        for (opcode, count) in opcodes {
            text.push_str(&format!("; C07F opcode {opcode} {count}\n"));
        }
        for (reference, external) in context.func.dfg.ext_funcs.iter() {
            if let cranelift_codegen::ir::ExternalName::User(name) = &external.name {
                let name = &context.func.params.user_named_funcs()[*name];
                if name.namespace == 0 {
                    let declaration = module
                        .declarations()
                        .get_function_decl(FuncId::from_u32(name.index));
                    text.push_str(&format!(
                        "; C07F {reference} {}\n",
                        declaration.name.as_deref().unwrap_or("<anonymous>")
                    ));
                }
            }
        }
        text.push_str(&context.func.display().to_string());
        rows.push((function.name.clone(), text));
        return Ok(0);
    }
    if module.declarations().get_function_decl(info.id).linkage == Linkage::Import {
        module.declare_function(&info.symbol, Linkage::Export, &info.signature)?;
    }
    module
        .define_function(id, &mut context)
        .with_context(|| format!("compile baseline function {}", function.name))?;
    let compiled = context
        .compiled_code()
        .ok_or_else(|| anyhow!("Cranelift retained no code for {}", function.name))?;
    let code_size = compiled.code_buffer().len();
    evidence.code_size += code_size;
    evidence.stack_map_count += compiled.buffer.user_stack_maps().len();
    evidence.stack_map_entry_count += compiled
        .buffer
        .user_stack_maps()
        .iter()
        .map(|(_, _, map)| map.entries().count())
        .sum::<usize>();
    module.clear_context(&mut context);
    Ok(code_size)
}

#[derive(Clone)]
struct AsyncRuntimeRefs {
    task_error_origin: cranelift_codegen::ir::FuncRef,
    spawn: cranelift_codegen::ir::FuncRef,
    await_value: cranelift_codegen::ir::FuncRef,
    call: cranelift_codegen::ir::FuncRef,
    service: cranelift_codegen::ir::FuncRef,
    supplant_reserve: cranelift_codegen::ir::FuncRef,
    supplant_start: cranelift_codegen::ir::FuncRef,
    supplant_settle: cranelift_codegen::ir::FuncRef,
}

struct RuntimeFunctionRefs<'a> {
    linked: Option<&'a LinkValues>,
    proven_owner_operations: HashSet<(BlockId, usize)>,
    owner_helpers: BTreeMap<&'static str, cranelift_codegen::ir::FuncRef>,
    direct_source: bool,
    fixed_sync: bool,
    virtual_options: rinzu_compiler::VirtualOptions,
    option_returns: bool,
    option_types: &'a HashSet<String>,
    option_projections: HashMap<ValueId, cranelift_codegen::ir::StackSlot>,
    option_switch_slots: HashMap<ValueId, cranelift_codegen::ir::StackSlot>,
    option_switch_projections: Option<&'a HashMap<ValueId, ValueId>>,
    option_calls: HashMap<String, cranelift_codegen::ir::FuncRef>,
    direct_calls: HashMap<String, cranelift_codegen::ir::FuncRef>,
    frame_preserving_calls: &'a HashSet<String>,
    list_accessors: &'a HashMap<String, rinzu_compiler::SourceRange>,
    proven_list_indices: HashSet<ValueId>,
    dead_temporary_roots: HashSet<(BlockId, usize, ValueId)>,
    dead_local_roots: HashSet<(BlockId, usize, String)>,
    proven_frame_roots: HashSet<(BlockId, usize)>,
    proven_frame_memberships: HashMap<(BlockId, usize), u64>,
    fresh_return_consuming_awaits: HashSet<(BlockId, usize)>,
    function_index: usize,
    reference_targets: &'a crate::function_reference::ReferenceTargets,
    native_plans: &'a crate::native_call::NativeCallPlans,
    supplant_values: std::rc::Rc<
        std::cell::RefCell<HashMap<rinzu_compiler::ReservationId, cranelift_codegen::ir::Value>>,
    >,
    native_helpers: BTreeMap<&'static str, cranelift_codegen::ir::FuncRef>,
    native_stubs: BTreeMap<String, cranelift_codegen::ir::FuncRef>,
    data_schema: &'a crate::data_schema::DataSchema,
    source_async: Option<AsyncRuntimeRefs>,
    source_ids: &'a HashMap<u32, u64>,
    set_source: cranelift_codegen::ir::FuncRef,
    observe_source: cranelift_codegen::ir::FuncRef,
    failure: cranelift_codegen::ir::FuncRef,
    entry: cranelift_codegen::ir::FuncRef,
    entry_roots: Option<cranelift_codegen::ir::FuncRef>,
    publish_roots: cranelift_codegen::ir::FuncRef,
    prepare_roots: cranelift_codegen::ir::FuncRef,
    root_frame: Option<cranelift_codegen::ir::FuncRef>,
    reserve_root_frame: Option<cranelift_codegen::ir::FuncRef>,
    publish_root_frame: Option<cranelift_codegen::ir::FuncRef>,
    commit_roots: cranelift_codegen::ir::FuncRef,
    construct: cranelift_codegen::ir::FuncRef,
    construct_option: Option<cranelift_codegen::ir::FuncRef>,
    unpack_option: Option<cranelift_codegen::ir::FuncRef>,
    update_record_field: cranelift_codegen::ir::FuncRef,
    data_operation: cranelift_codegen::ir::FuncRef,
    bytes_slice_payload: Option<cranelift_codegen::ir::FuncRef>,
    indexed_option: Option<cranelift_codegen::ir::FuncRef>,
    bytes_read_int64_le: Option<cranelift_codegen::ir::FuncRef>,
    bytes_find_option: Option<cranelift_codegen::ir::FuncRef>,
    map_get_option: Option<cranelift_codegen::ir::FuncRef>,
    bytes_int_length: cranelift_codegen::ir::FuncRef,
    string_scalar_length: cranelift_codegen::ir::FuncRef,
    collection_length: cranelift_codegen::ir::FuncRef,
    bytes: cranelift_codegen::ir::FuncRef,
    bytes_pad: cranelift_codegen::ir::FuncRef,
    bytes_length: cranelift_codegen::ir::FuncRef,
    store_field: cranelift_codegen::ir::FuncRef,
    project: cranelift_codegen::ir::FuncRef,
    project_field: Option<cranelift_codegen::ir::FuncRef>,
    enum_variant: cranelift_codegen::ir::FuncRef,
    value_compare: cranelift_codegen::ir::FuncRef,
    arithmetic: cranelift_codegen::ir::FuncRef,
    scalar_arithmetic: cranelift_codegen::ir::FuncRef,
    scalar_compare: cranelift_codegen::ir::FuncRef,
    scalar_convert: cranelift_codegen::ir::FuncRef,
    has_error: cranelift_codegen::ir::FuncRef,
    catch_error: cranelift_codegen::ir::FuncRef,
    string: cranelift_codegen::ir::FuncRef,
    error_message: cranelift_codegen::ir::FuncRef,
    error_data: cranelift_codegen::ir::FuncRef,
    stdout: cranelift_codegen::ir::FuncRef,
    format_string: cranelift_codegen::ir::FuncRef,
    utf8_length: cranelift_codegen::ir::FuncRef,
    task_control: cranelift_codegen::ir::FuncRef,
    string_compare: cranelift_codegen::ir::FuncRef,
    string_literals: HashMap<ValueId, Option<cranelift_codegen::ir::GlobalValue>>,
    begin_cleanup: cranelift_codegen::ir::FuncRef,
    end_cleanup: cranelift_codegen::ir::FuncRef,
    resolve_dispatch: cranelift_codegen::ir::FuncRef,
    leave_dispatch: cranelift_codegen::ir::FuncRef,
    retain_return: cranelift_codegen::ir::FuncRef,
    unwind: Option<UnwindRoutes>,
}
impl RuntimeFunctionRefs<'_> {
    fn number(&self, builder: &mut FunctionBuilder<'_>, value: LinkValue) -> Value {
        if let Some(linked) = self.linked {
            linked.load(builder, value)
        } else {
            builder.ins().iconst(types::I64, value.value())
        }
    }

    fn type_number(&self, builder: &mut FunctionBuilder<'_>, ty: &Type) -> Result<Value> {
        let index = i64::try_from(self.data_schema.index(ty)?)?;
        Ok(self.number(builder, LinkValue::Type(index)))
    }

    fn list_accessor(
        &self,
        kind: &OperationKind,
        value_types: &HashMap<ValueId, Type>,
    ) -> Option<rinzu_compiler::SourceRange> {
        let OperationKind::ManagedCall {
            target, arguments, ..
        } = kind
        else {
            return None;
        };
        let [list, _] = arguments.as_slice() else {
            return None;
        };
        let range = self.list_accessors.get(target)?;
        native_list::has_stable_elements(self.data_schema, value_types.get(list)?).then_some(*range)
    }

    fn live_root(&self, block: BlockId, operation: usize, root: &StackRoot) -> bool {
        match root {
            StackRoot::Value { value, .. } => !self
                .dead_temporary_roots
                .contains(&(block, operation, *value)),
            StackRoot::Local { name, .. } => {
                !self
                    .dead_local_roots
                    .contains(&(block, operation, name.clone()))
            }
        }
    }

    fn virtual_scalar_root(&self, root: &StackRoot) -> bool {
        match root {
            StackRoot::Value { value, .. } => self.virtual_options.scalar_values.contains(value),
            StackRoot::Local { name, .. } => self.virtual_options.scalar_locals.contains(name),
        }
    }
}

#[derive(Clone)]
struct UnwindRoutes {
    variable: Variable,
    owner: Variable,
    dispatch: cranelift_codegen::ir::Block,
    paths: std::rc::Rc<std::cell::RefCell<Vec<Vec<BlockId>>>>,
    cleanup_scopes: HashSet<rinzu_compiler::SourceRange>,
    cleanup_ids: HashMap<rinzu_compiler::SourceRange, i64>,
    active_cleanup: std::rc::Rc<std::cell::RefCell<Vec<rinzu_compiler::SourceRange>>>,
    saved_routes: std::rc::Rc<std::cell::RefCell<HashMap<BlockId, (Variable, Variable)>>>,
    return_value: Variable,
    return_target: BlockId,
}
impl UnwindRoutes {
    fn id(&self, path: &[BlockId]) -> i64 {
        if path.is_empty() {
            return 0;
        }
        if let Some(index) = self
            .paths
            .borrow()
            .iter()
            .position(|existing| existing == path)
        {
            return index as i64 + 1;
        }
        self.id(&path[1..]);
        let mut paths = self.paths.borrow_mut();
        paths.push(path.to_vec());
        paths.len() as i64
    }
}

fn owner_helper(
    runtime: &RuntimeFunctionRefs<'_>,
    name: &str,
    checked: cranelift_codegen::ir::FuncRef,
    proven: bool,
) -> cranelift_codegen::ir::FuncRef {
    if proven {
        runtime.owner_helpers.get(name).copied().unwrap_or(checked)
    } else {
        checked
    }
}

type FieldSlots = HashMap<ValueId, Value>;

// Local loads in one IR block keep their exact handle until the binding is
// replaced. Track those copies before lowering introduces guard/join blocks.
fn field_handles(function: &IrFunction) -> HashMap<ValueId, ValueId> {
    let mut copies = HashMap::new();
    for block in &function.blocks {
        let mut bindings = HashMap::new();
        for op in &block.operations {
            match &op.kind {
                OperationKind::LoadLocal { name } => {
                    let result = op.result.as_ref().unwrap();
                    if matches!(result.ty, Type::Named(_)) {
                        let original = *bindings.entry(name).or_insert(result.id);
                        copies.insert(result.id, original);
                    }
                }
                OperationKind::StoreLocal { name, value } => {
                    bindings.insert(name, copies.get(value).copied().unwrap_or(*value));
                }
                OperationKind::DeclareLocal { name } => {
                    bindings.remove(name);
                }
                _ => {}
            }
        }
    }
    copies
}

struct NativeFlow {
    predecessors: HashMap<BlockId, Vec<BlockId>>,
    exceptional: HashSet<BlockId>,
    clear_exits: HashSet<BlockId>,
    field_exits: HashMap<BlockId, FieldSlots>,
}

impl NativeFlow {
    fn new(function: &IrFunction) -> Self {
        let mut predecessors = HashMap::<_, Vec<_>>::new();
        let mut exceptional = HashSet::from([function.entry, function.failure]);
        for block in &function.blocks {
            for operation in &block.operations {
                if let Some(plan) = &operation.unwind {
                    exceptional.extend(&plan.finally);
                }
                if let Some(error) = operation.error_edge() {
                    exceptional.insert(error.target);
                    exceptional.extend(&error.cleanup_chain);
                }
            }
            let mut add_edge = |target| predecessors.entry(target).or_default().push(block.id);
            match &block.terminator {
                Terminator::Goto {
                    target,
                    cleanup_chain,
                    ..
                } => {
                    add_edge(*target);
                    exceptional.extend(cleanup_chain);
                }
                Terminator::Return { cleanup_chain, .. } => exceptional.extend(cleanup_chain),
                Terminator::Branch {
                    then_target,
                    else_target,
                    ..
                } => {
                    add_edge(*then_target);
                    add_edge(*else_target);
                }
                Terminator::Switch { cases, .. } => {
                    for &(_, target) in cases {
                        add_edge(target);
                    }
                }
                _ => {}
            }
        }
        Self {
            predecessors,
            exceptional,
            clear_exits: HashSet::new(),
            field_exits: HashMap::new(),
        }
    }

    fn clear_entry(&self, block: BlockId) -> bool {
        // Unvisited predecessors (including backedges) cannot supply proof.
        !self.exceptional.contains(&block)
            && self.predecessors.get(&block).is_some_and(|predecessors| {
                predecessors
                    .iter()
                    .all(|source| self.clear_exits.contains(source))
            })
    }

    fn field_entry(&self, block: BlockId) -> FieldSlots {
        let Some((first, others)) = self
            .predecessors
            .get(&block)
            .and_then(|edges| edges.split_first())
        else {
            return HashMap::new();
        };
        if self.exceptional.contains(&block) {
            return HashMap::new();
        }
        let mut cached = self.field_exits.get(first).cloned().unwrap_or_default();
        // A dominating validation must certify the same slots on every
        // normal edge. A call, poll or unvisited edge ends the proof.
        cached.retain(|handle, slots| {
            others.iter().all(|source| {
                self.field_exits
                    .get(source)
                    .and_then(|exits| exits.get(handle))
                    == Some(slots)
            })
        });
        cached
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_function(
    builder: &mut FunctionBuilder<'_>,
    function: &IrFunction,
    function_index: usize,
    functions: &HashMap<String, FunctionInfo>,
    managed_signatures: &HashMap<usize, cranelift_codegen::ir::SigRef>,
    mut runtime: RuntimeFunctionRefs<'_>,
) -> Result<()> {
    if let Some(projections) = runtime.option_switch_projections {
        for (&scrutinee, &operand) in projections {
            if !runtime.virtual_options.values.contains(&scrutinee) {
                let slot =
                    builder.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
                        cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                        8,
                        3,
                    ));
                runtime.option_switch_slots.insert(scrutinee, slot);
                runtime.option_projections.insert(operand, slot);
            }
        }
    }
    if runtime.bytes_slice_payload.is_some() && runtime.direct_source {
        runtime.dead_temporary_roots = rinzu_compiler::dead_temporary_roots(function);
        runtime.dead_local_roots = rinzu_compiler::dead_local_roots(function);
    }
    runtime.unwind = Some(UnwindRoutes {
        variable: builder.declare_var(types::I64),
        owner: builder.declare_var(types::I64),
        dispatch: builder.create_block(),
        paths: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        cleanup_ids: function
            .blocks
            .iter()
            .filter(|block| {
                block
                    .operations
                    .iter()
                    .any(|op| matches!(op.kind, OperationKind::LeaveTry { .. }))
            })
            .map(|block| {
                (
                    block.range,
                    ((function_index as u64) << 32 | u64::from(block.id.0)) as i64,
                )
            })
            .collect(),
        cleanup_scopes: function
            .blocks
            .iter()
            .filter(|block| {
                block
                    .operations
                    .iter()
                    .any(|op| matches!(op.kind, OperationKind::LeaveTry { .. }))
            })
            .map(|block| block.range)
            .collect(),
        active_cleanup: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        saved_routes: std::rc::Rc::new(std::cell::RefCell::new(HashMap::new())),
        return_value: builder.declare_var(types::I64),
        return_target: BlockId(
            function
                .blocks
                .iter()
                .map(|block| block.id.0)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| anyhow!("no block identity remains for deferred return"))?,
        ),
    });
    let runtime = &runtime;
    let mut blocks = function
        .blocks
        .iter()
        .map(|block| (block.id, builder.create_block()))
        .collect::<HashMap<_, _>>();
    blocks.insert(
        runtime.unwind.as_ref().unwrap().return_target,
        builder.create_block(),
    );
    let entry = blocks[&function.entry];
    builder.append_block_params_for_function_params(entry);
    let context_value = builder.block_params(entry)[0];
    let value_types: HashMap<_, _> = function
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| operation.result.as_ref())
        .map(|value| (value.id, value.ty.clone()))
        .collect();
    let (locals, bound_locals) = declare_locals(builder, function, &value_types, runtime);

    let unwind = runtime.unwind.as_ref().unwrap();
    for block in &function.blocks {
        if block.operations.iter().any(|op| {
            matches!(
                op.kind,
                OperationKind::CatchError { .. }
                    | OperationKind::CatchErrors { .. }
                    | OperationKind::RecordTaskError { .. }
            )
        }) && block
            .entry_scopes
            .iter()
            .any(|scope| unwind.cleanup_scopes.contains(scope))
        {
            unwind.saved_routes.borrow_mut().insert(
                block.id,
                (
                    builder.declare_var(types::I64),
                    builder.declare_var(types::I64),
                ),
            );
        }
    }
    builder.switch_to_block(entry);
    if let Some(linked) = runtime.linked {
        linked.bind(builder);
    }
    let zero = builder.ins().iconst(types::I64, 0);
    builder.def_var(runtime.unwind.as_ref().unwrap().variable, zero);
    for variable in bound_locals.values() {
        builder.def_var(*variable, zero);
    }
    builder.def_var(runtime.unwind.as_ref().unwrap().owner, zero);
    builder.def_var(runtime.unwind.as_ref().unwrap().return_value, zero);
    for (route, owner) in unwind.saved_routes.borrow().values() {
        builder.def_var(*route, zero);
        builder.def_var(*owner, zero);
    }
    for local in locals.values() {
        local.store(builder, zero);
    }
    let function_id = runtime.number(builder, LinkValue::Function(i64::try_from(function_index)?));
    let fused_entry = match runtime.entry_roots {
        Some(call) => entry_root_poll(function, runtime).map(|poll| (call, poll)),
        None => None,
    };
    let entered = if let Some((call, poll)) = &fused_entry {
        let range = poll.range;
        let file = runtime
            .source_ids
            .get(&range.file_id.0)
            .copied()
            .unwrap_or(u64::from(range.file_id.0));
        ensure!(
            file <= u64::from(u32::MAX) && range.start_byte <= range.end_byte,
            "invalid entry poll source position"
        );
        let file = runtime.number(builder, LinkValue::SourceFile(file as i64));
        let span = u64::from(range.start_byte) | (u64::from(range.end_byte) << 32);
        let span = runtime.number(builder, LinkValue::SourceSpan(span as i64));
        let roots: Vec<_> = poll
            .parameters
            .iter()
            .map(|index| index.map_or(zero, |index| builder.block_params(entry)[index + 1]))
            .collect();
        let words = match roots.as_slice() {
            [word] => *word,
            _ => stack_array(builder, &roots)?,
        };
        let count = builder
            .ins()
            .iconst(types::I64, i64::try_from(roots.len())?);
        let reset_origin = builder
            .ins()
            .iconst(types::I64, i64::from(poll.reset_origin));
        builder.ins().call(
            *call,
            &[
                context_value,
                function_id,
                file,
                span,
                words,
                count,
                reset_origin,
            ],
        )
    } else {
        builder
            .ins()
            .call(runtime.entry, &[context_value, function_id])
    };
    // The low bit of the entry descriptor is the immutable trace mode.
    // Direct source stores use the context address already in use by the body.
    let descriptor = builder.inst_results(entered)[0];
    let source_traced = builder.ins().band_imm_s(descriptor, 1);
    let field_data = runtime
        .direct_source
        .then(|| native_field::data(builder, context_value));
    let root_frame = runtime.root_frame.and_then(|entry| {
        let needs_frame = function.blocks.iter().any(|block| {
            block.operations.iter().any(|operation| {
                matches!(&operation.kind,
                    OperationKind::GcSafepoint { stack_map, .. } if !stack_map.roots.is_empty()
                )
            })
        });
        needs_frame.then(|| {
            if runtime.direct_source {
                native_poll::current_frame(builder, context_value)
            } else {
                let call = builder.ins().call(entry, &[context_value]);
                builder.inst_results(call)[0]
            }
        })
    });

    let cleanup_blocks = function
        .blocks
        .iter()
        .filter(|block| {
            block
                .operations
                .iter()
                .any(|operation| matches!(operation.kind, OperationKind::LeaveTry { .. }))
        })
        .map(|block| block.id)
        .collect::<HashSet<_>>();
    let cleanup_scopes: HashMap<_, _> = function
        .blocks
        .iter()
        .filter(|block| cleanup_blocks.contains(&block.id))
        .map(|block| (block.range, block.id))
        .collect();
    let source_entries: HashSet<_> = function
        .blocks
        .iter()
        // A cleanup entry calls the runtime before its first operation.
        .filter(|block| !cleanup_blocks.contains(&block.id))
        .filter(|block| block.operations.iter().any(records_source))
        .map(|block| block.id)
        .collect();
    let mut values = HashMap::new();
    let mut integer_ranges = integer_ranges::IntegerRanges::new(function);
    let root_publications = rinzu_compiler::frame_root_reuse_across_calls(
        function,
        &runtime.proven_frame_roots,
        &runtime.proven_frame_memberships,
        &runtime.virtual_options,
        runtime.frame_preserving_calls,
    );
    let closed_sync = runtime.fixed_sync
        && function.has_closed_synchronous_flow()
        && function
            .blocks
            .iter()
            .flat_map(|block| &block.operations)
            .all(|op| {
                op.unwind
                    .as_ref()
                    .is_none_or(|plan| plan.release_native_calls.is_empty())
                    && op
                        .error_edge()
                        .is_none_or(|edge| edge.release_native_calls.is_empty())
            });
    let reuse_poll_checks = closed_sync
        && function.blocks.iter().any(|block| {
            block.operations.iter().any(|op| {
                matches!(
                    op.kind,
                    OperationKind::GcSafepoint {
                        reason: rinzu_compiler::PollReason::LoopBackedge,
                        ..
                    }
                )
            })
        });
    let inline_poll = field_data.zip(root_frame).map(|(data, frame)| {
        native_poll::Poll::new(
            builder,
            context_value,
            data,
            reuse_poll_checks.then_some(frame),
        )
    });
    let mut native_flow = runtime.direct_source.then(|| NativeFlow::new(function));
    let field_handles = if runtime.direct_source {
        field_handles(function)
    } else {
        HashMap::new()
    };
    for block in &function.blocks {
        let cl_block = blocks[&block.id];
        if block.id != function.entry {
            builder.switch_to_block(cl_block);
        }
        let begins_cleanup = cleanup_blocks.contains(&block.id);
        let is_cleanup = begins_cleanup
            || block
                .entry_scopes
                .iter()
                .any(|scope| cleanup_scopes.contains_key(scope));
        let cleanup_exit = block.operations.iter().rev().find_map(|operation| {
            if let OperationKind::ExitScope { scope, .. } = &operation.kind {
                cleanup_scopes.get(scope).copied()
            } else {
                None
            }
        });
        // None includes transfers that can call runtime code before the
        // successor begins, or leave this activation.
        let plain_successors = match &block.terminator {
            Terminator::Branch {
                then_target,
                else_target,
                ..
            } => Some([then_target, else_target]),
            Terminator::Goto {
                target,
                cleanup_chain,
                ..
            } if cleanup_exit.is_none() && cleanup_chain.is_empty() => Some([target, target]),
            Terminator::Switch { value, cases, .. }
                if runtime.virtual_options.values.contains(value) =>
            {
                match cases.as_slice() {
                    [(0, none), (1, some)] | [(1, some), (0, none)] => Some([none, some]),
                    _ => None,
                }
            }
            _ => None,
        };
        let next_source = plain_successors.is_some_and(|successors| {
            successors
                .into_iter()
                .all(|target| source_entries.contains(target))
        });
        if begins_cleanup {
            let region = runtime.number(
                builder,
                LinkValue::Cleanup(unwind.cleanup_ids[&block.range]),
            );
            builder
                .ins()
                .call(runtime.begin_cleanup, &[context_value, region]);
        }
        let clear_entry = !begins_cleanup
            && native_flow
                .as_ref()
                .is_some_and(|flow| flow.clear_entry(block.id));
        let field_entry = native_flow
            .as_ref()
            .filter(|_| !is_cleanup)
            .map(|flow| flow.field_entry(block.id))
            .unwrap_or_default();
        let (indexed_tag, clear_exit, field_exit) = lower_block_operations(
            builder,
            block,
            function,
            functions,
            managed_signatures,
            runtime,
            context_value,
            source_traced,
            root_frame,
            field_data,
            inline_poll,
            &blocks,
            &locals,
            &bound_locals,
            &mut values,
            &value_types,
            &mut integer_ranges,
            &root_publications,
            fused_entry
                .as_ref()
                .and_then(|(_, poll)| (block.id == function.entry).then_some(poll.index)),
            is_cleanup,
            next_source,
            closed_sync,
            clear_entry,
            &field_handles,
            field_entry,
        )?;
        if let Some(flow) = &mut native_flow
            && plain_successors.is_some()
        {
            if clear_exit {
                flow.clear_exits.insert(block.id);
            }
            if !is_cleanup && !field_exit.is_empty() {
                flow.field_exits.insert(block.id, field_exit);
            }
        }
        if !matches!(
            block.terminator,
            Terminator::Branch { .. } | Terminator::Goto { .. }
        ) && let Some(poll) = inline_poll
        {
            poll.flush(builder);
        }
        lower_terminator(
            builder,
            block,
            function,
            runtime,
            context_value,
            &blocks,
            &values,
            cleanup_exit,
            indexed_tag,
        )?;
    }
    let unwind = runtime.unwind.as_ref().unwrap();
    builder.switch_to_block(blocks[&unwind.return_target]);
    let returned = builder.use_var(unwind.return_value);
    if runtime.option_returns {
        // Fast return entries have no return with a cleanup chain.
        builder
            .ins()
            .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
    } else {
        builder.ins().return_(&[returned]);
    }
    let paths = unwind.paths.borrow().clone();
    builder.switch_to_block(unwind.dispatch);
    let route = builder.use_var(unwind.variable);
    let mut dispatch = cranelift_frontend::Switch::new();
    let route_blocks: Vec<_> = paths.iter().map(|_| builder.create_block()).collect();
    for (index, block) in route_blocks.iter().enumerate() {
        dispatch.set_entry(index as u128 + 1, *block);
    }
    dispatch.emit(builder, route, blocks[&function.failure]);
    for (path, route_block) in paths.iter().zip(route_blocks) {
        builder.switch_to_block(route_block);
        let next = builder.ins().iconst(types::I64, unwind.id(&path[1..]));
        builder.def_var(unwind.variable, next);
        let owner = builder.ins().iconst(types::I64, i64::from(path[0].0) + 1);
        builder.def_var(unwind.owner, owner);
        builder.ins().jump(blocks[&path[0]], &[]);
    }
    builder.seal_all_blocks();
    Ok(())
}

#[derive(Clone, Copy)]
struct LocalValue {
    variable: Variable,
    float: bool,
}

impl LocalValue {
    fn load(self, builder: &mut FunctionBuilder<'_>) -> Value {
        let value = builder.use_var(self.variable);
        if self.float {
            native_abi::encode_float(builder, value)
        } else {
            value
        }
    }

    fn store(self, builder: &mut FunctionBuilder<'_>, word: Value) {
        let value = if self.float {
            native_abi::decode_float(builder, types::F64, word)
        } else {
            word
        };
        builder.def_var(self.variable, value);
    }
}

fn declare_locals(
    builder: &mut FunctionBuilder<'_>,
    function: &IrFunction,
    value_types: &HashMap<ValueId, Type>,
    runtime: &RuntimeFunctionRefs<'_>,
) -> (HashMap<String, LocalValue>, HashMap<String, Variable>) {
    let mut local_types = BTreeMap::<&str, Option<bool>>::new();
    let native_floats = runtime.direct_source && runtime.fixed_sync;
    for op in function.blocks.iter().flat_map(|block| &block.operations) {
        let (name, ty) = match &op.kind {
            OperationKind::DeclareLocal { name } | OperationKind::CheckLocal { name, .. } => {
                (name, None)
            }
            OperationKind::LoadLocal { name } => (name, op.result.as_ref().map(|value| &value.ty)),
            OperationKind::StoreLocal { name, value } => (name, Some(&value_types[value])),
            _ => continue,
        };
        let representation = local_types.entry(name).or_default();
        if let Some(ty) = ty {
            // A local name can be reused. Use a native FP phi only when every
            // typed access agrees that the storage holds a binary64 value.
            let float = native_floats && ty.scalar() == Some(AbiScalar::F64);
            *representation = Some(representation.unwrap_or(true) && float);
        }
    }
    let mut locals = HashMap::new();
    let mut bound = HashMap::new();
    for (name, representation) in local_types {
        let float = representation == Some(true);
        let ty = if float { types::F64 } else { types::I64 };
        let variable = builder.declare_var(ty);
        locals.insert(name.to_owned(), LocalValue { variable, float });
        bound.insert(name.to_owned(), builder.declare_var(types::I64));
    }
    (locals, bound)
}

#[derive(Clone, Copy)]
struct NativeSource {
    file: Value,
    span: Value,
    traced: Value,
}

impl NativeSource {
    fn store(self, builder: &mut FunctionBuilder<'_>, context: Value) {
        // The private C layout is asserted by the runtime.
        const SOURCE: i32 = 880;
        let flags = cranelift_codegen::ir::MemFlagsData::trusted();
        builder.ins().store(flags, self.file, context, SOURCE);
        builder.ins().store(flags, self.span, context, SOURCE + 8);
        let present = builder.ins().iconst(types::I32, 1);
        builder.ins().store(flags, present, context, SOURCE + 16);
    }

    fn record(
        self,
        builder: &mut FunctionBuilder<'_>,
        runtime: &RuntimeFunctionRefs<'_>,
        context: Value,
    ) {
        self.store(builder, context);

        let observe = builder.create_block();
        let next = builder.create_block();
        builder.set_cold_block(observe);
        builder.ins().brif(self.traced, observe, &[], next, &[]);
        builder.switch_to_block(observe);
        builder.ins().call(runtime.observe_source, &[context]);
        builder.ins().jump(next, &[]);
        builder.switch_to_block(next);
    }

    fn record_before_runtime(
        self,
        builder: &mut FunctionBuilder<'_>,
        runtime: &RuntimeFunctionRefs<'_>,
        context: Value,
    ) {
        builder
            .ins()
            .call(runtime.set_source, &[context, self.file, self.span]);
    }
}

struct EntryRootPoll {
    index: usize,
    range: rinzu_compiler::SourceRange,
    parameters: Vec<Option<usize>>,
    reset_origin: bool,
}

fn entry_root_poll(
    function: &IrFunction,
    runtime: &RuntimeFunctionRefs<'_>,
) -> Option<EntryRootPoll> {
    if function.is_async {
        return None;
    }
    let entry = function
        .blocks
        .iter()
        .find(|block| block.id == function.entry)?;
    let index = entry.operations.windows(2).position(|pair| {
        matches!(&pair[0].kind, OperationKind::CancellationPoll { cleanup_chain } if cleanup_chain.is_empty())
            && matches!(&pair[1].kind, OperationKind::GcSafepoint { reason: rinzu_compiler::PollReason::FunctionEntry, .. })
            && pair[0].range == pair[1].range
    })? + 1;
    let (prefix, polling) = entry.operations.split_at(index - 1);
    let cancellation = polling[0].unwind.as_ref();
    if prefix.iter().any(|op| op.unwind.is_some())
        || polling[1].unwind.is_some()
        || cancellation
            .is_some_and(|plan| !plan.finally.is_empty() || !plan.release_native_calls.is_empty())
    {
        return None;
    }
    let cleanup_scopes = &runtime.unwind.as_ref()?.cleanup_scopes;
    let mut values = HashMap::new();
    let mut locals = HashMap::new();
    // Only parameter binding can precede the fused entry poll. None of these
    // operations observes the source or can change the published words.
    for op in prefix {
        match &op.kind {
            OperationKind::EnterScope { scope } if !cleanup_scopes.contains(scope) => {}
            OperationKind::Parameter { index } => {
                values.insert(op.result.as_ref()?.id, *index as usize);
            }
            OperationKind::StoreLocal { name, value } => {
                locals.insert(name, *values.get(value)?);
            }
            _ => return None,
        }
    }
    let poll = &entry.operations[index];
    let OperationKind::GcSafepoint { stack_map, .. } = &poll.kind else {
        return None;
    };
    let parameters = stack_map
        .roots
        .iter()
        .filter(|root| runtime.live_root(entry.id, index, root))
        .map(|root| {
            if runtime.virtual_scalar_root(root) {
                return Some(None);
            }
            let parameter = match root {
                StackRoot::Value { value, .. } => values.get(value),
                StackRoot::Local { name, .. } => locals.get(name),
            }?;
            Some(Some(*parameter))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(EntryRootPoll {
        index,
        range: poll.range,
        parameters,
        reset_origin: runtime.source_async.is_some() && cancellation.is_some(),
    })
}

fn records_source(operation: &rinzu_compiler::Operation) -> bool {
    // These operations only select an SSA input or materialize bits:
    // no failure, allocation, callback or trace observation can occur.
    // An unwind annotation can add a runtime call below, so retain its
    // source update even for an otherwise pure operation.
    operation.unwind.is_some()
        || !matches!(
            &operation.kind,
            OperationKind::Parameter { .. }
                | OperationKind::Constant(
                    ConstantValue::Unit
                        | ConstantValue::Bool(_)
                        | ConstantValue::Int(_)
                        | ConstantValue::Float(_)
                )
        )
}

// Successful scalar and typed projection paths leave the Owner, heap policy,
// control requests and native borrows alone. Polls and managed calls handle
// their generated cold paths where they are emitted.
// The cached checks are only carried through closed synchronous control flow.
fn preserves_local_polls(kind: &OperationKind, native_scalar: bool) -> bool {
    native_scalar
        || matches!(
            kind,
            OperationKind::EnterScope { .. }
                | OperationKind::ExitScope { .. }
                | OperationKind::DeclareLocal { .. }
                | OperationKind::StoreLocal { .. }
                | OperationKind::LoadLocal { .. }
                | OperationKind::Parameter { .. }
                | OperationKind::CheckLocal { .. }
                | OperationKind::Constant(
                    ConstantValue::Unit
                        | ConstantValue::Int(_)
                        | ConstantValue::Bool(_)
                        | ConstantValue::Float(_)
                )
                | OperationKind::Field { error: None, .. }
                | OperationKind::StoreField { .. }
                | OperationKind::ListElement { .. }
                | OperationKind::DataOperation {
                    kind: DataOperation::ListLength,
                    ..
                }
                | OperationKind::CancellationPoll { .. }
                | OperationKind::GcSafepoint { .. }
                | OperationKind::ManagedCall { .. }
        )
}

#[allow(clippy::too_many_arguments)]
fn lower_block_operations(
    builder: &mut FunctionBuilder<'_>,
    block: &BasicBlock,
    function: &IrFunction,
    functions: &HashMap<String, FunctionInfo>,
    managed_signatures: &HashMap<usize, cranelift_codegen::ir::SigRef>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    source_traced: Value,
    root_frame: Option<Value>,
    field_data: Option<Value>,
    inline_poll: Option<native_poll::Poll>,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    locals: &HashMap<String, LocalValue>,
    bound_locals: &HashMap<String, Variable>,
    values: &mut HashMap<ValueId, Value>,
    value_types: &HashMap<ValueId, rinzu_compiler::Type>,
    integer_ranges: &mut integer_ranges::IntegerRanges<'_>,
    root_publications: &HashMap<(BlockId, usize), RootFrameReuse>,
    entry_poll: Option<usize>,
    is_cleanup: bool,
    next_source: bool,
    closed_sync: bool,
    mut pending_clear: bool,
    field_handles: &HashMap<ValueId, ValueId>,
    mut field_slots: FieldSlots,
) -> Result<(Option<Value>, bool, FieldSlots)> {
    let unwind = runtime.unwind.as_ref().unwrap();
    *unwind.active_cleanup.borrow_mut() = block
        .entry_scopes
        .iter()
        .filter(|scope| unwind.cleanup_scopes.contains(scope))
        .copied()
        .collect();
    let mut cleanup_chain = Vec::new();
    let mut indexed_tag = None;
    let mut option_roots = None;
    let mut published_entry = None;
    let mut next_call_poll = None;
    let last_source = block.operations.iter().rposition(records_source);
    for (operation_index, operation) in block.operations.iter().enumerate() {
        let preceding_poll = next_call_poll.take();
        let fused_entry = entry_poll == Some(operation_index);
        let fused_cancellation = entry_poll == Some(operation_index + 1);
        // Retain the entry vector only through straight-line operations that
        // cannot collect, reenter, or write the physical root frame.
        if !matches!(
            operation.kind,
            OperationKind::EnterScope { .. }
                | OperationKind::Parameter { .. }
                | OperationKind::DeclareLocal { .. }
                | OperationKind::LoadLocal { .. }
                | OperationKind::StoreLocal { .. }
                | OperationKind::Constant(
                    ConstantValue::Unit
                        | ConstantValue::Int(_)
                        | ConstantValue::Bool(_)
                        | ConstantValue::Float(_)
                )
                | OperationKind::CancellationPoll { .. }
                | OperationKind::GcSafepoint { .. }
        ) {
            published_entry = None;
        }
        let owner_proven = runtime
            .proven_owner_operations
            .contains(&(block.id, operation_index));
        let source = operation.range;
        let identity = runtime
            .source_ids
            .get(&source.file_id.0)
            .copied()
            .unwrap_or(u64::from(source.file_id.0));
        ensure!(
            identity <= u64::from(u32::MAX) && source.start_byte <= source.end_byte,
            "invalid generated source position"
        );
        let native_operation = match &operation.kind {
            OperationKind::Binary {
                operator,
                left,
                right,
                ..
            } => {
                let integer = value_types[left].scalar() == Some(AbiScalar::I64);
                let bounded = integer
                    && matches!(
                        operator,
                        BinaryOperator::Add | BinaryOperator::Subtract | BinaryOperator::Multiply
                    )
                    && integer_ranges.proves_arithmetic(*operator, *left, *right);
                let quotient = if integer && *operator == BinaryOperator::Remainder {
                    integer_ranges.power_of_two_dividend(*left)
                } else {
                    None
                };
                let nonnegative = integer
                    && matches!(operator, BinaryOperator::Divide | BinaryOperator::Remainder)
                    && integer_ranges.nonnegative(quotient.map_or(*left, |(value, _)| value));
                let dividend = if let Some((value, shift)) = quotient {
                    Some((value_of(values, value)?, shift))
                } else {
                    None
                };
                NativeScalar::new(
                    builder,
                    *operator,
                    &value_types[left],
                    value_of(values, *right)?,
                    bounded,
                    nonnegative,
                    dividend,
                )
            }
            OperationKind::Unary {
                operator: UnaryOperator::Negate,
                operand,
                ..
            } => value_types[operand].scalar().and_then(|scalar| {
                let kind = crate::scalar_backend::kind(scalar);
                if kind.signed() {
                    Some(NativeScalar::Integer {
                        kind,
                        operation: Arithmetic::Negate,
                        overflow_check: kind != ScalarKind::I64
                            || !integer_ranges.proves_negation(*operand),
                    })
                } else {
                    float_type(scalar).map(|ty| NativeScalar::FloatUnary(ty, FloatUnary::Negate))
                }
            }),
            OperationKind::DataOperation {
                kind,
                argument_types,
                ..
            } if kind.is_infallible_numeric() => Some(NativeScalar::intrinsic(
                *kind,
                argument_types[0]
                    .scalar()
                    .expect("checked numeric intrinsic"),
            )),
            _ => None,
        };
        let native_scalar = native_operation.is_some();
        let inline_field = field_data.filter(|_| owner_proven).and_then(|data| {
            let (identity, index, ty) = match &operation.kind {
                OperationKind::StoreField {
                    identity,
                    field,
                    value,
                    ..
                } => (identity, *field, &value_types[value]),
                OperationKind::Field {
                    identity, field, ..
                } if runtime.project_field.is_some() => {
                    (identity, *field, &operation.result.as_ref()?.ty)
                }
                _ => return None,
            };
            let owner = Type::Named(identity.clone());
            let word = native_field::WordField::new(runtime.data_schema, &owner, index, ty)?;
            Some((data, word))
        });
        let check_field_in_slow =
            pending_clear && inline_field.is_some() && operation.error_edge().is_none();
        let local_operation = matches!(
            operation.kind,
            OperationKind::DeclareLocal { .. }
                | OperationKind::LoadLocal { .. }
                | OperationKind::StoreLocal { .. }
                | OperationKind::EnterScope { .. }
                | OperationKind::ExitScope { .. }
                | OperationKind::Unary {
                    operator: UnaryOperator::Not,
                    ..
                }
        );
        // Only scalar operations, source bookkeeping, frame-local operations
        // and the checked field entries preserve the slots pointer. End the
        // proof before any operation that can enter cleanup or collect.
        if operation.unwind.is_some()
            || (!native_scalar
                && !local_operation
                && records_source(operation)
                && !matches!(
                    operation.kind,
                    OperationKind::Field { .. } | OperationKind::StoreField { .. }
                ))
        {
            field_slots.clear();
        }
        let mut deferred_source = None;
        // The cancellation marker selects cleanup routing. Its adjacent
        // safepoint publishes the same source before doing the actual poll.
        let source_at_safepoint = runtime.direct_source
            && matches!(operation.kind, OperationKind::CancellationPoll { .. })
            && block
                .operations
                .get(operation_index + 1)
                .is_some_and(|next| {
                    next.range == source && matches!(next.kind, OperationKind::GcSafepoint { .. })
                });
        let list_accessor = inline_poll
            .zip(root_frame)
            .filter(|_| {
                operation_index.checked_sub(1).is_some_and(|prev| {
                    matches!(
                        block.operations[prev].kind,
                        OperationKind::GcSafepoint {
                            reason: rinzu_compiler::PollReason::ManagedCall,
                            ..
                        }
                    )
                })
            })
            .and_then(|(poll, frame)| {
                Some((
                    poll,
                    frame,
                    runtime.list_accessor(&operation.kind, value_types)?,
                ))
            });
        // These native paths cannot observe the current position on success.
        // Each runtime fallback records its own position before polling or
        // entering a callee. Allocation polls can share a position with the
        // next operation, so their existing publication stays in place.
        let defer_poll_or_call = closed_sync
            && (list_accessor.is_some()
                || inline_poll.is_some()
                    && matches!(
                        operation.kind,
                        OperationKind::GcSafepoint {
                            reason: rinzu_compiler::PollReason::LoopBackedge
                                | rinzu_compiler::PollReason::ManagedCall,
                            ..
                        }
                    ));
        let replaced = next_source || last_source.is_some_and(|last| operation_index < last);
        // These operations cannot observe a source position. A later source
        // in this block or on both normal branch edges replaces it before a
        // runtime operation or departure from the function can use it.
        let pure_source_overwritten =
            runtime.direct_source && replaced && operation.unwind.is_none() && local_operation;
        if option_roots.is_none()
            && !fused_entry
            && !source_at_safepoint
            && !pure_source_overwritten
            && records_source(operation)
        {
            let file = runtime.number(builder, LinkValue::SourceFile(identity as i64));
            let span = u64::from(source.start_byte) | (u64::from(source.end_byte) << 32);
            let span = runtime.number(builder, LinkValue::SourceSpan(span as i64));
            if runtime.direct_source {
                let position = NativeSource {
                    file,
                    span,
                    traced: source_traced,
                };
                // The trace keeps only the current position. A native operation
                // that reaches the next update cannot expose this intermediate
                // position, though its runtime fallback may need it.
                if replaced && (native_scalar || check_field_in_slow || defer_poll_or_call) {
                    deferred_source = Some(position);
                } else {
                    position.record(builder, runtime, context_value);
                }
            } else {
                builder
                    .ins()
                    .call(runtime.set_source, &[context_value, file, span]);
            }
        }
        match &operation.kind {
            OperationKind::EnterScope { scope } if unwind.cleanup_scopes.contains(scope) => {
                unwind.active_cleanup.borrow_mut().push(*scope)
            }
            OperationKind::ExitScope { scope, .. } if unwind.cleanup_scopes.contains(scope) => {
                unwind
                    .active_cleanup
                    .borrow_mut()
                    .retain(|active| active != scope)
            }
            _ => {}
        }
        if let Some(async_runtime) = &runtime.source_async
            && operation.unwind.is_some()
            && option_roots.is_none()
            && !fused_cancellation
        {
            let future = if let OperationKind::Await { future, .. } = operation.kind {
                Some(value_of(values, future)?)
            } else {
                None
            };
            crate::task_error_origin::lower(
                builder,
                context_value,
                future,
                runtime.direct_source,
                async_runtime.task_error_origin,
            );
        }
        let emit_field_slow = |builder: &mut FunctionBuilder<'_>, entry, arguments: &[Value]| {
            if let Some(source) = deferred_source {
                source.record(builder, runtime, context_value);
            }
            let call = builder.ins().call(entry, arguments);
            let value = builder.inst_results(call)[0];
            if check_field_in_slow {
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
            }
            value
        };
        if !preserves_local_polls(&operation.kind, native_scalar)
            && let Some(poll) = inline_poll
        {
            poll.flush(builder);
        }
        let result = match &operation.kind {
            OperationKind::Parameter { index } => {
                Some(builder.block_params(blocks[&function.entry])[*index as usize + 1])
            }
            OperationKind::Constant(value) => {
                let result = operation.result.as_ref().unwrap();
                let lowered = lower_constant(
                    builder,
                    value,
                    &result.ty,
                    result.id,
                    runtime,
                    context_value,
                )?;
                if matches!(value, ConstantValue::String(_) | ConstantValue::Bytes(_)) {
                    branch_after_runtime_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        &cleanup_chain,
                    );
                }
                Some(lowered)
            }
            OperationKind::DeclareLocal { name } => {
                let zero = builder.ins().iconst(types::I64, 0);
                locals[name].store(builder, zero);
                builder.def_var(bound_locals[name], zero);
                None
            }
            OperationKind::CheckLocal {
                name,
                error,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let bound = builder.use_var(bound_locals[name]);
                let opcode = builder.ins().iconst(types::I64, 11);
                let zero = builder.ins().iconst(types::I64, 0);
                builder.ins().call(
                    runtime.error_data,
                    &[context_value, opcode, zero, bound, zero, zero, zero],
                );
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    operation_cleanup,
                )?;
                None
            }
            OperationKind::LoadLocal { name } => Some(locals[name].load(builder)),
            OperationKind::StoreField {
                operand,
                identity,
                field,
                value,
            } => {
                let handle = field_handles.get(operand).copied().unwrap_or(*operand);
                let owner = Type::Named(identity.clone());
                let operand = value_of(values, *operand)?;
                let value = value_of(values, *value)?;
                let ty = runtime.type_number(builder, &owner)?;
                let field = builder.ins().iconst(types::I64, i64::from(*field));
                if let Some((data, word)) = inline_field {
                    let entry = runtime.owner_helpers["state_word_slots"];
                    let args = [context_value, operand, ty, field];
                    let slots = *field_slots.entry(handle).or_insert_with(|| {
                        word.slots(builder, data, operand, ty, |builder| {
                            emit_field_slow(builder, entry, &args)
                        })
                    });
                    word.store(builder, slots, value);
                } else {
                    field_slots.clear();
                    let entry =
                        owner_helper(runtime, "store_field", runtime.store_field, owner_proven);
                    builder
                        .ins()
                        .call(entry, &[context_value, operand, ty, field, value]);
                }
                if !check_field_in_slow {
                    branch_after_runtime_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        &cleanup_chain,
                    );
                }
                None
            }
            OperationKind::EnumPayload { operand, .. }
                if runtime.virtual_options.values.contains(operand) =>
            {
                // The verified Some edge can take the payload directly.
                let value = value_of(values, *operand)?;
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(value)
            }
            OperationKind::EnumPayload { operand, .. }
                if runtime.option_projections.contains_key(operand) =>
            {
                let slot = runtime.option_projections[operand];
                let value = builder.ins().stack_load(types::I64, types::I64, slot, 0);
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(value)
            }
            OperationKind::ListElement { operand, index } => {
                let input_type = &value_types[operand];
                let ty = runtime.type_number(builder, input_type)?;
                let operand = value_of(values, *operand)?;
                let index = value_of(values, *index)?;
                let variant = builder.ins().iconst(types::I64, -1);
                let entry = owner_helper(runtime, "project", runtime.project, owner_proven);
                let args = [context_value, operand, ty, variant, index];
                let result = if let Some(data) = field_data.filter(|_| owner_proven)
                    && native_list::has_stable_elements(runtime.data_schema, input_type)
                {
                    let proven = runtime
                        .proven_list_indices
                        .contains(&operation.result.as_ref().unwrap().id);
                    native_list::read(
                        builder,
                        data,
                        operand,
                        ty,
                        Some((index, proven)),
                        entry,
                        &args,
                    )
                } else {
                    let call = builder.ins().call(entry, &args);
                    builder.inst_results(call)[0]
                };
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(result)
            }
            OperationKind::Field {
                operand,
                identity,
                field,
                ..
            }
            | OperationKind::EnumPayload {
                operand,
                identity,
                field,
                ..
            } => {
                let handle = field_handles.get(operand).copied().unwrap_or(*operand);
                let variant = match &operation.kind {
                    OperationKind::EnumPayload { variant, .. } => i64::from(*variant),
                    _ => -1,
                };
                let owner = Type::Named(identity.clone());
                let operand = value_of(values, *operand)?;
                let ty = runtime.type_number(builder, &owner)?;
                let field = builder.ins().iconst(types::I64, i64::from(*field));
                let result = if variant == -1
                    && let Some(project) = runtime.project_field
                {
                    let entry = owner_helper(runtime, "project_field", project, owner_proven);
                    let args = [context_value, operand, ty, field];
                    if let Some((data, word)) = inline_field {
                        if operation.error_edge().is_some() {
                            // Native-record reads must preserve their Busy Error.
                            word.load_checked(builder, data, operand, ty, |builder| {
                                emit_field_slow(builder, entry, &args)
                            })
                        } else {
                            let entry = runtime.owner_helpers["state_word_slots"];
                            let slots = *field_slots.entry(handle).or_insert_with(|| {
                                word.slots(builder, data, operand, ty, |builder| {
                                    emit_field_slow(builder, entry, &args)
                                })
                            });
                            word.load(builder, slots)
                        }
                    } else {
                        field_slots.clear();
                        let call = builder.ins().call(entry, &args);
                        builder.inst_results(call)[0]
                    }
                } else {
                    field_slots.clear();
                    let variant = builder.ins().iconst(types::I64, variant);
                    let call = builder.ins().call(
                        owner_helper(runtime, "project", runtime.project, owner_proven),
                        &[context_value, operand, ty, variant, field],
                    );
                    builder.inst_results(call)[0]
                };
                if !check_field_in_slow {
                    if let OperationKind::Field {
                        error: Some(error), ..
                    } = &operation.kind
                    {
                        branch_after_error_call(
                            builder,
                            runtime,
                            context_value,
                            blocks,
                            error,
                            function.failure,
                            &cleanup_chain,
                        )?;
                    } else {
                        branch_after_runtime_call(
                            builder,
                            runtime,
                            context_value,
                            blocks,
                            function.failure,
                            &cleanup_chain,
                        );
                    }
                }
                Some(result)
            }
            OperationKind::StoreLocal { name, value } => {
                locals[name].store(builder, value_of(values, *value)?);
                let bound = builder.ins().iconst(types::I64, 1);
                builder.def_var(bound_locals[name], bound);
                None
            }
            OperationKind::Unary {
                operator,
                operand,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let operand = value_of(values, *operand)?;
                match operator {
                    UnaryOperator::Not => {
                        let one = builder.ins().iconst(types::I64, 1);
                        Some(builder.ins().bxor(operand, one))
                    }
                    UnaryOperator::Negate if native_operation.is_some() => {
                        let zero = builder.ins().iconst(types::I64, 0);
                        Some(native_operation.unwrap().lower(
                            builder,
                            operand,
                            zero,
                            runtime,
                            context_value,
                            blocks,
                            function.failure,
                            operation_cleanup,
                            deferred_source,
                            pending_clear,
                        ))
                    }
                    UnaryOperator::Negate => {
                        let code = builder.ins().iconst(types::I64, OP_NEGATE);
                        let zero = builder.ins().iconst(types::I64, 0);
                        let scalar = operation
                            .result
                            .as_ref()
                            .unwrap()
                            .ty
                            .scalar()
                            .ok_or_else(|| anyhow!("numeric negate has no scalar type"))?;
                        let kind = builder.ins().iconst(
                            types::I64,
                            i64::from(crate::scalar_backend::kind(scalar) as u32),
                        );
                        let call = builder.ins().call(
                            runtime.scalar_arithmetic,
                            &[context_value, kind, code, operand, zero],
                        );
                        let value = builder.inst_results(call)[0];
                        branch_after_runtime_call(
                            builder,
                            runtime,
                            context_value,
                            blocks,
                            function.failure,
                            operation_cleanup,
                        );
                        Some(value)
                    }
                }
            }
            OperationKind::Binary {
                operator,
                left,
                right,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let lhs = value_of(values, *left)?;
                let rhs = value_of(values, *right)?;
                Some(if let Some(native) = native_operation {
                    native.lower(
                        builder,
                        lhs,
                        rhs,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        operation_cleanup,
                        deferred_source,
                        pending_clear,
                    )
                } else {
                    lower_binary(
                        builder,
                        *operator,
                        lhs,
                        rhs,
                        &value_types[left],
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        operation_cleanup,
                    )
                })
            }
            OperationKind::Spawn {
                target,
                arguments,
                cleanup_chain: operation_cleanup,
                ..
            } if runtime.source_async.is_some() => {
                let (_, function_info) = find_function(functions, target)?;
                ensure!(
                    function_info.parameter_count == arguments.len(),
                    "Worker argument count mismatch for {target}"
                );
                let arguments = arguments
                    .iter()
                    .map(|argument| value_of(values, *argument))
                    .collect::<Result<Vec<_>>>()?;
                let address = stack_array(builder, &arguments)?;
                let count = builder
                    .ins()
                    .iconst(types::I64, i64::try_from(arguments.len())?);
                let index = runtime.number(
                    builder,
                    LinkValue::Function(i64::try_from(function_info.index)?),
                );
                let call = builder.ins().call(
                    runtime.source_async.as_ref().unwrap().spawn,
                    &[context_value, index, address, count],
                );
                let value = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                );
                Some(value)
            }
            OperationKind::ManagedCall {
                target,
                arguments,
                error,
                cleanup_chain: operation_cleanup,
                ..
            } if runtime.source_async.is_some() && find_function(functions, target)?.1.is_async => {
                let (_, function_info) = find_function(functions, target)?;
                ensure!(
                    function_info.parameter_count == arguments.len(),
                    "async call argument count mismatch for {target}"
                );
                let arguments = arguments
                    .iter()
                    .map(|argument| value_of(values, *argument))
                    .collect::<Result<Vec<_>>>()?;
                let address = stack_array(builder, &arguments)?;
                let count = builder
                    .ins()
                    .iconst(types::I64, i64::try_from(arguments.len())?);
                let index = runtime.number(
                    builder,
                    LinkValue::Function(i64::try_from(function_info.index)?),
                );
                let Type::Future(inner) = &operation.result.as_ref().unwrap().ty else {
                    unreachable!()
                };
                let kind = builder.ins().iconst(
                    types::I64,
                    i64::from(crate::async_dispatch::transfer_kind(inner)?),
                );
                let call = builder.ins().call(
                    runtime.source_async.as_ref().unwrap().call,
                    &[context_value, index, address, count, kind],
                );
                let value = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    operation_cleanup,
                )?;
                Some(value)
            }
            OperationKind::ManagedCall {
                target,
                arguments,
                cleanup_chain: operation_cleanup,
                ..
            }
            | OperationKind::Spawn {
                target,
                arguments,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let (_, function_info) = find_function(functions, target)?;
                ensure!(
                    function_info.parameter_count == arguments.len(),
                    "managed call argument count mismatch for {target}"
                );
                let mut call_arguments = vec![context_value];
                call_arguments.extend(
                    arguments
                        .iter()
                        .map(|argument| value_of(values, *argument))
                        .collect::<Result<Vec<_>>>()?,
                );
                let inlined = if let Some((poll, frame, range)) = list_accessor
                    && let [list_id, _] = arguments.as_slice()
                    && let [_, list, index] = call_arguments.as_slice()
                {
                    let slow = builder.create_block();
                    builder.set_cold_block(slow);
                    let done = builder.create_block();
                    let result = builder.append_block_param(done, types::I64);
                    native_poll::continue_unless(builder, source_traced, slow);
                    // This is immediately after the caller's Owner-checked
                    // safepoint. The leaf runs without a frame only if neither of
                    // its polls can collect or observe a control request.
                    let next = poll.guard_pair(builder, frame, slow, pending_clear, preceding_poll);
                    let ty = runtime.type_number(builder, &value_types[list_id])?;
                    let proven = runtime
                        .proven_list_indices
                        .contains(&operation.result.as_ref().unwrap().id);
                    let element = native_list::inline_element(
                        builder,
                        poll,
                        [*list, *index],
                        ty,
                        proven,
                        slow,
                    );
                    poll.finish_pair(builder, next, preceding_poll.is_some());
                    poll.begin_option(builder, false, 1);
                    if !closed_sync || !replaced {
                        let file = runtime
                            .source_ids
                            .get(&range.file_id.0)
                            .copied()
                            .unwrap_or(u64::from(range.file_id.0));
                        let file = runtime.number(builder, LinkValue::SourceFile(file as i64));
                        let span = u64::from(range.start_byte) | (u64::from(range.end_byte) << 32);
                        let span = runtime.number(builder, LinkValue::SourceSpan(span as i64));
                        NativeSource {
                            file,
                            span,
                            traced: source_traced,
                        }
                        .store(builder, context_value);
                    }
                    builder.ins().jump(done, &[element.into()]);
                    builder.switch_to_block(slow);
                    builder.seal_block(slow);
                    Some((done, result))
                } else {
                    None
                };
                if let Some(poll) = inline_poll {
                    poll.flush(builder);
                }
                if let Some(source) = deferred_source {
                    source.record_before_runtime(builder, runtime, context_value);
                }
                let value = if operation
                    .result
                    .as_ref()
                    .is_some_and(|result| runtime.virtual_options.values.contains(&result.id))
                    && let Some(&entry) = runtime.option_calls.get(target)
                {
                    let call = builder.ins().call(entry, &call_arguments);
                    indexed_tag = Some(builder.inst_results(call)[0]);
                    builder.inst_results(call)[1]
                } else if let Some(&entry) = runtime.direct_calls.get(target) {
                    let call = builder.ins().call(entry, &call_arguments);
                    builder.inst_results(call)[0]
                } else {
                    let function_index = runtime.number(
                        builder,
                        LinkValue::Function(i64::try_from(function_info.index)?),
                    );
                    let resolve = builder
                        .ins()
                        .call(runtime.resolve_dispatch, &[context_value, function_index]);
                    let address = builder.inst_results(resolve)[0];
                    let call = builder.ins().call_indirect(
                        managed_signatures[&arguments.len()],
                        address,
                        &call_arguments,
                    );
                    builder.inst_results(call)[0]
                };
                builder.ins().call(runtime.leave_dispatch, &[context_value]);
                if let OperationKind::ManagedCall { error, .. } = &operation.kind {
                    branch_after_error_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        error,
                        function.failure,
                        operation_cleanup,
                    )?;
                } else {
                    branch_after_runtime_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        operation_cleanup,
                    );
                }
                if let Some((done, result)) = inlined {
                    builder.ins().jump(done, &[value.into()]);
                    builder.switch_to_block(done);
                    builder.seal_block(done);
                    Some(result)
                } else {
                    Some(value)
                }
            }
            OperationKind::TaskControl { kind, future } => {
                let kind = builder.ins().iconst(types::I64, *kind as i64);
                let future = if let Some(id) = future {
                    value_of(values, *id)?
                } else {
                    builder.ins().iconst(types::I64, 0)
                };
                let call = builder
                    .ins()
                    .call(runtime.task_control, &[context_value, kind, future]);
                Some(builder.inst_results(call)[0])
            }
            OperationKind::DataOperation {
                arguments,
                cleanup_chain: operation_cleanup,
                ..
            } if native_scalar => {
                let operand = value_of(values, arguments[0])?;
                let right = if let Some(right) = arguments.get(1) {
                    value_of(values, *right)?
                } else {
                    operand
                };
                Some(native_operation.unwrap().lower(
                    builder,
                    operand,
                    right,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                    deferred_source,
                    pending_clear,
                ))
            }
            OperationKind::DataOperation {
                kind,
                arguments,
                argument_types,
                error,
                ..
            } => {
                let argument_values = arguments
                    .iter()
                    .map(|id| value_of(values, *id))
                    .collect::<Result<Vec<_>>>()?;
                // Keep roots and failure routing at the same IR site.
                let reset_origin = runtime.source_async.is_some() && operation.unwind.is_some();
                let mut reused_roots = false;
                let mut fresh_roots = None;
                let publication = option_roots
                    .take()
                    .map(|(live, reuse): (Vec<Value>, bool)| -> Result<Value> {
                        let len = i64::try_from(live.len())?;
                        reused_roots = reuse;
                        if !reuse {
                            let count = builder.ins().iconst(types::I64, len);
                            let frame = root_frame.expect("native Option safepoint frame");
                            let address =
                                root_frame_buffer(builder, runtime, context_value, frame, count);
                            store_root_words(builder, address, &live)?;
                            fresh_roots = Some((frame, count));
                        }
                        // The option helper clears the task error origin after
                        // the poll succeeds, at the original operation boundary.
                        let publication = (len << 1) | i64::from(reset_origin);
                        let publication = if reuse {
                            publication | REUSE_ROOT_WORDS
                        } else {
                            publication
                        };
                        Ok(builder.ins().iconst(types::I64, publication))
                    })
                    .transpose()?;
                let mut indexed_payload = None;
                let mut inline_payload = None;
                let virtual_option = operation
                    .result
                    .as_ref()
                    .is_some_and(|v| runtime.virtual_options.values.contains(&v.id));
                let value = match kind {
                    DataOperation::BytesGet
                    | DataOperation::ListGet
                    | DataOperation::BytesReadInt64LE
                    | DataOperation::BytesFindAny
                    | DataOperation::BytesFindNotAny
                    | DataOperation::MapGet
                        if virtual_option =>
                    {
                        let (name, helper, polled) = match kind {
                            DataOperation::BytesReadInt64LE => (
                                "bytes_read_int64_le",
                                runtime.bytes_read_int64_le,
                                "polled_bytes_read_int64_le",
                            ),
                            DataOperation::BytesFindAny | DataOperation::BytesFindNotAny => (
                                "bytes_find_option",
                                runtime.bytes_find_option,
                                "polled_bytes_find_option",
                            ),
                            DataOperation::MapGet => (
                                "map_get_option",
                                runtime.map_get_option,
                                "polled_map_get_option",
                            ),
                            _ => (
                                "indexed_option",
                                runtime.indexed_option,
                                "polled_indexed_option",
                            ),
                        };
                        let selector = if matches!(
                            kind,
                            DataOperation::BytesFindAny | DataOperation::BytesFindNotAny
                        ) {
                            builder
                                .ins()
                                .iconst(types::I64, i64::from(*kind == DataOperation::BytesFindAny))
                        } else {
                            runtime.type_number(builder, &argument_types[0])?
                        };
                        let slot = builder.create_sized_stack_slot(
                            cranelift_codegen::ir::StackSlotData::new(
                                cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                                8,
                                3,
                            ),
                        );
                        let address = builder.ins().stack_addr(types::I64, slot, 0);
                        let mut arguments = vec![context_value, selector];
                        arguments.extend(argument_values.iter().copied());
                        arguments.push(address);
                        let entry = if let Some(count) = publication {
                            arguments.push(count);
                            runtime.owner_helpers[polled]
                        } else {
                            owner_helper(
                                runtime,
                                name,
                                helper.expect("C virtual option entry"),
                                owner_proven,
                            )
                        };
                        if reused_roots
                            && let (Some(poll), Some(query)) = (
                                inline_poll,
                                native_bytes::Query::for_operation(*kind, argument_types),
                            )
                        {
                            let (tag, payload) = query.lower(
                                builder,
                                poll,
                                pending_clear,
                                reset_origin,
                                &argument_values,
                                entry,
                                &arguments,
                                slot,
                            );
                            inline_payload = Some(payload);
                            tag
                        } else if *kind == DataOperation::ListGet
                            && publication.is_some()
                            && let Some(poll) = inline_poll
                            && native_list::has_stable_elements(
                                runtime.data_schema,
                                &argument_types[0],
                            )
                        {
                            let (tag, payload) = native_list::get_option(
                                builder,
                                poll,
                                fresh_roots,
                                pending_clear,
                                reset_origin,
                                selector,
                                &argument_values,
                                entry,
                                &arguments,
                                slot,
                            );
                            inline_payload = Some(payload);
                            tag
                        } else if *kind == DataOperation::MapGet
                            && publication.is_some()
                            && let (Some(poll), Some(key_kind)) =
                                (inline_poll, native_map::sequence_kind(argument_types))
                        {
                            let (tag, payload) = native_map::get(
                                builder,
                                poll,
                                fresh_roots,
                                pending_clear,
                                reset_origin,
                                &argument_values,
                                key_kind,
                                entry,
                                &arguments,
                                slot,
                            );
                            inline_payload = Some(payload);
                            tag
                        } else {
                            indexed_payload = Some(slot);
                            let call = builder.ins().call(entry, &arguments);
                            builder.inst_results(call)[0]
                        }
                    }
                    DataOperation::BytesSlice if virtual_option => {
                        let result =
                            runtime.type_number(builder, &operation.result.as_ref().unwrap().ty)?;
                        let mut arguments = vec![context_value, result];
                        arguments.extend(argument_values.iter().copied());
                        let entry = if let Some(count) = publication {
                            arguments.push(count);
                            runtime.owner_helpers["polled_bytes_slice"]
                        } else {
                            owner_helper(
                                runtime,
                                "bytes_slice_payload",
                                runtime.bytes_slice_payload.expect("C bytes-slice entry"),
                                owner_proven,
                            )
                        };
                        if reused_roots && let Some(poll) = inline_poll {
                            native_bytes::lower_slice(
                                builder,
                                poll,
                                pending_clear,
                                reset_origin,
                                &argument_values,
                                entry,
                                &arguments,
                            )
                        } else {
                            let call = builder.ins().call(entry, &arguments);
                            builder.inst_results(call)[0]
                        }
                    }
                    DataOperation::BytesLength => {
                        let call = builder.ins().call(
                            owner_helper(
                                runtime,
                                "bytes_int_length",
                                runtime.bytes_int_length,
                                owner_proven,
                            ),
                            &[context_value, argument_values[0]],
                        );
                        builder.inst_results(call)[0]
                    }
                    DataOperation::StringLength => {
                        let call = builder.ins().call(
                            owner_helper(
                                runtime,
                                "string_scalar_length",
                                runtime.string_scalar_length,
                                owner_proven,
                            ),
                            &[context_value, argument_values[0]],
                        );
                        builder.inst_results(call)[0]
                    }
                    DataOperation::ListLength | DataOperation::MapLength => {
                        let ty = runtime.type_number(builder, &argument_types[0])?;
                        let entry = owner_helper(
                            runtime,
                            "collection_length",
                            runtime.collection_length,
                            owner_proven,
                        );
                        let args = [context_value, argument_values[0], ty];
                        if *kind == DataOperation::ListLength
                            && let Some(data) = field_data.filter(|_| owner_proven)
                        {
                            native_list::read(
                                builder,
                                data,
                                argument_values[0],
                                ty,
                                None,
                                entry,
                                &args,
                            )
                        } else {
                            let call = builder.ins().call(entry, &args);
                            builder.inst_results(call)[0]
                        }
                    }
                    _ => {
                        let guarded = if owner_proven
                            && let [left, right] = argument_values.as_slice()
                            && let Some(scalar) = argument_types[0].scalar()
                        {
                            native_number::checked_intrinsic(
                                builder,
                                crate::scalar_backend::kind(scalar),
                                *kind,
                                *left,
                                *right,
                            )
                        } else {
                            None
                        };
                        let ready = guarded
                            .map(|(value, invalid)| guard_native_value(builder, value, invalid));
                        let result =
                            runtime.type_number(builder, &operation.result.as_ref().unwrap().ty)?;
                        let op = builder.ins().iconst(types::I64, *kind as i64);
                        let argument_array = stack_array(builder, &argument_values)?;
                        let type_values = argument_types
                            .iter()
                            .map(|ty| runtime.type_number(builder, ty))
                            .collect::<Result<Vec<_>>>()?;
                        let type_array = stack_array(builder, &type_values)?;
                        let count = builder.ins().iconst(types::I64, arguments.len() as i64);
                        let call = builder.ins().call(
                            owner_helper(
                                runtime,
                                "data_operation",
                                runtime.data_operation,
                                owner_proven,
                            ),
                            &[context_value, op, result, type_array, argument_array, count],
                        );
                        let value = builder.inst_results(call)[0];
                        join_native_value(builder, value, ready)
                    }
                };
                if publication.is_some() {
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, value, -1);
                    branch_after_runtime_status(
                        builder,
                        runtime,
                        context_value,
                        failed,
                        blocks,
                        function.failure,
                        &cleanup_chain,
                    );
                } else {
                    branch_after_error_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        error,
                        function.failure,
                        &cleanup_chain,
                    )?;
                }
                if let Some(payload) = inline_payload {
                    indexed_tag = Some(value);
                    Some(payload)
                } else if let Some(slot) = indexed_payload {
                    // The verified immediate switch terminates this block.
                    indexed_tag = Some(value);
                    Some(builder.ins().stack_load(types::I64, types::I64, slot, 0))
                } else {
                    Some(value)
                }
            }
            OperationKind::Construct {
                arguments,
                variant,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let result = operation.result.as_ref().unwrap();
                let type_id = runtime.type_number(builder, &result.ty)?;
                let value = if let Type::Named(name) = &result.ty
                    && runtime.option_types.contains(name)
                {
                    let present = i64::from(variant.expect("verified Option tag"));
                    let tag = builder.ins().iconst(types::I64, present);
                    let payload = arguments
                        .first()
                        .map(|id| value_of(values, *id))
                        .transpose()?
                        .unwrap_or_else(|| builder.ins().iconst(types::I64, 0));
                    let return_pair = runtime.option_returns
                        && matches!(
                            block.terminator,
                            Terminator::Return { value: Some(id), .. } if id == result.id
                        );
                    let boxed =
                        !return_pair && !runtime.virtual_options.values.contains(&result.id);
                    let boxed_arg = builder.ins().iconst(types::I64, i64::from(boxed));
                    let call = builder.ins().call(
                        owner_helper(
                            runtime,
                            "construct_option",
                            runtime.construct_option.expect("C Option constructor"),
                            owner_proven,
                        ),
                        &[context_value, type_id, tag, payload, boxed_arg],
                    );
                    let result = builder.inst_results(call)[0];
                    if boxed {
                        result
                    } else {
                        indexed_tag = Some(result);
                        payload
                    }
                } else {
                    let fields = builder
                        .ins()
                        .iconst(types::I64, i64::try_from(arguments.len())?);
                    let argument_values = arguments
                        .iter()
                        .map(|value| value_of(values, *value))
                        .collect::<Result<Vec<_>>>()?;
                    let argument_array = stack_array(builder, &argument_values)?;
                    let variant = builder
                        .ins()
                        .iconst(types::I64, variant.map(i64::from).unwrap_or(-1));
                    let call = builder.ins().call(
                        owner_helper(runtime, "construct", runtime.construct, owner_proven),
                        &[context_value, type_id, variant, argument_array, fields],
                    );
                    builder.inst_results(call)[0]
                };
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                );
                Some(value)
            }
            OperationKind::CancellationPoll {
                cleanup_chain: operation_cleanup,
            } => {
                cleanup_chain = operation_cleanup.clone();
                None
            }
            OperationKind::UpdateRecordField {
                operand,
                field,
                value,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let operand = value_of(values, *operand)?;
                let replacement = value_of(values, *value)?;
                let type_id =
                    runtime.type_number(builder, &operation.result.as_ref().unwrap().ty)?;
                let field = builder.ins().iconst(types::I64, i64::from(*field));
                let call = builder.ins().call(
                    runtime.update_record_field,
                    &[context_value, operand, type_id, field, replacement],
                );
                let result = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                );
                Some(result)
            }
            OperationKind::GcSafepoint {
                stack_map, reason, ..
            } => {
                let record_before_poll = |builder: &mut FunctionBuilder<'_>| {
                    if let Some(source) = deferred_source {
                        source.record(builder, runtime, context_value);
                    }
                };
                let check_poll_status = |builder: &mut FunctionBuilder<'_>, status| {
                    if !is_cleanup {
                        branch_after_runtime_status(
                            builder,
                            runtime,
                            context_value,
                            status,
                            blocks,
                            function.failure,
                            &cleanup_chain,
                        );
                    }
                };
                let publication = root_publications
                    .get(&(block.id, operation_index))
                    .filter(|_| root_frame.is_some());
                // Fixed synchronous C images trace the published frame chain.
                // The IR roots still drive that publication. Marking the same
                // values in Cranelift adds stack slots and reloads at their uses.
                let record_clif_stack_maps = !runtime.direct_source || !runtime.fixed_sync;
                // An approved local-only vector already represents all its
                // temporary aliases. Other sites retain the original mask order.
                let mut live = Vec::new();
                for root in &stack_map.roots {
                    if !runtime.live_root(block.id, operation_index, root)
                        || (publication.is_some() && matches!(root, StackRoot::Value { .. }))
                    {
                        continue;
                    }
                    let root = match root {
                        // Keep the verified root vector's membership mask
                        // aligned. A virtual scalar contributes an empty root.
                        root if runtime.virtual_scalar_root(root) => {
                            builder.ins().iconst(types::I64, 0)
                        }
                        StackRoot::Value { value, .. } => value_of(values, *value)?,
                        StackRoot::Local { name, .. } => locals[name].load(builder),
                    };
                    if record_clif_stack_maps {
                        builder.declare_value_needs_stack_map(root);
                    }
                    live.push(root);
                }
                let entry_matches = published_entry.take().is_some_and(|roots| roots == live)
                    && owner_proven
                    && !is_cleanup
                    && !live.is_empty();
                let unchecked = if publication.is_some() || entry_matches {
                    0
                } else {
                    unchecked_frame_roots(runtime, block.id, operation_index, live.len())
                };
                let reuse =
                    owner_proven && (publication == Some(&RootFrameReuse::Reuse) || entry_matches);
                if root_frame.is_some()
                    && owner_proven
                    && !is_cleanup
                    && unchecked == 0
                    && *reason == rinzu_compiler::PollReason::Allocation
                    && !live.is_empty()
                    && operation.unwind.is_none()
                    && let Some(next) = block.operations.get(operation_index + 1)
                    && next.range == operation.range
                    && polled_option_operation(runtime, next)
                {
                    option_roots = Some((live, reuse));
                    if let Some(poll) = inline_poll {
                        poll.flush(builder);
                    }
                    continue;
                }
                let count = builder.ins().iconst(types::I64, i64::try_from(live.len())?);
                let reuse_if_count = root_frame
                    .filter(|_| {
                        inline_poll.is_some()
                            && owner_proven
                            && !is_cleanup
                            && publication == Some(&RootFrameReuse::ReuseIfCountMatches)
                    })
                    .map(|frame| native_poll::frame_count_matches(builder, frame, count));
                let status = if fused_entry {
                    // The prologue completed this same publication and poll.
                    published_entry = Some(live);
                    Some(failure_status(builder, runtime, context_value))
                } else if live.is_empty() {
                    // The compiler knows there is nothing to store. Keep the
                    // safepoint checks/GC without a prepare/commit round trip.
                    if let Some(poll) = inline_poll {
                        poll.flush(builder);
                    }
                    let empty = builder.ins().iconst(types::I64, 0);
                    record_before_poll(builder);
                    let call = builder.ins().call(
                        owner_helper(
                            runtime,
                            "publish_roots_poll",
                            runtime.publish_roots,
                            owner_proven,
                        ),
                        &[context_value, empty, count],
                    );
                    Some(builder.inst_results(call)[0])
                } else {
                    if !reuse {
                        let rewrite = reuse_if_count.map(|already_published| {
                            let write = builder.create_block();
                            let ready = builder.create_block();
                            builder.set_cold_block(write);
                            builder
                                .ins()
                                .brif(already_published, ready, &[], write, &[]);
                            builder.switch_to_block(write);
                            builder.seal_block(write);
                            ready
                        });
                        let address = if let Some(frame) = root_frame {
                            root_frame_buffer(builder, runtime, context_value, frame, count)
                        } else {
                            let prepared = builder
                                .ins()
                                .call(runtime.prepare_roots, &[context_value, count]);
                            builder.inst_results(prepared)[0]
                        };
                        store_root_words(builder, address, &live)?;
                        if let Some(ready) = rewrite {
                            builder.ins().jump(ready, &[]);
                            builder.switch_to_block(ready);
                            builder.seal_block(ready);
                        }
                    }
                    if let Some(publish) = runtime.publish_root_frame {
                        let entry =
                            owner_helper(runtime, "publish_root_frame", publish, owner_proven);
                        let call_publish = |builder: &mut FunctionBuilder<'_>| {
                            // The reuse tag is part of the runtime call ABI.
                            // Inline publication uses the untagged count.
                            let encoded = if reuse {
                                builder.ins().bor_imm_s(count, REUSE_ROOT_WORDS)
                            } else if let Some(reused) = reuse_if_count {
                                let reuse_bit = builder.ins().uextend(types::I64, reused);
                                let tag = builder
                                    .ins()
                                    .ishl_imm_s(reuse_bit, i64::from(i64::BITS - 1));
                                builder.ins().bor(count, tag)
                            } else {
                                count
                            };
                            let mask = builder.ins().iconst(types::I64, unchecked as i64);
                            let call = builder.ins().call(entry, &[context_value, encoded, mask]);
                            builder.inst_results(call)[0]
                        };
                        // A proven publication can commit the new count inline
                        // after the root words have been stored in its frame.
                        let fresh = root_frame
                            .filter(|_| !reuse && owner_proven && !is_cleanup && unchecked == 0);
                        if (reuse || fresh.is_some())
                            && let Some(poll) = inline_poll
                        {
                            let precedes_pair = *reason == rinzu_compiler::PollReason::ManagedCall
                                && block
                                    .operations
                                    .get(operation_index + 1)
                                    .is_some_and(|next| {
                                        runtime.list_accessor(&next.kind, value_types).is_some()
                                    });
                            let fast_state = poll.lower(
                                builder,
                                fresh.map(|frame| (frame, count)),
                                reuse_if_count,
                                pending_clear,
                                precedes_pair,
                                |builder| {
                                    if let Some(source) = deferred_source {
                                        source.record_before_runtime(
                                            builder,
                                            runtime,
                                            context_value,
                                        );
                                    }
                                    let status = call_publish(builder);
                                    check_poll_status(builder, status);
                                },
                            );
                            if precedes_pair {
                                next_call_poll = Some(fast_state);
                            }
                            None
                        } else {
                            if let Some(poll) = inline_poll {
                                poll.flush(builder);
                            }
                            record_before_poll(builder);
                            Some(call_publish(builder))
                        }
                    } else {
                        if let Some(poll) = inline_poll {
                            poll.flush(builder);
                        }
                        record_before_poll(builder);
                        let call = builder
                            .ins()
                            .call(runtime.commit_roots, &[context_value, count]);
                        Some(builder.inst_results(call)[0])
                    }
                };
                if let Some(status) = status {
                    check_poll_status(builder, status);
                }
                None
            }
            OperationKind::FormatString { parts, error, .. } => {
                let mut words = Vec::with_capacity(parts.len());
                let mut indices = Vec::with_capacity(parts.len());
                for (value, ty) in parts {
                    words.push(value_of(values, *value)?);
                    indices.push(runtime.type_number(builder, ty)?);
                }
                let words = stack_array(builder, &words)?;
                let indices = stack_array(builder, &indices)?;
                let count = builder
                    .ins()
                    .iconst(types::I64, i64::try_from(parts.len())?);
                let call = builder.ins().call(
                    runtime.format_string,
                    &[context_value, words, indices, count],
                );
                let result = builder.inst_results(call)[0];
                if let Some(error) = error {
                    branch_after_error_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        error,
                        function.failure,
                        &cleanup_chain,
                    )?;
                } else {
                    branch_after_runtime_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        &cleanup_chain,
                    );
                }
                Some(result)
            }
            OperationKind::Stdout {
                operand,
                newline,
                error,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                let ty = runtime.type_number(builder, &value_types[operand])?;
                let operand = value_of(values, *operand)?;
                let newline = builder.ins().iconst(types::I64, i64::from(*newline));
                let call = builder
                    .ins()
                    .call(runtime.stdout, &[context_value, operand, ty, newline]);
                let value = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    operation_cleanup,
                )?;
                Some(value)
            }
            OperationKind::EnterErrorGroup { .. }
            | OperationKind::FinishErrorGroup { .. }
            | OperationKind::RecordTaskError { .. }
            | OperationKind::ThrowError { .. }
            | OperationKind::RethrowCaught { .. }
            | OperationKind::CatchErrors { .. }
            | OperationKind::ErrorIs { .. }
            | OperationKind::ErrorCast { .. }
            | OperationKind::ErrorField { .. }
            | OperationKind::ErrorMatch { .. }
            | OperationKind::ErrorIndex { .. }
            | OperationKind::ErrorRest { .. } => {
                if matches!(
                    operation.kind,
                    OperationKind::CatchErrors { .. } | OperationKind::RecordTaskError { .. }
                ) && let Some((route, owner)) = unwind.saved_routes.borrow().get(&block.id)
                {
                    let route = builder.use_var(*route);
                    let owner = builder.use_var(*owner);
                    builder.def_var(unwind.variable, route);
                    builder.def_var(unwind.owner, owner);
                }
                let (opcode, operand, argument, expected) = match &operation.kind {
                    OperationKind::EnterErrorGroup { scope } => {
                        (8, None, scope_identity(*scope), Vec::new())
                    }
                    OperationKind::RecordTaskError { scope } => {
                        (9, None, scope_identity(*scope), Vec::new())
                    }
                    OperationKind::FinishErrorGroup { scope, .. } => {
                        (10, None, scope_identity(*scope), Vec::new())
                    }
                    OperationKind::ErrorIs { operand, target } => (
                        7,
                        Some(*operand),
                        i64::try_from(runtime.data_schema.index(target)?)?,
                        Vec::new(),
                    ),
                    OperationKind::ErrorCast { operand } => (0, Some(*operand), 0, Vec::new()),
                    OperationKind::ErrorField { error, field } => {
                        (1, Some(*error), i64::from(*field), Vec::new())
                    }
                    OperationKind::ErrorMatch {
                        errors,
                        types,
                        rest,
                    } => (
                        2,
                        Some(*errors),
                        i64::from(*rest),
                        types
                            .iter()
                            .map(|ty| runtime.data_schema.index(ty))
                            .collect::<Result<Vec<_>>>()?,
                    ),
                    OperationKind::ErrorIndex { errors, index } => {
                        (3, Some(*errors), i64::from(*index), Vec::new())
                    }
                    OperationKind::ErrorRest { errors, start } => {
                        (4, Some(*errors), i64::from(*start), Vec::new())
                    }
                    OperationKind::CatchErrors { preserve, .. } => {
                        (5, None, i64::from(*preserve), Vec::new())
                    }
                    OperationKind::RethrowCaught {
                        errors,
                        elements,
                        tail,
                        ..
                    } => (
                        12,
                        Some(*errors),
                        tail.map_or(-1, i64::from),
                        elements.iter().map(|index| *index as usize).collect(),
                    ),
                    OperationKind::ThrowError { value, .. } => (6, Some(*value), 0, Vec::new()),
                    _ => unreachable!(),
                };
                let type_id = runtime.type_number(
                    builder,
                    operation
                        .result
                        .as_ref()
                        .map_or(&Type::Error, |result| &result.ty),
                )?;
                let value = if let OperationKind::FinishErrorGroup {
                    handles, preserve, ..
                } = operation.kind
                {
                    builder
                        .ins()
                        .iconst(types::I64, i64::from(handles) | (i64::from(preserve) << 1))
                } else if let Some(operand) = operand {
                    value_of(values, operand)?
                } else {
                    builder.ins().iconst(types::I64, 0)
                };
                let argument = match operation.kind {
                    OperationKind::EnterErrorGroup { .. }
                    | OperationKind::RecordTaskError { .. }
                    | OperationKind::FinishErrorGroup { .. } => {
                        runtime.number(builder, LinkValue::Scope(argument))
                    }
                    OperationKind::ErrorIs { .. } => {
                        runtime.number(builder, LinkValue::Type(argument))
                    }
                    _ => builder.ins().iconst(types::I64, argument),
                };
                let length = builder
                    .ins()
                    .iconst(types::I64, i64::try_from(expected.len())?);
                let expected = expected
                    .iter()
                    .map(|index| {
                        let number = i64::try_from(*index)?;
                        Ok(
                            if matches!(operation.kind, OperationKind::ErrorMatch { .. }) {
                                runtime.number(builder, LinkValue::Type(number))
                            } else {
                                builder.ins().iconst(types::I64, number)
                            },
                        )
                    })
                    .collect::<Result<Vec<_>>>()?;
                let array = stack_array(builder, &expected)?;
                let opcode = builder.ins().iconst(types::I64, opcode);
                let call = builder.ins().call(
                    runtime.error_data,
                    &[
                        context_value,
                        opcode,
                        type_id,
                        value,
                        argument,
                        array,
                        length,
                    ],
                );
                let value = builder.inst_results(call)[0];
                if let OperationKind::ThrowError {
                    error,
                    cleanup_chain,
                    ..
                }
                | OperationKind::RethrowCaught {
                    error,
                    cleanup_chain,
                    ..
                } = &operation.kind
                {
                    branch_after_error_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        error,
                        function.failure,
                        cleanup_chain,
                    )?;
                } else {
                    branch_after_runtime_call(
                        builder,
                        runtime,
                        context_value,
                        blocks,
                        function.failure,
                        &cleanup_chain,
                    );
                }
                operation.result.as_ref().map(|_| value)
            }
            OperationKind::ErrorMessage { error } => {
                let error = value_of(values, *error)?;
                let call = builder
                    .ins()
                    .call(runtime.error_message, &[context_value, error]);
                let value = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(value)
            }
            OperationKind::CoreLength {
                operand,
                kind: rinzu_compiler::CoreLengthKind::Utf8,
            } => {
                let operand = value_of(values, *operand)?;
                let call = builder
                    .ins()
                    .call(runtime.utf8_length, &[context_value, operand]);
                let value = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(value)
            }
            OperationKind::CoreLength {
                operand,
                kind: rinzu_compiler::CoreLengthKind::Bytes,
            } => {
                let expected = match value_types[operand] {
                    Type::FixedBytes(n) => n,
                    Type::Bytes => u64::MAX,
                    _ => unreachable!("verified byte length"),
                };
                let operand = value_of(values, *operand)?;
                let expected = builder.ins().iconst(types::I64, expected as i64);
                let call = builder
                    .ins()
                    .call(runtime.bytes_length, &[context_value, operand, expected]);
                let result = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(result)
            }
            OperationKind::BytesPad { operand, from, to } => {
                let operand = value_of(values, *operand)?;
                let from = builder.ins().iconst(types::I64, *from as i64);
                let to = builder.ins().iconst(types::I64, *to as i64);
                let call = builder
                    .ins()
                    .call(runtime.bytes_pad, &[context_value, operand, from, to]);
                let result = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(result)
            }
            OperationKind::EnterScope { .. } | OperationKind::ExitScope { .. } => None,
            OperationKind::PrepareNativeCall {
                call,
                arguments,
                error,
                ..
            } => {
                let plan = runtime.native_plans.index(runtime.function_index, *call)?;
                let plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(plan)?));
                let arguments = arguments
                    .iter()
                    .map(|value| value_of(values, *value))
                    .collect::<Result<Vec<_>>>()?;
                let arguments = stack_array(builder, &arguments)?;
                builder.ins().call(
                    runtime.native_helpers["prepare"],
                    &[context_value, plan, arguments],
                );
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    &cleanup_chain,
                )?;
                None
            }
            OperationKind::SourceNativeCall {
                call: Some(call),
                signature,
                ..
            } => {
                let index = runtime.native_plans.index(runtime.function_index, *call)?;
                ensure!(
                    runtime.native_plans.records[index].signature == *signature,
                    "physical native call changed its prepared signature"
                );
                let plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(index)?));
                let call = builder
                    .ins()
                    .call(runtime.native_helpers["address"], &[context_value, plan]);
                let address = builder.inst_results(call)[0];
                let call = builder
                    .ins()
                    .call(runtime.native_helpers["words"], &[context_value, plan]);
                let words = builder.inst_results(call)[0];
                let call = builder
                    .ins()
                    .call(runtime.native_stubs[&signature.name], &[address, words]);
                let result = builder.inst_results(call)[0];
                builder.ins().call(
                    runtime.native_helpers["returned"],
                    &[context_value, plan, result],
                );
                None
            }
            OperationKind::CloseNativeCall { call }
            | OperationKind::SettleNativeAdmissions { call, .. }
            | OperationKind::ReleaseNativeCall { call } => {
                let plan = runtime.native_plans.index(runtime.function_index, *call)?;
                let plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(plan)?));
                let helper = match operation.kind {
                    OperationKind::CloseNativeCall { .. } => "close",
                    OperationKind::SettleNativeAdmissions { .. } => "settle",
                    _ => "release",
                };
                builder
                    .ins()
                    .call(runtime.native_helpers[helper], &[context_value, plan]);
                None
            }
            OperationKind::ReadNativeResult { call, error, .. } => {
                let plan = runtime.native_plans.index(runtime.function_index, *call)?;
                let plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(plan)?));
                let call = builder
                    .ins()
                    .call(runtime.native_helpers["read"], &[context_value, plan]);
                let result = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    &cleanup_chain,
                )?;
                Some(result)
            }
            OperationKind::CatchError { .. } => {
                if let Some((route, owner)) = unwind.saved_routes.borrow().get(&block.id) {
                    let route = builder.use_var(*route);
                    let owner = builder.use_var(*owner);
                    builder.def_var(unwind.variable, route);
                    builder.def_var(unwind.owner, owner);
                }
                let call = builder.ins().call(runtime.catch_error, &[context_value]);
                let value = builder.inst_results(call)[0];
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    &cleanup_chain,
                );
                Some(value)
            }
            OperationKind::ReserveSupplant {
                reservation,
                callee,
                arguments,
                ..
            } => {
                let async_runtime = runtime
                    .source_async
                    .as_ref()
                    .ok_or_else(|| anyhow!("supplant requires Main continuations"))?;
                let plans = runtime
                    .native_plans
                    .supplant(runtime.function_index, *reservation)?;
                let mut plan = builder.ins().iconst(types::I64, -1);
                if let Some(callee) = callee {
                    let selected = value_of(values, *callee)?;
                    for index in plans {
                        let target = runtime
                            .reference_targets
                            .identity(&runtime.native_plans.records[*index].signature.name)?;
                        let matches = if let Some(linked) = runtime.linked {
                            let target = linked.load(builder, LinkValue::Reference(target));
                            builder.ins().icmp(IntCC::Equal, selected, target)
                        } else {
                            builder.ins().icmp_imm_s(IntCC::Equal, selected, target)
                        };
                        let candidate =
                            runtime.number(builder, LinkValue::NativePlan(i64::try_from(*index)?));
                        plan = builder.ins().select(matches, candidate, plan);
                    }
                } else {
                    ensure!(plans.len() == 1, "direct supplant requires a unique plan");
                    plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(plans[0])?));
                }
                let arguments = arguments
                    .iter()
                    .map(|value| value_of(values, *value))
                    .collect::<Result<Vec<_>>>()?;
                let arguments = stack_array(builder, &arguments)?;
                let call = builder.ins().call(
                    async_runtime.supplant_reserve,
                    &[context_value, plan, arguments],
                );
                let handle = builder.inst_results(call)[0];
                ensure!(
                    runtime
                        .supplant_values
                        .borrow_mut()
                        .insert(*reservation, handle)
                        .is_none(),
                    "duplicate supplant SSA reservation"
                );
                None
            }
            OperationKind::StartSupplant { reservation, .. } => {
                let handle = runtime.supplant_values.borrow()[reservation];
                builder.ins().call(
                    runtime.source_async.as_ref().unwrap().supplant_start,
                    &[context_value, handle],
                );
                None
            }
            OperationKind::SettleSupplant {
                reservation, error, ..
            } => {
                let handle = runtime.supplant_values.borrow()[reservation];
                let call = builder.ins().call(
                    runtime.source_async.as_ref().unwrap().supplant_settle,
                    &[context_value, handle],
                );
                let result = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    &cleanup_chain,
                )?;
                Some(result)
            }
            OperationKind::FunctionReference { target } => {
                ensure!(
                    crate::function_reference::core_length(target).is_some()
                        || functions.contains_key(target)
                        || runtime.native_stubs.contains_key(target),
                    "function reference has no managed/core/validated native target"
                );
                Some(runtime.number(
                    builder,
                    LinkValue::Reference(runtime.reference_targets.identity(target)?),
                ))
            }
            OperationKind::IndirectCall { .. } => Some(lower_reference_call(
                builder,
                operation,
                values,
                functions,
                managed_signatures,
                runtime,
                context_value,
                blocks,
                function,
            )?),
            OperationKind::SourceNativeCall {
                call: None,
                signature,
                arguments,
                error,
                cleanup_chain,
                ..
            } if runtime.source_async.is_some() => {
                ensure!(arguments.len() == 1, "closed source service argument count");
                let rinzu_compiler::ast::NativeBinding::Runtime(runtime_function) =
                    &signature.binding
                else {
                    bail!("async source native call has no closed service");
                };
                let service_id = match runtime_function {
                    rinzu_compiler::RuntimeFunction::ReadResourceSize => 1,
                    rinzu_compiler::RuntimeFunction::Sleep => 2,
                    rinzu_compiler::RuntimeFunction::NativeCompleted => {
                        // A consuming await is verified to have the sole semantic use.
                        // Require adjacency except for its cancellation/GC safepoint:
                        // the private receipt must never escape or survive another call.
                        if matches!(
                            block.operations.get(operation_index + 1..operation_index + 4),
                            Some([
                                rinzu_compiler::Operation { kind: OperationKind::CancellationPoll { .. }, .. },
                                rinzu_compiler::Operation { kind: OperationKind::GcSafepoint { reason: rinzu_compiler::PollReason::Await, .. }, .. },
                                rinzu_compiler::Operation { kind: OperationKind::Await { future, consume: true, .. }, .. },
                            ]) if operation.result.as_ref().is_some_and(|result| result.id == *future)
                        ) {
                            5
                        } else {
                            3
                        }
                    }
                    rinzu_compiler::RuntimeFunction::NativeTransferred => 4,
                };
                let service = builder.ins().iconst(types::I64, service_id);
                let argument = value_of(values, arguments[0])?;
                let call = builder.ins().call(
                    runtime.source_async.as_ref().unwrap().service,
                    &[context_value, service, argument],
                );
                let value = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    cleanup_chain,
                )?;
                Some(value)
            }
            OperationKind::SourceNativeCall { .. } => {
                bail!("source native execution requires R4 physical ABI backend")
            }
            OperationKind::NumericConvert {
                operand,
                source,
                error,
                cleanup_chain,
                ..
            } => {
                let source = crate::scalar_backend::kind(source.scalar().unwrap());
                let target = crate::scalar_backend::kind(
                    operation.result.as_ref().unwrap().ty.scalar().unwrap(),
                );
                let operand = value_of(values, *operand)?;
                let (word, invalid) = native_number::convert(builder, source, target, operand);
                let value = if let Some(invalid) = invalid {
                    let ready = guard_native_value(builder, word, invalid);
                    let source = builder.ins().iconst(types::I64, i64::from(source as u32));
                    let target = builder.ins().iconst(types::I64, i64::from(target as u32));
                    let call = builder.ins().call(
                        runtime.scalar_convert,
                        &[context_value, source, target, operand],
                    );
                    let value = builder.inst_results(call)[0];
                    join_native_value(builder, value, Some(ready))
                } else {
                    word
                };
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    cleanup_chain,
                )?;
                Some(value)
            }
            OperationKind::Await {
                future,
                consume,
                error,
                cleanup_chain: operation_cleanup,
                ..
            } if runtime.source_async.is_some() => {
                let future = value_of(values, *future)?;
                let consume = builder.ins().iconst(
                    types::I64,
                    i64::from(
                        *consume
                            || runtime
                                .fresh_return_consuming_awaits
                                .contains(&(block.id, operation_index)),
                    ),
                );
                let call = builder.ins().call(
                    runtime.source_async.as_ref().unwrap().await_value,
                    &[context_value, future, consume],
                );
                let value = builder.inst_results(call)[0];
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    operation_cleanup,
                )?;
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                );
                Some(value)
            }
            OperationKind::Await { future, .. } => Some(value_of(values, *future)?),
            OperationKind::ErrorGroupOutcome {
                scope,
                error,
                cleanup_chain: operation_cleanup,
                ..
            } => {
                end_cleanup(builder, runtime, context_value, *scope);
                branch_after_error_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    error,
                    function.failure,
                    operation_cleanup,
                )?;
                branch_after_runtime_call(
                    builder,
                    runtime,
                    context_value,
                    blocks,
                    function.failure,
                    operation_cleanup,
                );
                None
            }
            OperationKind::AsyncStart
            | OperationKind::EnterTry { .. }
            | OperationKind::LeaveTry { .. } => None,
        };
        if let (Some(result), Some(value)) = (&operation.result, result) {
            values.insert(result.id, value);
        }
        // These guards establish a clear pending slot for straight-line native
        // scalar operations. Source tracking and pure local work only write
        // their own storage. A runtime effect ends the fact unless it checks
        // the pending slot on every continuation.
        pending_clear = runtime.direct_source
            && (native_scalar
                || fused_entry
                || matches!(
                    operation.kind,
                    OperationKind::Field { .. }
                        | OperationKind::StoreField { .. }
                        | OperationKind::ListElement { .. }
                        | OperationKind::DataOperation { .. }
                        | OperationKind::ManagedCall { .. }
                        | OperationKind::EnumPayload { .. }
                        | OperationKind::CheckLocal { .. }
                )
                || pending_clear
                    && (local_operation
                        || !records_source(operation)
                        || matches!(operation.kind, OperationKind::CancellationPoll { .. })));
    }
    Ok((indexed_tag, pending_clear, field_slots))
}

#[allow(clippy::too_many_arguments)]
fn lower_terminator(
    builder: &mut FunctionBuilder<'_>,
    block: &BasicBlock,
    function: &IrFunction,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    values: &HashMap<ValueId, Value>,
    cleanup_exit: Option<BlockId>,
    indexed_tag: Option<Value>,
) -> Result<()> {
    match &block.terminator {
        Terminator::Goto { target, .. } if cleanup_exit.is_some() => {
            let unwind = runtime.unwind.as_ref().unwrap();
            let scope = function
                .blocks
                .iter()
                .find(|block| block.id == cleanup_exit.unwrap())
                .unwrap()
                .range;
            end_cleanup(builder, runtime, context_value, scope);
            let owner = builder.use_var(unwind.owner);
            let pending = builder.ins().icmp_imm_s(
                IntCC::Equal,
                owner,
                i64::from(cleanup_exit.unwrap().0) + 1,
            );
            let pending_here =
                builder
                    .ins()
                    .icmp_imm_s(IntCC::Equal, owner, i64::from(block.id.0) + 1);
            let pending = builder.ins().bor(pending, pending_here);
            let normal = builder.create_block();
            builder
                .ins()
                .brif(pending, unwind.dispatch, &[], normal, &[]);
            builder.switch_to_block(normal);
            builder.seal_block(normal);
            let failed = failure_status(builder, runtime, context_value);
            builder
                .ins()
                .brif(failed, blocks[&function.failure], &[], blocks[target], &[]);
        }
        Terminator::Goto {
            target,
            cleanup_chain,
            ..
        } => {
            if cleanup_chain.is_empty() {
                builder.ins().jump(blocks[target], &[]);
            } else {
                jump_unwind(builder, runtime, blocks, cleanup_chain, *target);
            }
        }
        Terminator::Branch {
            condition,
            then_target,
            else_target,
        } => {
            builder.ins().brif(
                value_of(values, *condition)?,
                blocks[then_target],
                &[],
                blocks[else_target],
                &[],
            );
        }
        Terminator::Return {
            value,
            cleanup_chain,
            ..
        } => {
            let value = value
                .map(|value| value_of(values, value))
                .transpose()?
                .unwrap_or_else(|| builder.ins().iconst(types::I64, 0));

            if runtime.option_returns {
                let tag = indexed_tag.expect("verified direct Option return");
                builder.ins().return_(&[tag, value]);
            } else if cleanup_chain.is_empty() {
                builder.ins().return_(&[value]);
            } else {
                let unwind = runtime.unwind.as_ref().unwrap();
                builder.def_var(unwind.return_value, value);
                if runtime
                    .data_schema
                    .is_reference(runtime.data_schema.index(&function.result_type)?)
                    || matches!(function.result_type, Type::Future(_))
                {
                    builder
                        .ins()
                        .call(runtime.retain_return, &[context_value, value]);
                }
                jump_unwind(
                    builder,
                    runtime,
                    blocks,
                    cleanup_chain,
                    unwind.return_target,
                );
            }
        }
        Terminator::Fail | Terminator::Unreachable => {
            let zero = builder.ins().iconst(types::I64, 0);
            if runtime.option_returns {
                builder.ins().return_(&[zero, zero]);
            } else {
                builder.ins().return_(&[zero]);
            }
        }
        Terminator::Switch {
            value,
            identity,
            cases,
        } => {
            let bits = value_of(values, *value)?;
            let virtual_option = runtime.virtual_options.values.contains(value);
            if let [(0, none), (1, some)] | [(1, some), (0, none)] = cases.as_slice()
                && virtual_option
            {
                // A verified virtual Option is either a nullable managed
                // payload or a separate 0/1 tag. A fused poll's failure has
                // already branched away before this terminator.
                let present = indexed_tag.unwrap_or(bits);
                builder
                    .ins()
                    .brif(present, blocks[some], &[], blocks[none], &[]);
                return Ok(());
            }
            let variant = if let Some(tag) = indexed_tag {
                tag
            } else if virtual_option {
                let present = builder.ins().icmp_imm_s(IntCC::NotEqual, bits, 0);
                builder.ins().uextend(types::I64, present)
            } else {
                let ty = runtime.type_number(builder, &Type::Named(identity.clone()))?;
                let call = if let Some(&slot) = runtime.option_switch_slots.get(value) {
                    let address = builder.ins().stack_addr(types::I64, slot, 0);
                    builder.ins().call(
                        runtime.unpack_option.expect("C Option match"),
                        &[context_value, bits, ty, address],
                    )
                } else {
                    builder
                        .ins()
                        .call(runtime.enum_variant, &[context_value, bits, ty])
                };
                builder.inst_results(call)[0]
            };
            let mut switch = Switch::new();
            for (tag, target) in cases {
                switch.set_entry(u128::from(*tag), blocks[target]);
            }
            switch.emit(builder, variant, blocks[&function.failure]);
        }
        Terminator::Pending => bail!("unverified pending terminator"),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn lower_reference_call(
    builder: &mut FunctionBuilder<'_>,
    operation: &rinzu_compiler::Operation,
    values: &HashMap<ValueId, Value>,
    functions: &HashMap<String, FunctionInfo>,
    managed_signatures: &HashMap<usize, cranelift_codegen::ir::SigRef>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    function: &IrFunction,
) -> Result<Value> {
    let OperationKind::IndirectCall {
        callee,
        targets,
        arguments,
        error,
        cleanup_chain: operation_cleanup,
        ..
    } = &operation.kind
    else {
        unreachable!()
    };
    let callee = value_of(values, *callee)?;
    let arguments = arguments
        .iter()
        .map(|argument| value_of(values, *argument))
        .collect::<Result<Vec<_>>>()?;
    let result_block = builder.create_block();
    builder.append_block_param(result_block, types::I64);
    let invalid = builder.create_block();
    let target_blocks = targets
        .iter()
        .map(|_| builder.create_block())
        .collect::<Vec<_>>();
    let identities = targets
        .iter()
        .map(|target| runtime.reference_targets.identity(target))
        .collect::<Result<Vec<_>>>()?;
    // Translate a contiguous shift of reference identities through a linked
    // base while retaining Cranelift's normal switch lowering.
    let base = if runtime.linked.is_some() {
        identities.iter().min().copied().unwrap_or(0)
    } else {
        0
    };
    let selector = if base != 0 {
        let offset = runtime.number(builder, LinkValue::Reference(base));
        builder.ins().isub(callee, offset)
    } else {
        callee
    };
    let mut switch = Switch::new();
    for (identity, block) in identities.into_iter().zip(&target_blocks) {
        switch.set_entry((identity - base) as u128, *block);
    }
    switch.emit(builder, selector, invalid);
    builder.switch_to_block(invalid);
    builder
        .ins()
        .trap(cranelift_codegen::ir::TrapCode::unwrap_user(1));
    for (target, target_block) in targets.iter().zip(target_blocks) {
        builder.switch_to_block(target_block);
        let value = if let Some((kind, length)) = crate::function_reference::core_length(target) {
            ensure!(
                arguments.len() == 1,
                "length reference argument count mismatch"
            );
            let mut args = vec![context_value, arguments[0]];
            if let Some(length) = length {
                args.push(builder.ins().iconst(types::I64, length as i64));
            }
            let entry = if kind == rinzu_compiler::CoreLengthKind::Utf8 {
                runtime.utf8_length
            } else {
                runtime.bytes_length
            };
            let call = builder.ins().call(entry, &args);
            builder.inst_results(call)[0]
        } else {
            let (_, info) = find_function(functions, target)?;
            ensure!(
                info.parameter_count == arguments.len(),
                "indirect call argument count mismatch"
            );
            let index = runtime.number(builder, LinkValue::Function(i64::try_from(info.index)?));
            if info.is_async
                && let Some(source_async) = &runtime.source_async
            {
                let address = stack_array(builder, &arguments)?;
                let count = builder
                    .ins()
                    .iconst(types::I64, i64::try_from(arguments.len())?);
                let Type::Future(inner) = &operation.result.as_ref().unwrap().ty else {
                    unreachable!()
                };
                let kind = builder.ins().iconst(
                    types::I64,
                    i64::from(crate::async_dispatch::transfer_kind(inner)?),
                );
                let call = builder.ins().call(
                    source_async.call,
                    &[context_value, index, address, count, kind],
                );
                builder.inst_results(call)[0]
            } else {
                ensure!(
                    !info.is_async,
                    "async references require source continuation backend"
                );
                let resolve = builder
                    .ins()
                    .call(runtime.resolve_dispatch, &[context_value, index]);
                let address = builder.inst_results(resolve)[0];
                let mut args = vec![context_value];
                args.extend_from_slice(&arguments);
                let call = builder.ins().call_indirect(
                    managed_signatures[&arguments.len()],
                    address,
                    &args,
                );
                let value = builder.inst_results(call)[0];
                builder.ins().call(runtime.leave_dispatch, &[context_value]);
                value
            }
        };
        branch_after_error_call(
            builder,
            runtime,
            context_value,
            blocks,
            error,
            function.failure,
            operation_cleanup,
        )?;
        branch_after_runtime_call(
            builder,
            runtime,
            context_value,
            blocks,
            function.failure,
            operation_cleanup,
        );
        builder.ins().jump(result_block, &[value.into()]);
    }
    builder.switch_to_block(result_block);
    Ok(builder.block_params(result_block)[0])
}

fn lower_constant(
    builder: &mut FunctionBuilder<'_>,
    value: &ConstantValue,
    ty: &rinzu_compiler::Type,
    id: ValueId,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
) -> Result<Value> {
    match value {
        ConstantValue::Unit => Ok(builder.ins().iconst(types::I64, 0)),
        ConstantValue::Bool(value) => Ok(builder.ins().iconst(types::I64, i64::from(*value))),
        ConstantValue::Int(value) => Ok(builder.ins().iconst(types::I64, *value)),
        ConstantValue::Float(value) => {
            let bits = if ty.scalar() == Some(rinzu_compiler::AbiScalar::F32) {
                u64::from((*value as f32).to_bits())
            } else {
                value.to_bits()
            };
            Ok(builder.ins().iconst(types::I64, bits as i64))
        }
        ConstantValue::String(text) => {
            let address = match runtime.string_literals[&id] {
                None => builder.ins().iconst(types::I64, 0),
                Some(global) => builder.ins().symbol_value(types::I64, global),
            };
            let length = builder.ins().iconst(types::I64, i64::try_from(text.len())?);
            let call = builder
                .ins()
                .call(runtime.string, &[context_value, address, length]);
            Ok(builder.inst_results(call)[0])
        }
        ConstantValue::Bytes(bytes) => {
            let address = match runtime.string_literals[&id] {
                None => builder.ins().iconst(types::I64, 0),
                Some(global) => builder.ins().symbol_value(types::I64, global),
            };
            let length = builder
                .ins()
                .iconst(types::I64, i64::try_from(bytes.len())?);
            let call = builder
                .ins()
                .call(runtime.bytes, &[context_value, address, length]);
            Ok(builder.inst_results(call)[0])
        }
    }
}

fn float_type(scalar: AbiScalar) -> Option<ClifType> {
    match scalar {
        AbiScalar::F32 => Some(types::F32),
        AbiScalar::F64 => Some(types::F64),
        _ => None,
    }
}

/// Start the cold runtime path while carrying the native word on success.
fn guard_native_value(builder: &mut FunctionBuilder<'_>, word: Value, invalid: Value) -> Block {
    let slow = builder.create_block();
    let ready = builder.create_block();
    builder.set_cold_block(slow);
    builder.append_block_param(ready, types::I64);
    builder
        .ins()
        .brif(invalid, slow, &[], ready, &[word.into()]);
    builder.switch_to_block(slow);
    builder.seal_block(slow);
    ready
}

fn join_native_value(
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    ready: Option<Block>,
) -> Value {
    let Some(ready) = ready else { return value };
    builder.ins().jump(ready, &[value.into()]);
    builder.switch_to_block(ready);
    builder.seal_block(ready);
    builder.block_params(ready)[0]
}

enum FloatUnary {
    Negate,
    Abs,
    Sqrt,
    Floor,
    Ceil,
    Round,
    IsNan,
}

impl FloatUnary {
    fn lower(self, builder: &mut FunctionBuilder<'_>, ty: ClifType, operand: Value) -> Value {
        let operand = native_abi::decode_float(builder, ty, operand);
        let value = match self {
            Self::Negate => builder.ins().fneg(operand),
            Self::Abs => builder.ins().fabs(operand),
            Self::Floor => builder.ins().floor(operand),
            Self::Ceil => builder.ins().ceil(operand),
            Self::Round => {
                // Use the exact fractional part. Adding 0.5 first would round
                // values just below a half or disturb already integral inputs.
                let whole = builder.ins().trunc(operand);
                let fraction = builder.ins().fsub(operand, whole);
                let magnitude = builder.ins().fabs(fraction);
                let (half, one) = if ty == types::F32 {
                    (builder.ins().f32const(0.5), builder.ins().f32const(1.0))
                } else {
                    (builder.ins().f64const(0.5), builder.ins().f64const(1.0))
                };
                let up = builder
                    .ins()
                    .fcmp(FloatCC::GreaterThanOrEqual, magnitude, half);
                let step = builder.ins().fcopysign(one, operand);
                let away = builder.ins().fadd(whole, step);
                builder.ins().select(up, away, whole)
            }
            Self::Sqrt => builder.ins().sqrt(operand),
            Self::IsNan => {
                let unordered = builder.ins().fcmp(FloatCC::Unordered, operand, operand);
                return builder.ins().uextend(types::I64, unordered);
            }
        };
        native_abi::encode_float(builder, value)
    }
}

enum FloatBinary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Compare(FloatCC),
}

impl FloatBinary {
    fn new(operator: BinaryOperator) -> Option<Self> {
        Some(match operator {
            BinaryOperator::Add => Self::Add,
            BinaryOperator::Subtract => Self::Subtract,
            BinaryOperator::Multiply => Self::Multiply,
            BinaryOperator::Divide => Self::Divide,
            BinaryOperator::Equal => Self::Compare(FloatCC::Equal),
            BinaryOperator::NotEqual => Self::Compare(FloatCC::NotEqual),
            BinaryOperator::Less => Self::Compare(FloatCC::LessThan),
            BinaryOperator::LessEqual => Self::Compare(FloatCC::LessThanOrEqual),
            BinaryOperator::Greater => Self::Compare(FloatCC::GreaterThan),
            BinaryOperator::GreaterEqual => Self::Compare(FloatCC::GreaterThanOrEqual),
            BinaryOperator::Remainder | BinaryOperator::And | BinaryOperator::Or => return None,
        })
    }

    fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        ty: ClifType,
        left: Value,
        right: Value,
    ) -> Value {
        let left = native_abi::decode_float(builder, ty, left);
        let right = native_abi::decode_float(builder, ty, right);
        let value = match self {
            Self::Add => builder.ins().fadd(left, right),
            Self::Subtract => builder.ins().fsub(left, right),
            Self::Multiply => builder.ins().fmul(left, right),
            Self::Divide => builder.ins().fdiv(left, right),
            Self::Compare(condition) => {
                let compared = builder.ins().fcmp(condition, left, right);
                return builder.ins().uextend(types::I64, compared);
            }
        };
        native_abi::encode_float(builder, value)
    }
}

enum NativeScalar {
    Compare(IntCC),
    FloatBinary(ClifType, FloatBinary),
    FloatUnary(ClifType, FloatUnary),
    Integer {
        kind: ScalarKind,
        operation: Arithmetic,
        overflow_check: bool,
    },
    Bitwise(ScalarKind, DataOperation),
    DivideConstant,
    RemainderConstant,
    DivideByPowerOfTwo {
        divisor: i64,
        nonnegative: bool,
    },
    RemainderByPowerOfTwo {
        divisor: i64,
        dividend: Option<(Value, i64)>,
        nonnegative: bool,
    },
}

impl NativeScalar {
    fn intrinsic(kind: DataOperation, scalar: AbiScalar) -> Self {
        let float = match kind {
            DataOperation::MathAbs => FloatUnary::Abs,
            DataOperation::MathFloor => FloatUnary::Floor,
            DataOperation::MathCeil => FloatUnary::Ceil,
            DataOperation::MathRound => FloatUnary::Round,
            DataOperation::MathSqrt => FloatUnary::Sqrt,
            DataOperation::FloatIsNan => FloatUnary::IsNan,
            _ => return Self::Bitwise(crate::scalar_backend::kind(scalar), kind),
        };
        Self::FloatUnary(float_type(scalar).expect("checked float intrinsic"), float)
    }

    fn new(
        builder: &FunctionBuilder<'_>,
        operator: BinaryOperator,
        ty: &rinzu_compiler::Type,
        right: Value,
        bounded: bool,
        nonnegative: bool,
        dividend: Option<(Value, i64)>,
    ) -> Option<Self> {
        let scalar = ty.scalar()?;
        if let Some(ty) = float_type(scalar) {
            return FloatBinary::new(operator).map(|operator| Self::FloatBinary(ty, operator));
        }
        let kind = crate::scalar_backend::kind(scalar);
        let signed = kind.signed();
        // Typed scalar values are sign/zero extended at ingress and on conversion.
        let condition = match operator {
            BinaryOperator::Equal if ty.is_integer() || scalar == AbiScalar::Bool => {
                Some(IntCC::Equal)
            }
            BinaryOperator::NotEqual if ty.is_integer() || scalar == AbiScalar::Bool => {
                Some(IntCC::NotEqual)
            }
            BinaryOperator::Less if signed => Some(IntCC::SignedLessThan),
            BinaryOperator::LessEqual if signed => Some(IntCC::SignedLessThanOrEqual),
            BinaryOperator::Greater if signed => Some(IntCC::SignedGreaterThan),
            BinaryOperator::GreaterEqual if signed => Some(IntCC::SignedGreaterThanOrEqual),
            BinaryOperator::Less if ty.is_integer() => Some(IntCC::UnsignedLessThan),
            BinaryOperator::LessEqual if ty.is_integer() => Some(IntCC::UnsignedLessThanOrEqual),
            BinaryOperator::Greater if ty.is_integer() => Some(IntCC::UnsignedGreaterThan),
            BinaryOperator::GreaterEqual if ty.is_integer() => {
                Some(IntCC::UnsignedGreaterThanOrEqual)
            }
            _ => None,
        };
        if let Some(condition) = condition {
            return Some(Self::Compare(condition));
        }
        if !kind.integer() {
            return None;
        }
        let operation = match operator {
            BinaryOperator::Add => Arithmetic::Add,
            BinaryOperator::Subtract => Arithmetic::Subtract,
            BinaryOperator::Multiply => Arithmetic::Multiply,
            BinaryOperator::Divide => Arithmetic::Divide,
            BinaryOperator::Remainder => Arithmetic::Remainder,
            _ => return None,
        };
        if kind == ScalarKind::I64
            && matches!(operation, Arithmetic::Divide | Arithmetic::Remainder)
            && let Some(inst) = builder.func.dfg.value_def(right).inst()
            && let cranelift_codegen::ir::InstructionData::UnaryImm {
                opcode: cranelift_codegen::ir::Opcode::Iconst,
                imm,
            } = builder.func.dfg.insts[inst]
            && !matches!(imm.bits(), 0 | -1)
        {
            let divisor = imm.bits();
            let power_of_two = divisor > 0 && (divisor as u64).is_power_of_two();
            return Some(match (operation, power_of_two) {
                (Arithmetic::Divide, true) => Self::DivideByPowerOfTwo {
                    divisor,
                    nonnegative,
                },
                (Arithmetic::Remainder, true) => Self::RemainderByPowerOfTwo {
                    divisor,
                    dividend,
                    nonnegative,
                },
                (Arithmetic::Divide, false) => Self::DivideConstant,
                _ => Self::RemainderConstant,
            });
        }
        Some(Self::Integer {
            kind,
            operation,
            overflow_check: !bounded,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        left: Value,
        right: Value,
        runtime: &RuntimeFunctionRefs<'_>,
        context: Value,
        blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
        failure: BlockId,
        cleanup: &[BlockId],
        source: Option<NativeSource>,
        pending_clear: bool,
    ) -> Value {
        let checked = match self {
            Self::Compare(condition) => {
                let compared = builder.ins().icmp(condition, left, right);
                let value = builder.ins().uextend(types::I64, compared);
                (value, None)
            }
            Self::FloatBinary(ty, operator) => (operator.lower(builder, ty, left, right), None),
            Self::FloatUnary(ty, operator) => (operator.lower(builder, ty, left), None),
            Self::Bitwise(kind, operation) => (
                native_number::bitwise(builder, kind, operation, left, right),
                None,
            ),
            Self::DivideConstant => (builder.ins().sdiv(left, right), None),
            Self::RemainderConstant => (builder.ins().srem(left, right), None),
            Self::DivideByPowerOfTwo {
                divisor,
                nonnegative,
            } => {
                // The bias preserves truncation toward zero for negative operands.
                let shift = i64::from(divisor.trailing_zeros());
                let value = if nonnegative {
                    builder.ins().ushr_imm_s(left, shift)
                } else {
                    let sign = builder.ins().sshr_imm_s(left, 63);
                    let bias = builder.ins().band_imm_s(sign, divisor - 1);
                    let biased = builder.ins().iadd(left, bias);
                    builder.ins().sshr_imm_s(biased, shift)
                };
                (value, None)
            }
            Self::RemainderByPowerOfTwo {
                divisor,
                dividend,
                nonnegative,
            } => {
                let (dividend, shift) = dividend.unwrap_or((left, 0));
                // For signed (x / 2^shift) % 2^width, extract the bits of
                // the unsigned magnitude, then restore the original sign.
                // iabs(MIN) has the correct unsigned magnitude, 2^63.
                let magnitude = if nonnegative {
                    dividend
                } else {
                    builder.ins().iabs(dividend)
                };
                let shifted = builder.ins().ushr_imm_s(magnitude, shift);
                let masked = builder.ins().band_imm_s(shifted, divisor - 1);
                let value = if nonnegative {
                    masked
                } else {
                    let negative = builder.ins().icmp_imm_s(IntCC::SignedLessThan, dividend, 0);
                    let negated = builder.ins().ineg(masked);
                    builder.ins().select(negative, negated, masked)
                };
                (value, None)
            }
            Self::Integer {
                kind,
                operation,
                overflow_check,
            } => {
                let (value, fault) = native_number::arithmetic(
                    builder,
                    kind,
                    operation,
                    left,
                    right,
                    overflow_check,
                );
                (value, fault.map(|condition| (condition, kind, operation)))
            }
        };
        let (value, fault) = checked;
        let value = if let Some((condition, kind, operation)) = fault {
            let ready = guard_native_value(builder, value, condition);
            if let Some(source) = source {
                source.record(builder, runtime, context);
            }
            let kind = builder.ins().iconst(types::I64, i64::from(kind as u32));
            let code = builder
                .ins()
                .iconst(types::I64, i64::from(operation as u32));
            let call = builder.ins().call(
                runtime.scalar_arithmetic,
                &[context, kind, code, left, right],
            );
            let value = builder.inst_results(call)[0];
            if pending_clear {
                branch_after_runtime_call(builder, runtime, context, blocks, failure, cleanup);
            }
            join_native_value(builder, value, Some(ready))
        } else {
            value
        };
        if !pending_clear {
            let failed = failure_status(builder, runtime, context);
            branch_after_runtime_status_with_source(
                builder, runtime, context, failed, blocks, failure, cleanup, source,
            );
        }
        value
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_binary(
    builder: &mut FunctionBuilder<'_>,
    operator: BinaryOperator,
    left: Value,
    right: Value,
    operand_type: &rinzu_compiler::Type,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    failure: BlockId,
    cleanup_chain: &[BlockId],
) -> Value {
    if *operand_type == rinzu_compiler::Type::String {
        let code = match operator {
            BinaryOperator::Equal => 0,
            BinaryOperator::NotEqual => 1,
            _ => unreachable!("verified String equality operation"),
        };
        let code = builder.ins().iconst(types::I64, code);
        let call = builder
            .ins()
            .call(runtime.string_compare, &[context_value, code, left, right]);
        let value = builder.inst_results(call)[0];
        branch_after_runtime_call(
            builder,
            runtime,
            context_value,
            blocks,
            failure,
            cleanup_chain,
        );
        return value;
    }
    if let Some(scalar) = operand_type
        .scalar()
        .filter(|_| !matches!(operator, BinaryOperator::Or | BinaryOperator::And))
    {
        let (code, compare) = match operator {
            BinaryOperator::Equal => (0, true),
            BinaryOperator::NotEqual => (1, true),
            BinaryOperator::Less => (2, true),
            BinaryOperator::LessEqual => (3, true),
            BinaryOperator::Greater => (4, true),
            BinaryOperator::GreaterEqual => (5, true),
            BinaryOperator::Add => (OP_ADD, false),
            BinaryOperator::Subtract => (OP_SUBTRACT, false),
            BinaryOperator::Multiply => (OP_MULTIPLY, false),
            BinaryOperator::Divide => (OP_DIVIDE, false),
            BinaryOperator::Remainder => (OP_REMAINDER, false),
            _ => unreachable!(),
        };
        let kind = builder.ins().iconst(
            types::I64,
            i64::from(crate::scalar_backend::kind(scalar) as u32),
        );
        let code = builder.ins().iconst(types::I64, code);
        let helper = if compare {
            runtime.scalar_compare
        } else {
            runtime.scalar_arithmetic
        };
        let call = builder
            .ins()
            .call(helper, &[context_value, kind, code, left, right]);
        let value = builder.inst_results(call)[0];
        branch_after_runtime_call(
            builder,
            runtime,
            context_value,
            blocks,
            failure,
            cleanup_chain,
        );
        return value;
    }
    if matches!(operator, BinaryOperator::Equal | BinaryOperator::NotEqual) {
        let ty = runtime
            .type_number(builder, operand_type)
            .expect("closed verified operand type");
        let code = builder
            .ins()
            .iconst(types::I64, i64::from(operator == BinaryOperator::NotEqual));
        let call = builder.ins().call(
            runtime.value_compare,
            &[context_value, ty, code, left, right],
        );
        let value = builder.inst_results(call)[0];
        branch_after_runtime_call(
            builder,
            runtime,
            context_value,
            blocks,
            failure,
            cleanup_chain,
        );
        return value;
    }
    let comparison = |builder: &mut FunctionBuilder<'_>, condition| {
        let compared = builder.ins().icmp(condition, left, right);
        builder.ins().uextend(types::I64, compared)
    };
    match operator {
        BinaryOperator::Or => builder.ins().bor(left, right),
        BinaryOperator::And => builder.ins().band(left, right),
        BinaryOperator::Equal => comparison(builder, IntCC::Equal),
        BinaryOperator::NotEqual => comparison(builder, IntCC::NotEqual),
        BinaryOperator::Less => comparison(builder, IntCC::SignedLessThan),
        BinaryOperator::LessEqual => comparison(builder, IntCC::SignedLessThanOrEqual),
        BinaryOperator::Greater => comparison(builder, IntCC::SignedGreaterThan),
        BinaryOperator::GreaterEqual => comparison(builder, IntCC::SignedGreaterThanOrEqual),
        BinaryOperator::Add
        | BinaryOperator::Subtract
        | BinaryOperator::Multiply
        | BinaryOperator::Divide
        | BinaryOperator::Remainder => {
            let operation = match operator {
                BinaryOperator::Add => OP_ADD,
                BinaryOperator::Subtract => OP_SUBTRACT,
                BinaryOperator::Multiply => OP_MULTIPLY,
                BinaryOperator::Divide => OP_DIVIDE,
                BinaryOperator::Remainder => OP_REMAINDER,
                _ => unreachable!(),
            };
            let operation = builder.ins().iconst(types::I64, operation);
            let call = builder
                .ins()
                .call(runtime.arithmetic, &[context_value, operation, left, right]);
            let value = builder.inst_results(call)[0];
            branch_after_runtime_call(
                builder,
                runtime,
                context_value,
                blocks,
                failure,
                cleanup_chain,
            );
            value
        }
    }
}

fn scope_identity(scope: rinzu_compiler::SourceRange) -> i64 {
    ((u64::from(scope.start_byte) << 32) | u64::from(scope.end_byte)) as i64
}

fn end_cleanup(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context: Value,
    scope: rinzu_compiler::SourceRange,
) {
    let region = runtime.number(
        builder,
        LinkValue::Cleanup(runtime.unwind.as_ref().unwrap().cleanup_ids[&scope]),
    );
    builder.ins().call(runtime.end_cleanup, &[context, region]);
}

// The C Context is native, nonmoving storage. Its private field offset and
// width are asserted by the generated C runtime. Keep every load at the
// original helper point; Rust reference contexts retain their typed entry.
fn failure_status(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context: Value,
) -> Value {
    if runtime.direct_source {
        builder.ins().load(
            types::I64,
            cranelift_codegen::ir::MemFlagsData::new(),
            context,
            crate::C_CONTEXT_PENDING_PRIMARY_OFFSET,
        )
    } else {
        let call = builder.ins().call(runtime.failure, &[context]);
        builder.inst_results(call)[0]
    }
}

fn branch_if_recoverable(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context: Value,
    recoverable: cranelift_codegen::ir::Block,
    terminal: cranelift_codegen::ir::Block,
) {
    if runtime.direct_source {
        // Only primary == 0 can bypass classification. A nonzero primary
        // may have secondary diagnostics, so preserve the existing helper.
        let primary = failure_status(builder, runtime, context);
        let inspect = builder.create_block();
        builder.set_cold_block(inspect);
        builder.ins().brif(primary, inspect, &[], terminal, &[]);
        builder.switch_to_block(inspect);
        builder.seal_block(inspect);
    }
    let call = builder.ins().call(runtime.has_error, &[context]);
    let pending = builder.inst_results(call)[0];
    builder.ins().brif(pending, recoverable, &[], terminal, &[]);
}

#[allow(clippy::too_many_arguments)]
fn branch_after_error_call(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    error: &rinzu_compiler::ErrorEdge,
    failure: BlockId,
    cleanup: &[BlockId],
) -> Result<()> {
    let continuation = builder.create_block();
    let failed = builder.create_block();
    if runtime.direct_source {
        let primary = failure_status(builder, runtime, context);
        let inspect = builder.create_block();
        let terminal = builder.create_block();
        builder.set_cold_block(inspect);
        builder.set_cold_block(terminal);
        builder.ins().brif(primary, inspect, &[], continuation, &[]);
        builder.switch_to_block(inspect);
        builder.seal_block(inspect);
        let call = builder.ins().call(runtime.has_error, &[context]);
        let pending = builder.inst_results(call)[0];
        builder.ins().brif(pending, failed, &[], terminal, &[]);
        builder.switch_to_block(terminal);
        builder.seal_block(terminal);
        route_runtime_failure(builder, runtime, context, blocks, failure, cleanup);
    } else {
        branch_if_recoverable(builder, runtime, context, failed, continuation);
    }
    builder.switch_to_block(failed);
    builder.seal_block(failed);
    for call in &error.release_native_calls {
        let index = runtime.native_plans.index(runtime.function_index, *call)?;
        let plan = runtime.number(builder, LinkValue::NativePlan(i64::try_from(index)?));
        builder
            .ins()
            .call(runtime.native_helpers["release"], &[context, plan]);
    }
    let unwind = runtime.unwind.as_ref().unwrap();
    if let Some((saved_route, saved_owner)) = unwind.saved_routes.borrow().get(&error.target) {
        let route = builder.use_var(unwind.variable);
        let owner = builder.use_var(unwind.owner);
        builder.def_var(*saved_route, route);
        builder.def_var(*saved_owner, owner);
    }
    let released: Vec<_> = error
        .release_scopes
        .iter()
        .filter(|scope| unwind.cleanup_scopes.contains(scope))
        .collect();
    for scope in &released {
        end_cleanup(builder, runtime, context, **scope);
    }
    if released.is_empty() {
        jump_unwind(builder, runtime, blocks, &error.cleanup_chain, error.target);
    } else {
        let catch = builder.create_block();
        let terminal = builder.create_block();
        branch_if_recoverable(builder, runtime, context, catch, terminal);
        builder.switch_to_block(catch);
        builder.seal_block(catch);

        jump_unwind(builder, runtime, blocks, &error.cleanup_chain, error.target);
        builder.switch_to_block(terminal);
        builder.seal_block(terminal);
        for scope in unwind
            .active_cleanup
            .borrow()
            .iter()
            .rev()
            .filter(|scope| !error.release_scopes.contains(scope))
        {
            end_cleanup(builder, runtime, context, *scope);
        }

        jump_unwind(builder, runtime, blocks, cleanup, failure);
    }
    builder.switch_to_block(continuation);
    builder.seal_block(continuation);
    if !runtime.direct_source {
        branch_after_runtime_call(builder, runtime, context, blocks, failure, cleanup);
    }
    Ok(())
}

fn branch_after_runtime_call(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    failure: BlockId,
    cleanup_chain: &[BlockId],
) {
    let failed = failure_status(builder, runtime, context_value);
    branch_after_runtime_status(
        builder,
        runtime,
        context_value,
        failed,
        blocks,
        failure,
        cleanup_chain,
    );
}

fn branch_after_runtime_status(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    failed: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    failure: BlockId,
    cleanup_chain: &[BlockId],
) {
    branch_after_runtime_status_with_source(
        builder,
        runtime,
        context_value,
        failed,
        blocks,
        failure,
        cleanup_chain,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn branch_after_runtime_status_with_source(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    failed: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    failure: BlockId,
    cleanup_chain: &[BlockId],
    source: Option<NativeSource>,
) {
    let continuation = builder.create_block();
    let failure_block = builder.create_block();
    builder.set_cold_block(failure_block);
    if builder
        .current_block()
        .is_some_and(|block| builder.func.layout.is_cold(block))
    {
        builder.set_cold_block(continuation);
    }
    builder
        .ins()
        .brif(failed, failure_block, &[], continuation, &[]);
    builder.switch_to_block(failure_block);
    builder.seal_block(failure_block);
    if let Some(source) = source {
        source.record(builder, runtime, context_value);
    }
    route_runtime_failure(
        builder,
        runtime,
        context_value,
        blocks,
        failure,
        cleanup_chain,
    );
    builder.switch_to_block(continuation);
    builder.seal_block(continuation);
}

fn route_runtime_failure(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context_value: Value,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    failure: BlockId,
    cleanup_chain: &[BlockId],
) {
    for scope in runtime
        .unwind
        .as_ref()
        .unwrap()
        .active_cleanup
        .borrow()
        .iter()
        .rev()
    {
        end_cleanup(builder, runtime, context_value, *scope);
    }
    jump_unwind(builder, runtime, blocks, cleanup_chain, failure);
}

fn jump_unwind(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    blocks: &HashMap<BlockId, cranelift_codegen::ir::Block>,
    cleanup: &[BlockId],
    target: BlockId,
) {
    let unwind = runtime.unwind.as_ref().unwrap();
    let mut path = cleanup.to_vec();
    path.push(target);
    let next = builder.ins().iconst(types::I64, unwind.id(&path[1..]));
    builder.def_var(unwind.variable, next);
    let owner = builder.ins().iconst(types::I64, i64::from(path[0].0) + 1);
    builder.def_var(unwind.owner, owner);
    builder.ins().jump(blocks[&path[0]], &[]);
}

fn value_of(values: &HashMap<ValueId, Value>, value: ValueId) -> Result<Value> {
    values
        .get(&value)
        .copied()
        .ok_or_else(|| anyhow!("missing lowered value {value:?}"))
}

fn polled_option_operation(
    runtime: &RuntimeFunctionRefs<'_>,
    operation: &rinzu_compiler::Operation,
) -> bool {
    use rinzu_compiler::DataOperation;
    matches!(
        operation.kind,
        OperationKind::DataOperation {
            kind: DataOperation::BytesGet
                | DataOperation::ListGet
                | DataOperation::BytesReadInt64LE
                | DataOperation::BytesFindAny
                | DataOperation::BytesFindNotAny
                | DataOperation::MapGet
                | DataOperation::BytesSlice,
            ..
        }
    ) && operation
        .result
        .as_ref()
        .is_some_and(|result| runtime.virtual_options.values.contains(&result.id))
}

fn unchecked_frame_roots(
    runtime: &RuntimeFunctionRefs<'_>,
    block: BlockId,
    operation: usize,
    count: usize,
) -> u64 {
    let key = (block, operation);
    let known = runtime
        .proven_frame_memberships
        .get(&key)
        .copied()
        .unwrap_or(0);
    if runtime.proven_frame_roots.contains(&key) {
        0
    } else if count != 0 && count <= u64::BITS as usize && known != 0 {
        (u64::MAX >> (u64::BITS as usize - count)) & !known
    } else {
        u64::MAX
    }
}

fn store_root_words(
    builder: &mut FunctionBuilder<'_>,
    address: Value,
    roots: &[Value],
) -> Result<()> {
    // The buffer is private to this activation. Publication follows the
    // stores without reentry, allocation or suspension.
    for (index, root) in roots.iter().enumerate() {
        builder.ins().store(
            cranelift_codegen::ir::MemFlagsData::new(),
            *root,
            address,
            i32::try_from(
                index
                    .checked_mul(8)
                    .ok_or_else(|| anyhow!("managed root buffer is too large"))?,
            )?,
        );
    }
    Ok(())
}

fn root_frame_buffer(
    builder: &mut FunctionBuilder<'_>,
    runtime: &RuntimeFunctionRefs<'_>,
    context: Value,
    frame: Value,
    count: Value,
) -> Value {
    // The native activation retains its frame across calls and suspension.
    // Reload storage after any possible native growth of that frame.
    // The C ABI asserts the field offsets used here.
    let flags = cranelift_codegen::ir::MemFlagsData::new();
    let capacity = builder.ins().load(types::I64, flags, frame, 16);
    let needs_growth = builder.ins().icmp(IntCC::UnsignedLessThan, capacity, count);
    let grow = builder.create_block();
    let ready = builder.create_block();
    builder.set_cold_block(grow);
    if builder
        .current_block()
        .is_some_and(|block| builder.func.layout.is_cold(block))
    {
        builder.set_cold_block(ready);
    }
    let address = builder.append_block_param(ready, types::I64);
    let current = builder.ins().load(types::I64, flags, frame, 0);
    builder
        .ins()
        .brif(needs_growth, grow, &[], ready, &[current.into()]);
    builder.switch_to_block(grow);
    builder.seal_block(grow);
    let call = builder.ins().call(
        runtime
            .reserve_root_frame
            .expect("native frame reservation"),
        &[context, count],
    );
    let grown = builder.inst_results(call)[0];
    builder.ins().jump(ready, &[grown.into()]);
    builder.switch_to_block(ready);
    builder.seal_block(ready);
    address
}

fn stack_array(builder: &mut FunctionBuilder<'_>, values: &[Value]) -> Result<Value> {
    if values.is_empty() {
        return Ok(builder.ins().iconst(types::I64, 0));
    }
    let size = values
        .len()
        .checked_mul(8)
        .and_then(|size| u32::try_from(size).ok())
        .ok_or_else(|| anyhow!("managed argument stack array is too large"))?;
    let slot = builder.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
        cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
        size,
        3,
    ));
    for (index, value) in values.iter().enumerate() {
        builder
            .ins()
            .stack_store(types::I64, *value, slot, i32::try_from(index * 8)?);
    }
    Ok(builder.ins().stack_addr(types::I64, slot, 0))
}
