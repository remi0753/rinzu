#ifndef RINZU_AOT_PREPARATION_PROBE_H
#define RINZU_AOT_PREPARATION_PROBE_H

/* This header is used only in the native allocation witness. */
#include <stdio.h>
#include <stdlib.h>

RINZU_RUNTIME_GLOBAL long rinzu_probe_budget RINZU_RUNTIME_INITIALIZER(-1);
RINZU_RUNTIME_GLOBAL long rinzu_probe_initial RINZU_RUNTIME_INITIALIZER(-1);
RINZU_RUNTIME_GLOBAL int rinzu_probe_armed;

static inline int rinzu_probe_allowed(void) {
  if (!rinzu_probe_budget)
    return 0;
  if (rinzu_probe_budget > 0)
    --rinzu_probe_budget;
  return 1;
}
static inline void *rinzu_probe_malloc(size_t size) {
  return rinzu_probe_allowed() ? malloc(size) : NULL;
}
static inline void *rinzu_probe_calloc(size_t count, size_t size) {
  return rinzu_probe_allowed() ? calloc(count, size) : NULL;
}
static inline void *rinzu_probe_realloc(void *pointer, size_t size) {
  return rinzu_probe_allowed() ? realloc(pointer, size) : NULL;
}
#define malloc rinzu_probe_malloc
#define calloc rinzu_probe_calloc
#define realloc rinzu_probe_realloc

static inline void rinzu_probe_begin(void) {
  if (rinzu_probe_armed)
    return;
  rinzu_probe_armed = 1;
  const char *budget = getenv("RINZU_PREPARE_BUDGET");
  rinzu_probe_initial = rinzu_probe_budget = budget ? strtol(budget, NULL, 10) : -1;
}
static inline long rinzu_probe_finish(void) {
  long count = rinzu_probe_initial >= 0 ? rinzu_probe_initial - rinzu_probe_budget : -1;
  rinzu_probe_initial = rinzu_probe_budget = -1;
  return count;
}

#endif
