//! A guarded weak-cache hit for full-width scalar fields of native State values.
use super::{native_lookup, native_poll::continue_unless};
use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;
use rinzu_compiler::Type;
use rinzu_runtime::value::ValueType;

use crate::data_schema::DataSchema;

// Private AArch64 C layout, asserted in the generated runtime.
const CONTEXT_SHARED_DATA: i32 = 832;
const CONTEXT_LOCAL_DATA: i64 = 416;
const DATA_RECORD_LOANS: i32 = 56;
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

    pub(super) fn load_checked(
        &self,
        builder: &mut FunctionBuilder<'_>,
        data: Value,
        identity: Value,
        expected_type: Value,
        emit_slow: impl FnOnce(&mut FunctionBuilder<'_>) -> Value,
    ) -> Value {
        let (access, slow) = self.route_slots(builder, data, identity, expected_type, true);
        let done = builder.create_block();
        let result = builder.append_block_param(done, types::I64);

        builder.switch_to_block(access);
        builder.seal_block(access);
        let slots = builder.block_params(access)[0];
        let word = self.load(builder, slots);
        builder.ins().jump(done, &[word.into()]);

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let word = emit_slow(builder);
        builder.ins().jump(done, &[word.into()]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        result
    }

    /// Ordinary State has no native-record loan. Both lookup paths certify
    /// the typed slots for reuse until an operation that can collect or reenter.
    pub(super) fn slots(
        &self,
        builder: &mut FunctionBuilder<'_>,
        data: Value,
        identity: Value,
        expected_type: Value,
        resolve_slow: impl FnOnce(&mut FunctionBuilder<'_>) -> Value,
    ) -> Value {
        let (access, slow) = self.route_slots(builder, data, identity, expected_type, false);
        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let slots = resolve_slow(builder);
        builder.ins().jump(access, &[slots.into()]);

        // Use the replacement after the two address paths join. In particular,
        // Cranelift can keep a shared FP expression available to later stores.
        builder.switch_to_block(access);
        builder.seal_block(access);
        builder.block_params(access)[0]
    }

    pub(super) fn load(&self, builder: &mut FunctionBuilder<'_>, slots: Value) -> Value {
        let flags = MemFlagsData::new().with_aligned();
        builder.ins().load(types::I64, flags, slots, self.offset)
    }

    pub(super) fn store(
        &self,
        builder: &mut FunctionBuilder<'_>,
        slots: Value,
        replacement: Value,
    ) {
        let flags = MemFlagsData::new().with_aligned();
        builder.ins().store(flags, replacement, slots, self.offset);
    }

    fn route_slots(
        &self,
        builder: &mut FunctionBuilder<'_>,
        data: Value,
        identity: Value,
        expected_type: Value,
        check_loan: bool,
    ) -> (Block, Block) {
        let access = builder.create_block();
        builder.append_block_param(access, types::I64);
        let slow = builder.create_block();
        builder.set_cold_block(slow);

        if check_loan {
            let loans =
                builder
                    .ins()
                    .load(types::I64, MemFlagsData::trusted(), data, DATA_RECORD_LOANS);
            continue_unless(builder, loans, slow);
        }
        let cache = native_lookup::cache(builder, data);
        let absent = builder.ins().icmp_imm_s(IntCC::Equal, cache, 0);
        continue_unless(builder, absent, slow);
        let (value, hit) = native_lookup::find(builder, cache, identity);
        let miss = builder.ins().icmp_imm_s(IntCC::Equal, hit, 0);
        continue_unless(builder, miss, slow);

        let flags = MemFlagsData::new().with_aligned();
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
        (access, slow)
    }
}
