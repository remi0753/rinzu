#ifndef RINZU_AOT_ASYNC_STATE_H
#define RINZU_AOT_ASYNC_STATE_H

/* Private AOT source runtime; native physical entry points use their own ABI. */
enum {
  RINZU_EVENT_TASK_START,
  RINZU_EVENT_TASK_SUCCESS,
  RINZU_EVENT_TASK_FAILURE,
  RINZU_EVENT_TASK_CANCELLED,
  RINZU_EVENT_AWAIT_WORKER,
  RINZU_EVENT_AWAIT_FILE,
  RINZU_EVENT_AWAIT_TIMER,
  RINZU_EVENT_AWAIT_ASYNC,
  RINZU_EVENT_AWAIT_READY,
  RINZU_EVENT_NATIVE_ENTER,
  RINZU_EVENT_NATIVE_LEAVE,
  RINZU_EVENT_CALLBACK_ENTER,
  RINZU_EVENT_CALLBACK_LEAVE,
  RINZU_EVENT_AWAIT_SUPPLANT
};
typedef struct RinzuAsyncEvent {
  unsigned kind;
  uint64_t future, scope;
  struct RinzuAsyncEvent *next;
} RinzuAsyncEvent;
typedef struct RinzuFutureAdmission {
  uint64_t future, parent_task, ordinal;
  struct RinzuFutureAdmission *next;
} RinzuFutureAdmission;
typedef struct RinzuAwaitedValue {
  unsigned kind;
  uint64_t bits, scope, future;
  struct RinzuAwaitedValue *next;
} RinzuAwaitedValue;
typedef struct RinzuAsyncResultRoot {
  /* Optional handle: zero is a strong physical-return pin, not Future ID 0. */
  uint64_t future_handle;
  rinzu_managed_roots_t roots;
  rinzu_managed_root_set_t entry;
  struct RinzuAsyncResultRoot *next;
} RinzuAsyncResultRoot;
typedef struct RinzuTaskScope {
  uint64_t identity, depth, cleanup_region;
  rinzu_child_scope_t body, cleanup;
  rinzu_child_scope_t *parent;
  int cleaning, allow_cancel;
  struct RinzuTaskScope *previous;
} RinzuTaskScope;
#ifdef RINZU_AOT_HAS_SUPPLANT
typedef struct RinzuSupplant RinzuSupplant;
#endif
typedef struct RinzuCompletionTurn {
  uint64_t identity;
  RinzuAsyncTask *task;
  rinzu_child_scope_t *scope;
  rinzu_ready_work_t *ready;
  struct RinzuCompletionTurn *next, *previous;
  int settled;
} RinzuCompletionTurn;
struct RinzuAsyncTask {
  RinzuContext context;
  rinzu_continuation_t continuation;
  rinzu_child_scope_t children;
  rinzu_async_future_t *future;
  rinzu_async_future_t *waiting;
  RinzuCompletionTurn completion_turn;
  int waiting_for_completion;
  rinzu_async_ready_waiter_t readiness;
  rinzu_wait_dependency_t *wait_dependency;
  rinzu_source_position_t function_source;
  const char *function_label;
  int64_t index;
  uint64_t *arguments;
  size_t count;
  size_t result_type;
  RinzuAsyncResultRoot *result_root;
  struct RinzuAsyncTask *next, *previous;
  struct RinzuAsyncTask *ready_next, *ready_previous;
  int ready_queued;
  /* This bottom frame and its typed root slots have exactly the task lifetime.
     Completed Future result roots remain independently allocated. */
  rinzu_managed_frame_t argument_frame;
  uint64_t argument_storage[];
};
struct RinzuAsyncState {
  rinzu_async_runtime_t runtime;
  rinzu_async_future_t *retired_evidence;
  rinzu_child_scope_t children;
  const char *executable;
  RinzuAsyncEvent *events, *events_tail;
  RinzuFutureAdmission *admissions, *admissions_tail;
  RinzuAwaitedValue *values, *values_tail;
  RinzuContext *root;
  RinzuAsyncTask *tasks;
  RinzuAsyncTask *ready_head, *ready_tail;
  RinzuCompletionTurn *completion_head, *completion_tail;
  size_t ready_count;
  unsigned ready_order;
  RinzuAsyncResultRoot *result_roots;
  size_t next_future_gc;
  size_t peak_future_records, gc_retired_futures;
  rinzu_continuation_t root_continuation;
  rinzu_activity_t *root_activity;
  rinzu_source_position_t root_source;
  const char *root_label;
  rinzu_continuation_accounting_t continuations;
  uint64_t polls;
  size_t started_workers, started_files, started_timers, started_native_completions;
  int first_await_seen, explicit_shutdown;
  int exit_status;
  size_t first_await_workers, first_await_files;
#ifdef RINZU_AOT_HAS_SUPPLANT
  rinzu_supplant_t supplant_gate;
  RinzuSupplant *supplants, *active_supplant;
  rinzu_foreign_queue_t *foreign_queue;
  rinzu_owner_dispatcher_t *dispatcher;
#endif
};

static inline RinzuAsyncState *rinzu_aot_async_state(RinzuContext *context) {
  if (!context->async)
    rinzu_failure_fatal();
  rinzu_async_owner(&context->async->runtime);
  return context->async;
}

#ifdef RINZU_AOT_HAS_SUPPLANT
#define RINZU_AOT_ASYNC_INTERNAL __attribute__((visibility("hidden")))
RINZU_AOT_ASYNC_INTERNAL void rinzu_aot_async_event(void *, unsigned, uint64_t);
int64_t rinzu_baseline_async_await(void *, int64_t, int64_t);
RINZU_AOT_ASYNC_INTERNAL void rinzu_aot_async_release_result(RinzuAsyncState *,
                                                             RinzuAsyncResultRoot *);
RINZU_AOT_ASYNC_INTERNAL void rinzu_aot_async_wait(RinzuContext *, rinzu_async_future_t *);
RINZU_AOT_ASYNC_INTERNAL int rinzu_aot_dispatcher_ready(void *, unsigned);
RINZU_AOT_ASYNC_INTERNAL int rinzu_aot_dispatcher_can_enter(void *);
RINZU_AOT_ASYNC_INTERNAL int rinzu_aot_dispatcher_step(void *, unsigned);
RINZU_AOT_ASYNC_INTERNAL void rinzu_aot_completion_wake(void *);
#else
#define RINZU_AOT_ASYNC_INTERNAL static
#endif

#endif
