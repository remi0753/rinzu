#ifndef RINZU_JIT_OPTIONS_H
#define RINZU_JIT_OPTIONS_H

#include <stdint.h>

typedef struct {
  uint64_t native_startup, native_dlopen, native_images, main;
} rinzu_jit_timing_t;

typedef struct {
  const char *directory;
  const char *resource_path;
  uint64_t resource_interval;
  uint64_t cancel_after, shutdown_after, cancel_worker_after;
  uint64_t (*context_identity)(void);
  rinzu_jit_timing_t *timing;
  void (*ready)(void *);
  void *ready_context;
  int record_evidence, capture_error_trace;
  uint64_t foreign_return_probe;
} rinzu_jit_options_t;

extern __attribute__((visibility("hidden"))) const rinzu_jit_options_t *rinzu_jit_options;
__attribute__((visibility("hidden"))) uint64_t rinzu_jit_clock(void);
__attribute__((visibility("hidden"))) void *rinzu_jit_dlopen(const char *, int);

#define RINZU_CONTEXT_IDENTITY() (rinzu_jit_options->context_identity())
#define RINZU_ERROR_TRACE_DEFAULT (rinzu_jit_options->capture_error_trace)
#define RINZU_SOURCE_DLOPEN rinzu_jit_dlopen
#define RINZU_RESOURCE_PRODUCER "c-compiled-jit"
#define RINZU_AOT_TRACE_PRODUCER "rinzu-jit"

#endif
