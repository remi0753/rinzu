//! Conservative bounds for successful Int expressions used in native lowering.
use std::collections::HashMap;

use rinzu_compiler::{
    AbiScalar, BinaryOperator, ConstantValue, IrFunction, OperationKind, ValueId,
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

    fn from_wide(min: i128, max: i128) -> Option<Self> {
        Some(Self {
            min: i64::try_from(min).ok()?,
            max: i64::try_from(max).ok()?,
        })
    }

    fn arithmetic(self, operator: BinaryOperator, right: Self) -> Option<Self> {
        let a = i128::from(self.min);
        let b = i128::from(self.max);
        let c = i128::from(right.min);
        let d = i128::from(right.max);
        match operator {
            BinaryOperator::Add => Self::from_wide(a + c, b + d),
            BinaryOperator::Subtract => Self::from_wide(a - d, b - c),
            BinaryOperator::Multiply => {
                let products = [a * c, a * d, b * c, b * d];
                Self::from_wide(*products.iter().min()?, *products.iter().max()?)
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
        self.arithmetic(operator, right).unwrap_or(Self::FULL)
    }
}

pub(super) struct IntegerRanges<'a> {
    definitions: HashMap<ValueId, &'a OperationKind>,
    single_store: HashMap<&'a str, Option<ValueId>>,
    bounds: HashMap<ValueId, Bounds>,
}

impl<'a> IntegerRanges<'a> {
    pub(super) fn new(function: &'a IrFunction) -> Self {
        let mut definitions = HashMap::new();
        let mut single_store = HashMap::new();
        for op in function.blocks.iter().flat_map(|block| &block.operations) {
            if let Some(result) = &op.result
                && result.ty.scalar() == Some(AbiScalar::I64)
            {
                definitions.insert(result.id, &op.kind);
            }
            if let OperationKind::StoreLocal { name, value } = &op.kind {
                single_store
                    .entry(name.as_str())
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(*value));
            }
        }
        Self {
            definitions,
            single_store,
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
            .is_some()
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
            Some(OperationKind::LoadLocal { name }) => {
                if let Some(&Some(value)) = self.single_store.get(name.as_str()) {
                    let bounds = self.get(value, remaining);
                    // A declaration can initialize a word before the store.
                    Bounds {
                        min: bounds.min.min(0),
                        max: bounds.max.max(0),
                    }
                } else {
                    Bounds::FULL
                }
            }
            _ => Bounds::FULL,
        };
        self.bounds.insert(id, result);
        result
    }
}
