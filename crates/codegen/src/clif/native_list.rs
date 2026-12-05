//! Direct reads from completed, typed Lists on the current Owner.
use super::{
    native_lookup,
    native_poll::{Poll, continue_unless},
};
use crate::data_schema::DataSchema;
use cranelift_codegen::ir::{
    Block, FuncRef, InstBuilder, MemFlagsData, StackSlot, Value, condcodes::IntCC, types,
};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::Type;
use rinzu_runtime::value::ValueType;

// Private AArch64 C layout, asserted in the runtime.
const KIND: i32 = 8;
const BUILDING: i32 = 40;
const TYPE: i32 = 72;
const COUNT: i32 = 80;
const HAS_VARIANT: i32 = 92;
const SLOTS: i32 = 96;
const SLOT_SHIFT: i64 = 4;
const COMPOSITE: i64 = 4;

pub(super) fn has_stable_elements(schema: &DataSchema, ty: &Type) -> bool {
    let Type::List(element) = ty else {
        return false;
    };
    // These representations stay valid while the list retains them. Native
    // handles and general Error slots still need their checked projection.
    matches!(
        schema
            .index(element)
            .ok()
            .and_then(|index| schema.value.ty(index).ok()),
        Some(
            ValueType::Unit
                | ValueType::Scalar(_)
                | ValueType::String
                | ValueType::Bytes(_)
                | ValueType::DynamicBytes
                | ValueType::State { .. }
                | ValueType::Record { .. }
                | ValueType::Enum { .. }
                | ValueType::List(_)
                | ValueType::Map { .. }
        )
    )
}

fn lookup(
    builder: &mut FunctionBuilder<'_>,
    data: Value,
    identity: Value,
    expected_type: Value,
    slow: Block,
) -> Value {
    let cache = native_lookup::cache(builder, data);
    let absent = builder.ins().icmp_imm_s(IntCC::Equal, cache, 0);
    continue_unless(builder, absent, slow);
    let (list, hit) = native_lookup::find(builder, cache, identity);
    let miss = builder.ins().icmp_imm_s(IntCC::Equal, hit, 0);
    continue_unless(builder, miss, slow);

    let flags = MemFlagsData::new().with_aligned();
    let kind = builder.ins().load(types::I32, flags, list, KIND);
    let building = builder.ins().load(types::I32, flags, list, BUILDING);
    let variant = builder.ins().load(types::I32, flags, list, HAS_VARIANT);
    let ty = builder.ins().load(types::I64, flags, list, TYPE);
    let kind = builder.ins().bxor_imm_s(kind, COMPOSITE);
    let bad_layout = builder.ins().bor(kind, building);
    let bad_layout = builder.ins().bor(bad_layout, variant);
    let bad_layout = builder.ins().uextend(types::I64, bad_layout);
    let different_type = builder.ins().bxor(ty, expected_type);
    let invalid = builder.ins().bor(bad_layout, different_type);
    continue_unless(builder, invalid, slow);
    list
}

fn count(builder: &mut FunctionBuilder<'_>, list: Value) -> Value {
    builder
        .ins()
        .load(types::I64, MemFlagsData::new().with_aligned(), list, COUNT)
}

fn element(builder: &mut FunctionBuilder<'_>, list: Value, index: Value) -> Value {
    // A completed List owns the typed slots. A valid index addresses one
    // allocated slot, and no calls or collection intervene before the read.
    let flags = MemFlagsData::new().with_aligned();
    let slots = builder.ins().load(types::I64, flags, list, SLOTS);
    let offset = builder.ins().ishl_imm_s(index, SLOT_SHIFT);
    let slot = builder.ins().iadd(slots, offset);
    builder.ins().load(types::I64, flags, slot, 0)
}

fn checked_element(
    builder: &mut FunctionBuilder<'_>,
    list: Value,
    index: Value,
    proven: bool,
    slow: Block,
) -> Value {
    if !proven {
        let count = count(builder, list);
        let outside = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index, count);
        continue_unless(builder, outside, slow);
    }
    element(builder, list, index)
}

pub(super) fn inline_element(
    builder: &mut FunctionBuilder<'_>,
    poll: Poll,
    operands: [Value; 2],
    expected_type: Value,
    proven: bool,
    slow: Block,
) -> Value {
    let [identity, index] = operands;
    let list = lookup(builder, poll.data, identity, expected_type, slow);
    checked_element(builder, list, index, proven, slow)
}

pub(super) fn read(
    builder: &mut FunctionBuilder<'_>,
    data: Value,
    identity: Value,
    expected_type: Value,
    index: Option<(Value, bool)>,
    slow_entry: FuncRef,
    slow_arguments: &[Value],
) -> Value {
    let slow = builder.create_block();
    builder.set_cold_block(slow);
    let done = builder.create_block();
    let result = builder.append_block_param(done, types::I64);
    let list = lookup(builder, data, identity, expected_type, slow);
    let value = if let Some((index, proven)) = index {
        checked_element(builder, list, index, proven, slow)
    } else {
        count(builder, list)
    };
    builder.ins().jump(done, &[value.into()]);

    builder.switch_to_block(slow);
    builder.seal_block(slow);
    let call = builder.ins().call(slow_entry, slow_arguments);
    let value = builder.inst_results(call)[0];
    builder.ins().jump(done, &[value.into()]);
    builder.switch_to_block(done);
    builder.seal_block(done);
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn get_option(
    builder: &mut FunctionBuilder<'_>,
    poll: Poll,
    roots: Option<(Value, Value)>,
    pending_clear: bool,
    reset_origin: bool,
    expected_type: Value,
    operands: &[Value],
    slow_entry: FuncRef,
    slow_arguments: &[Value],
    payload_slot: StackSlot,
) -> (Value, Value) {
    let slow = builder.create_block();
    builder.set_cold_block(slow);
    let done = builder.create_block();
    let tag = builder.append_block_param(done, types::I64);
    let payload = builder.append_block_param(done, types::I64);
    let zero = builder.ins().iconst(types::I64, 0);
    let next = poll.guard(builder, slow, pending_clear);
    let list = lookup(builder, poll.data, operands[0], expected_type, slow);
    let count = count(builder, list);
    if let Some((frame, count)) = roots {
        poll.publish_stored_roots(builder, frame, count, slow);
    }
    poll.finish(builder, next);
    poll.begin_option(builder, reset_origin, 1);

    let present = builder.create_block();
    let valid = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, operands[1], count);
    builder
        .ins()
        .brif(valid, present, &[], done, &[zero.into(), zero.into()]);
    builder.switch_to_block(present);
    builder.seal_block(present);
    let word = element(builder, list, operands[1]);
    let one = builder.ins().iconst(types::I64, 1);
    builder.ins().jump(done, &[one.into(), word.into()]);

    builder.switch_to_block(slow);
    builder.seal_block(slow);
    builder.ins().stack_store(types::I64, zero, payload_slot, 0);
    let call = builder.ins().call(slow_entry, slow_arguments);
    let slow_tag = builder.inst_results(call)[0];
    let word = builder
        .ins()
        .stack_load(types::I64, types::I64, payload_slot, 0);
    builder.ins().jump(done, &[slow_tag.into(), word.into()]);
    builder.switch_to_block(done);
    builder.seal_block(done);
    (tag, payload)
}
