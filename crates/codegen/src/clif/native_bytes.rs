//! Read a verified ByteArray without calling C on a weak-cache hit.
use super::native_poll::Poll;
use cranelift_codegen::ir::{
    Block, Endianness, FuncRef, InstBuilder, MemFlagsData, StackSlot, Value, condcodes::IntCC,
    types,
};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::{DataOperation, Type};

// Private AArch64 C layout, asserted in the runtime.
const LOOKUP_CACHE: i32 = 232;
const CACHE_MASK: i64 = 4095;
const ENTRY_SHIFT: i64 = 4;
const ENTRY_VALUE: i32 = 8;
const VALUE_KIND: i32 = 8;
const VALUE_LENGTH: i32 = 32;
const VALUE_BYTES: i32 = 48;
const BYTES_KIND: i64 = 3;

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
        let cache =
            builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), poll.data, LOOKUP_CACHE);
        let cached = builder.create_block();
        builder.ins().brif(cache, cached, &[], slow, &[]);
        builder.switch_to_block(cached);
        builder.seal_block(cached);

        let flags = MemFlagsData::new().with_aligned();
        let (input, mut hit) = lookup(builder, cache, operand[0]);
        let set = if matches!(self, Self::Find(_)) {
            let (set, set_hit) = lookup(builder, cache, operand[1]);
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
        poll.begin_option(builder, reset_origin);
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

fn lookup(builder: &mut FunctionBuilder<'_>, cache: Value, identity: Value) -> (Value, Value) {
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
    let vectors = builder.create_block();
    let index = builder.append_block_param(vectors, types::I64);
    let tail = builder.create_block();
    let byte_index = builder.append_block_param(tail, types::I64);
    builder.ins().jump(vectors, &[start.into()]);

    builder.switch_to_block(vectors);
    let remaining = builder.ins().isub(length, index);
    let enough = builder
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, 16);
    let vector_read = builder.create_block();
    builder
        .ins()
        .brif(enough, vector_read, &[], tail, &[index.into()]);
    builder.switch_to_block(vector_read);
    builder.seal_block(vector_read);
    let address = builder.ins().iadd(source, index);
    let block = builder.ins().load(types::I8X16, flags, address, 0);
    let matches = builder.ins().icmp(comparison, block, needle_vec);
    // Each matching lane is a full 0xff byte. Read both halves directly
    // instead of packing sixteen comparison bits into a scalar mask.
    let halves = builder.ins().bitcast(
        types::I64X2,
        flags.with_endianness(Endianness::Little),
        matches,
    );
    let low = builder.ins().extractlane(halves, 0u8);
    let high = builder.ins().extractlane(halves, 1u8);
    let mask = builder.ins().bor(low, high);
    let hit = builder.create_block();
    let next = builder.ins().iadd_imm_s(index, 16);
    builder.ins().brif(mask, hit, &[], vectors, &[next.into()]);
    builder.seal_block(vectors);
    builder.switch_to_block(hit);
    builder.seal_block(hit);
    let word = builder.ins().select(low, low, high);
    let eight = builder.ins().iconst(types::I64, 8);
    let bias = builder.ins().select(low, zero, eight);
    let bit = builder.ins().ctz(word);
    let byte = builder.ins().ushr_imm_s(bit, 3);
    let offset = builder.ins().iadd(byte, bias);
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
