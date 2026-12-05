void rinzu_baseline_begin_cleanup(void *raw, int64_t region) {
  RinzuContext *context = raw;
  rinzu_failure_begin_scoped(&context->pending, context->roots.depth, (uint64_t)region);
}
void rinzu_baseline_end_cleanup(void *raw, int64_t region) {
  RinzuContext *context = raw;
  rinzu_failure_end_scoped(&context->pending, context->roots.depth, (uint64_t)region);
}
static __attribute__((noinline, cold)) void rinzu_aot_leave_details(RinzuContext *context) {
  rinzu_baseline_release_return(context);
  rinzu_error_trace_stack_leave(&context->error_trace_stack);
}
void rinzu_baseline_leave_dispatch(void *raw) {
  RinzuContext *context = raw;
  if (context->return_roots || context->error_trace_stack.enabled)
    rinzu_aot_leave_details(context);
  rinzu_managed_leave(&context->roots);
}
int64_t rinzu_baseline_checked_arithmetic(void *raw, int64_t operation, int64_t left,
                                          int64_t right) {
  RinzuContext *context = raw;
  int64_t result = 0;
  int failed = 0;
  switch (operation) {
  case 0:
    failed = __builtin_sub_overflow((int64_t)0, left, &result);
    break;
  case 1:
    failed = __builtin_add_overflow(left, right, &result);
    break;
  case 2:
    failed = __builtin_sub_overflow(left, right, &result);
    break;
  case 3:
    failed = __builtin_mul_overflow(left, right, &result);
    break;
  case 4:
    if (right == 0 || (left == LLONG_MIN && right == -1))
      failed = 1;
    else
      result = left / right;
    break;
  case 5:
    if (right == 0 || (left == LLONG_MIN && right == -1))
      failed = 1;
    else
      result = left % right;
    break;
  default:
    failed = 1;
    break;
  }
  if (failed && context->pending.current.primary == 0)
    rinzu_failure_fail(&context->pending, 1, context->source);
  return result;
}
