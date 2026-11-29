/* Optional archive member reached through the app's async runtime relocation. */
#include "runtime.h"

#define RINZU_PROGRAM_API static
#define RINZU_AOT_HAS_CPU_WORKERS 1

#if defined(__APPLE__) && !defined(RINZU_AOT_NO_SUPPLANT)
#define RINZU_AOT_HAS_SUPPLANT 1
#include "rinzu/owner_dispatcher.h"
#include "rinzu/source_async.h"
#include "rinzu/supplant.h"

static void rinzu_aot_supplant_init(RinzuAsyncState *state) {
  if (rinzu_app_v5.supplant)
    rinzu_app_v5.supplant->init(state);
}
static void rinzu_aot_supplant_finish(RinzuAsyncState *state) {
  if (rinzu_app_v5.supplant)
    rinzu_app_v5.supplant->finish(state);
}
static int rinzu_aot_supplant_drive(RinzuContext *context) {
  return rinzu_app_v5.supplant && rinzu_app_v5.supplant->drive(context);
}
static int rinzu_aot_supplant_cancel(RinzuContext *context, rinzu_async_future_t *future) {
  return rinzu_app_v5.supplant && rinzu_app_v5.supplant->cancel(context, future);
}
#endif

static int64_t rinzu_static_async_task_control(void *, int64_t, int64_t);
#define rinzu_baseline_task_control rinzu_static_async_task_control
#define rinzu_aot_callback_parent_scope rinzu_static_callback_parent_scope
#define rinzu_aot_callback_enter_scope rinzu_static_callback_enter_scope
#define rinzu_aot_callback_leave_scope rinzu_static_callback_leave_scope
#include "../aot_source_async.c"
#undef rinzu_aot_callback_parent_scope
#undef rinzu_aot_callback_enter_scope
#undef rinzu_aot_callback_leave_scope
#undef rinzu_baseline_task_control
#include "../aot_typed_worker.c"

_Static_assert(RINZU_ASYNC_HANDLE_BASE == (UINT64_C(1) << 61), "private Future handle base");

static const rinzu_aot_async_call_t *rinzu_aot_call(int64_t index, uint32_t kind) {
  if ((uint64_t)index >= rinzu_app_v5.function_count)
    rinzu_failure_fatal();
  const rinzu_aot_async_call_t *call = &rinzu_app_v5.async_calls[index];
  if (call->kind != kind)
    rinzu_failure_fatal();
  return call;
}

static void rinzu_aot_async_prepare(RinzuAsyncTask *task) {
  const rinzu_aot_async_call_t *call = rinzu_aot_call(task->index, RINZU_AOT_CALL_TASK);
  if (task->count != call->count || task->future->result_kind != call->result_kind)
    rinzu_failure_fatal();
  const rinzu_aot_function_t *function = &rinzu_app_v5.functions[task->index];
  task->result_type = call->result_type;
  task->function_source =
      (rinzu_source_position_t){function->file, function->start, function->end, 1};
  task->function_label = call->label;
  task->context.source = task->function_source;
  rinzu_managed_data_t *data = rinzu_context_data(&task->context);
  uint64_t *roots = task->argument_frame.roots;
  size_t root_count = 0;
  for (size_t i = 0; i < call->count; ++i) {
    size_t type = call->parameters[i];
    uint64_t bits = task->arguments[i];
    unsigned reference = rinzu_program_slot_references[type];
    if (rinzu_managed_slot_valid(data, type, (rinzu_managed_slot_t){bits, reference}))
      rinzu_failure_fatal();
    const rinzu_value_type_t *layout = &data->schema->types[type];
    if (reference ||
        (layout->kind == RINZU_VALUE_OTHER && layout->scalar_kind == RINZU_VALUE_OTHER_FUTURE))
      roots[root_count++] = bits;
  }
  rinzu_managed_publish(&task->context.roots, roots, (int64_t)root_count);
}

static int64_t rinzu_aot_async_entry(RinzuAsyncTask *task) {
  const rinzu_aot_async_call_t *call = rinzu_aot_call(task->index, RINZU_AOT_CALL_TASK);
  return call->invoke(&task->context, task->arguments);
}

static void rinzu_aot_run_worker(rinzu_async_future_t *future) {
  const rinzu_aot_async_call_t *call = future->aot_worker;
  RinzuContext context = {0};
  context.source = future->source;
  context.worker = future;
#ifdef RINZU_PRECOMPILED_JIT
  context.cancel_after = rinzu_jit_options->cancel_worker_after;
#else
  const char *cancel = getenv("RINZU_CANCEL_WORKER_AFTER_POLLS");
  if (cancel)
    context.cancel_after = strtoull(cancel, NULL, 10);
#endif
  const char *shutdown = getenv("RINZU_SHUTDOWN_WORKER_AFTER_POLLS");
  if (shutdown)
    context.shutdown_after = strtoull(shutdown, NULL, 10);
  if (rinzu_aot_typed_prepare_worker(&context, future)) {
    future->worker_body_entered = 1;
    rinzu_activity_t *activity =
        rinzu_owner_activity_prepare(rinzu_context_transitions(&context), RINZU_ACTIVITY_MANAGED,
                                     call->label, future->source.file, future->source.start_byte,
                                     future->source.end_byte, context.roots.depth);
    rinzu_async_attach_native_board(future, activity->board);
    rinzu_activity_start(activity);
    future->result_slot = (uint64_t)call->invoke(&context, future->arguments);
    rinzu_activity_end(activity);
    future->failure = context.pending.current;
    context.pending.current = (rinzu_failure_t){0};
    future->observed = context.pending.observed;
    context.pending.observed = NULL;
    context.pending.observed_count = 0;
    if (!future->failure.primary)
      rinzu_aot_typed_encode_result(&context, future);
    rinzu_baseline_leave_dispatch(&context);
  }
  rinzu_aot_typed_finish_worker(&context, future);
}

static rinzu_async_future_t *rinzu_aot_worker_request(RinzuContext *context, int64_t index,
                                                      const uint64_t *arguments, int64_t count) {
  const rinzu_aot_async_call_t *call = rinzu_aot_call(index, RINZU_AOT_CALL_WORKER);
  if ((uint64_t)count != call->count)
    rinzu_failure_fatal();
  rinzu_async_future_t *future =
      rinzu_aot_typed_worker(context, call->parameters, arguments, call->count, call->result_kind,
                             call->result_type, rinzu_aot_run_worker, call->label);
  future->aot_worker = call;
  return future;
}

#define rinzu_resource_report_from_env rinzu_aot_resource_begin
#define rinzu_resource_report_finish rinzu_aot_resource_finish
#include "../aot_async_main.c"
#undef rinzu_resource_report_from_env
#undef rinzu_resource_report_finish

int rinzu_aot_run_async(int argc, char **argv, const rinzu_aot_function_t *entry) {
  return rinzu_aot_async_run(argc, argv, (int64_t (*)(void *))entry->address, entry->name,
                             entry->file, entry->start, entry->end);
}

static void rinzu_aot_observe_async(void *raw, const rinzu_failure_t *failure) {
  rinzu_aot_async_observe(raw, failure);
}

static void rinzu_aot_native_event(void *raw, int entering) {
  rinzu_aot_async_event(raw, entering ? RINZU_EVENT_NATIVE_ENTER : RINZU_EVENT_NATIVE_LEAVE, 0);
}

const rinzu_aot_async_api_t rinzu_aot_async_api = {
    rinzu_aot_observe_async,
    rinzu_static_async_task_control,
    rinzu_static_callback_parent_scope,
    rinzu_static_callback_enter_scope,
    rinzu_static_callback_leave_scope,
    rinzu_aot_native_event,
};

#undef RINZU_PROGRAM_API
