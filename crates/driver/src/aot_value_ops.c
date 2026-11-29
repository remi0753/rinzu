#include "rinzu/scalar.h"

int64_t rinzu_baseline_scalar_arithmetic(void *raw, int64_t kind, int64_t operation, int64_t left,
                                         int64_t right) {
  RinzuContext *context = raw;
  rinzu_scalar_result_t result =
      rinzu_scalar_arithmetic((unsigned)kind, (unsigned)operation, (uint64_t)left, (uint64_t)right);
  if (result.status && context->pending.current.primary == 0)
    rinzu_failure_fail(&context->pending, 1, context->source);
  return (int64_t)result.bits;
}
int64_t rinzu_baseline_scalar_compare(void *raw, int64_t kind, int64_t operation, int64_t left,
                                      int64_t right) {
  RinzuContext *context = raw;
  int result =
      rinzu_scalar_compare((unsigned)kind, (unsigned)operation, (uint64_t)left, (uint64_t)right);
  if (result < 0 && context->pending.current.primary == 0)
    rinzu_failure_fail(&context->pending, 1, context->source);
  return result < 0 ? 0 : result;
}
int64_t rinzu_baseline_has_error(void *raw) {
  RinzuContext *context = raw;
  return rinzu_failure_recoverable(&context->pending);
}
int64_t rinzu_baseline_catch_error(void *raw) {
  RinzuContext *context = raw;
  (void)rinzu_failure_observe(&context->pending);
  rinzu_aot_async_observe(context, &context->pending.observed->failure);
  uint64_t value =
      rinzu_managed_error(rinzu_context_data(context), &context->pending.observed->failure);
  context->allocations += 2;
  rinzu_failure_forget_managed(&context->pending.observed->failure);
  return (int64_t)value;
}
int64_t rinzu_baseline_string(void *raw, const unsigned char *bytes, int64_t length) {
  RinzuContext *context = raw;
  if (length < 0)
    rinzu_failure_fatal();
  uint64_t value = rinzu_managed_string_literal(rinzu_context_data(context), bytes, (size_t)length);
  context->allocations += 1;
  return (int64_t)value;
}
int64_t rinzu_baseline_error_message(void *raw, int64_t error) {
  RinzuContext *context = raw;
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  if (rinzu_managed_find(data, (uint64_t)error)->kind == RINZU_MANAGED_RICH_ERROR)
    context->allocations++;
  return (int64_t)rinzu_managed_message(data, (uint64_t)error);
}
int64_t rinzu_baseline_utf8_length(void *raw, int64_t string) {
  return (int64_t)rinzu_managed_string_value(rinzu_context_data(raw), (uint64_t)string)->length;
}
int64_t rinzu_baseline_string_compare(void *raw, int64_t operation, int64_t left, int64_t right) {
  if (operation != 0 && operation != 1)
    rinzu_failure_fatal();
  return rinzu_managed_string_equal(rinzu_context_data(raw), (uint64_t)left, (uint64_t)right) ^
         (operation == 1);
}
int64_t rinzu_baseline_scalar_convert(void *raw, int64_t source, int64_t target, int64_t bits) {
  RinzuContext *context = raw;
  rinzu_scalar_result_t result =
      rinzu_scalar_convert((unsigned)source, (unsigned)target, (uint64_t)bits);
  if (result.status && context->pending.current.primary == 0)
    rinzu_failure_fail(&context->pending, 5, context->source);
  return (int64_t)result.bits;
}
