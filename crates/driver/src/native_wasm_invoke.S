#if defined(__APPLE__)
#define _invokeNative _rinzu_wasm_invoke_native
.private_extern _rinzu_wasm_invoke_native
#include "../vendor/wamr/core/iwasm/common/arch/invokeNative_aarch64.s"
#else
.hidden rinzu_wasm_invoke_native
#include "../vendor/wamr/core/iwasm/common/arch/invokeNative_em64.s"
.section .note.GNU-stack,"",@progbits
#endif
