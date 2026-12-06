/* Common precompiled AOT runtime and executable entry point. */
#define RINZU_RUNTIME_IMPLEMENTATION
#include "runtime.h"

#include "rinzu/callback_consumption.h"
#include "rinzu/callback_return.h"
#include "rinzu/foreign_queue.h"
#include "rinzu/source_async.h"

#define RINZU_PROGRAM_API

#if defined(__APPLE__) || (defined(__linux__) && defined(__x86_64__) && defined(__GLIBC__))
_Static_assert(offsetof(RinzuContext, pending) + offsetof(rinzu_failure_state_t, current) +
                       offsetof(rinzu_failure_t, primary) ==
                   200,
               "private pending primary offset");
_Static_assert(sizeof(((RinzuContext *)0)->pending.current.primary) == 8, "pending primary width");
_Static_assert(offsetof(RinzuContext, failure_origin) == 904, "private failure origin offset");
_Static_assert(sizeof(((RinzuContext *)0)->failure_origin) == 8, "failure origin width");
_Static_assert(_Alignof(RinzuContext) >= 8, "private Context alignment");
#define RINZU_FIELD_OFFSET(type, field, offset)                                                    \
  _Static_assert(offsetof(type, field) == offset, "private generated-code layout")
RINZU_FIELD_OFFSET(RinzuContext, shared_data, 832);
RINZU_FIELD_OFFSET(RinzuContext, source, 880);
RINZU_FIELD_OFFSET(RinzuContext, data, 416);
RINZU_FIELD_OFFSET(rinzu_managed_data_t, live_views, 168);
RINZU_FIELD_OFFSET(rinzu_managed_data_t, view_allocations, 176);
RINZU_FIELD_OFFSET(rinzu_managed_frame_t, count, 8);
RINZU_FIELD_OFFSET(rinzu_managed_frame_t, capacity, 16);
RINZU_FIELD_OFFSET(rinzu_managed_frame_t, writing, 32);
_Static_assert(offsetof(RinzuContext, roots) +
                       offsetof(rinzu_managed_roots_t, domain_published_count) ==
                   360,
               "private Domain root count pointer offset");
_Static_assert(offsetof(RinzuContext, roots) + offsetof(rinzu_managed_roots_t, current) == 376,
               "private current managed frame pointer offset");
RINZU_FIELD_OFFSET(rinzu_managed_data_t, lookup_cache, 232);
RINZU_FIELD_OFFSET(rinzu_managed_data_t, byte_slices, 336);
RINZU_FIELD_OFFSET(rinzu_managed_slice_entry_t, key, 0);
RINZU_FIELD_OFFSET(rinzu_managed_slice_entry_t, tail, 8);
RINZU_FIELD_OFFSET(rinzu_managed_slice_entry_t, length, 16);
RINZU_FIELD_OFFSET(rinzu_managed_slice_entry_t, value, 24);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, identity, 0);
_Static_assert(sizeof(rinzu_managed_slice_entry_t) == 32 && RINZU_MANAGED_SLICE_CAPACITY == 4096 &&
                   RINZU_MANAGED_SLICE_PROBES == 4 && RINZU_MANAGED_SLICE_WORD_ROTATION == 31 &&
                   RINZU_MANAGED_SLICE_WORD_MIX == UINT64_C(0x9e3779b185ebca87),
               "private short-slice cache layout and key");
RINZU_FIELD_OFFSET(rinzu_managed_data_t, native_record_loans, 56);
RINZU_FIELD_OFFSET(rinzu_managed_lookup_entry_t, identity, 0);
RINZU_FIELD_OFFSET(rinzu_managed_lookup_entry_t, value, 8);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, kind, 8);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, collection_building, 40);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, type, 72);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, count, 80);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, has_variant, 92);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, slots, 96);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, sequence_map_identity, 80);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, sequence_map_slot, 88);
RINZU_FIELD_OFFSET(rinzu_managed_slot_t, bits, 0);
RINZU_FIELD_OFFSET(RinzuContext, worker, 88);
RINZU_FIELD_OFFSET(RinzuContext, polls, 912);
RINZU_FIELD_OFFSET(RinzuContext, domain_polls, 920);
RINZU_FIELD_OFFSET(RinzuContext, allocations, 928);
RINZU_FIELD_OFFSET(RinzuContext, cancel_after, 936);
RINZU_FIELD_OFFSET(RinzuContext, shutdown_after, 952);
RINZU_FIELD_OFFSET(RinzuContext, cancel_requested, 976);
RINZU_FIELD_OFFSET(RinzuContext, shutdown_requested, 980);
RINZU_FIELD_OFFSET(RinzuContext, explicit_shutdown, 992);
RINZU_FIELD_OFFSET(rinzu_async_future_t, cancel_requested, 524);
_Static_assert(sizeof(((rinzu_async_future_t *)0)->cancel_requested) == 4,
               "private Worker cancellation flag width");
RINZU_FIELD_OFFSET(rinzu_managed_data_t, future_gc_due, 32);
RINZU_FIELD_OFFSET(rinzu_managed_data_t, gc, 264);
RINZU_FIELD_OFFSET(rinzu_gc_policy_t, allocated, 0);
RINZU_FIELD_OFFSET(rinzu_gc_policy_t, budget, 8);
RINZU_FIELD_OFFSET(rinzu_gc_policy_t, stress, 16);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, length, 32);
RINZU_FIELD_OFFSET(rinzu_managed_value_t, bytes, 48);
_Static_assert(offsetof(RinzuContext, roots) + offsetof(rinzu_managed_roots_t, publications) == 408,
               "private root publication counter offset");
_Static_assert(RINZU_MANAGED_STRING == 1 && RINZU_MANAGED_BYTES == 3 && sizeof(size_t) == 8 &&
                   sizeof(int) == 4 && sizeof(unsigned) == 4 &&
                   __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__,
               "private native poll and sequence representation");

_Static_assert(sizeof(rinzu_managed_lookup_entry_t) == 16 && sizeof(rinzu_managed_slot_t) == 16 &&
                   sizeof(((rinzu_managed_value_t *)0)->kind) == 4 &&
                   sizeof(((rinzu_managed_value_t *)0)->has_variant) == 4 &&
                   RINZU_MANAGED_LOOKUP_CACHE_CAPACITY == 4096 && RINZU_MANAGED_COMPOSITE == 4,
               "private field-cache entries");
#undef RINZU_FIELD_OFFSET
#endif

#define rinzu_program_sources (rinzu_app_v6.sources)
#define rinzu_program_source_count (rinzu_app_v6.source_count)
#define rinzu_program_display (rinzu_app_v6.display)
#define rinzu_list_length_overflow (rinzu_app_v6.list_length_overflow)
#define rinzu_map_length_overflow (rinzu_app_v6.map_length_overflow)

rinzu_value_schema_t rinzu_program_schema;

static int rinzu_aot_init_program_schema(void) {
  return rinzu_value_schema_init(&rinzu_program_schema, rinzu_app_v6.types,
                                 rinzu_app_v6.type_count);
}

__attribute__((noinline, cold)) void rinzu_context_configure_data(rinzu_managed_data_t *data) {
  if (rinzu_managed_configure_values(data, &rinzu_program_schema))
    rinzu_failure_fatal();
  data->source_entries = rinzu_program_sources;
  data->source_entry_count = rinzu_program_source_count;
}

static const char *rinzu_error_trace_function_name(int64_t function) {
  if ((uint64_t)function >= rinzu_app_v6.function_count)
    rinzu_failure_fatal();
  return rinzu_app_v6.functions[function].name;
}

int64_t rinzu_baseline_resolve_dispatch(void *raw, int64_t function) {
  (void)raw;
  if ((uint64_t)function >= rinzu_app_v6.function_count)
    return 0;
  return (int64_t)(intptr_t)rinzu_app_v6.functions[function].address;
}

static void rinzu_static_async_observe(RinzuContext *context, const rinzu_failure_t *failure) {
  if (context->async)
    rinzu_app_v6.async_runtime->observe(context, failure);
}

static inline int rinzu_aot_async_cancelled(RinzuContext *context) {
  return context->cancel_requested ||
         (context->worker &&
          atomic_load_explicit(&context->worker->cancel_requested, memory_order_acquire));
}

static inline int rinzu_aot_async_root_shutdown(RinzuContext *context) {
  return context->explicit_shutdown && *context->explicit_shutdown;
}

#define rinzu_aot_async_observe rinzu_static_async_observe
#include "../aot_error_trace.c"
#include "../../../runtime/src/stdio.c"
#include "../aot_report.c"
#include "../../../runtime/src/display.c"
#include "../aot_transition.c"
#include "../aot_return.c"
#include "../aot_userdata.c"
#include "../aot_safepoint.c"
#include "../aot_control.c"
#include "../aot_collections.c"
#include "../aot_arguments.c"

/* Only the application's JSON descriptor references the parser member. */
static int64_t rinzu_aot_dispatch_json(RinzuContext *context, rinzu_managed_data_t *data,
                                       int64_t operation, size_t result, const uint64_t *types,
                                       const uint64_t *bits, rinzu_managed_value_t *const *values) {
  const rinzu_aot_json_t *json = rinzu_app_v6.json;
  if (!json)
    rinzu_failure_fatal();
  return json->operation(context, data, operation, result, types, bits, values);
}

#define RINZU_AOT_HAS_JSON 1
#define rinzu_aot_json_operation rinzu_aot_dispatch_json
#include "../aot_data.c"
#undef rinzu_aot_json_operation
#undef RINZU_AOT_HAS_JSON
#include "../aot_stdio.c"
#include "../aot_errors.c"
#include "../aot_value_ops.c"
#undef rinzu_aot_async_observe

static int rinzu_aot_native_resource_snapshot(rinzu_aot_native_resource_t *resource) {
  if (!rinzu_app_v6.native_api)
    return 0;
  rinzu_app_v6.native_api->resource(resource);
  return 1;
}

#define RINZU_RESOURCE_SOURCES (rinzu_app_v6.source_files_json)
#define RINZU_RESOURCE_NATIVE_STATS rinzu_aot_native_resource_snapshot
#define RINZU_RESOURCE_HAS_SUPPLANT (rinzu_app_v6.supplant != NULL)
#include "rinzu/resource_report.h"

int rinzu_aot_resource_begin(void) {
#ifdef RINZU_PRECOMPILED_JIT
  const char *path = rinzu_jit_options->resource_path;
  return path ? rinzu_resource_report_start(path, rinzu_jit_options->resource_interval) : 0;
#else
  return rinzu_resource_report_from_env();
#endif
}

int rinzu_aot_resource_finish(void) {
  return rinzu_resource_report_finish();
}

#include "../aot_sync_main.c"

int rinzu_aot_run_sync(int argc, char **argv, const rinzu_aot_function_t *entry) {
  return rinzu_aot_sync_run(argc, argv, (int64_t (*)(void *))entry->address, entry->name,
                            entry->file, entry->start, entry->end);
}

int64_t rinzu_baseline_task_control(void *raw, int64_t kind, int64_t status) {
  if (rinzu_app_v6.async_runtime)
    return rinzu_app_v6.async_runtime->task_control(raw, kind, status);
#ifdef RINZU_AOT_SYNC_EXIT_STATUS
  if (kind == 4) { /* TaskControlKind::ExitStatus */
    if (status < 0 || status > 255)
      return 0;
    ((RinzuContext *)raw)->exit_status = (int)status;
    return 1;
  }
#endif
  rinzu_failure_fatal();
  return 0;
}

static int rinzu_aot_valid_tables(const rinzu_aot_app_t *app) {
  if (!app->start || !app->functions || !app->function_count || app->entry >= app->function_count ||
      !app->types || !app->display || !app->slot_references || !app->type_count ||
      (app->source_count && !app->sources) || !app->source_files_json ||
      (app->list_length_overflow != SIZE_MAX && app->list_length_overflow >= app->type_count) ||
      (app->map_length_overflow != SIZE_MAX && app->map_length_overflow >= app->type_count))
    return 0;
  for (size_t i = 0; i < app->function_count; ++i) {
    const rinzu_aot_function_t *function = &app->functions[i];
    if (!function->address || !function->name || function->start > function->end)
      return 0;
  }
  if (app->async_runtime) {
    const rinzu_aot_async_api_t *runtime = app->async_runtime;
    if (!app->async_calls || !runtime->observe || !runtime->task_control ||
        !runtime->callback_parent_scope || !runtime->callback_enter_scope ||
        !runtime->callback_leave_scope)
      return 0;
    for (size_t i = 0; i < app->function_count; ++i) {
      const rinzu_aot_async_call_t *call = &app->async_calls[i];
      if (!call->kind)
        continue;
      if ((call->kind != RINZU_AOT_CALL_WORKER && call->kind != RINZU_AOT_CALL_TASK) ||
          !call->invoke || !call->label || (call->count && !call->parameters) ||
          call->count > INT64_MAX / sizeof(uint64_t) || call->result_type >= app->type_count ||
          call->result_kind > RINZU_ASYNC_FUTURE)
        return 0;
      for (size_t j = 0; j < call->count; ++j)
        if (call->parameters[j] >= app->type_count)
          return 0;
    }
  } else if (app->async_calls || app->file_read || app->timer) {
    return 0;
  }
  if (app->supplant && (!app->async_runtime || !app->native_api || !app->supplant->init ||
                        !app->supplant->finish || !app->supplant->drive || !app->supplant->cancel))
    return 0;
  if (app->native_api) {
    const rinzu_aot_native_api_t *api = app->native_api;
    if (!app->native || !api->valid || !api->startup || !api->baseline || !api->evidence ||
        !api->resource || !api->valid(app->native))
      return 0;
  } else if (app->native) {
    return 0;
  }
  const rinzu_aot_json_t *json = app->json;
  return !json || (json->operation && json->errors &&
                   (!json->type_count || (json->types && json->type_count == app->type_count)) &&
                   (!json->field_count || (json->fields && json->names && json->name_count)));
}

static int rinzu_aot_application_run(int argc, char **argv) {
  const rinzu_aot_app_t *app = &rinzu_app_v6;
  if (app->size != sizeof(*app) || app->abi != RINZU_AOT_APP_ABI) {
    fputs("Rinzu AOT application descriptor ABI mismatch\n", stderr);
    return 86;
  }
  if (!rinzu_aot_valid_tables(app) || rinzu_aot_init_program_schema()) {
    fputs("invalid Rinzu AOT application descriptor\n", stderr);
    return 86;
  }
  const rinzu_aot_function_t *entry = &app->functions[app->entry];
  int result = app->start(argc, argv, entry);
  rinzu_value_schema_dispose(&rinzu_program_schema);
  return result;
}

#ifdef RINZU_PRECOMPILED_JIT
#include "jit_runtime.c"
#else
int main(int argc, char **argv) {
  return rinzu_aot_application_run(argc, argv);
}
#endif

#undef RINZU_PROGRAM_API
