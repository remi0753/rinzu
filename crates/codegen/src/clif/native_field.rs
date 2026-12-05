//! A guarded weak-cache hit for full-width scalar fields of native State values.
use super::native_poll::continue_unless;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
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
            Some(
                rinzu_compiler::AbiScalar::I64
                    | rinzu_compiler::AbiScalar::U64
                    | rinzu_compiler::AbiScalar::F64
            )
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
        reused_slots: Option<Value>,
        emit_slow: impl FnOnce(&mut FunctionBuilder<'_>) -> Value,
    ) -> (Value, Value) {
        let access = builder.create_block();
        let slots = builder.append_block_param(access, types::I64);
        let slow = builder.create_block();
        let done = builder.create_block();
        builder.set_cold_block(slow);
        builder.append_block_param(done, types::I64);
        builder.append_block_param(done, types::I64);

        // The caller carries slots from a validated access along edges
        // without collection or reentry, and checks the handle still matches.
        if let Some(reused) = reused_slots {
            let check = builder.create_block();
            builder
                .ins()
                .brif(reused, access, &[reused.into()], check, &[]);
            builder.switch_to_block(check);
            builder.seal_block(check);
        }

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
        continue_unless(builder, loans, slow);
        let absent = builder.ins().icmp_imm_s(IntCC::Equal, cache, 0);
        continue_unless(builder, absent, slow);
        let bucket = builder.ins().band_imm_s(identity, CACHE_MASK);
        let offset = builder.ins().ishl_imm_s(bucket, CACHE_ENTRY_SHIFT);
        let entry = builder.ins().iadd(cache, offset);
        let tag = builder.ins().load(types::I64, flags, entry, ENTRY_IDENTITY);
        let value = builder.ins().load(types::I64, flags, entry, ENTRY_VALUE);
        let miss = builder.ins().icmp(IntCC::NotEqual, tag, identity);
        continue_unless(builder, miss, slow);
        let cleared = builder.ins().icmp_imm_s(IntCC::Equal, value, 0);
        continue_unless(builder, cleared, slow);

        let kind = builder.ins().load(types::I32, flags, value, VALUE_KIND);
        let ty = builder.ins().load(types::I64, flags, value, VALUE_TYPE);
        let count = builder.ins().load(types::I64, flags, value, VALUE_COUNT);
        let variant = builder
            .ins()
            .load(types::I32, flags, value, VALUE_HAS_VARIANT);
        let different_kind = builder.ins().bxor_imm_s(kind, COMPOSITE_KIND);
        let different_kind = builder.ins().bor(different_kind, variant);
        let different_kind = builder.ins().uextend(types::I64, different_kind);
        let different_type = builder.ins().bxor(ty, expected_type);
        let different_size = builder.ins().bxor_imm_s(count, self.count);
        let invalid = builder.ins().bor(different_type, different_size);
        let invalid = builder.ins().bor(invalid, different_kind);
        continue_unless(builder, invalid, slow);
        let validated = builder.ins().load(types::I64, flags, value, VALUE_SLOTS);
        builder.ins().jump(access, &[validated.into()]);

        // The weak cache certifies membership until the next runtime call.
        // Every checked write/constructor installs the scalar slot tag.
        builder.switch_to_block(access);
        builder.seal_block(access);
        let result = if let Some(word) = replacement {
            builder.ins().store(flags, word, slots, self.offset);
            builder.ins().iconst(types::I64, 0)
        } else {
            builder.ins().load(types::I64, flags, slots, self.offset)
        };
        builder.ins().jump(done, &[result.into(), slots.into()]);

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let result = emit_slow(builder);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().jump(done, &[result.into(), zero.into()]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        (builder.block_params(done)[0], builder.block_params(done)[1])
    }
}
