//! Representation plan for Options consumed by a verified immediate switch.

use super::{IrFunction, OperationKind, Terminator, ValueId, operation_inputs, payload_is_guarded};
use crate::{AbiScalar, DataOperation, SourceTypeSchema, Type};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Default)]
pub struct VirtualOptions {
    pub values: HashSet<ValueId>,
    /// These Option-typed IR roots contain scalar bits in the C backend.
    pub scalar_values: HashSet<ValueId>,
    pub scalar_locals: HashSet<String>,
}

#[must_use]
pub fn virtual_options(function: &IrFunction) -> VirtualOptions {
    plan(function, true, None, &HashSet::new(), None)
}

#[must_use]
pub fn virtual_bytes_options(function: &IrFunction) -> HashSet<ValueId> {
    plan(function, false, None, &HashSet::new(), None).values
}

/// The nominal layout expected by the standard Option constructors.
pub fn option_payload<'a>(
    types: &'a BTreeMap<String, SourceTypeSchema>,
    identity: &str,
) -> Option<&'a Type> {
    let schema = types.get(identity)?;
    let [(none, empty), (some, fields)] = schema.variants.as_slice() else {
        return None;
    };
    let [(_, payload)] = fields.as_slice() else {
        return None;
    };
    (schema.kind == "enum"
        && none == "None"
        && empty.is_empty()
        && some == "Some"
        && identity == crate::core::option_name(payload))
    .then_some(payload)
}

/// A synchronous alternate entry can return a tag and payload directly when
/// every return constructs its result at the return site. The boxed entry
/// remains available to callers that keep the Option or use a function value.
pub fn directly_constructed_option_return(
    function: &IrFunction,
    types: &BTreeMap<String, SourceTypeSchema>,
) -> bool {
    let Type::Named(identity) = &function.result_type else {
        return false;
    };
    if function.is_async || option_payload(types, identity).is_none() {
        return false;
    }
    let mut saw_return = false;
    for block in &function.blocks {
        if let Terminator::Return {
            value,
            cleanup_chain,
            ..
        } = &block.terminator
        {
            saw_return = true;
            if value.is_none()
                || !cleanup_chain.is_empty()
                || !block.operations.last().is_some_and(|op| {
                    matches!(
                        op.kind,
                        OperationKind::Construct {
                            variant: Some(0 | 1),
                            ..
                        }
                    ) && op.result.as_ref().is_some_and(|result| {
                        Some(result.id) == *value && result.ty == function.result_type
                    })
                })
            {
                return false;
            }
        }
    }
    saw_return
}

/// Returns the scrutinee and saved operand for a verified Some projection.
/// The caller can read the tag and payload once at the switch.
pub fn option_switch_projections(
    function: &IrFunction,
    types: &BTreeMap<String, SourceTypeSchema>,
) -> HashMap<ValueId, ValueId> {
    let blocks: HashMap<_, _> = function.blocks.iter().map(|b| (b.id, b)).collect();
    let mut exceptional = HashSet::from([function.entry, function.failure]);
    for block in &function.blocks {
        for operation in &block.operations {
            super::proven_owner::exceptional(operation, &mut exceptional);
        }
        match &block.terminator {
            Terminator::Goto { cleanup_chain, .. } | Terminator::Return { cleanup_chain, .. } => {
                exceptional.extend(cleanup_chain);
            }
            _ => {}
        }
    }
    let mut projections = HashMap::new();
    for block in &function.blocks {
        let Terminator::Switch {
            value,
            identity,
            cases,
        } = &block.terminator
        else {
            continue;
        };
        let Some(payload) = option_payload(types, identity) else {
            continue;
        };
        let Some((_, some)) = cases.iter().find(|(tag, _)| *tag == 1) else {
            continue;
        };
        if exceptional.contains(some) {
            continue;
        }
        let Some(some) = blocks.get(some) else {
            continue;
        };
        let local = format!("$switch{}", value.0);
        // A source pattern introduces its binding before any case body work.
        // Match that immediate prefix so the cached payload never spans a call,
        // suspension, or intervening write.
        let [enter, load, projection, ..] = some.operations.as_slice() else {
            continue;
        };
        if matches!(enter.kind, OperationKind::EnterScope { .. })
            && matches!(&load.kind, OperationKind::LoadLocal { name } if *name == local)
            && let OperationKind::EnumPayload {
                operand,
                identity: owner,
                variant: 1,
                field: 0,
            } = &projection.kind
            && load.result.as_ref().is_some_and(|r| r.id == *operand)
            && owner == identity
            && projection.result.as_ref().is_some_and(|r| &r.ty == payload)
            && matches!(
                block.operations.last().map(|op| &op.kind),
                Some(OperationKind::StoreLocal { name, value: saved }) if *name == local && saved == value
            )
            && payload_is_guarded(function, some, *operand, identity, 1)
        {
            projections.insert(*value, *operand);
        }
    }
    projections
}

pub fn virtual_native_options(
    function: &IrFunction,
    types: &BTreeMap<String, SourceTypeSchema>,
    direct_returns: &HashSet<String>,
    projections: &HashMap<ValueId, ValueId>,
) -> VirtualOptions {
    plan(
        function,
        true,
        Some(types),
        direct_returns,
        Some(projections),
    )
}

fn plan(
    function: &IrFunction,
    indexed: bool,
    types: Option<&BTreeMap<String, SourceTypeSchema>>,
    direct_returns: &HashSet<String>,
    projections: Option<&HashMap<ValueId, ValueId>>,
) -> VirtualOptions {
    if function.is_async {
        return VirtualOptions::default();
    }
    // The legacy intrinsic plan is restricted to leaf bodies. Native
    // lowering can also prove an immediate switch in a body with calls.
    let leaf = !function
        .blocks
        .iter()
        .flat_map(|b| &b.operations)
        .any(|op| {
            matches!(
                op.kind,
                OperationKind::ManagedCall { .. }
                    | OperationKind::IndirectCall { .. }
                    | OperationKind::SourceNativeCall { .. }
                    | OperationKind::PrepareNativeCall { .. }
                    | OperationKind::ReserveSupplant { .. }
                    | OperationKind::Await { .. }
                    | OperationKind::Spawn { .. }
                    | OperationKind::TaskControl { .. }
                    | OperationKind::Stdout { .. }
            )
        });
    if !leaf && types.is_none() {
        return VirtualOptions::default();
    }
    let mut plan = VirtualOptions::default();
    for block in &function.blocks {
        for (index, producer) in block.operations.iter().enumerate() {
            let Some(result) = &producer.result else {
                continue;
            };
            let Type::Named(identity) = &result.ty else {
                continue;
            };
            let suffix = &block.operations[index + 1..];
            let mut scrutinee = result.id;
            let mut alias = None;
            // A single local binding between the producer and its switch is
            // transparent if its entire def/use chain stays in this block.
            if types.is_some()
                && let [binding, load, _] = suffix
                && let OperationKind::StoreLocal { name, value } = &binding.kind
                && *value == result.id
                && matches!(&load.kind, OperationKind::LoadLocal { name: read } if read == name)
                && let Some(loaded) = &load.result
                && loaded.ty == result.ty
            {
                scrutinee = loaded.id;
                alias = Some(name.as_str());
            }
            let saved = format!("$switch{}", scrutinee.0);
            let immediate = (suffix.len() == 1 || alias.is_some())
                && matches!(suffix.last().map(|op| &op.kind),
                    Some(OperationKind::StoreLocal { name, value }) if *name == saved && *value == scrutinee
                );
            let payload = match &producer.kind {
                OperationKind::DataOperation {
                    kind,
                    argument_types,
                    ..
                } if leaf || (types.is_some() && immediate) => {
                    match (kind, argument_types.as_slice()) {
                        (DataOperation::BytesSlice, [Type::Bytes, Type::Int, Type::Int]) => {
                            Type::Bytes
                        }
                        (DataOperation::BytesGet, [Type::Bytes, Type::Int]) if indexed => {
                            Type::Scalar(AbiScalar::U8)
                        }
                        (DataOperation::BytesReadInt64LE, [Type::Bytes, Type::Int]) if indexed => {
                            Type::Int
                        }
                        (
                            DataOperation::BytesFindAny | DataOperation::BytesFindNotAny,
                            [Type::Bytes, Type::Bytes, Type::Int],
                        ) if indexed => Type::Int,
                        (DataOperation::MapGet, [Type::Map(_, element), _])
                            if indexed && !matches!(element.as_ref(), Type::Future(_)) =>
                        {
                            element.as_ref().clone()
                        }
                        (DataOperation::ListGet, [Type::List(element), Type::Int])
                            if indexed && !matches!(element.as_ref(), Type::Future(_)) =>
                        {
                            element.as_ref().clone()
                        }
                        _ => continue,
                    }
                }
                OperationKind::Construct {
                    variant: Some(0 | 1),
                    ..
                } if immediate && types.is_some() => {
                    let Some(payload) = option_payload(types.unwrap(), identity) else {
                        continue;
                    };
                    payload.clone()
                }
                OperationKind::ManagedCall { target, .. }
                    if immediate && direct_returns.contains(target) =>
                {
                    let Some(payload) = types.and_then(|types| option_payload(types, identity))
                    else {
                        continue;
                    };
                    payload.clone()
                }
                _ => continue,
            };
            if *identity != crate::core::option_name(&payload) || matches!(payload, Type::Future(_))
            {
                continue;
            }
            let local_sources = std::iter::once((saved.as_str(), scrutinee))
                .chain(alias.map(|name| (name, result.id)))
                .collect::<HashMap<_, _>>();
            if local_sources.iter().any(|(&local, &source)| {
                function
                    .blocks
                    .iter()
                    .flat_map(|b| &b.operations)
                    .filter_map(|op| match &op.kind {
                        OperationKind::StoreLocal { name, value } if name == local => Some(*value),
                        _ => None,
                    })
                    .ne([source])
            }) {
                continue;
            }
            let mut values = HashSet::from([result.id]);
            let mut valid = true;
            for op in function.blocks.iter().flat_map(|b| &b.operations) {
                if let OperationKind::LoadLocal { name } = &op.kind
                    && local_sources.contains_key(name.as_str())
                {
                    if let Some(loaded) = &op.result
                        && loaded.ty == result.ty
                        && (Some(name.as_str()) != alias || loaded.id == scrutinee)
                    {
                        values.insert(loaded.id);
                    } else {
                        valid = false;
                    }
                }
            }
            let mut switches = 0;
            for block in &function.blocks {
                for op in &block.operations {
                    if !operation_inputs(&op.kind)
                        .iter()
                        .any(|id| values.contains(id))
                    {
                        continue;
                    }
                    let allowed = match &op.kind {
                        OperationKind::StoreLocal { name, value } => {
                            local_sources.get(name.as_str()) == Some(value)
                        }
                        OperationKind::EnumPayload {
                            operand,
                            identity: owner,
                            variant: 1,
                            field: 0,
                        } => {
                            *operand != result.id
                                && owner == identity
                                && op.result.as_ref().is_some_and(|v| v.ty == payload)
                                && projections.map_or_else(
                                    || payload_is_guarded(function, block, *operand, owner, 1),
                                    |projections| projections.get(&scrutinee) == Some(operand),
                                )
                        }
                        _ => false,
                    };
                    valid &= allowed;
                }
                match &block.terminator {
                    Terminator::Switch {
                        value,
                        identity: owner,
                        cases,
                    } if values.contains(value) => {
                        valid &= *value == scrutinee
                            && owner == identity
                            && cases.len() == 2
                            && cases.iter().any(|(tag, _)| *tag == 0)
                            && cases.iter().any(|(tag, _)| *tag == 1);
                        switches += 1;
                    }
                    Terminator::Return {
                        value: Some(value), ..
                    } if values.contains(value) => valid = false,
                    Terminator::Branch { condition, .. } if values.contains(condition) => {
                        valid = false
                    }
                    _ => {}
                }
            }
            if valid && switches == 1 {
                if !payload.is_managed_reference() {
                    plan.scalar_values.extend(values.iter().copied());
                    plan.scalar_locals
                        .extend(local_sources.into_keys().map(str::to_owned));
                }
                plan.values.extend(values);
            }
        }
    }
    plan
}
