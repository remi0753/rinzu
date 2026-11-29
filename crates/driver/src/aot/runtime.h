#ifndef RINZU_STATIC_AOT_RUNTIME_H
#define RINZU_STATIC_AOT_RUNTIME_H

#define RINZU_DESCRIPTOR_RUNTIME 1

#ifdef RINZU_PRECOMPILED_JIT
#include "jit_options.h"
#endif

/* All selected archive members use the same managed identities, resource
 * counters and other image-local storage. */
#ifdef RINZU_RUNTIME_IMPLEMENTATION
#define RINZU_RUNTIME_GLOBAL __attribute__((visibility("hidden")))
#define RINZU_RUNTIME_INITIALIZER(...) = __VA_ARGS__
#else
#define RINZU_RUNTIME_GLOBAL extern __attribute__((visibility("hidden")))
#define RINZU_RUNTIME_INITIALIZER(...)
#endif

#ifdef RINZU_AOT_PREPARATION_TESTING
#include "preparation_probe.h"
#endif

#include <limits.h>
#include <pthread.h>
#include <stdio.h>

int rinzu_report_printf(const char *, ...);
#define printf rinzu_report_printf

#include "rinzu/error_groups.h"
#include "rinzu/managed_composite.h"
#include "rinzu/native_userdata.h"
#include "rinzu/owner_transition.h"
#include "rinzu/runtime.h"
#include "rinzu/standalone_interrupt.h"

#include "app.h"
#include "data_ops.h"

#if defined(__linux__)
#define RINZU_AOT_SYNC_EXIT_STATUS 1
#endif
#include "../aot_context.h"

extern __attribute__((visibility("hidden"))) rinzu_value_schema_t rinzu_program_schema;
void rinzu_context_configure_data(rinzu_managed_data_t *);
static inline rinzu_managed_data_t *rinzu_context_data(RinzuContext *context) {
  rinzu_managed_data_t *data = context->shared_data ? context->shared_data : &context->data;
  if (!data->schema)
    rinzu_context_configure_data(data);
  return data;
}

rinzu_owner_transition_t *rinzu_context_transitions(RinzuContext *);
size_t rinzu_context_native_roots(RinzuContext *);
rinzu_userdata_registry_t *rinzu_context_userdata(RinzuContext *);
void rinzu_aot_userdata_finish(RinzuContext *);
void rinzu_aot_userdata_evidence(RinzuContext *);
void rinzu_aot_throw_error(RinzuContext *, uint64_t);
int64_t rinzu_aot_record_busy(RinzuContext *);
int64_t rinzu_baseline_resolve_dispatch(void *, int64_t);
void rinzu_baseline_leave_dispatch(void *);
int64_t rinzu_baseline_poll(void *, int64_t);
void rinzu_failure_print_traces(const rinzu_failure_state_t *);
int rinzu_aot_resource_begin(void);
int rinzu_aot_resource_finish(void);
void rinzu_report_begin(void);
int rinzu_report_flush(void);

static inline void rinzu_aot_source_native_startup(void) {
  if (rinzu_app_v5.native_api)
    rinzu_app_v5.native_api->startup();
}
static inline void rinzu_aot_start_native(void) {
#ifdef RINZU_PRECOMPILED_JIT
  rinzu_jit_timing_t *timing = rinzu_jit_options->timing;
  uint64_t start = timing ? rinzu_jit_clock() : 0;
#endif
  rinzu_aot_source_native_startup();
#ifdef RINZU_PRECOMPILED_JIT
  if (timing) {
    uint64_t end = rinzu_jit_clock();
    timing->native_startup = start && end >= start ? end - start : 0;
  }
  rinzu_jit_options->ready(rinzu_jit_options->ready_context);
#endif
}
static inline int rinzu_aot_source_native_baseline(void) {
  return !rinzu_app_v5.native_api || rinzu_app_v5.native_api->baseline();
}
static inline void rinzu_aot_source_native_evidence(void) {
  if (rinzu_app_v5.native_api)
    rinzu_app_v5.native_api->evidence();
}

#define rinzu_program_slot_references (rinzu_app_v5.slot_references)
#endif
