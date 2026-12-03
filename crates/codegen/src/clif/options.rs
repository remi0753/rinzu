//! Native lowering plans for Option constructors, switches and direct returns.
use super::*;
use rinzu_compiler::{
    VirtualOptions, directly_constructed_option_return, option_payload, option_switch_projections,
    virtual_native_options,
};

#[derive(Default)]
pub(super) struct NativeOptions {
    pub types: HashSet<String>,
    pub virtuals: HashMap<String, VirtualOptions>,
    pub projections: HashMap<String, HashMap<ValueId, ValueId>>,
    pub returns: HashMap<String, FuncId>,
}

pub(super) fn declare<M: Module>(
    module: &mut M,
    ir: &IrModule,
    fixed_dispatch: bool,
) -> Result<NativeOptions> {
    let candidates: HashSet<_> = ir
        .functions
        .iter()
        .filter(|f| fixed_dispatch && directly_constructed_option_return(f, &ir.source_types))
        .map(|f| f.name.clone())
        .collect();
    let mut options = NativeOptions {
        types: ir
            .source_types
            .keys()
            .filter(|name| option_payload(&ir.source_types, name).is_some())
            .cloned()
            .collect(),
        ..Default::default()
    };
    if options.types.is_empty() {
        return Ok(options);
    }
    let mut used = HashSet::new();
    for function in &ir.functions {
        let projections = option_switch_projections(function, &ir.source_types);
        let plan = virtual_native_options(function, &ir.source_types, &candidates, &projections);
        for operation in function.blocks.iter().flat_map(|block| &block.operations) {
            if let OperationKind::ManagedCall { target, .. } = &operation.kind
                && operation
                    .result
                    .as_ref()
                    .is_some_and(|r| plan.values.contains(&r.id))
            {
                used.insert(target.as_str());
            }
        }
        if !plan.values.is_empty() {
            options.virtuals.insert(function.name.clone(), plan);
        }
        if !projections.is_empty() {
            options
                .projections
                .insert(function.name.clone(), projections);
        }
    }
    // Only a caller proved to consume the Option immediately uses the local
    // entry. Dispatch tables, callbacks and function values keep their ABI.
    for (index, function) in ir.functions.iter().enumerate() {
        if !used.contains(function.name.as_str()) {
            continue;
        }
        let mut signature = managed_signature(module, parameter_count(function)?);
        signature.returns.push(AbiParam::new(types::I64));
        let symbol = format!("{}_option", managed_symbol(index, &function.name));
        let id = module.declare_function(&symbol, Linkage::Local, &signature)?;
        options.returns.insert(function.name.clone(), id);
    }
    Ok(options)
}
