#ifndef RINZU_TEST_STATIC_AOT_RUNTIME_H
#define RINZU_TEST_STATIC_AOT_RUNTIME_H

/* Compile the fixed runtime with the accesses used by the in-process probes.
 * The app object supplies the same descriptor as in a normal build. */
#define main unused_source_main
#include "../../src/aot/runtime.c"
#undef main
#include "../../src/aot/async_runtime.c"

#endif
