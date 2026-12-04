//! Conservative bounds for successful Int expressions used in native lowering.
use std::collections::{HashMap, HashSet, VecDeque, hash_map::Entry};

use rinzu_compiler::{
    AbiScalar, BasicBlock, BinaryOperator, BlockId, ConstantValue, DataOperation, IrFunction,
    OperationKind, Terminator, UnaryOperator, ValueId,
};

#[derive(Clone, Copy)]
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
    nonnegative_loads: HashSet<ValueId>,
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
            nonnegative_loads: guarded_nonnegative_loads(function),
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
            bounds.min = bounds.min.min(assigned.min);
            bounds.max = bounds.max.max(assigned.max);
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
                kind: DataOperation::BytesLength,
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
        let result = if self.nonnegative_loads.contains(&id) {
            Bounds {
                min: result.min.max(0),
                max: result.max.max(0),
            }
        } else {
            result
        };
        self.bounds.insert(id, result);
        result
    }
}

fn guarded_nonnegative_loads(function: &IrFunction) -> HashSet<ValueId> {
    if !function.has_closed_synchronous_flow() {
        return HashSet::new();
    }
    let checks: HashMap<_, _> = function
        .blocks
        .iter()
        .filter_map(|block| Some((block.id, positive_on_edge(block)?)))
        .collect();
    if checks.is_empty() {
        return HashSet::new();
    }
    let blocks: HashMap<_, _> = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect();
    let mut entries = HashMap::from([
        (function.entry, HashSet::new()),
        (function.failure, HashSet::new()),
    ]);
    let mut pending = VecDeque::from([function.entry, function.failure]);
    let mut proven = HashSet::new();
    while let Some(id) = pending.pop_front() {
        let block = blocks[&id];
        let mut locals = entries[&id].clone();
        for op in &block.operations {
            match &op.kind {
                OperationKind::DeclareLocal { name } | OperationKind::StoreLocal { name, .. } => {
                    locals.remove(name.as_str());
                }
                OperationKind::LoadLocal { name } => {
                    let value = op.result.as_ref().unwrap().id;
                    if locals.contains(name.as_str()) {
                        proven.insert(value);
                    } else {
                        proven.remove(&value);
                    }
                }
                _ => {}
            }
        }
        let successors = match &block.terminator {
            Terminator::Goto { target, .. } => vec![*target],
            Terminator::Branch {
                then_target,
                else_target,
                ..
            } => vec![*then_target, *else_target],
            Terminator::Switch { cases, .. } => cases.iter().map(|(_, target)| *target).collect(),
            _ => continue,
        };
        for target in successors {
            let mut edge = locals.clone();
            if let Some((guarded, positive)) = checks.get(&id)
                && target == *guarded
            {
                edge.extend(positive.iter().copied());
            }
            match entries.entry(target) {
                Entry::Vacant(entry) => {
                    entry.insert(edge);
                    pending.push_back(target);
                }
                Entry::Occupied(mut entry) => {
                    let known = entry.get_mut();
                    let previous = known.len();
                    known.retain(|name| edge.contains(name));
                    if known.len() != previous {
                        pending.push_back(target);
                    }
                }
            }
        }
    }
    proven
}

fn positive_on_edge(block: &BasicBlock) -> Option<(BlockId, HashSet<&str>)> {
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
    let definitions: HashMap<_, _> = block
        .operations
        .iter()
        .enumerate()
        .filter_map(|(index, op)| Some((op.result.as_ref()?.id, (index, op))))
        .collect();
    let (_, compare) = definitions.get(&condition)?;
    let OperationKind::Binary {
        operator,
        left,
        right,
        ..
    } = compare.kind
    else {
        return None;
    };
    let (_, constant) = definitions.get(&right)?;
    let OperationKind::Constant(ConstantValue::Int(limit)) = constant.kind else {
        return None;
    };
    // Along this edge the comparison's left operand is strictly positive.
    // In particular, a zero quotient or remainder says nothing about sign.
    let target = match operator {
        Equal | GreaterEqual if limit > 0 => then_target,
        Greater if limit >= 0 => then_target,
        NotEqual | Less if limit > 0 => else_target,
        LessEqual if limit >= 0 => else_target,
        _ => return None,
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
            OperationKind::LoadLocal { name } => {
                if let Some((_, Some(value))) = writes.get(name.as_str()) {
                    aliases.insert(op.result.as_ref().unwrap().id, *value);
                }
            }
            _ => {}
        }
    }
    let mut names = HashSet::new();
    let mut value = left;
    // Descend through same-block SSA definitions and the stores that
    // reached each load. A positive signed / or % with a positive divisor
    // proves a positive dividend. Track a local only if it still holds
    // the bits that the test observed.
    for _ in 0..64 {
        let Some(&(index, op)) = definitions.get(&value) else {
            break;
        };
        if op.result.as_ref().unwrap().ty.scalar() != Some(AbiScalar::I64) {
            break;
        }
        match &op.kind {
            OperationKind::LoadLocal { name } => {
                if writes.get(name.as_str()).is_none_or(|(store, _)| *store < index) {
                    names.insert(name.as_str());
                }
                let Some(&alias) = aliases.get(&value) else { break };
                value = alias;
            }
            OperationKind::Binary { operator: Divide | Remainder, left, right, .. }
                if definitions.get(right).is_some_and(|(_, divisor)| {
                    matches!(divisor.kind, OperationKind::Constant(ConstantValue::Int(n)) if n > 0)
                }) =>
            {
                value = *left;
            }
            _ => break,
        }
    }
    (!names.is_empty()).then_some((target, names))
}
