//! Native immediate Option for a completed Map with a cached sequence key.
use super::{
    native_lookup,
    native_poll::{Poll, continue_unless},
};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlagsData, StackSlot, Value, condcodes::IntCC, types,
};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::Type;

// Private AArch64 C layout, asserted in the runtime.
const VALUE_KIND: i32 = 8;
const SEQUENCE_MAP_IDENTITY: i32 = 80;
const SEQUENCE_MAP_SLOT: i32 = 88;
const MAP_SLOTS: i32 = 96;
const SLOT_SIZE: i32 = 16;
const STRING_KIND: i64 = 1;
const BYTES_KIND: i64 = 3;

pub(super) fn sequence_kind(arguments: &[Type]) -> Option<i64> {
    match arguments.get(1)? {
        Type::String => Some(STRING_KIND),
        Type::Bytes | Type::FixedBytes(_) => Some(BYTES_KIND),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn get(
    builder: &mut FunctionBuilder<'_>,
    poll: Poll,
    roots: Option<(Value, Value)>,
    pending_clear: bool,
    reset_origin: bool,
    operand: &[Value],
    key_kind: i64,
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
    let cache = native_lookup::cache(builder, poll.data);
    let absent = builder.ins().icmp_imm_s(IntCC::Equal, cache, 0);
    continue_unless(builder, absent, slow);
    let (key, key_hit) = native_lookup::find(builder, cache, operand[1]);
    let (map, map_hit) = native_lookup::find(builder, cache, operand[0]);
    let hit = builder.ins().band(key_hit, map_hit);
    let miss = builder.ins().icmp_imm_s(IntCC::Equal, hit, 0);
    continue_unless(builder, miss, slow);

    let flags = MemFlagsData::new().with_aligned();
    let kind = builder.ins().load(types::I32, flags, key, VALUE_KIND);
    let cached = builder
        .ins()
        .load(types::I64, flags, key, SEQUENCE_MAP_IDENTITY);
    let wrong_kind = builder.ins().icmp_imm_s(IntCC::NotEqual, kind, key_kind);
    let wrong_map = builder.ins().icmp(IntCC::NotEqual, cached, operand[0]);
    let miss = builder.ins().bor(wrong_kind, wrong_map);
    continue_unless(builder, miss, slow);

    // The memo was installed by a checked probe of this exact immutable Map.
    // An offset remains valid if GC moved the slots, and the Map keeps every
    // typed child alive. No pointer into the Map is retained after this read.
    let offset = builder
        .ins()
        .load(types::I64, flags, key, SEQUENCE_MAP_SLOT);
    if let Some((frame, count)) = roots {
        poll.publish_stored_roots(builder, frame, count, slow);
    }
    poll.finish(builder, next);
    poll.begin_option(builder, reset_origin, 1);

    let found = builder.create_block();
    let missing = builder.ins().icmp_imm_s(IntCC::Equal, offset, -1);
    builder
        .ins()
        .brif(missing, done, &[zero.into(), zero.into()], found, &[]);
    builder.switch_to_block(found);
    builder.seal_block(found);
    let slots = builder.ins().load(types::I64, flags, map, MAP_SLOTS);
    let index = builder
        .ins()
        .ishl_imm_s(offset, i64::from(SLOT_SIZE.trailing_zeros()));
    let element = builder.ins().iadd(slots, index);
    let value = builder.ins().load(types::I64, flags, element, SLOT_SIZE);
    let one = builder.ins().iconst(types::I64, 1);
    builder.ins().jump(done, &[one.into(), value.into()]);

    builder.switch_to_block(slow);
    builder.seal_block(slow);
    builder.ins().stack_store(types::I64, zero, payload_slot, 0);
    let call = builder.ins().call(slow_entry, slow_arguments);
    let slow_tag = builder.inst_results(call)[0];
    let value = builder
        .ins()
        .stack_load(types::I64, types::I64, payload_slot, 0);
    builder.ins().jump(done, &[slow_tag.into(), value.into()]);
    builder.switch_to_block(done);
    builder.seal_block(done);
    (tag, payload)
}
