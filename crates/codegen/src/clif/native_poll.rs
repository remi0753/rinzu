//! Native polling of Owner-proven root frames.
//! Reuse keeps the previous vector. A rewritten vector commits its count
//! after the same collection, control and frame guards have succeeded.
use cranelift_codegen::ir::{
    Block, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, Value,
    condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, Variable};

// Private AArch64 C layout, asserted in the runtime.
const WORKER: i32 = 88;
const PENDING_PRIMARY: i32 = 200;
const DOMAIN_ROOT_COUNT: i32 = 360;
const CURRENT_FRAME: i32 = 376;
const PUBLICATIONS: i32 = 408;
const FAILURE_ORIGIN: i32 = 904;
const LOCAL_POLLS: i32 = 912;
const DOMAIN_POLLS: i32 = 920;
const ALLOCATIONS: i32 = 928;
const CANCEL_AFTER: i32 = 936;
const SHUTDOWN_AFTER: i32 = 952;
const REQUESTS: i32 = 976;
const EXPLICIT_SHUTDOWN: i32 = 992;
const WORKER_CANCEL_REQUESTED: i64 = 524;
const FUTURE_GC_DUE: i32 = 32;
const LIVE_VIEWS: i32 = 168;
const VIEW_ALLOCATIONS: i32 = 176;
const HEAP_ALLOCATED: i32 = 264;
const HEAP_BUDGET: i32 = 272;
const HEAP_STRESS: i32 = 280;
const FRAME_COUNT: i32 = 8;
const FRAME_CAPACITY: i32 = 16;
const FRAME_WRITING: i32 = 32;

/// The runtime has just pushed this frame. Its address is stable throughout
/// the generated activation, including across calls that replace its buffer.
pub(super) fn current_frame(builder: &mut FunctionBuilder<'_>, context: Value) -> Value {
    builder
        .ins()
        .load(types::I64, MemFlagsData::trusted(), context, CURRENT_FRAME)
}

#[derive(Clone, Copy)]
struct LocalPolls {
    // The earliest deadline minus the logical counter. Zero means the
    // runtime counters are current and the cache has to be refreshed.
    remaining: Variable,
    deadline: StackSlot,
    frame: Value,
}

#[derive(Clone, Copy)]
pub(super) struct Poll {
    context: Value,
    pub(super) data: Value,
    polls: Value,
    shutdown: Value,
    explicit_shutdown: Value,
    worker: Value,
    control_at: Value,
    pair_control_at: Value,
    local: Option<LocalPolls>,
}

impl Poll {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        context: Value,
        data: Value,
        reusable_frame: Option<Value>,
    ) -> Self {
        // Admission fixes the counter pointer and the configured deadlines.
        // The counter stays live. An uncached poll also reads current requests.
        let flags = MemFlagsData::trusted();
        let domain = builder.ins().load(types::I64, flags, context, DOMAIN_POLLS);
        let local = builder.ins().iadd_imm_s(context, i64::from(LOCAL_POLLS));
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
        let earliest = builder.ins().umin(cancel, stop);
        let control_at = builder.ins().iadd_imm_s(earliest, -1);
        // The first poll can also establish room for both polls in the
        // immediately following leaf. Saturation keeps early deadlines on
        // the checked path and avoids wraparound with no configured deadline.
        let three = builder.ins().iconst(types::I64, 3);
        let pair_first = builder.ins().umax(earliest, three);
        let pair_control_at = builder.ins().iadd_imm_s(pair_first, -3);
        let zero = builder.ins().iconst(types::I64, 0);
        let local = reusable_frame.map(|frame| {
            let remaining = builder.declare_var(types::I64);
            builder.def_var(remaining, zero);
            // Refresh and writeback are the only uses of the absolute
            // deadline in the local path.
            let deadline = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            builder.ins().stack_store(types::I64, earliest, deadline, 0);
            LocalPolls {
                remaining,
                deadline,
                frame,
            }
        });
        Self {
            context,
            data,
            polls,
            shutdown,
            explicit_shutdown: explicit,
            worker,
            control_at,
            pair_control_at,
            local,
        }
    }

    /// Only the Owner reads these counters while a local region runs. Make
    /// the exact counts visible before any operation that can observe them.
    pub(super) fn flush(self, builder: &mut FunctionBuilder<'_>) {
        let Some(local) = self.local else { return };
        let remaining = builder.use_var(local.remaining);
        let write = builder.create_block();
        let ready = builder.create_block();
        builder.set_cold_block(write);
        if builder
            .current_block()
            .is_some_and(|block| builder.func.layout.is_cold(block))
        {
            builder.set_cold_block(ready);
        }
        builder.ins().brif(remaining, write, &[], ready, &[]);
        builder.switch_to_block(write);
        builder.seal_block(write);
        let flags = MemFlagsData::trusted();
        let deadline = builder
            .ins()
            .stack_load(types::I64, types::I64, local.deadline, 0);
        let last = builder.ins().isub(deadline, remaining);
        let published_poll = builder
            .ins()
            .load(types::I64, flags, self.context, LOCAL_POLLS);
        let additional = builder.ins().isub(last, published_poll);
        let published = builder
            .ins()
            .load(types::I64, flags, self.context, PUBLICATIONS);
        let total = builder.ins().iadd(published, additional);
        builder.ins().store(flags, last, self.context, LOCAL_POLLS);
        builder
            .ins()
            .store(flags, total, self.context, PUBLICATIONS);
        builder.ins().jump(ready, &[]);
        builder.switch_to_block(ready);
        builder.seal_block(ready);
        let unknown = builder.ins().iconst(types::I64, 0);
        builder.def_var(local.remaining, unknown);
    }

    /// Before `slow`, neither the logical poll nor a read has taken effect.
    /// A successful guard permits the caller to update both counters inline.
    pub(super) fn guard(
        self,
        builder: &mut FunctionBuilder<'_>,
        slow: Block,
        pending_clear: bool,
    ) -> Value {
        self.guard_state(builder, slow, pending_clear, true);
        self.guard_counter(builder, slow, false)
    }

    fn guard_reusing_checks(
        self,
        builder: &mut FunctionBuilder<'_>,
        slow: Block,
        pending_clear: bool,
        precedes_pair: bool,
    ) -> Value {
        let Some(local) = self.local else {
            self.guard_state(builder, slow, pending_clear, true);
            return self.guard_counter(builder, slow, precedes_pair);
        };
        let refresh = builder.create_block();
        let ready = builder.create_block();
        builder.set_cold_block(refresh);
        let remaining = builder.append_block_param(ready, types::I64);
        let known = builder.use_var(local.remaining);
        builder
            .ins()
            .brif(known, ready, &[known.into()], refresh, &[]);
        builder.switch_to_block(refresh);
        builder.seal_block(refresh);
        // Test external request sources only when acquiring this cache.
        // The warm path needs no address for a shared counter or shutdown flag.
        let flags = MemFlagsData::trusted();
        let domain = builder
            .ins()
            .load(types::I64, flags, self.context, DOMAIN_POLLS);
        let worker = builder.ins().load(types::I64, flags, self.context, WORKER);
        let explicit = builder
            .ins()
            .load(types::I64, flags, self.context, EXPLICIT_SHUTDOWN);
        let external = builder.ins().bor(worker, explicit);
        let remote = builder.ins().bor(domain, external);
        continue_unless(builder, remote, slow);
        self.guard_state(builder, slow, false, false);
        self.guard_frame_access(builder, local.frame, slow);
        let deadline = builder
            .ins()
            .stack_load(types::I64, types::I64, local.deadline, 0);
        let previous = builder
            .ins()
            .load(types::I64, flags, self.context, LOCAL_POLLS);
        let overdue = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, previous, deadline);
        continue_unless(builder, overdue, slow);
        let remaining_at_refresh = builder.ins().isub(deadline, previous);
        builder.ins().jump(ready, &[remaining_at_refresh.into()]);
        builder.switch_to_block(ready);
        builder.seal_block(ready);
        // A group must finish strictly before the earliest deadline.
        let polls = if precedes_pair { 3 } else { 1 };
        let insufficient =
            builder
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, remaining, polls);
        continue_unless(builder, insufficient, slow);
        builder.ins().iadd_imm_s(remaining, -1)
    }

    fn counter(self, builder: &mut FunctionBuilder<'_>) -> Value {
        builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), self.polls, 0)
    }

    fn guard_deadline(
        self,
        builder: &mut FunctionBuilder<'_>,
        previous: Value,
        slow: Block,
        precedes_pair: bool,
    ) {
        let limit = if precedes_pair {
            self.pair_control_at
        } else {
            self.control_at
        };
        let at_deadline = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, previous, limit);
        continue_unless(builder, at_deadline, slow);
    }

    fn guard_counter(
        self,
        builder: &mut FunctionBuilder<'_>,
        slow: Block,
        precedes_pair: bool,
    ) -> Value {
        let previous = self.counter(builder);
        self.guard_deadline(builder, previous, slow, precedes_pair);

        // The Worker record lives through this activation. Requests from
        // another Domain use a release store. Read the flag with acquire
        // semantics before committing the poll, like the C entry does.
        let check_worker = builder.create_block();
        let ready = builder.create_block();
        builder
            .ins()
            .brif(self.worker, check_worker, &[], ready, &[]);
        builder.switch_to_block(check_worker);
        builder.seal_block(check_worker);
        let request = builder
            .ins()
            .iadd_imm_s(self.worker, WORKER_CANCEL_REQUESTED);
        let cancelled = builder
            .ins()
            .atomic_load(types::I32, MemFlagsData::trusted(), request);
        builder.ins().brif(cancelled, slow, &[], ready, &[]);
        builder.switch_to_block(ready);
        builder.seal_block(ready);
        builder.ins().iadd_imm_s(previous, 1)
    }

    /// An inlined leaf has no effects between its two logical polls. Both
    /// must fit before any control deadline, with no external requester.
    pub(super) fn guard_pair(
        self,
        builder: &mut FunctionBuilder<'_>,
        frame: Value,
        slow: Block,
        pending_clear: bool,
        preceding_poll: Option<Value>,
    ) -> Value {
        if self.local.is_none() || preceding_poll.is_none() {
            let external = builder.ins().bor(self.worker, self.explicit_shutdown);
            continue_unless(builder, external, slow);
        }
        if let Some(next) = preceding_poll {
            // The successful caller poll reserved both leaf polls. The C
            // caller path supplies zero and keeps the original managed call.
            let unknown = builder.ins().icmp_imm_s(IntCC::Equal, next, 0);
            continue_unless(builder, unknown, slow);
            if self.local.is_none() {
                self.guard_frame_access(builder, frame, slow);
            }
            // A local cache measures the distance to its deadline. The
            // general path carries the absolute logical poll counter.
            let change = if self.local.is_some() { -2 } else { 2 };
            return builder.ins().iadd_imm_s(next, change);
        }
        self.guard_state(builder, slow, pending_clear, true);
        let previous = self.counter(builder);
        let one = builder.ins().iconst(types::I64, 1);
        let (second, overflow) = builder.ins().uadd_overflow(previous, one);
        let at_deadline =
            builder
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, second, self.control_at);
        let invalid = builder.ins().bor(overflow, at_deadline);
        continue_unless(builder, invalid, slow);
        self.guard_frame_access(builder, frame, slow);
        builder.ins().iadd_imm_s(second, 1)
    }

    fn guard_state(
        self,
        builder: &mut FunctionBuilder<'_>,
        slow: Block,
        pending_clear: bool,
        external_shutdown: bool,
    ) {
        let flags = MemFlagsData::trusted();
        let requests = builder
            .ins()
            .load(types::I64, flags, self.context, REQUESTS);
        let stress = builder
            .ins()
            .load(types::I32, flags, self.data, HEAP_STRESS);
        let future = builder
            .ins()
            .load(types::I32, flags, self.data, FUTURE_GC_DUE);
        let flags_to_check = builder.ins().bor(stress, future);
        let flags_to_check = if external_shutdown {
            let flag = builder.ins().load(types::I32, flags, self.shutdown, 0);
            builder.ins().bor(flags_to_check, flag)
        } else {
            flags_to_check
        };
        let flags_to_check = builder.ins().uextend(types::I64, flags_to_check);
        let busy = builder.ins().bor(requests, flags_to_check);
        let busy = if pending_clear {
            busy
        } else {
            let pending = builder
                .ins()
                .load(types::I64, flags, self.context, PENDING_PRIMARY);
            builder.ins().bor(busy, pending)
        };
        continue_unless(builder, busy, slow);

        let allocated = builder
            .ins()
            .load(types::I64, flags, self.data, HEAP_ALLOCATED);
        let budget = builder
            .ins()
            .load(types::I64, flags, self.data, HEAP_BUDGET);
        let heap_due = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, allocated, budget);
        continue_unless(builder, heap_due, slow);
    }

    pub(super) fn finish(self, builder: &mut FunctionBuilder<'_>, next: Value) {
        self.finish_polls(builder, next, 1);
    }

    pub(super) fn finish_polls(
        self,
        builder: &mut FunctionBuilder<'_>,
        next: Value,
        publications: i64,
    ) {
        builder
            .ins()
            .store(MemFlagsData::trusted(), next, self.polls, 0);
        increment(builder, self.context, PUBLICATIONS, publications);
    }

    fn finish_local(self, builder: &mut FunctionBuilder<'_>, next: Value, publications: i64) {
        if let Some(local) = self.local {
            builder.def_var(local.remaining, next);
        } else {
            self.finish_polls(builder, next, publications);
        }
    }

    pub(super) fn finish_pair(
        self,
        builder: &mut FunctionBuilder<'_>,
        next: Value,
        has_reservation: bool,
    ) {
        if has_reservation {
            self.finish_local(builder, next, 2);
        } else {
            self.finish_polls(builder, next, 2);
        }
    }

    pub(super) fn begin_option(
        self,
        builder: &mut FunctionBuilder<'_>,
        reset_origin: bool,
        allocations: i64,
    ) {
        if reset_origin {
            let zero = builder.ins().iconst(types::I64, 0);
            builder
                .ins()
                .store(MemFlagsData::trusted(), zero, self.context, FAILURE_ORIGIN);
        }
        increment(builder, self.context, ALLOCATIONS, allocations);
    }

    fn guard_frame_access(self, builder: &mut FunctionBuilder<'_>, frame: Value, slow: Block) {
        let flags = MemFlagsData::trusted();
        let writing = builder.ins().load(types::I32, flags, frame, FRAME_WRITING);
        let borrowed = builder.ins().load(types::I64, flags, self.data, LIVE_VIEWS);
        let views = builder
            .ins()
            .load(types::I64, flags, self.data, VIEW_ALLOCATIONS);
        let writing = builder.ins().uextend(types::I64, writing);
        let invalid = builder.ins().bor(borrowed, views);
        let invalid = builder.ins().bor(invalid, writing);
        continue_unless(builder, invalid, slow);
    }

    /// Commit a fully proven vector whose words have already been stored.
    /// All edges to the C entry precede either count store.
    pub(super) fn publish_stored_roots(
        self,
        builder: &mut FunctionBuilder<'_>,
        frame: Value,
        count: Value,
        slow: Block,
    ) {
        self.guard_frame_access(builder, frame, slow);
        self.commit_stored_roots(builder, frame, count, slow, false);
    }

    fn commit_stored_roots(
        self,
        builder: &mut FunctionBuilder<'_>,
        frame: Value,
        count: Value,
        slow: Block,
        count_changed: bool,
    ) {
        let flags = MemFlagsData::trusted();
        let old = builder.ins().load(types::I64, flags, frame, FRAME_COUNT);
        let capacity = builder.ins().load(types::I64, flags, frame, FRAME_CAPACITY);
        let invalid = builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, old, capacity);
        continue_unless(builder, invalid, slow);

        let done = (!count_changed).then(|| {
            let changed = builder.ins().icmp(IntCC::NotEqual, old, count);
            let update = builder.create_block();
            let done = builder.create_block();
            builder.ins().brif(changed, update, &[], done, &[]);
            builder.switch_to_block(update);
            builder.seal_block(update);
            done
        });
        let domain = builder
            .ins()
            .load(types::I64, flags, self.context, DOMAIN_ROOT_COUNT);
        let registered = builder.create_block();
        let frame_only = builder.create_block();
        if count_changed {
            builder.set_cold_block(registered);
            builder.set_cold_block(frame_only);
        }
        builder.ins().brif(domain, registered, &[], frame_only, &[]);
        builder.switch_to_block(registered);
        builder.seal_block(registered);
        let count_flags = MemFlagsData::new().with_aligned();
        let all = builder.ins().load(types::I64, count_flags, domain, 0);
        let (other, underflow) = builder.ins().usub_overflow(all, old);
        let (total, overflow) = builder.ins().uadd_overflow(other, count);
        let invalid = builder.ins().bor(underflow, overflow);
        continue_unless(builder, invalid, slow);
        builder.ins().store(count_flags, total, domain, 0);
        builder.ins().jump(frame_only, &[]);

        builder.switch_to_block(frame_only);
        builder.seal_block(frame_only);
        builder.ins().store(flags, count, frame, FRAME_COUNT);
        if let Some(done) = done {
            builder.ins().jump(done, &[]);
            builder.switch_to_block(done);
            builder.seal_block(done);
        }
    }

    /// Returns the native poll state carried to an adjacent inlined call.
    /// Zero directs that call through the runtime.
    pub(super) fn lower(
        self,
        builder: &mut FunctionBuilder<'_>,
        fresh: Option<(Value, Value)>,
        reuse_if_count: Option<Value>,
        pending_clear: bool,
        precedes_pair: bool,
        slow_poll: impl FnOnce(&mut FunctionBuilder<'_>),
    ) -> Value {
        let slow = builder.create_block();
        builder.set_cold_block(slow);
        let done = builder.create_block();
        let fast_state = builder.append_block_param(done, types::I64);
        let next = self.guard_reusing_checks(builder, slow, pending_clear, precedes_pair);
        if let Some((frame, count)) = fresh {
            let publish = |builder: &mut FunctionBuilder<'_>, count_changed| {
                if self.local.is_none() {
                    self.guard_frame_access(builder, frame, slow);
                }
                self.commit_stored_roots(builder, frame, count, slow, count_changed);
            };
            if let Some(already_published) = reuse_if_count {
                let commit = builder.create_block();
                let ready = builder.create_block();
                builder.set_cold_block(commit);
                builder
                    .ins()
                    .brif(already_published, ready, &[], commit, &[]);
                builder.switch_to_block(commit);
                builder.seal_block(commit);
                // The earlier comparison detected a different count. Root
                // buffer growth preserves the count, and only the fast poll
                // guard reaches this commit.
                publish(builder, true);
                builder.ins().jump(ready, &[]);
                builder.switch_to_block(ready);
                builder.seal_block(ready);
            } else {
                publish(builder, false);
            }
        }
        self.finish_local(builder, next, 1);
        builder.ins().jump(done, &[next.into()]);

        builder.switch_to_block(slow);
        builder.seal_block(slow);
        self.flush(builder);
        // Only the runtime fallback can fail. Check its status before
        // rejoining the native path so it needs no merged status value.
        slow_poll(builder);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().jump(done, &[zero.into()]);
        builder.switch_to_block(done);
        builder.seal_block(done);
        fast_state
    }
}

pub(super) fn frame_count_matches(
    builder: &mut FunctionBuilder<'_>,
    frame: Value,
    expected: Value,
) -> Value {
    let count = builder
        .ins()
        .load(types::I64, MemFlagsData::trusted(), frame, FRAME_COUNT);
    builder.ins().icmp(IntCC::Equal, count, expected)
}

pub(super) fn continue_unless(builder: &mut FunctionBuilder<'_>, condition: Value, slow: Block) {
    let ready = builder.create_block();
    if builder
        .current_block()
        .is_some_and(|block| builder.func.layout.is_cold(block))
    {
        builder.set_cold_block(ready);
    }
    builder.ins().brif(condition, slow, &[], ready, &[]);
    builder.switch_to_block(ready);
    builder.seal_block(ready);
}

fn increment(builder: &mut FunctionBuilder<'_>, context: Value, offset: i32, amount: i64) {
    let flags = MemFlagsData::trusted();
    let previous = builder.ins().load(types::I64, flags, context, offset);
    let next = builder.ins().iadd_imm_s(previous, amount);
    builder.ins().store(flags, next, context, offset);
}
