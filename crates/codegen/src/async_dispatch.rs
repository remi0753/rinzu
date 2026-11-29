//! Typed callee and Worker entries used by the compiled async runtimes.
use crate::BaselineAotObject;
use anyhow::{Context, Result, ensure};
use rinzu_compiler::{IrModule, OperationKind, Type};
use std::collections::BTreeMap;

pub struct AsyncParameter {
    pub ty: usize,
    pub managed: bool,
    pub rooted: bool,
}

pub struct AsyncCall {
    pub parameters: Vec<AsyncParameter>,
    pub result_kind: u32,
    pub result_type: usize,
}

#[derive(Default)]
pub struct AsyncDispatch {
    pub workers: BTreeMap<usize, AsyncCall>,
    pub callees: BTreeMap<usize, AsyncCall>,
}

pub fn async_dispatch(ir: &IrModule, object: &BaselineAotObject) -> Result<AsyncDispatch> {
    let make_call = |index: usize| -> Result<AsyncCall> {
        let function = &object.functions[index];
        let parameters = function
            .parameter_types
            .iter()
            .map(|ty| {
                let entry = object
                    .data_type(ty)
                    .with_context(|| format!("missing compiled parameter type {ty}"))?;
                Ok(AsyncParameter {
                    ty: entry.index,
                    managed: entry.managed,
                    rooted: entry.managed || matches!(ty, Type::Future(_)),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let result_type = object
            .data_type(&function.result_type)
            .with_context(|| format!("missing compiled result type {}", function.result_type))?
            .index;
        Ok(AsyncCall {
            parameters,
            result_kind: transfer_kind(&function.result_type)?,
            result_type,
        })
    };
    let mut dispatch = AsyncDispatch::default();
    for operation in ir
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.operations)
    {
        if let OperationKind::Spawn { target, .. } = &operation.kind {
            let function = object
                .functions
                .iter()
                .find(|f| f.name == *target)
                .or_else(|| {
                    object
                        .functions
                        .iter()
                        .find(|f| f.name == target.rsplit("::").next().unwrap())
                })
                .with_context(|| format!("async AOT Worker `{target}` has no compiled entry"))?;
            ensure!(
                !function.is_async && !matches!(function.result_type, Type::Future(_)),
                "invalid compiled Worker signature for `{target}`"
            );
            if let std::collections::btree_map::Entry::Vacant(entry) =
                dispatch.workers.entry(function.index)
            {
                entry.insert(make_call(function.index)?);
            }
        }
    }
    for function in object.functions.iter().filter(|f| f.is_async) {
        dispatch
            .callees
            .insert(function.index, make_call(function.index)?);
    }
    Ok(dispatch)
}

pub(crate) fn transfer_kind(ty: &Type) -> Result<u32> {
    match ty {
        Type::Unit => Ok(11),
        Type::String
        | Type::Bytes
        | Type::FixedBytes(_)
        | Type::Named(_)
        | Type::Native {
            call_only: false, ..
        }
        | Type::List(_)
        | Type::Map(_, _)
        | Type::Error => Ok(12),
        Type::Future(_) => Ok(13),
        _ => ty
            .scalar()
            .map(|scalar| crate::scalar_backend::kind(scalar) as u32)
            .with_context(|| {
                format!("AOT async result {ty:?} requires the R3 data transport backend")
            }),
    }
}
