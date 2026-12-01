#ifndef RINZU_DRIVER_NATIVE_WASM_H
#define RINZU_DRIVER_NATIVE_WASM_H

#include <stdint.h>

#define RINZU_WASM_MEMORY_PAGES 256

void rinzu_wasm_invoke(const uint8_t *bytes, uint32_t size, const char *path, const char *symbol,
                       uint32_t argc, uint32_t *words);
_Noreturn void rinzu_wasm_trap(const char *path, const char *symbol, const char *reason);

#endif
