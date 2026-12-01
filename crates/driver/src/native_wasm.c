#include "native_wasm.h"
#include "rinzu/native_fatal.h"
#include "wasm_export.h"
#include <stdio.h>
#include <string.h>

enum { WASM_STACK_BYTES = 128 * 1024, WASM_INSTRUCTION_LIMIT = 1000000 };

static pthread_once_t once = PTHREAD_ONCE_INIT;
static bool ready;

static void initialize(void) {
  ready = wasm_runtime_init();
}

_Noreturn void rinzu_wasm_trap(const char *path, const char *symbol, const char *reason) {
  fprintf(stderr, "rinzu: Wasm %s export %s: %s\n", path, symbol, reason);
  rinzu_interop_fatal();
}

void rinzu_wasm_invoke(const uint8_t *bytes, uint32_t size, const char *path, const char *symbol,
                       uint32_t argc, uint32_t *words) {
  if (pthread_once(&once, initialize) || !ready)
    rinzu_wasm_trap(path, symbol, "runtime initialization failed");

  /* WAMR can rewrite its input and requires it to outlive the loaded module. */
  uint8_t *buffer = malloc(size);
  if (!buffer)
    rinzu_wasm_trap(path, symbol, "cannot allocate module buffer");
  memcpy(buffer, bytes, size);
  char error[256] = {0};
  wasm_module_t module = wasm_runtime_load(buffer, size, error, sizeof(error));
  if (!module)
    rinzu_wasm_trap(path, symbol, error);
  const InstantiationArgs options = {.default_stack_size = WASM_STACK_BYTES,
                                     .max_memory_pages = RINZU_WASM_MEMORY_PAGES};
  wasm_module_inst_t instance = wasm_runtime_instantiate_ex(module, &options, error, sizeof(error));
  if (!instance)
    rinzu_wasm_trap(path, symbol, error);
  wasm_function_inst_t function = wasm_runtime_lookup_function(instance, symbol);
  if (!function)
    rinzu_wasm_trap(path, symbol, "function export disappeared");
  wasm_exec_env_t execution = wasm_runtime_create_exec_env(instance, WASM_STACK_BYTES);
  if (!execution)
    rinzu_wasm_trap(path, symbol, "cannot allocate execution stack");
  wasm_runtime_set_instruction_count_limit(execution, WASM_INSTRUCTION_LIMIT);
  if (!wasm_runtime_call_wasm(execution, function, argc, words)) {
    const char *reason = wasm_runtime_get_exception(instance);
    rinzu_wasm_trap(path, symbol, reason ? reason : "execution failed");
  }
  wasm_runtime_destroy_exec_env(execution);
  wasm_runtime_deinstantiate(instance);
  wasm_runtime_unload(module);
  free(buffer);
}
