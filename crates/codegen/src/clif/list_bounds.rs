//! Bounds implied by signed comparisons with the length of the same List.
use super::*;
use rinzu_compiler::{Operation, SourceRange, TypedValue};
use std::collections::{VecDeque, hash_map::Entry};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Length {
    list: ValueId,
    strict: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Facts {
    list: Option<ValueId>,
    length: Option<Length>,
    constant: Option<i64>,
    nonnegative: bool,
    below: HashSet<ValueId>,
}

impl Facts {
    fn meet(&mut self, other: &Self) {
        self.list = self.list.filter(|list| Some(*list) == other.list);
        self.length = match (self.length, other.length) {
            (Some(a), Some(b)) if a.list == b.list => Some(Length {
                list: a.list,
                strict: a.strict && b.strict,
            }),
            _ => None,
        };
        self.constant = self.constant.filter(|c| Some(*c) == other.constant);
        self.nonnegative &= other.nonnegative;
        self.below.retain(|list| other.below.contains(list));
    }
}

type Locals<'a> = HashMap<&'a str, Facts>;

pub(super) fn proven_indices(
    function: &IrFunction,
    accessors: &HashMap<String, SourceRange>,
) -> HashSet<ValueId> {
    if !function.has_closed_synchronous_flow()
        || !function.blocks.iter().any(|block| {
            block
                .operations
                .iter()
                .any(|op| indexed_read(&op.kind, accessors).is_some())
        })
    {
        return HashSet::new();
    }
    let blocks: HashMap<_, _> = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect();
    // Entry definitions represent one runtime value for the whole activation.
    // Failed operations never feed facts into normal continuation blocks.
    if !matches!(blocks[&function.failure].terminator, Terminator::Fail)
        || function
            .blocks
            .iter()
            .any(|block| successors(&block.terminator).contains(&function.entry))
    {
        return HashSet::new();
    }
    let scopes: HashMap<_, _> = function
        .scopes
        .iter()
        .map(|scope| (scope.scope, &scope.locals))
        .collect();
    let mut incoming = HashMap::from([(function.entry, Locals::new())]);
    let mut pending = VecDeque::from([function.entry]);
    let mut proven = HashSet::new();
    while let Some(id) = pending.pop_front() {
        let block = blocks[&id];
        let mut locals = incoming[&id].clone();
        let mut values: HashMap<ValueId, Facts> = HashMap::new();
        let mut loads = HashMap::new();
        for op in &block.operations {
            if let Some((list, index)) = indexed_read(&op.kind, accessors) {
                let result = op.result.as_ref().unwrap().id;
                if let Some(list) = values.get(&list).and_then(|facts| facts.list)
                    && values
                        .get(&index)
                        .is_some_and(|facts| facts.nonnegative && facts.below.contains(&list))
                {
                    proven.insert(result);
                } else {
                    proven.remove(&result);
                }
            }
            match &op.kind {
                OperationKind::ExitScope { scope, .. } => {
                    for name in scopes[scope] {
                        locals.remove(name.as_str());
                        loads.retain(|_, loaded| *loaded != name.as_str());
                    }
                }
                OperationKind::DeclareLocal { name } | OperationKind::StoreLocal { name, .. } => {
                    locals.remove(name.as_str());
                    loads.retain(|_, loaded| *loaded != name.as_str());
                    if let OperationKind::StoreLocal { value, .. } = op.kind
                        && let Some(facts) = values.get(&value)
                    {
                        locals.insert(name.as_str(), facts.clone());
                    }
                }
                OperationKind::LoadLocal { name } => {
                    let result = op.result.as_ref().unwrap();
                    values.insert(
                        result.id,
                        locals.get(name.as_str()).cloned().unwrap_or_default(),
                    );
                    if result.ty == Type::Int {
                        loads.insert(result.id, name.as_str());
                    }
                }
                _ => {
                    if let Some(result) = &op.result {
                        values.insert(
                            result.id,
                            evaluate(op, result, &values, id == function.entry),
                        );
                    }
                }
            }
        }

        let guard = comparison(block);
        for target in successors(&block.terminator) {
            let mut edge = locals.clone();
            if let Terminator::Goto { release_scopes, .. } = &block.terminator {
                for scope in release_scopes {
                    for name in scopes[scope] {
                        edge.remove(name.as_str());
                    }
                }
            }
            if let Some((then_target, _, op, left, right)) = guard {
                let op = if target == then_target {
                    op
                } else {
                    negate(op)
                };
                refine(&mut edge, &values, &loads, op, left, right);
                refine(&mut edge, &values, &loads, reverse(op), right, left);
            }
            let changed = match incoming.entry(target) {
                Entry::Vacant(entry) => {
                    entry.insert(edge);
                    true
                }
                Entry::Occupied(mut entry) => {
                    let mut changed = false;
                    entry.get_mut().retain(|name, current| {
                        let Some(other) = edge.get(name) else {
                            changed = true;
                            return false;
                        };
                        let previous = current.clone();
                        current.meet(other);
                        changed |= *current != previous;
                        true
                    });
                    changed
                }
            };
            if changed {
                pending.push_back(target);
            }
        }
    }
    proven
}

fn indexed_read(
    kind: &OperationKind,
    accessors: &HashMap<String, SourceRange>,
) -> Option<(ValueId, ValueId)> {
    match kind {
        OperationKind::ListElement { operand, index } => Some((*operand, *index)),
        OperationKind::ManagedCall {
            target, arguments, ..
        } if accessors.contains_key(target) => {
            let [list, index] = arguments.as_slice() else {
                return None;
            };
            Some((*list, *index))
        }
        _ => None,
    }
}

fn evaluate(
    op: &Operation,
    result: &TypedValue,
    values: &HashMap<ValueId, Facts>,
    in_entry: bool,
) -> Facts {
    let mut facts = Facts::default();
    if in_entry && matches!(result.ty, Type::List(_)) {
        facts.list = Some(result.id);
    }
    if result.ty != Type::Int {
        return facts;
    }
    match &op.kind {
        OperationKind::Constant(ConstantValue::Int(n)) => {
            facts.constant = Some(*n);
            facts.nonnegative = *n >= 0;
        }
        OperationKind::DataOperation {
            kind: rinzu_compiler::DataOperation::ListLength,
            arguments,
            ..
        } => {
            facts.nonnegative = true;
            facts.length = values
                .get(&arguments[0])
                .and_then(|value| value.list)
                .map(|list| Length {
                    list,
                    strict: false,
                });
        }
        OperationKind::Binary {
            operator,
            left,
            right,
            failure: Some(_),
            ..
        } => {
            if let (Some(left), Some(right)) = (values.get(left), values.get(right)) {
                match operator {
                    BinaryOperator::Add => {
                        facts.nonnegative = left.nonnegative && right.nonnegative
                    }
                    BinaryOperator::Subtract => {
                        if let Some(n) = right.constant.filter(|n| *n >= 0) {
                            facts.length = left.length.map(|bound| Length {
                                strict: bound.strict || n > 0,
                                ..bound
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    facts
}

fn refine<'a>(
    locals: &mut Locals<'a>,
    values: &HashMap<ValueId, Facts>,
    loads: &HashMap<ValueId, &'a str>,
    op: BinaryOperator,
    left: ValueId,
    right: ValueId,
) {
    use BinaryOperator::*;
    let (Some(&local), Some(limit)) = (loads.get(&left), values.get(&right)) else {
        return;
    };
    let facts = locals.entry(local).or_default();
    if let Some(bound) = limit.length
        && (op == Less || (bound.strict && matches!(op, LessEqual | Equal)))
    {
        facts.below.insert(bound.list);
    }
    if limit.constant.is_some_and(|c| match op {
        Equal | GreaterEqual => c >= 0,
        Greater => c >= -1,
        _ => false,
    }) {
        facts.nonnegative = true;
    }
}

pub(super) fn comparison(
    block: &BasicBlock,
) -> Option<(BlockId, BlockId, BinaryOperator, ValueId, ValueId)> {
    use BinaryOperator::*;
    let Terminator::Branch {
        condition,
        then_target,
        else_target,
    } = block.terminator
    else {
        return None;
    };
    if then_target == else_target {
        return None;
    }
    let op = block.operations.iter().find(|op| {
        op.result
            .as_ref()
            .is_some_and(|result| result.id == condition)
    })?;
    let OperationKind::Binary {
        operator,
        left,
        right,
        ..
    } = op.kind
    else {
        return None;
    };
    matches!(
        operator,
        Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual
    )
    .then_some((then_target, else_target, operator, left, right))
}

pub(super) fn negate(op: BinaryOperator) -> BinaryOperator {
    use BinaryOperator::*;
    match op {
        Equal => NotEqual,
        NotEqual => Equal,
        Less => GreaterEqual,
        LessEqual => Greater,
        Greater => LessEqual,
        GreaterEqual => Less,
        _ => unreachable!(),
    }
}

pub(super) fn reverse(op: BinaryOperator) -> BinaryOperator {
    use BinaryOperator::*;
    match op {
        Less => Greater,
        LessEqual => GreaterEqual,
        Greater => Less,
        GreaterEqual => LessEqual,
        _ => op,
    }
}

pub(super) fn successors(terminator: &Terminator) -> Vec<BlockId> {
    match terminator {
        Terminator::Goto { target, .. } => vec![*target],
        Terminator::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        Terminator::Switch { cases, .. } => cases.iter().map(|(_, target)| *target).collect(),
        _ => Vec::new(),
    }
}
