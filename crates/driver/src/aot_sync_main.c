/* Shared by the static runtime and the synchronous native wrapper. */
static int rinzu_aot_sync_run(int argc, char **argv, int64_t (*entry)(void *), const char *name,
                              uint64_t file, uint32_t start, uint32_t end) {
  rinzu_standalone_interrupt_normalize();
  if (rinzu_resource_report_from_env())
    return 1;
  rinzu_aot_source_native_startup();
  rinzu_report_begin();
  RinzuContext context = {0};
  context.data.program_argc = argc;
  context.data.program_argv = argv;
  const char *cancel = getenv("RINZU_CANCEL_AFTER_POLLS");
  const char *maximum = getenv("RINZU_MAX_ALLOCATIONS");
  const char *shutdown = getenv("RINZU_SHUTDOWN_AFTER_POLLS");
  if (cancel)
    context.cancel_after = strtoull(cancel, NULL, 10);
  if (maximum)
    context.max_allocations = strtoull(maximum, NULL, 10);
  if (shutdown)
    context.shutdown_after = strtoull(shutdown, NULL, 10);
  rinzu_activity_t *activity = rinzu_owner_activity_prepare(
      rinzu_context_transitions(&context), RINZU_ACTIVITY_MANAGED, name, file, start, end, 0);
  rinzu_activity_start(activity);
  int64_t result = entry(&context);
  rinzu_activity_end(activity);
  rinzu_baseline_leave_dispatch(&context);
  context.data.program_arguments = 0;
  rinzu_failure_forget_managed(&context.pending.current);
  rinzu_managed_collect(&context.data, &context.roots);
  if (context.data.objects != 0)
    rinzu_failure_fatal();
  rinzu_owner_transition_finish(rinzu_context_transitions(&context));
  if (context.native_calls || !rinzu_aot_source_native_baseline())
    rinzu_failure_fatal();
  rinzu_aot_source_native_evidence();
  if (context.return_roots)
    rinzu_failure_fatal();
  rinzu_aot_userdata_evidence(&context);
  rinzu_failure_print(&context.pending);
  rinzu_failure_print_traces(&context.pending);
  const uint64_t primary = context.pending.current.primary;
  const char *outcome =
      primary == 2 ? "cancelled" : (primary && primary != 4 ? "failure" : "success");
  printf("RINZU_RESULT=%lld\n", (long long)result);
  printf("RINZU_FAILURE=%s\n", rinzu_failure_name(primary));
  printf("RINZU_TRACE={\"schema\":\"rinzu.event-trace\",\"version\":1,\"producer\":\"rinzu-aot\","
         "\"context\":{\"engine\":\"baseline-aot\",\"resume-domain\":\"main\","
         "\"resource-baseline\":\"true\",\"shutdown\":\"complete\"},\"events\":["
         "{\"sequence\":0,\"domain\":\"main\",\"task\":\"main\",\"kind\":\"task-start\"},"
         "{\"sequence\":1,\"domain\":\"main\",\"task\":\"main\",\"kind\":\"task-complete\","
         "\"outcome\":\"%s\"}]}\n",
         outcome);
  int exit_code = primary && primary != 4 ? 1 : 0;
#ifdef RINZU_AOT_SYNC_EXIT_STATUS
  if (!exit_code)
    exit_code = context.exit_status;
#endif
  rinzu_failure_dispose(&context.pending);
  rinzu_managed_dispose(&context.roots);
  rinzu_aot_userdata_finish(&context);
  if (context.return_roots)
    rinzu_failure_fatal();
  rinzu_managed_data_dispose(&context.data);
  if (rinzu_report_flush())
    exit_code = 1;
  if (rinzu_resource_report_finish())
    exit_code = 1;
  return exit_code;
}
