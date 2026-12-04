//! Weak identity lookup shared by native operations on the current Owner.
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;

// Private AArch64 C layout, asserted in the runtime.
const CACHE: i32 = 232;
const CACHE_MASK: i64 = 4095;
const ENTRY_SHIFT: i64 = 4;
const ENTRY_VALUE: i32 = 8;

pub(super) fn cache(builder: &mut FunctionBuilder<'_>, data: Value) -> Value {
    builder
        .ins()
        .load(types::I64, MemFlagsData::trusted(), data, CACHE)
}

/// The table must be present. A hit certifies liveness until the next runtime call.
pub(super) fn find(
    builder: &mut FunctionBuilder<'_>,
    cache: Value,
    identity: Value,
) -> (Value, Value) {
    let index = builder.ins().band_imm_s(identity, CACHE_MASK);
    let offset = builder.ins().ishl_imm_s(index, ENTRY_SHIFT);
    let entry = builder.ins().iadd(cache, offset);
    let flags = MemFlagsData::new().with_aligned();
    let tag = builder.ins().load(types::I64, flags, entry, 0);
    let value = builder.ins().load(types::I64, flags, entry, ENTRY_VALUE);
    let hit = builder.ins().icmp(IntCC::Equal, tag, identity);
    let live = builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
    (value, builder.ins().band(hit, live))
}
