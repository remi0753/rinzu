//! Native arithmetic on the canonical numeric words used by the managed ABI.
use super::native_abi;
use cranelift_codegen::ir::{
    InstBuilder, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::DataOperation;
use rinzu_runtime::scalar::{Arithmetic, ScalarKind};

fn canonical(builder: &mut FunctionBuilder<'_>, kind: ScalarKind, word: Value) -> Value {
    let ty = match kind.width() {
        8 => types::I8,
        16 => types::I16,
        32 => types::I32,
        64 => return word,
        _ => unreachable!("integer scalar width"),
    };
    let narrow = builder.ins().ireduce(ty, word);
    if kind.signed() {
        builder.ins().sextend(types::I64, narrow)
    } else {
        builder.ins().uextend(types::I64, narrow)
    }
}

pub(super) fn arithmetic(
    builder: &mut FunctionBuilder<'_>,
    kind: ScalarKind,
    operation: Arithmetic,
    left: Value,
    right: Value,
    check_overflow: bool,
) -> (Value, Option<Value>) {
    use Arithmetic::*;
    if matches!(operation, Divide | Remainder) {
        let zero = builder.ins().icmp_imm_s(IntCC::Equal, right, 0);
        let invalid = if kind.signed() {
            let min = i64::MIN >> (64 - kind.width());
            let at_min = builder.ins().icmp_imm_s(IntCC::Equal, left, min);
            let neg_one = builder.ins().icmp_imm_s(IntCC::Equal, right, -1);
            let overflow = builder.ins().band(at_min, neg_one);
            builder.ins().bor(zero, overflow)
        } else {
            zero
        };
        // Cranelift division can trap. Leave failed arithmetic to the
        // language runtime, which reports the source and runs cleanup.
        let one = builder.ins().iconst(types::I64, 1);
        let safe = builder.ins().select(invalid, one, right);
        let value = match (operation, kind.signed()) {
            (Divide, true) => builder.ins().sdiv(left, safe),
            (Divide, false) => builder.ins().udiv(left, safe),
            (Remainder, true) => builder.ins().srem(left, safe),
            (Remainder, false) => builder.ins().urem(left, safe),
            _ => unreachable!(),
        };
        return (value, Some(invalid));
    }

    if check_overflow && kind.width() == 64 {
        let (value, overflow) = match (operation, kind.signed()) {
            (Negate, true) => builder.ins().ssub_overflow(right, left),
            (Add, true) => builder.ins().sadd_overflow(left, right),
            (Subtract, true) => builder.ins().ssub_overflow(left, right),
            (Multiply, true) => builder.ins().smul_overflow(left, right),
            (Add, false) => builder.ins().uadd_overflow(left, right),
            (Subtract, false) => builder.ins().usub_overflow(left, right),
            (Multiply, false) => builder.ins().umul_overflow(left, right),
            _ => unreachable!("checked scalar arithmetic"),
        };
        return (value, Some(overflow));
    }

    // The widest narrow operands are 32-bit. Their full product fits in a
    // 64-bit word, so comparing it with the canonical result detects overflow.
    let word = match operation {
        Negate => builder.ins().ineg(left),
        Add => builder.ins().iadd(left, right),
        Subtract => builder.ins().isub(left, right),
        Multiply => builder.ins().imul(left, right),
        _ => unreachable!("integer arithmetic with a wrapping instruction"),
    };
    let value = canonical(builder, kind, word);
    let overflow = check_overflow.then(|| builder.ins().icmp(IntCC::NotEqual, value, word));
    (value, overflow)
}

pub(super) fn bitwise(
    builder: &mut FunctionBuilder<'_>,
    kind: ScalarKind,
    operation: DataOperation,
    left: Value,
    right: Value,
) -> Value {
    use DataOperation::*;
    // Boolean combinations of canonical integer words preserve their extension.
    match operation {
        BitAnd => builder.ins().band(left, right),
        BitOr => builder.ins().bor(left, right),
        BitXor => builder.ins().bxor(left, right),
        BitNot if kind.signed() || kind.width() == 64 => builder.ins().bnot(left),
        BitNot => {
            let word = builder.ins().bnot(left);
            canonical(builder, kind, word)
        }
        WrappingAdd => arithmetic(builder, kind, Arithmetic::Add, left, right, false).0,
        WrappingSub => arithmetic(builder, kind, Arithmetic::Subtract, left, right, false).0,
        WrappingMul => arithmetic(builder, kind, Arithmetic::Multiply, left, right, false).0,
        _ => unreachable!("infallible integer intrinsic"),
    }
}

pub(super) fn checked_intrinsic(
    builder: &mut FunctionBuilder<'_>,
    kind: ScalarKind,
    operation: DataOperation,
    left: Value,
    right: Value,
) -> Option<(Value, Value)> {
    use DataOperation::*;
    let operation = match operation {
        CheckedAdd => Arithmetic::Add,
        CheckedSub => Arithmetic::Subtract,
        CheckedMul => Arithmetic::Multiply,
        ShiftLeft | ShiftRight => {
            let invalid = builder.ins().icmp_imm_s(
                IntCC::UnsignedGreaterThanOrEqual,
                right,
                i64::from(kind.width()),
            );
            let word = match (operation, kind.signed()) {
                (ShiftLeft, _) => builder.ins().ishl(left, right),
                (ShiftRight, true) => builder.ins().sshr(left, right),
                _ => builder.ins().ushr(left, right),
            };
            return Some((canonical(builder, kind, word), invalid));
        }
        _ => return None,
    };
    let (value, overflow) = arithmetic(builder, kind, operation, left, right, true);
    Some((value, overflow.expect("checked integer intrinsic")))
}

/// Successfully converting an integer to a different integer type keeps its
/// canonical word. Only bounds the source type can exceed need a check.
fn conversion_fault(
    builder: &mut FunctionBuilder<'_>,
    source: ScalarKind,
    target: ScalarKind,
    operand: Value,
) -> Option<Value> {
    let (source_min, source_max) = source.bounds().expect("integer source");
    let (target_min, target_max) = target.bounds().expect("integer target");
    let below = (source_min < target_min).then(|| {
        builder
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, operand, target_min as i64)
    });
    let above = (source_max > target_max).then(|| {
        let cc = if source.signed() {
            IntCC::SignedGreaterThan
        } else {
            IntCC::UnsignedGreaterThan
        };
        builder.ins().icmp_imm_s(cc, operand, target_max as i64)
    });
    match (below, above) {
        (Some(below), Some(above)) => Some(builder.ins().bor(below, above)),
        (below, above) => below.or(above),
    }
}

pub(super) fn convert(
    builder: &mut FunctionBuilder<'_>,
    source: ScalarKind,
    target: ScalarKind,
    operand: Value,
) -> (Value, Option<Value>) {
    use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
    if source == target {
        return (operand, None);
    }
    if source.integer() {
        if target.integer() {
            return (operand, conversion_fault(builder, source, target, operand));
        }
        let ty = if target == ScalarKind::F32 {
            types::F32
        } else {
            types::F64
        };
        // Convert straight to the target precision, including binary32.
        let converted = if source.signed() {
            builder.ins().fcvt_from_sint(ty, operand)
        } else {
            builder.ins().fcvt_from_uint(ty, operand)
        };
        return (native_abi::encode_float(builder, converted), None);
    }

    let ty = if source == ScalarKind::F32 {
        types::F32
    } else {
        types::F64
    };
    let floating = native_abi::decode_float(builder, ty, operand);
    if target.integer() {
        let value = if ty == types::F32 {
            builder.ins().fpromote(types::F64, floating)
        } else {
            floating
        };
        let (minimum, maximum) = target.bounds().expect("integer target");
        let lower = builder.ins().f64const(Ieee64::with_float(minimum as f64));
        let upper = builder
            .ins()
            .f64const(Ieee64::with_float((maximum + 1) as f64));
        let above = builder
            .ins()
            .fcmp(FloatCC::GreaterThanOrEqual, value, lower);
        let below = builder.ins().fcmp(FloatCC::LessThan, value, upper);
        let in_range = builder.ins().band(above, below);
        // Round-trip the integer to check exactness without a libm trunc call
        // on baseline x86-64. The bounds also reject saturation at an upper
        // endpoint that rounds back to the original float.
        let (word, whole) = if target.signed() || target.width() < 64 {
            let word = builder.ins().fcvt_to_sint_sat(types::I64, value);
            (word, builder.ins().fcvt_from_sint(types::F64, word))
        } else {
            let word = builder.ins().fcvt_to_uint_sat(types::I64, value);
            (word, builder.ins().fcvt_from_uint(types::F64, word))
        };
        let integral = builder.ins().fcmp(FloatCC::Equal, value, whole);
        let valid = builder.ins().band(in_range, integral);
        let invalid = builder.ins().icmp_imm_s(IntCC::Equal, valid, 0);
        return (word, Some(invalid));
    }
    if target == ScalarKind::F64 {
        let promoted = builder.ins().fpromote(types::F64, floating);
        return (native_abi::encode_float(builder, promoted), None);
    }
    let demoted = builder.ins().fdemote(types::F32, floating);
    let source_magnitude = builder.ins().fabs(floating);
    let result_magnitude = builder.ins().fabs(demoted);
    let infinity64 = builder.ins().f64const(Ieee64::with_float(f64::INFINITY));
    let infinity32 = builder.ins().f32const(Ieee32::with_float(f32::INFINITY));
    let finite = builder
        .ins()
        .fcmp(FloatCC::LessThan, source_magnitude, infinity64);
    let infinite = builder
        .ins()
        .fcmp(FloatCC::Equal, result_magnitude, infinity32);
    let overflow = builder.ins().band(finite, infinite);
    (native_abi::encode_float(builder, demoted), Some(overflow))
}
