//! Move register saves for synchronous AOT loop fallbacks into the callee.
use super::{CompileEvidence, FunctionInfo, RuntimeFunctions};
use anyhow::{Context, Result};
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{
    AbiParam, ExternalName, Function, InstBuilder, InstructionData, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, UserFuncName, types,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::loop_analysis::LoopAnalysis;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use std::collections::{HashMap, HashSet, hash_map::Entry};

pub(super) struct ColdCalls {
    targets: HashSet<FuncId>,
    wrappers: HashMap<FuncId, FuncId>,
}

impl ColdCalls {
    pub(super) fn new(
        runtime: &RuntimeFunctions,
        functions: &HashMap<String, FunctionInfo>,
    ) -> Self {
        let mut targets = runtime.owned_imports.clone();
        targets.extend(
            functions
                .values()
                .filter(|info| !info.is_async)
                .map(|info| info.id),
        );
        Self {
            targets,
            wrappers: HashMap::new(),
        }
    }

    pub(super) fn lower(
        &mut self,
        module: &mut impl Module,
        function: &mut Function,
        evidence: &mut CompileEvidence,
    ) -> Result<()> {
        if !function
            .layout
            .blocks()
            .any(|block| function.layout.is_cold(block))
        {
            return Ok(());
        }
        let cfg = ControlFlowGraph::with_function(function);
        let domtree = DominatorTree::with_function(function, &cfg);
        let mut loops = LoopAnalysis::new();
        loops.compute(function, &cfg, &domtree);

        // Trace and status checks can split a fallback across several blocks.
        // Walk the normal paths so that the whole fallback is eligible without
        // carrying its cold classification past a join with the normal path.
        let mut normal = HashSet::new();
        let mut work: Vec<_> = function.layout.entry_block().into_iter().collect();
        while let Some(block) = work.pop() {
            if !function.layout.is_cold(block) && normal.insert(block) {
                work.extend(cfg.succ_iter(block));
            }
        }
        let mut calls = Vec::new();
        for block in function.layout.blocks() {
            if normal.contains(&block) || loops.innermost_loop(block).is_none() {
                continue;
            }
            for inst in function.layout.block_insts(block) {
                let InstructionData::Call { func_ref, .. } = function.dfg.insts[inst] else {
                    continue;
                };
                let external = &function.dfg.ext_funcs[func_ref];
                let ExternalName::User(name) = &external.name else {
                    continue;
                };
                let name = &function.params.user_named_funcs()[*name];
                if name.namespace != 0 || !external.colocated {
                    continue;
                }
                let target = FuncId::from_u32(name.index);
                let signature = &function.dfg.signatures[external.signature];
                if self.targets.contains(&target) && supports_wrapper(signature) {
                    calls.push((block, inst, target, !signature.returns.is_empty()));
                }
            }
        }

        let mut result_slot = None;
        let mut references = HashMap::new();
        for (block, inst, target, returns_word) in calls {
            function.layout.set_cold(block);
            let wrapper = match self.wrappers.entry(target) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry.insert(define_wrapper(module, target, evidence)?),
            };
            let reference = *references
                .entry(wrapper)
                .or_insert_with(|| module.declare_func_in_func(wrapper, function));
            let mut args = function.dfg.inst_args(inst).to_vec();
            let mut cursor = FuncCursor::new(function).at_inst(inst);
            cursor.use_srcloc(inst);
            let result = returns_word.then(|| {
                // PreserveAll has no return registers. This slot belongs to the
                // current native activation and is used only on the cold path.
                let slot = *result_slot.get_or_insert_with(|| {
                    cursor.func.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        8,
                        3,
                    ))
                });
                args.push(cursor.ins().stack_addr(types::I64, slot, 0));
                (cursor.func.dfg.inst_results(inst)[0], slot)
            });
            cursor.ins().call(reference, &args);
            if let Some((value, slot)) = result {
                cursor.func.dfg.detach_inst_results(inst);
                cursor
                    .ins()
                    .with_result(value)
                    .stack_load(types::I64, types::I64, slot, 0);
            }
            cursor.remove_inst();
        }
        Ok(())
    }
}

fn supports_wrapper(signature: &Signature) -> bool {
    let argument_registers = match signature.call_conv {
        CallConv::AppleAarch64 => 8,
        CallConv::SystemV => 6,
        _ => return false,
    };
    signature.returns.len() <= 1
        && signature.params.len() + signature.returns.len() <= argument_registers
        && signature
            .params
            .iter()
            .chain(&signature.returns)
            .all(|param| *param == AbiParam::new(types::I64))
}

fn define_wrapper(
    module: &mut impl Module,
    target: FuncId,
    evidence: &mut CompileEvidence,
) -> Result<FuncId> {
    let mut signature = module
        .declarations()
        .get_function_decl(target)
        .signature
        .clone();
    let param_count = signature.params.len();
    let returns_word = !signature.returns.is_empty();
    signature.call_conv = CallConv::PreserveAll;
    signature.returns.clear();
    if returns_word {
        signature.params.push(AbiParam::new(types::I64));
    }
    let name = format!("rinzu_preserve_call_{}", target.as_u32());
    let wrapper = module.declare_function(&name, Linkage::Local, &signature)?;
    let mut context = module.make_context();
    context.func.signature = signature;
    context.func.name = UserFuncName::user(1, wrapper.as_u32());
    let reference = module.declare_func_in_func(target, &mut context.func);
    context.func.dfg.ext_funcs[reference].colocated = true;

    let mut builder_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let params = builder.block_params(entry).to_vec();
    let call = builder.ins().call(reference, &params[..param_count]);
    if returns_word {
        let value = builder.inst_results(call)[0];
        builder
            .ins()
            .store(MemFlagsData::trusted(), value, params[param_count], 0);
    }
    builder.ins().return_(&[]);
    builder.finalize(module.target_config());
    module
        .define_function(wrapper, &mut context)
        .with_context(|| format!("compile register-preserving call to {target}"))?;
    evidence.code_size += context
        .compiled_code()
        .context("missing wrapper code")?
        .code_buffer()
        .len();
    Ok(wrapper)
}
