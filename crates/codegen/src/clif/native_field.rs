//! A guarded weak-cache hit for full-width integer fields of native State values.
use cranelift_codegen::ir::{
    BlockArg, FuncRef, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types,
};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::Type;
use rinzu_runtime::value::ValueType;

use crate::data_schema::DataSchema;

// Private AArch64 C layout, asserted in the generated runtime.
const CONTEXT_SHARED_DATA: i32 = 832;
const CONTEXT_LOCAL_DATA: i64 = 416;
const DATA_LOOKUP_CACHE: i32 = 232;
const DATA_RECORD_LOANS: i32 = 56;
const CACHE_MASK: i64 = 4095;
const CACHE_ENTRY_SHIFT: i64 = 4;
const ENTRY_IDENTITY: i32 = 0;
const ENTRY_VALUE: i32 = 8;
const VALUE_KIND: i32 = 8;
const VALUE_TYPE: i32 = 72;
const VALUE_COUNT: i32 = 80;
const VALUE_HAS_VARIANT: i32 = 92;
const VALUE_SLOTS: i32 = 96;
const COMPOSITE_KIND: i64 = 4;
const SLOT_SIZE: i32 = 16;

pub(super) fn data(builder: &mut FunctionBuilder<'_>, context: Value) -> Value {
    // This pointer is selected when the native context is created. The C
    // runtime may lazily configure the chosen Data, but keeps its address.
    let shared = builder.ins().load(
        types::I64,
        MemFlagsData::trusted(),
        context,
        CONTEXT_SHARED_DATA,
    );
    let local = builder.ins().iadd_imm_s(context, CONTEXT_LOCAL_DATA);
    builder.ins().select(shared, shared, local)
}

pub(super) struct WordField {
    count: i64,
    offset: i32,
}

impl WordField {
    pub(super) fn new(schema: &DataSchema, owner: &Type, field: u32, value: &Type) -> Option<Self> {
        if !matches!(
            value.scalar(),
            Some(rinzu_compiler::AbiScalar::I64 | rinzu_compiler::AbiScalar::U64)
        ) {
            return None;
        }
        let ValueType::State { fields, .. } = schema.value.ty(schema.index(owner).ok()?).ok()?
        else {
            return None;
        };
        fields.get(usize::try_from(field).ok()?)?;
        Some(Self {
            count: i64::try_from(fields.len()).ok()?,
            offset: i32::try_from(field).ok()?.checked_mul(SLOT_SIZE)?,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        data: Value,
        identity: Value,
        expected_type: Value,
        replacement: Option<Value>,
        slow_entry: FuncRef,
        arguments: &[Value],
    ) -> Value {
        let check_tag = builder.create_block();
        let check_type = builder.create_block();
        let access = builder.create_block();
        let slow = builder.create_block();
        let done = builder.create_block();
        builder.set_cold_block(slow);
        builder.append_block_param(done, types::I64);

        let aligned = MemFlagsData::trusted();
        let cache = builder
            .ins()
            .load(types::I64, aligned, data, DATA_LOOKUP_CACHE);
        let loans = builder
            .ins()
            .load(types::I64, aligned, data, DATA_RECORD_LOANS);
        // The remaining loads become valid only after their guards. Keep
        // them non-speculative when the lookup cache or entry is missing.
        let flags = MemFlagsData::new().with_aligned();
        let no_loan = builder.ins().icmp_imm_s(IntCC::Equal, loans, 0);
        let has_cache = builder.ins().icmp_imm_s(IntCC::NotEqual, cache, 0);
        let fast = builder.ins().band(no_loan, has_cache);
        builder.ins().brif(fast, check_tag, &[], slow, &[]);
        builder.switch_to_block(check_tag);
        builder.seal_block(check_tag);
        let bucket = builder.ins().band_imm_s(identity, CACHE_MASK);
        let offset = builder.ins().ishl_imm_s(bucket, CACHE_ENTRY_SHIFT);
        let entry = builder.ins().iadd(cache, offset);
        let tag = builder.ins().load(types::I64, flags, entry, ENTRY_IDENTITY);
        let value = builder.ins().load(types::I64, flags, entry, ENTRY_VALUE);
        let matches = builder.ins().icmp(IntCC::Equal, tag, identity);
        let live = builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
        let matches = builder.ins().band(matches, live);
        builder.ins().brif(matches, check_type, &[], slow, &[]);

        builder.switch_to_block(check_type);
        builder.seal_block(check_type);
        let kind = builder.ins().load(types::I32, flags, value, VALUE_KIND);
        let ty = builder.ins().load(types::I64, flags, value, VALUE_TYPE);
        let count = builder.ins().load(types::I64, flags, value, VALUE_COUNT);
        let variant = builder
            .ins()
            .load(types::I32, flags, value, VALUE_HAS_VARIANT);
        let composite = builder.ins().icmp_imm_s(IntCC::Equal, kind, COMPOSITE_KIND);
        let exact_type = builder.ins().icmp(IntCC::Equal, ty, expected_type);
        let exact_size = builder.ins().icmp_imm_s(IntCC::Equal, count, self.count);
        let no_variant = builder.ins().icmp_imm_s(IntCC::Equal, variant, 0);
        let exact_type = builder.ins().band(composite, exact_type);
        let fixed_shape = builder.ins().band(exact_size, no_variant);
        let valid = builder.ins().band(exact_type, fixed_shape);
        builder.ins().brif(valid, access, &[], slow, &[]);

        // The weak cache certifies membership until the next runtime call.
        // Every checked write/constructor installs the scalar slot tag.
        builder.switch_to_block(access);
        builder.seal_block(access);
        let slots = builder.ins().load(types::I64, flags, value, VALUE_SLOTS);
        let result = if let Some(word) = replacement {
            builder.ins().store(flags, word, slots, self.offset);
            builder.ins().iconst(types::I64, 0)
        } else {
            builder.ins().load(types::I64, flags, slots, self.offset)
        };
        builder.ins().jump(done, &[BlockArg::Value(result)]);

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let call = builder.ins().call(slow_entry, arguments);
        let result = builder.inst_results(call)[0];
        builder.ins().jump(done, &[BlockArg::Value(result)]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        builder.block_params(done)[0]
    }
}
