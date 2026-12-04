//! Conservative bounds for successful Int expressions used in native lowering.
use std::collections::{HashMap, HashSet};

use rinzu_compiler::{
    AbiScalar, BinaryOperator, ConstantValue, DataOperation, IrFunction, OperationKind, ValueId,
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
    index_options: HashSet<ValueId>,
    local_bounds: HashMap<&'a str, Bounds>,
    bounds: HashMap<ValueId, Bounds>,
}

impl<'a> IntegerRanges<'a> {
    pub(super) fn new(function: &'a IrFunction) -> Self {
        let mut definitions = HashMap::new();
        let mut stores = HashMap::<_, Vec<_>>::new();
        let mut index_options = HashSet::new();
        for op in function.blocks.iter().flat_map(|block| &block.operations) {
            if let Some(result) = &op.result {
                if result.ty.scalar() == Some(AbiScalar::I64) {
                    definitions.insert(result.id, &op.kind);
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
            index_options,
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
            }) if self.index_options.contains(operand) => Bounds::NONNEGATIVE,
            _ => Bounds::FULL,
        };
        self.bounds.insert(id, result);
        result
    }
}
