//! A native poll of a previously published, Owner-proven root frame.
//! The publication proof excludes intervening frame mutation and borrow
//! acquisition. The hot path may therefore reuse the validated frame state.
use cranelift_codegen::ir::{Block, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;

// Private AArch64 C layout, asserted in the runtime.
const WORKER: i32 = 88;
const PENDING_PRIMARY: i32 = 200;
const PUBLICATIONS: i32 = 408;
const FAILURE_ORIGIN: i32 = 904;
const LOCAL_POLLS: i64 = 912;
const DOMAIN_POLLS: i32 = 920;
const ALLOCATIONS: i32 = 928;
const CANCEL_AFTER: i32 = 936;
const SHUTDOWN_AFTER: i32 = 952;
const REQUESTS: i32 = 976;
const EXPLICIT_SHUTDOWN: i32 = 992;
const FUTURE_GC: i32 = 32;
const HEAP_ALLOCATED: i32 = 264;
const HEAP_BUDGET: i32 = 272;
const HEAP_STRESS: i32 = 280;
const FUTURE_RECORDS: i32 = 0;
const FUTURE_LIMIT: i32 = 8;

#[derive(Clone, Copy)]
pub(super) struct Poll {
    context: Value,
    pub(super) data: Value,
    polls: Value,
    shutdown: Value,
    control_at: Value,
}

impl Poll {
    pub(super) fn new(builder: &mut FunctionBuilder<'_>, context: Value, data: Value) -> Self {
        // Admission fixes the counter pointer and the configured deadlines.
        // Each poll reads the live counter and shutdown/cancellation requests.
        let flags = MemFlagsData::trusted();
        let domain = builder.ins().load(types::I64, flags, context, DOMAIN_POLLS);
        let local = builder.ins().iadd_imm_s(context, LOCAL_POLLS);
        let polls = builder.ins().select(domain, domain, local);
        let explicit = builder
            .ins()
            .load(types::I64, flags, context, EXPLICIT_SHUTDOWN);
        // With no Domain shutdown flag, this is simply another test of
        // cancel_requested, which is already included in REQUESTS.
        let requests = builder.ins().iadd_imm_s(context, i64::from(REQUESTS));
        let shutdown = builder.ins().select(explicit, explicit, requests);
        let worker = builder.ins().load(types::I64, flags, context, WORKER);
        let cancel = builder.ins().load(types::I64, flags, context, CANCEL_AFTER);
        let stop = builder
            .ins()
            .load(types::I64, flags, context, SHUTDOWN_AFTER);
        // Configured zero disables that deadline. Even with both disabled
        // the full path handles a counter at its representational limit.
        let maximum = builder.ins().iconst(types::I64, -1);
        let cancel = builder.ins().select(cancel, cancel, maximum);
        let stop = builder.ins().select(stop, stop, maximum);
        let cancel_first = builder.ins().icmp(IntCC::UnsignedLessThan, cancel, stop);
        let earliest = builder.ins().select(cancel_first, cancel, stop);
        let before_deadline = builder.ins().iadd_imm_s(earliest, -1);
        let zero = builder.ins().iconst(types::I64, 0);
        // Worker cancellation is published atomically by another Domain.
        let control_at = builder.ins().select(worker, zero, before_deadline);
        Self {
            context,
            data,
            polls,
            shutdown,
            control_at,
        }
    }

    /// Before `slow`, neither the logical poll nor a read has taken effect.
    /// A successful guard permits the caller to update both counters inline.
    pub(super) fn guard(self, builder: &mut FunctionBuilder<'_>, slow: Block) -> Value {
        let flags = MemFlagsData::trusted();
        let flag = builder.ins().load(types::I32, flags, self.shutdown, 0);
        let requests = builder
            .ins()
            .load(types::I64, flags, self.context, REQUESTS);
        let pending = builder
            .ins()
            .load(types::I64, flags, self.context, PENDING_PRIMARY);
        let control = builder.ins().bor(requests, pending);

        let allocated = builder
            .ins()
            .load(types::I64, flags, self.data, HEAP_ALLOCATED);
        let budget = builder
            .ins()
            .load(types::I64, flags, self.data, HEAP_BUDGET);
        let heap_due = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, allocated, budget);
        let stress = builder
            .ins()
            .load(types::I32, flags, self.data, HEAP_STRESS);
        let stress_or_shutdown = builder.ins().bor(stress, flag);
        let stress_or_shutdown = builder.ins().uextend(types::I64, stress_or_shutdown);
        let busy = builder.ins().bor(control, stress_or_shutdown);
        let busy = builder.ins().icmp_imm_s(IntCC::NotEqual, busy, 0);

        let previous = builder.ins().load(types::I64, flags, self.polls, 0);
        let next = builder.ins().iadd_imm_s(previous, 1);
        let at_deadline =
            builder
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, previous, self.control_at);
        let cold = builder.ins().bor(busy, heap_due);
        let cold = builder.ins().bor(cold, at_deadline);
        let check_future = builder.create_block();
        builder.ins().brif(cold, slow, &[], check_future, &[]);
        builder.switch_to_block(check_future);
        builder.seal_block(check_future);

        let future = builder.ins().load(types::I64, flags, self.data, FUTURE_GC);
        let has_future = builder.create_block();
        let ready = builder.create_block();
        builder.ins().brif(future, has_future, &[], ready, &[]);
        builder.switch_to_block(has_future);
        builder.seal_block(has_future);
        let flags = MemFlagsData::new().with_aligned();
        let counter = builder
            .ins()
            .load(types::I64, flags, future, FUTURE_RECORDS);
        let limit = builder.ins().load(types::I64, flags, future, FUTURE_LIMIT);
        let records = builder.ins().load(types::I64, flags, counter, 0);
        let due = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, records, limit);
        builder.ins().brif(due, slow, &[], ready, &[]);
        builder.switch_to_block(ready);
        builder.seal_block(ready);
        next
    }

    pub(super) fn finish(self, builder: &mut FunctionBuilder<'_>, next: Value) {
        builder
            .ins()
            .store(MemFlagsData::trusted(), next, self.polls, 0);
        increment(builder, self.context, PUBLICATIONS);
    }

    pub(super) fn begin_option(self, builder: &mut FunctionBuilder<'_>, reset_origin: bool) {
        if reset_origin {
            let zero = builder.ins().iconst(types::I64, 0);
            builder
                .ins()
                .store(MemFlagsData::trusted(), zero, self.context, FAILURE_ORIGIN);
        }
        increment(builder, self.context, ALLOCATIONS);
    }

    pub(super) fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        slow_entry: cranelift_codegen::ir::FuncRef,
        arguments: &[Value],
    ) -> Value {
        let slow = builder.create_block();
        builder.set_cold_block(slow);
        let done = builder.create_block();
        let status = builder.append_block_param(done, types::I64);
        let next = self.guard(builder, slow);
        self.finish(builder, next);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().jump(done, &[zero.into()]);

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        let call = builder.ins().call(slow_entry, arguments);
        let failed = builder.inst_results(call)[0];
        builder.ins().jump(done, &[failed.into()]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        status
    }
}

fn increment(builder: &mut FunctionBuilder<'_>, context: Value, offset: i32) {
    let flags = MemFlagsData::trusted();
    let previous = builder.ins().load(types::I64, flags, context, offset);
    let next = builder.ins().iadd_imm_s(previous, 1);
    builder.ins().store(flags, next, context, offset);
}
