//! Conservative bounds for successful Int expressions used in native lowering.
use super::list_bounds::{comparison, negate, reverse, successors};
use std::collections::{HashMap, HashSet, VecDeque, hash_map::Entry};

use rinzu_compiler::{
    AbiScalar, BasicBlock, BinaryOperator, BlockId, ConstantValue, DataOperation, IrFunction,
    OperationKind, SourceRange, Terminator, UnaryOperator, ValueId,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bounds {
    min: i64,
    max: i64,
}

impl Bounds {
    const FULL: Self = Self {
        min: i64::MIN,
        max: i64::MAX,
    };
    const NONNEGATIVE: Self = Self {
        min: 0,
        max: i64::MAX,
    };
    const ZERO: Self = Self { min: 0, max: 0 };

    fn from_wide(min: i128, max: i128) -> Option<Self> {
        Some(Self {
            min: i64::try_from(min).ok()?,
            max: i64::try_from(max).ok()?,
        })
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    fn restrict(self, guard: Self) -> Self {
        let min = self.min.max(guard.min);
        let max = self.max.min(guard.max);
        // Disjoint bounds describe an infeasible path.
        if min <= max { Self { min, max } } else { guard }
    }

    fn from_comparison(operator: BinaryOperator, right: Self) -> Option<Self> {
        use BinaryOperator::*;
        Some(match operator {
            Equal => right,
            Less => Self {
                max: right.max.checked_sub(1)?,
                ..Self::FULL
            },
            LessEqual => Self {
                max: right.max,
                ..Self::FULL
            },
            Greater => Self {
                min: right.min.checked_add(1)?,
                ..Self::FULL
            },
            GreaterEqual => Self {
                min: right.min,
                ..Self::FULL
            },
            _ => return None,
        })
    }

    fn arithmetic(self, operator: BinaryOperator, right: Self) -> Option<(i128, i128)> {
        let a = i128::from(self.min);
        let b = i128::from(self.max);
        let c = i128::from(right.min);
        let d = i128::from(right.max);
        match operator {
            BinaryOperator::Add => Some((a + c, b + d)),
            BinaryOperator::Subtract => Some((a - d, b - c)),
            BinaryOperator::Multiply => {
                let products = [a * c, a * d, b * c, b * d];
                Some((*products.iter().min()?, *products.iter().max()?))
            }
            _ => None,
        }
    }

    fn binary(self, operator: BinaryOperator, right: Self) -> Self {
        let divisor = right.min;
        if right.min == right.max && divisor > 0 {
            match operator {
                BinaryOperator::Divide => {
                    return Self {
                        min: self.min / divisor,
                        max: self.max / divisor,
                    };
                }
                BinaryOperator::Remainder => {
                    let largest = divisor - 1;
                    return Self {
                        min: self.min.max(-largest).min(0),
                        max: self.max.min(largest).max(0),
                    };
                }
                _ => {}
            }
        }
        // A result used on a normal edge has already passed its own overflow
        // check. Proving that check unnecessary uses the unclamped range.
        if let Some((min, max)) = self.arithmetic(operator, right) {
            let min = min.max(i64::MIN.into());
            let max = max.min(i64::MAX.into());
            if min <= max {
                return Self::from_wide(min, max).unwrap_or(Self::FULL);
            }
        }
        Self::FULL
    }
}

pub(super) struct IntegerRanges<'a> {
    definitions: HashMap<ValueId, &'a OperationKind>,
    stores: HashMap<&'a str, Vec<ValueId>>,
    loads: HashMap<ValueId, &'a str>,
    index_options: HashSet<ValueId>,
    guarded_loads: HashMap<ValueId, Bounds>,
    local_bounds: HashMap<&'a str, Bounds>,
    bounds: HashMap<ValueId, Bounds>,
}

impl<'a> IntegerRanges<'a> {
    pub(super) fn new(function: &'a IrFunction) -> Self {
        let mut definitions = HashMap::new();
        let mut stores = HashMap::<_, Vec<_>>::new();
        let mut loads = HashMap::new();
        let mut index_options = HashSet::new();
        for op in function.blocks.iter().flat_map(|block| &block.operations) {
            if let Some(result) = &op.result {
                if result.ty.scalar() == Some(AbiScalar::I64) {
                    definitions.insert(result.id, &op.kind);
                }
                if let OperationKind::LoadLocal { name } = &op.kind {
                    loads.insert(result.id, name.as_str());
                }
                if matches!(
                    op.kind,
                    OperationKind::DataOperation {
                        kind: DataOperation::BytesFindAny | DataOperation::BytesFindNotAny,
                        ..
                    }
                ) {
                    index_options.insert(result.id);
                }
            }
            if let OperationKind::StoreLocal { name, value } = &op.kind {
                stores.entry(name.as_str()).or_default().push(*value);
            }
        }
        Self {
            definitions,
            stores,
            loads,
            index_options,
            guarded_loads: guarded_loads(function),
            local_bounds: HashMap::new(),
            bounds: HashMap::new(),
        }
    }

    pub(super) fn proves_arithmetic(
        &mut self,
        operator: BinaryOperator,
        left: ValueId,
        right: ValueId,
    ) -> bool {
        self.get(left, 64)
            .arithmetic(operator, self.get(right, 64))
            .and_then(|(min, max)| Bounds::from_wide(min, max))
            .is_some()
    }

    pub(super) fn proves_negation(&mut self, operand: ValueId) -> bool {
        self.get(operand, 64).min > i64::MIN
    }

    pub(super) fn nonnegative(&mut self, operand: ValueId) -> bool {
        self.get(operand, 64).min >= 0
    }

    pub(super) fn power_of_two_dividend(&self, quotient: ValueId) -> Option<(ValueId, i64)> {
        let OperationKind::Binary {
            operator: BinaryOperator::Divide,
            left,
            right,
            ..
        } = self.definitions.get(&quotient)?
        else {
            return None;
        };
        let OperationKind::Constant(ConstantValue::Int(divisor)) = self.definitions.get(right)?
        else {
            return None;
        };
        (*divisor > 0 && (*divisor as u64).is_power_of_two())
            .then(|| (*left, i64::from(divisor.trailing_zeros())))
    }

    fn local(&mut self, name: &'a str, budget: usize) -> Bounds {
        if let Some(&bounds) = self.local_bounds.get(name) {
            return bounds;
        }
        let Some(stores) = self.stores.get(name) else {
            return Bounds::FULL;
        };
        // Union every possible assignment, including the zero initialized by
        // a declaration. Loop-carried cycles retain the conservative default.
        self.local_bounds.insert(name, Bounds::FULL);
        let mut bounds = Bounds::ZERO;
        for index in 0..stores.len() {
            let value = self.stores[name][index];
            let assigned = self.get(value, budget);
            bounds = bounds.union(assigned);
        }
        self.local_bounds.insert(name, bounds);
        bounds
    }

    fn get(&mut self, id: ValueId, budget: usize) -> Bounds {
        if let Some(&bounds) = self.bounds.get(&id) {
            return bounds;
        }
        if budget == 0 {
            return Bounds::FULL;
        }

        // A loop-carried dependency or an unknown definition leaves all Int
        // values possible. Bound recursion so huge expressions stay cheap.
        self.bounds.insert(id, Bounds::FULL);
        let remaining = budget - 1;
        let result = match self.definitions.get(&id).copied() {
            Some(OperationKind::Constant(ConstantValue::Int(value))) => Bounds {
                min: *value,
                max: *value,
            },
            Some(OperationKind::Binary {
                operator,
                left,
                right,
                ..
            }) => self
                .get(*left, remaining)
                .binary(*operator, self.get(*right, remaining)),
            Some(OperationKind::Unary {
                operator: UnaryOperator::Negate,
                operand,
                ..
            }) => {
                let input = self.get(*operand, remaining);
                // The input MIN is handled by the producing operation's
                // overflow edge, so the bounds cover only returned values.
                Bounds {
                    min: input.max.saturating_neg(),
                    max: input.min.saturating_neg(),
                }
            }
            Some(OperationKind::LoadLocal { name }) => self.local(name, remaining),
            Some(OperationKind::DataOperation {
                kind:
                    DataOperation::BytesLength | DataOperation::ListLength | DataOperation::MapLength,
                ..
            }) => Bounds::NONNEGATIVE,
            Some(OperationKind::EnumPayload {
                operand,
                variant: 1,
                field: 0,
                ..
            }) if self.index_options.contains(operand)
                || self
                    .loads
                    .get(operand)
                    .and_then(|name| self.stores.get(name))
                    .is_some_and(|stores| {
                        stores.iter().all(|v| self.index_options.contains(v))
                    }) =>
            {
                Bounds::NONNEGATIVE
            }
            _ => Bounds::FULL,
        };
        let result = self
            .guarded_loads
            .get(&id)
            .map_or(result, |&guard| result.restrict(guard));
        self.bounds.insert(id, result);
        result
    }
}

type LocalBounds<'a> = HashMap<&'a str, Bounds>;

fn guarded_loads(function: &IrFunction) -> HashMap<ValueId, Bounds> {
    if !function.has_closed_synchronous_flow() {
        return HashMap::new();
    }
    let scopes: HashMap<_, _> = function
        .scopes
        .iter()
        .map(|scope| (scope.scope, scope.locals.as_slice()))
        .collect();
    let checks: HashMap<_, _> = function
        .blocks
        .iter()
        .filter_map(|block| Some((block.id, bounds_on_edges(block, &scopes)?)))
        .collect();
    if checks.is_empty() {
        return HashMap::new();
    }
    let blocks: HashMap<_, _> = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect();
    let mut entries = HashMap::from([
        (function.entry, LocalBounds::new()),
        (function.failure, LocalBounds::new()),
    ]);
    let mut pending = VecDeque::from([function.entry, function.failure]);
    let mut proven = HashMap::new();
    while let Some(id) = pending.pop_front() {
        let block = blocks[&id];
        let mut locals = entries[&id].clone();
        for op in &block.operations {
            match &op.kind {
                OperationKind::DeclareLocal { name } | OperationKind::StoreLocal { name, .. } => {
                    locals.remove(name.as_str());
                }
                OperationKind::ExitScope { scope, .. } => {
                    for name in scopes[scope] {
                        locals.remove(name.as_str());
                    }
                }
                OperationKind::LoadLocal { name } => {
                    let value = op.result.as_ref().unwrap().id;
                    if let Some(&bounds) = locals.get(name.as_str()) {
                        proven.insert(value, bounds);
                    } else {
                        proven.remove(&value);
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Goto { release_scopes, .. } = &block.terminator {
            for scope in release_scopes {
                for name in scopes[scope] {
                    locals.remove(name.as_str());
                }
            }
        }
        for target in successors(&block.terminator) {
            let mut edge = locals.clone();
            if let Some((_, guards)) = checks
                .get(&id)
                .and_then(|edges| edges.iter().find(|(edge, _)| *edge == target))
            {
                for (&name, &bound) in guards {
                    edge.entry(name)
                        .and_modify(|known| *known = known.restrict(bound))
                        .or_insert(bound);
                }
            }
            match entries.entry(target) {
                Entry::Vacant(entry) => {
                    entry.insert(edge);
                    pending.push_back(target);
                }
                Entry::Occupied(mut entry) => {
                    let mut changed = false;
                    entry.get_mut().retain(|name, bounds| {
                        let Some(&incoming) = edge.get(name) else {
                            changed = true;
                            return false;
                        };
                        let joined = bounds.union(incoming);
                        changed |= *bounds != joined;
                        *bounds = joined;
                        true
                    });
                    if changed {
                        pending.push_back(target);
                    }
                }
            }
        }
    }
    proven
}

fn bounds_on_edges<'a>(
    block: &'a BasicBlock,
    scopes: &HashMap<SourceRange, &'a [String]>,
) -> Option<[(BlockId, LocalBounds<'a>); 2]> {
    let (then_target, else_target, operator, left, right) = comparison(block)?;
    let definitions: HashMap<_, _> = block
        .operations
        .iter()
        .enumerate()
        .filter_map(|(index, op)| Some((op.result.as_ref()?.id, (index, op))))
        .collect();
    let signed_word = |value| {
        definitions
            .get(&value)
            .is_some_and(|(_, op)| op.result.as_ref().unwrap().ty.scalar() == Some(AbiScalar::I64))
    };
    if !signed_word(left) || !signed_word(right) {
        return None;
    }
    let constant = |value| match definitions.get(&value).map(|(_, op)| &op.kind) {
        Some(OperationKind::Constant(ConstantValue::Int(word))) => Some(*word),
        _ => None,
    };
    let mut writes = HashMap::new();
    let mut aliases = HashMap::new();
    for (index, op) in block.operations.iter().enumerate() {
        match &op.kind {
            OperationKind::DeclareLocal { name } => {
                writes.insert(name.as_str(), (index, None));
            }
            OperationKind::StoreLocal { name, value } => {
                writes.insert(name.as_str(), (index, Some(*value)));
            }
            OperationKind::ExitScope { scope, .. } => {
                for name in scopes[scope] {
                    writes.insert(name.as_str(), (index, None));
                }
            }
            OperationKind::LoadLocal { name } => {
                if let Some((_, Some(value))) = writes.get(name.as_str()) {
                    aliases.insert(op.result.as_ref().unwrap().id, *value);
                }
            }
            _ => {}
        }
    }
    let edges = [(then_target, operator), (else_target, negate(operator))].map(|(target, op)| {
        let mut locals = LocalBounds::new();
        for (mut value, op, limit) in [(left, op, right), (right, reverse(op), left)] {
            let limit = constant(limit).map_or(Bounds::FULL, |value| Bounds {
                min: value,
                max: value,
            });
            let Some(mut bound) = Bounds::from_comparison(op, limit).filter(|b| *b != Bounds::FULL)
            else {
                continue;
            };
            // Follow same-block copies. Only locals that still hold the
            // observed value at the edge can inherit its range.
            for _ in 0..64 {
                let Some(&(index, op)) = definitions.get(&value).filter(|_| signed_word(value))
                else {
                    break;
                };
                match &op.kind {
                    OperationKind::LoadLocal { name } => {
                        if writes
                            .get(name.as_str())
                            .is_none_or(|(store, _)| *store < index)
                        {
                            locals
                                .entry(name.as_str())
                                .and_modify(|known| *known = known.restrict(bound))
                                .or_insert(bound);
                        }
                        let Some(&alias) = aliases.get(&value) else {
                            break;
                        };
                        value = alias;
                    }
                    OperationKind::Binary {
                        operator: BinaryOperator::Divide | BinaryOperator::Remainder,
                        left,
                        right,
                        ..
                    } if bound.min > 0 && constant(*right).is_some_and(|n| n > 0) => {
                        // A positive quotient or remainder with a positive
                        // divisor proves a positive dividend.
                        value = *left;
                        bound = Bounds {
                            min: 1,
                            ..Bounds::FULL
                        };
                    }
                    _ => break,
                }
            }
        }
        (target, locals)
    });
    edges
        .iter()
        .any(|(_, locals)| !locals.is_empty())
        .then_some(edges)
}
