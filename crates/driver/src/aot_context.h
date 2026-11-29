typedef struct RinzuAsyncState RinzuAsyncState;
typedef struct RinzuAsyncTask RinzuAsyncTask;

typedef struct RinzuContext {
  RinzuAsyncState *async;
  RinzuAsyncTask *task;
  rinzu_owner_transition_t transitions;
  rinzu_owner_transition_t *shared_transitions;
  struct rinzu_foreign_queue *foreign_queue;
  struct rinzu_async_future *worker;
  struct RinzuNativeCall *native_calls;
  struct RinzuReturnRoot *return_roots;
  struct RinzuTaskScope *task_scopes;
  rinzu_userdata_registry_t userdata;
  rinzu_userdata_registry_t *shared_userdata;
  rinzu_failure_state_t pending;
  rinzu_error_groups_t error_groups;
  rinzu_error_trace_stack_t error_trace_stack;
  rinzu_managed_roots_t roots;
  rinzu_managed_data_t data;
  rinzu_managed_data_t *shared_data;
  rinzu_managed_root_set_t domain_roots;
  rinzu_source_position_t source;
  uint64_t failure_origin;
  uint64_t polls;
  uint64_t *domain_polls;
  uint64_t allocations;
  uint64_t cancel_after;
  uint64_t max_allocations;
  uint64_t shutdown_after;
  uint64_t callback_dispatches;
  uint64_t callback_depth;
  int cancel_requested;
  int shutdown_requested;
  int cancel_masked;
#ifdef RINZU_AOT_SYNC_EXIT_STATUS
  int exit_status;
#endif
#ifdef RINZU_AOT_STATIC_RUNTIME
  const int *explicit_shutdown;
#endif
} RinzuContext;
