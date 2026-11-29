/* FFI ledger and validated provider loading. */
#include "runtime.h"
#include "rinzu/native_input.h"
#include "rinzu/native_record.h"

#define RINZU_PROGRAM_API static
#if defined(__APPLE__) && !defined(RINZU_AOT_NO_SUPPLANT)
#define RINZU_AOT_HAS_SUPPLANT 1
#define RINZU_CONTINUATION_DECLARATIONS_ONLY
#include "rinzu/continuation.h"
#include "rinzu/owner_dispatcher.h"
#include "rinzu/source_async.h"
#include "rinzu/supplant.h"
#include <sched.h>

#include "async_state.h"
#endif

#include "../aot_source_package.c"

static void *rinzu_aot_callback_parent_scope(RinzuContext *context) {
  const rinzu_aot_async_api_t *api = rinzu_app_v5.async_runtime;
  return api ? api->callback_parent_scope(context) : NULL;
}
static void *rinzu_aot_callback_enter_scope(RinzuContext *context, void *scope) {
  const rinzu_aot_async_api_t *api = rinzu_app_v5.async_runtime;
  if (api)
    return api->callback_enter_scope(context, scope);
  if (scope)
    rinzu_interop_fatal();
  return NULL;
}
static void rinzu_aot_callback_leave_scope(RinzuContext *context, void *scope) {
  const rinzu_aot_async_api_t *api = rinzu_app_v5.async_runtime;
  if (api)
    api->callback_leave_scope(context, scope);
  else if (scope)
    rinzu_interop_fatal();
}

#define rinzu_aot_source_native_baseline rinzu_aot_native_baseline
#define rinzu_aot_source_native_evidence rinzu_aot_native_evidence
#include "../aot_source_native.c"
#undef rinzu_aot_source_native_baseline
#undef rinzu_aot_source_native_evidence
#ifdef RINZU_AOT_HAS_SUPPLANT
#define ASYNC_EVENT(raw, kind, future) rinzu_aot_async_event(raw, kind, future)
#include "../aot_supplant.c"
#undef ASYNC_EVENT

const rinzu_aot_supplant_api_t rinzu_aot_supplant_api = {
    rinzu_aot_supplant_init,
    rinzu_aot_supplant_finish,
    rinzu_aot_supplant_drive,
    rinzu_aot_supplant_cancel,
};
#endif
#undef RINZU_PROGRAM_API

static const rinzu_native_record_layout_t *rinzu_native_record_layout(uint64_t index) {
  if (!index || index > rinzu_app_v5.native->record_count)
    rinzu_interop_fatal();
  return &rinzu_app_v5.native->records[index - 1].layout;
}

static int rinzu_native_receive_record_prepared(rinzu_managed_data_t *data,
                                                const rinzu_managed_root_set_t *root,
                                                uint64_t index, const unsigned char *input,
                                                uint64_t *output) {
  const rinzu_native_record_layout_t *layout = rinzu_native_record_layout(index);
  if (!rinzu_app_v5.native->records[index - 1].wide || !root || root->data != data ||
      data->schema != &rinzu_program_schema)
    return rinzu_managed_receive_record(data, layout, input, output);
  /* Prepare already validated the immutable native layout against this Owner's
     schema. Wide integer slots need no conversion or snapshot allocation. */
  rinzu_managed_owner(data);
  if (!output || layout->count > SIZE_MAX / sizeof(rinzu_managed_slot_t))
    rinzu_interop_fatal();
  if (!input)
    return RINZU_NATIVE_NULL_RECORD;
  rinzu_managed_slot_t *slots = rinzu_failure_allocate(layout->count * sizeof(*slots));
  for (size_t index = 0; index < layout->count; ++index) {
    uint64_t bits;
    memcpy(&bits, input + layout->fields[index].offset, sizeof bits);
    slots[index] = (rinzu_managed_slot_t){bits, 0};
  }
  rinzu_managed_value_t *value = rinzu_managed_new_owned(data, RINZU_MANAGED_COMPOSITE);
  value->type = layout->type;
  value->has_variant = 0;
  value->variant = 0;
  value->count = layout->count;
  value->slots = slots;
  rinzu_managed_account_payload(data, value, layout->count * sizeof(*slots));
  *output = value->identity;
  return RINZU_NATIVE_RECORD_OK;
}

static int rinzu_aot_native_binding_valid(const RinzuAotDeployment *deployment,
                                          RinzuAotBinding binding) {
  return binding.library < deployment->library_count &&
         binding.import < deployment->libraries[binding.library].import_count;
}

static int rinzu_aot_native_valid(const struct rinzu_aot_native *native) {
  if ((native->target_count && (!native->targets || !native->target_addresses)) ||
      (native->record_count && !native->records) || (native->import_count && !native->imports) ||
      (native->file_read_count && (!native->file_read_keys || !rinzu_app_v5.file_read)))
    return 0;
  for (size_t i = 0; i < native->import_count; ++i)
    if (!native->imports[i].address)
      return 0;
  if (!native->call_count)
    return !native->deployment;
  const RinzuAotDeployment *deployment = native->deployment;
  if (!native->calls || !native->addresses || !deployment || !deployment->calls ||
      !deployment->libraries || !deployment->library_count ||
      deployment->library_count > SIZE_MAX / sizeof(void *) ||
      (deployment->file_count && !deployment->files) ||
      (native->target_count && !deployment->targets))
    return 0;
  for (size_t i = 0; i < deployment->file_count; ++i)
    if (!deployment->files[i].path)
      return 0;
  for (size_t i = 0; i < deployment->library_count; ++i) {
    const RinzuAotLibrary *library = &deployment->libraries[i];
    if (!library->file.path || !library->wire || !library->wire_length ||
        (library->import_count && !library->imports) ||
        library->import_count > SIZE_MAX / sizeof(void *))
      return 0;
  }
  for (size_t i = 0; i < native->call_count; ++i) {
    const RinzuNativePlan *call = &native->calls[i];
    if (!call->symbol || (call->supplant && !rinzu_app_v5.supplant) ||
        (call->count && !call->parameters) ||
        !rinzu_aot_native_binding_valid(deployment, deployment->calls[i]))
      return 0;
  }
  for (size_t i = 0; i < native->target_count; ++i) {
    const RinzuNativeTarget *target = &native->targets[i];
    RinzuAotBinding binding = deployment->targets[i];
    if (target->kind == 4 ? !rinzu_aot_native_binding_valid(deployment, binding)
                          : binding.library != SIZE_MAX)
      return 0;
  }
  return 1;
}

static char *rinzu_aot_native_directory(const char *sidecar) {
#ifdef RINZU_PRECOMPILED_JIT
  (void)rinzu_source_executable_directory;
  if (!sidecar)
    rinzu_source_package_failure();
  return rinzu_source_path(rinzu_jit_options->directory, sidecar);
#else
  char *directory = rinzu_source_executable_directory();
  if (sidecar) {
    char *root = rinzu_source_path(directory, sidecar);
    free(directory);
    return root;
  }
  char *macos = strrchr(directory, '/');
  if (!macos || strcmp(macos + 1, "MacOS") != 0)
    rinzu_source_package_failure();
  *macos = 0;
  char *contents = strrchr(directory, '/');
  if (!contents || strcmp(contents + 1, "Contents") != 0)
    rinzu_source_package_failure();
  return directory;
#endif
}

static void rinzu_aot_native_startup(void) {
  const struct rinzu_aot_native *native = rinzu_app_v5.native;
  const RinzuAotDeployment *deployment = native->deployment;
  if (!deployment)
    return;
  char *directory = rinzu_aot_native_directory(deployment->sidecar);
  for (size_t index = 0; index < deployment->file_count; ++index) {
    const RinzuAotFile *file = &deployment->files[index];
    char *path = rinzu_source_path(directory, file->path);
    rinzu_source_file(path, file->digest);
    free(path);
  }
  const void ***staged = rinzu_failure_allocate(deployment->library_count * sizeof(*staged));
  for (size_t index = 0; index < deployment->library_count; ++index) {
    const RinzuAotLibrary *library = &deployment->libraries[index];
    char *path = rinzu_source_path(directory, library->file.path);
    rinzu_source_file(path, library->file.digest);
    const RinzuAotProvider empty = {0};
    const RinzuAotProvider *provider = library->provider ? library->provider : &empty;
    staged[index] = rinzu_failure_allocate(
        library->import_count ? library->import_count * sizeof(**staged) : 1);
    rinzu_source_table(path, library->wire, library->wire_length, library->imports,
                       library->import_count, staged[index], library->identity, directory,
                       provider->images, provider->image_count, provider->slots,
                       provider->slot_count, provider->digest);
    free(path);
  }
  /* Publish the complete binding set only after every provider passed. */
  for (size_t index = 0; index < native->call_count; ++index) {
    RinzuAotBinding binding = deployment->calls[index];
    native->addresses[index] = staged[binding.library][binding.import];
  }
  for (size_t index = 0; index < native->target_count; ++index) {
    RinzuAotBinding binding = deployment->targets[index];
    if (binding.library != SIZE_MAX)
      native->target_addresses[index] = staged[binding.library][binding.import];
  }
  for (size_t index = 0; index < deployment->library_count; ++index)
    free(staged[index]);
  free(staged);
  free(directory);
}

static void rinzu_aot_native_resource(rinzu_aot_native_resource_t *resource) {
  *resource = (rinzu_aot_native_resource_t){
      .pool = rinzu_callback_entry_stats(),
      .live_calls = atomic_load(&rinzu_native_evidence.live_calls),
      .prepared = atomic_load(&rinzu_native_evidence.prepared),
      .released = atomic_load(&rinzu_native_evidence.released) +
                  atomic_load(&rinzu_native_evidence.abandoned),
      .copied_bytes = atomic_load(&rinzu_native_evidence.copied_bytes)};
}

const rinzu_aot_native_api_t rinzu_aot_native_api = {
    rinzu_aot_native_valid, rinzu_aot_native_startup, rinzu_aot_native_baseline,
    rinzu_aot_native_evidence, rinzu_aot_native_resource};

static int64_t rinzu_aot_native_invoke_handler(void *raw, uint64_t handler) {
  ((RinzuContext *)raw)->callback_dispatches++;
  int64_t address = rinzu_baseline_resolve_dispatch(raw, (int64_t)handler);
  if (!address)
    return 0;
  int64_t result = ((int64_t (*)(void *))(intptr_t)address)(raw);
  rinzu_baseline_leave_dispatch(raw);
  return result;
}

int64_t rinzu_baseline_native_invoke(void *raw, int64_t key, int64_t count, int64_t a0, int64_t a1,
                                     int64_t a2, int64_t a3, int64_t a4, int64_t a5, int64_t a6,
                                     int64_t a7) {
  const struct rinzu_aot_native *native = rinzu_app_v5.native;
  if (native && count >= 0 && count <= 8) {
    const rinzu_aot_async_api_t *api = rinzu_app_v5.async_runtime;
    for (size_t index = 0; index < native->file_read_count; ++index) {
      if (native->file_read_keys[index] == (uint64_t)key) {
        if (count != 1)
          rinzu_failure_fatal();
        return rinzu_app_v5.file_read(raw, a0);
      }
    }
    const int64_t arguments[] = {a0, a1, a2, a3, a4, a5, a6, a7};
    const rinzu_native_invocation_context_v1_t invocation = {sizeof(invocation), RINZU_ABI_VERSION,
                                                             raw, rinzu_aot_native_invoke_handler};
    for (size_t index = 0; index < native->import_count; ++index) {
      const RinzuAotStaticImport *import = &native->imports[index];
      if (import->key == (uint64_t)key) {
        int64_t result = 0;
        if (api)
          api->native_event(raw, 1);
        rinzu_status_t status = import->address(&invocation, arguments, (size_t)count, &result);
        if (api)
          api->native_event(raw, 0);
        if (status == RINZU_STATUS_OK)
          return result;
        break;
      }
    }
  }
  RinzuContext *context = raw;
  rinzu_failure_fail(&context->pending, 3, context->source);
  return 0;
}
