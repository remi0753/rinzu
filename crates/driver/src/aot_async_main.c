/* Shared startup and settlement for AOT and the compiled continuation runtime. */
#define RINZU_AOT_RESOURCE_STARTUP()                                                               \
  do {                                                                                             \
    if (rinzu_resource_report_from_env())                                                          \
      return 1;                                                                                    \
  } while (0)

static int rinzu_aot_async_run(int argc, char **argv, int64_t (*entry)(void *), const char *label,
                               uint64_t file, uint32_t start, uint32_t end) {
#ifndef RINZU_PRECOMPILED_JIT
  rinzu_standalone_interrupt_normalize();
#endif
  RINZU_AOT_RESOURCE_STARTUP();
  rinzu_aot_start_native();
  rinzu_report_begin();
  RinzuContext context = {0};
  RinzuAsyncState async = {0};
  context.data.program_argc = argc;
  context.data.program_argv = argv;
  rinzu_async_init(&async.runtime);
#ifdef RINZU_AOT_TEST_TASK_LIMIT
  async.runtime.main_task_limit = RINZU_AOT_TEST_TASK_LIMIT;
#endif
  async.executable = argv[0];
  context.async = &async;
  async.root = &context;
  async.runtime.admission_hook = rinzu_aot_async_admission;
  async.runtime.admission_context = &async;
#ifdef RINZU_PRECOMPILED_JIT
  async.runtime.record_evidence = rinzu_jit_options->record_evidence;
#else
  async.runtime.record_evidence = getenv("RINZU_TRANSPORT_EVIDENCE") != NULL;
#endif
#ifdef RINZU_AOT_HAS_SUPPLANT
  rinzu_aot_supplant_init(&async);
#endif
  context.explicit_shutdown = &async.explicit_shutdown;
  context.domain_polls = &async.polls;
  rinzu_continuation_init_root(&async.root_continuation);
  context.shared_data = &context.data;
  rinzu_managed_attach_roots(context.shared_data, &context.domain_roots, &context.roots);
  context.data.future_context = &async;
  context.data.future_begin = rinzu_aot_future_begin;
  context.data.future_mark = rinzu_aot_future_mark;
  context.data.future_sweep = rinzu_aot_future_sweep;
  async.future_gc = (rinzu_future_gc_budget_t){&async.runtime.records, RINZU_FUTURE_GC_MINIMUM};
  context.data.future_gc = &async.future_gc;
  rinzu_child_init(&async.children);
  async.runtime.scope = &async.children;
#ifdef RINZU_PRECOMPILED_JIT
  context.cancel_after = rinzu_jit_options->cancel_after;
  context.shutdown_after = rinzu_jit_options->shutdown_after;
#else
  const char *cancel = getenv("RINZU_CANCEL_AFTER_POLLS");
  if (cancel)
    context.cancel_after = strtoull(cancel, NULL, 10);
  const char *shutdown = getenv("RINZU_SHUTDOWN_AFTER_POLLS");
  if (shutdown)
    context.shutdown_after = strtoull(shutdown, NULL, 10);
#endif
  ASYNC_EVENT(&context, RINZU_EVENT_TASK_START, 0);
  async.root_source = (rinzu_source_position_t){file, start, end, 1};
  async.root_label = label;
  async.root_activity = rinzu_owner_activity_prepare(
      rinzu_context_transitions(&context), RINZU_ACTIVITY_MANAGED, async.root_label,
      async.root_source.file, async.root_source.start_byte, async.root_source.end_byte, 0);
  rinzu_activity_start(async.root_activity);
  int64_t result = entry(&context);
  if (async.root_activity) {
    rinzu_activity_end(async.root_activity);
    async.root_activity = NULL;
  }
  rinzu_baseline_leave_dispatch(&context);
  rinzu_managed_collect(&context.data, &context.roots);
  rinzu_aot_async_close(&context);
  rinzu_managed_collect(&context.data, &context.roots);
  if (context.pending.current.primary)
    result = 0;
  rinzu_aot_async_credit_evidence(&async);
  rinzu_aot_typed_heap_evidence(&async);
#ifdef RINZU_AOT_HAS_SUPPLANT
  rinzu_aot_supplant_finish(&async);
#endif
  context.data.future_context = NULL;
  context.data.future_begin = NULL;
  context.data.future_mark = NULL;
  context.data.future_sweep = NULL;
  context.data.future_gc = NULL;
  RINZU_NATIVE_LIFETIME_EVENT("shutdown", 0, 0, 0);
  rinzu_async_dispose(&async.runtime);
  RINZU_NATIVE_LIFETIME_EVENT("env_free", 0, 0, 0);
  rinzu_child_dispose(&async.children);
  context.data.program_arguments = 0;
  rinzu_failure_forget_managed(&context.pending.current);
  rinzu_managed_collect(&context.data, &context.roots);
  rinzu_owner_transition_finish(rinzu_context_transitions(&context));
  int baseline = !async.runtime.records && !async.runtime.domains && !async.runtime.in_flight &&
                 !async.runtime.transport_bytes && !context.roots.depth && !context.data.objects &&
                 !async.tasks && !async.continuations.live && !async.continuations.mapped_bytes &&
                 context.data.root_sets == &context.domain_roots && !context.domain_roots.next;
  ASYNC_EVENT(
      &context,
      context.pending.current.primary == 2
          ? RINZU_EVENT_TASK_CANCELLED
          : (context.pending.current.primary ? RINZU_EVENT_TASK_FAILURE : RINZU_EVENT_TASK_SUCCESS),
      0);
  if (context.native_calls || !rinzu_aot_source_native_baseline())
    rinzu_failure_fatal();
  rinzu_aot_source_native_evidence();
  if (context.return_roots)
    rinzu_failure_fatal();
  rinzu_aot_userdata_evidence(&context);
  rinzu_failure_print(&context.pending);
  rinzu_failure_print_traces(&context.pending);
  printf("RINZU_RESULT=%lld\n", (long long)result);
  printf("RINZU_FAILURE=%s\n", rinzu_failure_name(context.pending.current.primary));
  printf("RINZU_FAILURE_MESSAGE=%s\n",
         rinzu_failure_is_error(context.pending.current.primary)
             ? rinzu_managed_error_text(context.pending.current.primary)
             : rinzu_failure_name(context.pending.current.primary));
  printf("RINZU_TRANSPORT=%zu,%zu,%zu,%zu,%zu,%zu\n", async.runtime.domains,
         async.runtime.peak_domains, async.runtime.in_flight, async.runtime.peak_in_flight,
         async.runtime.transport_bytes, async.runtime.peak_transport_bytes);
  printf("RINZU_CONTINUATIONS=%zu,%zu,%zu,%zu\n", async.continuations.live,
         async.continuations.peak_live, async.continuations.mapped_bytes,
         async.continuations.peak_mapped_bytes);
  printf("RINZU_FUTURE_GC=%zu,%zu,%zu\n", async.peak_future_records, async.gc_retired_futures,
         async.runtime.records);
  printf("RINZU_STARTED_CHILDREN=%zu,%zu\n", async.started_workers, async.started_files);
  printf("RINZU_STARTED_TIMERS=%zu\n", async.started_timers);
  printf("RINZU_NATIVE_COMPLETIONS=%zu\n", async.started_native_completions);
  printf("RINZU_STARTED_BEFORE_FIRST_AWAIT=%zu,%zu\n", async.first_await_workers,
         async.first_await_files);
  rinzu_aot_async_print(&async, baseline);
  int exit_code = ((context.pending.current.primary &&
                    !(context.pending.current.primary == 4 && async.explicit_shutdown &&
                      !context.pending.current.head)) ||
                   !baseline)
                      ? 1
                      : async.exit_status;
  rinzu_managed_detach_roots(context.shared_data, &context.domain_roots);
  rinzu_failure_dispose(&context.pending);
  rinzu_managed_dispose(&context.roots);
  rinzu_aot_userdata_finish(&context);
  if (context.return_roots)
    rinzu_failure_fatal();
  rinzu_managed_data_dispose(&context.data);
  if (rinzu_report_flush())
    exit_code = 1;
  RINZU_NATIVE_LIFETIME_EVENT("owner_dispose", 0, 0, 0);
  if (rinzu_resource_report_finish())
    exit_code = 1;
  return exit_code;
}

#undef RINZU_AOT_RESOURCE_STARTUP
