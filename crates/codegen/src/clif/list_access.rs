//! Match the successful path of a synchronous checked List accessor.
use super::*;
use rinzu_compiler::{DataOperation, Operation, PollReason, SourceRange};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Parameter(u32),
    Option,
    Element,
}

#[derive(Default)]
struct Copies<'a> {
    values: HashMap<ValueId, Word>,
    locals: HashMap<&'a str, Word>,
}

impl<'a> Copies<'a> {
    fn bind(&mut self, operation: &Operation, word: Word) -> Option<()> {
        self.values.insert(operation.result.as_ref()?.id, word);
        Some(())
    }

    fn copy(&mut self, operation: &'a Operation) -> Option<()> {
        match &operation.kind {
            OperationKind::EnterScope { .. } => {}
            OperationKind::StoreLocal { name, value } => {
                self.locals.insert(name, *self.values.get(value)?);
            }
            OperationKind::LoadLocal { name } => {
                self.bind(operation, *self.locals.get(name.as_str())?)?;
            }
            _ => return None,
        }
        Some(())
    }
}

pub(super) fn success_paths(
    ir: &IrModule,
    options: &options::NativeOptions,
) -> HashMap<String, SourceRange> {
    ir.functions
        .iter()
        .filter_map(|function| Some((function.name.clone(), success_path(function, options)?)))
        .collect()
}

fn success_path(function: &IrFunction, options: &options::NativeOptions) -> Option<SourceRange> {
    let [Type::List(element), Type::Int] = function.parameter_types.as_slice() else {
        return None;
    };
    if **element != function.result_type || !function.has_closed_synchronous_flow() {
        return None;
    }
    let virtuals = options.virtuals.get(&function.name)?;
    let projections = options.projections.get(&function.name)?;
    let entry = function
        .blocks
        .iter()
        .find(|block| block.id == function.entry)?;
    let Terminator::Switch {
        value,
        identity,
        cases,
    } = &entry.terminator
    else {
        return None;
    };
    let ([(1, present), (0, absent)] | [(0, absent), (1, present)]) = cases.as_slice() else {
        return None;
    };
    if present == absent || *present == function.failure || *present == function.entry {
        return None;
    }
    let projection = projections.get(value)?;

    let mut copies = Copies::default();
    let mut expected = [PollReason::FunctionEntry, PollReason::Allocation].as_slice();
    let mut operations = entry.operations.iter();
    let mut lookup = false;
    while let Some(operation) = operations.next() {
        match &operation.kind {
            OperationKind::Parameter { index } if *index < 2 => {
                copies.bind(operation, Word::Parameter(*index))?;
            }
            OperationKind::CancellationPoll { .. } if !lookup => {
                let OperationKind::GcSafepoint { reason, stack_map } = &operations.next()?.kind
                else {
                    return None;
                };
                let (want, rest) = expected.split_first()?;
                if reason != want
                    || !stack_map.roots.iter().all(|root| {
                        let word = match root {
                            StackRoot::Value { value, .. } => copies.values.get(value),
                            StackRoot::Local { name, .. } => copies.locals.get(name.as_str()),
                        };
                        word == Some(&Word::Parameter(0))
                    })
                {
                    return None;
                }
                expected = rest;
            }
            OperationKind::DataOperation {
                kind: DataOperation::ListGet,
                arguments,
                ..
            } if !lookup && expected.is_empty() => {
                let [list, index] = arguments.as_slice() else {
                    return None;
                };
                let result = operation.result.as_ref()?;
                if copies.values.get(list) != Some(&Word::Parameter(0))
                    || copies.values.get(index) != Some(&Word::Parameter(1))
                    || result.id != *value
                    || !virtuals.values.contains(&result.id)
                {
                    return None;
                }
                copies.bind(operation, Word::Option)?;
                lookup = true;
            }
            _ => copies.copy(operation)?,
        }
    }
    let success = function.blocks.iter().find(|block| block.id == *present)?;
    for operation in &success.operations {
        match &operation.kind {
            OperationKind::EnumPayload {
                operand,
                identity: ty,
                variant: 1,
                field: 0,
            } if operand == projection
                && ty == identity
                && copies.values.get(operand) == Some(&Word::Option) =>
            {
                copies.bind(operation, Word::Element)?;
            }
            _ => copies.copy(operation)?,
        }
    }
    let Terminator::Return {
        value: Some(returned),
        ..
    } = success.terminator
    else {
        return None;
    };
    (copies.values.get(&returned) == Some(&Word::Element))
        .then_some(success.operations.last()?.range)
}
