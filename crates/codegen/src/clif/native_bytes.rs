//! Read a verified ByteArray without calling C on a weak-cache hit.
use super::{
    native_lookup,
    native_poll::{Poll, continue_unless},
};
use cranelift_codegen::ir::{
    Block, Endianness, FuncRef, InstBuilder, MemFlagsData, StackSlot, Value, condcodes::IntCC,
    types,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::{DataOperation, Type};

// Private C layout, asserted in the runtime.
const VALUE_KIND: i32 = 8;
const VALUE_LENGTH: i32 = 32;
const VALUE_BYTES: i32 = 48;
const BYTES_KIND: i64 = 3;
const SLICE_CACHE: i32 = 336;
const SLICE_MASK: i64 = 4095;
const SLICE_PROBES: i64 = 4;
const SLICE_WORD_ROTATION: i64 = 31;
const SLICE_WORD_MIX: i64 = 0x9e3779b185ebca87u64 as i64;
const SLICE_ENTRY_SHIFT: i64 = 5;
const SLICE_TAIL: i32 = 8;
const SLICE_LENGTH: i32 = 16;
const SLICE_VALUE: i32 = 24;

pub(super) enum Query {
    Read(cranelift_codegen::ir::Type),
    Find(bool),
}

impl Query {
    pub(super) fn for_operation(kind: DataOperation, argument_types: &[Type]) -> Option<Self> {
        match (kind, argument_types) {
            (DataOperation::BytesGet, [Type::Bytes, Type::Int]) => Some(Self::Read(types::I8)),
            (DataOperation::BytesReadInt64LE, [Type::Bytes, Type::Int]) => {
                Some(Self::Read(types::I64))
            }
            (DataOperation::BytesFindAny, [Type::Bytes, Type::Bytes, Type::Int]) => {
                Some(Self::Find(true))
            }
            (DataOperation::BytesFindNotAny, [Type::Bytes, Type::Bytes, Type::Int]) => {
                Some(Self::Find(false))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        poll: Poll,
        pending_clear: bool,
        reset_origin: bool,
        operand: &[Value],
        slow_entry: FuncRef,
        slow_arguments: &[Value],
        slow_payload: StackSlot,
    ) -> (Value, Value) {
        let slow = builder.create_block();
        builder.set_cold_block(slow);
        let done = builder.create_block();
        let tag = builder.append_block_param(done, types::I64);
        let payload = builder.append_block_param(done, types::I64);
        let next_poll = poll.guard(builder, slow, pending_clear);

        // No raw pointer survives the slow branch, which can move payloads.
        let cache = native_lookup::cache(builder, poll.data);
        let cached = builder.create_block();
        builder.ins().brif(cache, cached, &[], slow, &[]);
        builder.switch_to_block(cached);
        builder.seal_block(cached);

        let flags = MemFlagsData::new().with_aligned();
        let (input, mut hit) = native_lookup::find(builder, cache, operand[0]);
        let set = if matches!(self, Self::Find(_)) {
            let (set, set_hit) = native_lookup::find(builder, cache, operand[1]);
            hit = builder.ins().band(hit, set_hit);
            Some(set)
        } else {
            None
        };
        let metadata = builder.create_block();
        builder.ins().brif(hit, metadata, &[], slow, &[]);
        builder.switch_to_block(metadata);
        builder.seal_block(metadata);

        let length = builder.ins().load(types::I64, flags, input, VALUE_LENGTH);
        let valid_length = builder
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, length, 0);
        let byte_array = is_byte_array(builder, input);
        let mut supported = builder.ins().band(byte_array, valid_length);
        if let Some(set) = set {
            let length = builder.ins().load(types::I64, flags, set, VALUE_LENGTH);
            let singleton = builder.ins().icmp_imm_s(IntCC::Equal, length, 1);
            let byte_array = is_byte_array(builder, set);
            let valid_set = builder.ins().band(byte_array, singleton);
            supported = builder.ins().band(supported, valid_set);
        }
        let access = builder.create_block();
        builder.ins().brif(supported, access, &[], slow, &[]);
        builder.switch_to_block(access);
        builder.seal_block(access);
        let source = builder.ins().load(types::I64, flags, input, VALUE_BYTES);
        let needle = set.map(|set| builder.ins().load(types::I64, flags, set, VALUE_BYTES));

        // Every slow edge above must be side-effect free. The C helper then
        // performs the original publication, poll and operation exactly once.
        poll.finish(builder, next_poll);
        poll.begin_option(builder, reset_origin, 1);
        match self {
            Self::Read(size) => read(builder, done, source, length, operand[1], size),
            Self::Find(in_set) => find(
                builder,
                done,
                source,
                length,
                operand[2],
                needle.unwrap(),
                in_set,
            ),
        }

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().stack_store(types::I64, zero, slow_payload, 0);
        let call = builder.ins().call(slow_entry, slow_arguments);
        let slow_tag = builder.inst_results(call)[0];
        let value = builder
            .ins()
            .stack_load(types::I64, types::I64, slow_payload, 0);
        builder.ins().jump(done, &[slow_tag.into(), value.into()]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        (tag, payload)
    }
}

/// Return an immutable short slice only after the existing weak cache certifies
/// every byte. The normal helper performs the full operation on any miss.
pub(super) fn lower_slice(
    builder: &mut FunctionBuilder<'_>,
    poll: Poll,
    pending_clear: bool,
    reset_origin: bool,
    operand: &[Value],
    slow_entry: FuncRef,
    slow_arguments: &[Value],
) -> Value {
    let slow = builder.create_block();
    builder.set_cold_block(slow);
    let done = builder.create_block();
    let result = builder.append_block_param(done, types::I64);
    let next = poll.guard(builder, slow, pending_clear);
    let trusted = MemFlagsData::trusted();
    let cache = native_lookup::cache(builder, poll.data);
    let slices = builder
        .ins()
        .load(types::I64, trusted, poll.data, SLICE_CACHE);
    let absent = builder.ins().icmp_imm_s(IntCC::Equal, cache, 0);
    continue_unless(builder, absent, slow);
    let absent = builder.ins().icmp_imm_s(IntCC::Equal, slices, 0);
    continue_unless(builder, absent, slow);
    let (input, hit) = native_lookup::find(builder, cache, operand[0]);
    let absent = builder.ins().icmp_imm_s(IntCC::Equal, hit, 0);
    continue_unless(builder, absent, slow);
    let aligned = MemFlagsData::new().with_aligned();
    let total = builder.ins().load(types::I64, aligned, input, VALUE_LENGTH);
    let kind = builder.ins().load(types::I32, aligned, input, VALUE_KIND);
    let wrong_kind = builder.ins().icmp_imm_s(IntCC::NotEqual, kind, BYTES_KIND);
    continue_unless(builder, wrong_kind, slow);
    let oversize = builder.ins().icmp_imm_s(IntCC::SignedLessThan, total, 0);
    continue_unless(builder, oversize, slow);
    let start = operand[1];
    let end = operand[2];
    let backwards = builder.ins().icmp(IntCC::UnsignedGreaterThan, start, end);
    continue_unless(builder, backwards, slow);
    let past_end = builder.ins().icmp(IntCC::UnsignedGreaterThan, end, total);
    continue_unless(builder, past_end, slow);
    let length = builder.ins().isub(end, start);
    let whole = builder.ins().icmp(IntCC::Equal, length, total);
    continue_unless(builder, whole, slow);
    let excess = builder.ins().iadd_imm_s(length, -8);
    let unsupported = builder
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThan, excess, 8);
    continue_unless(builder, unsupported, slow);

    // The checked first and final eight-byte words cover the whole slice.
    let source = builder.ins().load(types::I64, aligned, input, VALUE_BYTES);
    let first_address = builder.ins().iadd(source, start);
    let end_address = builder.ins().iadd(source, end);
    let unaligned = MemFlagsData::new().with_endianness(Endianness::Little);
    let first = builder.ins().load(types::I64, unaligned, first_address, 0);
    let last = builder.ins().load(types::I64, unaligned, end_address, -8);
    let high = builder.ins().ishl_imm_s(last, SLICE_WORD_ROTATION);
    let low = builder.ins().ushr_imm_s(last, 64 - SLICE_WORD_ROTATION);
    let rotated = builder.ins().bor(high, low);
    let mixed = builder.ins().bxor(first, rotated);
    let mixed = builder.ins().bxor(mixed, length);
    let mixed = builder.ins().imul_imm_s(mixed, SLICE_WORD_MIX);
    let base = builder
        .ins()
        .ushr_imm_s(mixed, i64::from(SLICE_MASK.leading_zeros()));

    let probe = builder.create_block();
    let number = builder.append_block_param(probe, types::I64);
    let zero = builder.ins().iconst(types::I64, 0);
    builder.ins().jump(probe, &[zero.into()]);
    builder.switch_to_block(probe);
    let index = builder.ins().iadd(base, number);
    let index = builder.ins().band_imm_s(index, SLICE_MASK);
    let offset = builder.ins().ishl_imm_s(index, SLICE_ENTRY_SHIFT);
    let entry = builder.ins().iadd(slices, offset);
    let key = builder.ins().load(types::I64, aligned, entry, 0);
    let tail = builder.ins().load(types::I64, aligned, entry, SLICE_TAIL);
    let size = builder.ins().load(types::I64, aligned, entry, SLICE_LENGTH);
    let first_diff = builder.ins().bxor(key, first);
    let last_diff = builder.ins().bxor(tail, last);
    let length_diff = builder.ins().bxor(size, length);
    let diff = builder.ins().bor(first_diff, last_diff);
    let diff = builder.ins().bor(diff, length_diff);
    let matches = builder.create_block();
    let found = builder.create_block();
    let advance = builder.create_block();
    builder.ins().brif(diff, advance, &[], matches, &[]);
    builder.switch_to_block(matches);
    builder.seal_block(matches);
    let value = builder.ins().load(types::I64, aligned, entry, SLICE_VALUE);
    builder.ins().brif(value, found, &[], advance, &[]);
    builder.switch_to_block(advance);
    builder.seal_block(advance);
    let following = builder.ins().iadd_imm_s(number, 1);
    let bounded = builder
        .ins()
        .icmp_imm_s(IntCC::UnsignedLessThan, following, SLICE_PROBES);
    builder
        .ins()
        .brif(bounded, probe, &[following.into()], slow, &[]);
    builder.seal_block(probe);

    builder.switch_to_block(found);
    builder.seal_block(found);
    let identity = builder.ins().load(types::I64, aligned, value, 0);
    poll.finish(builder, next);
    poll.begin_option(builder, reset_origin, 2);
    builder.ins().jump(done, &[identity.into()]);

    builder.switch_to_block(slow);
    builder.seal_block(slow);
    let call = builder.ins().call(slow_entry, slow_arguments);
    let fallback = builder.inst_results(call)[0];
    builder.ins().jump(done, &[fallback.into()]);
    builder.switch_to_block(done);
    builder.seal_block(done);
    result
}

fn is_byte_array(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let flags = MemFlagsData::new().with_aligned();
    let kind = builder.ins().load(types::I32, flags, value, VALUE_KIND);
    builder.ins().icmp_imm_s(IntCC::Equal, kind, BYTES_KIND)
}

fn read(
    builder: &mut FunctionBuilder<'_>,
    done: Block,
    source: Value,
    length: Value,
    start: Value,
    ty: cranelift_codegen::ir::Type,
) {
    let zero = builder.ins().iconst(types::I64, 0);
    let end = builder.ins().iadd_imm_s(length, -i64::from(ty.bytes()));
    let enough = builder
        .ins()
        .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, end, 0);
    let valid = builder
        .ins()
        .icmp(IntCC::UnsignedLessThanOrEqual, start, end);
    let valid = builder.ins().band(enough, valid);
    let load = builder.create_block();
    builder
        .ins()
        .brif(valid, load, &[], done, &[zero.into(), zero.into()]);
    builder.switch_to_block(load);
    builder.seal_block(load);
    let address = builder.ins().iadd(source, start);
    let word = builder.ins().load(
        ty,
        MemFlagsData::new().with_endianness(Endianness::Little),
        address,
        0,
    );
    let word = if ty == types::I8 {
        builder.ins().uextend(types::I64, word)
    } else {
        word
    };
    let some = builder.ins().iconst(types::I64, 1);
    builder.ins().jump(done, &[some.into(), word.into()]);
}

fn find(
    builder: &mut FunctionBuilder<'_>,
    done: Block,
    source: Value,
    length: Value,
    start: Value,
    set: Value,
    in_set: bool,
) {
    let zero = builder.ins().iconst(types::I64, 0);
    let some = builder.ins().iconst(types::I64, 1);
    let valid = builder.ins().icmp(IntCC::UnsignedLessThan, start, length);
    let prepare = builder.create_block();
    builder
        .ins()
        .brif(valid, prepare, &[], done, &[zero.into(), zero.into()]);
    builder.switch_to_block(prepare);
    builder.seal_block(prepare);
    let flags = MemFlagsData::new();
    let needle = builder.ins().load(types::I8, flags, set, 0);
    let needle_vec = builder.ins().splat(types::I8X16, needle);
    let comparison = if in_set {
        IntCC::Equal
    } else {
        IntCC::NotEqual
    };
    let selectors = (builder.func.signature.call_conv == CallConv::AppleAarch64).then(|| {
        let constant = builder
            .func
            .dfg
            .constants
            .insert([1, 4, 16, 64].repeat(4).into());
        builder.ins().vconst(types::I8X16, constant)
    });
    let vectors = builder.create_block();
    let index = builder.append_block_param(vectors, types::I64);
    let tail = builder.create_block();
    let byte_index = builder.append_block_param(tail, types::I64);
    let last_vector = builder.create_block();
    let hit = builder.create_block();
    let mask = builder.append_block_param(hit, types::I64);
    builder.ins().jump(vectors, &[start.into()]);

    builder.switch_to_block(vectors);
    let remaining = builder.ins().isub(length, index);
    let enough = builder
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, 32);
    let vector_read = builder.create_block();
    builder
        .ins()
        .brif(enough, vector_read, &[], last_vector, &[]);
    builder.switch_to_block(vector_read);
    builder.seal_block(vector_read);
    let address = builder.ins().iadd(source, index);
    let block = builder.ins().load(types::I8X16, flags, address, 0);
    let following = builder.ins().load(types::I8X16, flags, address, 16);
    let first = builder.ins().icmp(comparison, block, needle_vec);
    let second = builder.ins().icmp(comparison, following, needle_vec);
    let matches = scan_mask(builder, first, Some(second), selectors);
    let next = builder.ins().iadd_imm_s(index, 32);
    builder
        .ins()
        .brif(matches, hit, &[matches.into()], vectors, &[next.into()]);
    builder.seal_block(vectors);

    builder.switch_to_block(last_vector);
    builder.seal_block(last_vector);
    let enough = builder
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, 16);
    let read_last = builder.create_block();
    builder
        .ins()
        .brif(enough, read_last, &[], tail, &[index.into()]);
    builder.switch_to_block(read_last);
    builder.seal_block(read_last);
    let address = builder.ins().iadd(source, index);
    let block = builder.ins().load(types::I8X16, flags, address, 0);
    let lanes = builder.ins().icmp(comparison, block, needle_vec);
    let matches = scan_mask(builder, lanes, None, selectors);
    let next = builder.ins().iadd_imm_s(index, 16);
    builder
        .ins()
        .brif(matches, hit, &[matches.into()], tail, &[next.into()]);

    builder.switch_to_block(hit);
    builder.seal_block(hit);
    let bit = builder.ins().ctz(mask);
    let offset = if selectors.is_some() {
        builder.ins().ushr_imm_s(bit, 1)
    } else {
        bit
    };
    let found = builder.ins().iadd(index, offset);
    builder.ins().jump(done, &[some.into(), found.into()]);

    builder.switch_to_block(tail);
    let valid = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, byte_index, length);
    let byte = builder.create_block();
    builder
        .ins()
        .brif(valid, byte, &[], done, &[zero.into(), zero.into()]);
    builder.switch_to_block(byte);
    builder.seal_block(byte);
    let address = builder.ins().iadd(source, byte_index);
    let data = builder.ins().load(types::I8, flags, address, 0);
    let matches = builder.ins().icmp(comparison, data, needle);
    let next = builder.ins().iadd_imm_s(byte_index, 1);
    builder.ins().brif(
        matches,
        done,
        &[some.into(), byte_index.into()],
        tail,
        &[next.into()],
    );
    builder.seal_block(tail);
}

fn scan_mask(
    builder: &mut FunctionBuilder<'_>,
    first: Value,
    second: Option<Value>,
    selectors: Option<Value>,
) -> Value {
    let Some(selectors) = selectors else {
        // SSE2 can extract the high bit of every byte with one instruction.
        let low = builder.ins().vhigh_bits(types::I64, first);
        return if let Some(second) = second {
            let high = builder.ins().vhigh_bits(types::I64, second);
            let high = builder.ins().ishl_imm_s(high, 16);
            builder.ins().bor(low, high)
        } else {
            low
        };
    };
    // Reserve one bit in each pair so four byte comparisons fit in one
    // byte. Repeating the first vector for a single block leaves the index
    // of its first set bit unchanged.
    let second = second.unwrap_or(first);
    let first = builder.ins().band(first, selectors);
    let second = builder.ins().band(second, selectors);
    let pairs = builder.ins().iadd_pairwise(first, second);
    let groups = builder.ins().iadd_pairwise(pairs, pairs);
    let flags = MemFlagsData::new().with_endianness(Endianness::Little);
    let words = builder.ins().bitcast(types::I64X2, flags, groups);
    builder.ins().extractlane(words, 0u8)
}
