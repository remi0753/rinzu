/* Entry for the precompiled shared runtime. Each loaded image has one Owner. */
#include <dlfcn.h>
#include <errno.h>
#include <time.h>

const rinzu_aot_app_t *rinzu_jit_application;
const rinzu_jit_options_t *rinzu_jit_options;

uint64_t rinzu_jit_clock(void) {
  struct timespec now;
  if (clock_gettime(CLOCK_MONOTONIC, &now))
    return 0;
  return (uint64_t)now.tv_sec * UINT64_C(1000000000) + (uint64_t)now.tv_nsec;
}

void *rinzu_jit_dlopen(const char *path, int flags) {
  rinzu_jit_timing_t *timing = rinzu_jit_options->timing;
  if (!timing)
    return dlopen(path, flags);
  uint64_t start = rinzu_jit_clock();
  void *image = dlopen(path, flags);
  int error = errno;
  uint64_t end = rinzu_jit_clock();
  if (start && end >= start)
    timing->native_dlopen += end - start;
  timing->native_images++;
  errno = error;
  return image;
}

int rinzu_jit_run(const rinzu_aot_app_t *app, int argc, char **argv,
                  const rinzu_jit_options_t *options, char **report, size_t *length) {
  static int used;
  if (used || !app || argc < 1 || !argv || !argv[0] || argv[argc] || !options ||
      !options->directory || !options->context_identity || !options->ready || !report || !length)
    return 86;
  used = 1;
  rinzu_jit_application = app;
  rinzu_jit_options = options;
  uint64_t start = options->timing ? rinzu_jit_clock() : 0;
  int result = rinzu_aot_application_run(argc, argv);
  if (options->timing) {
    uint64_t end = rinzu_jit_clock();
    options->timing->main = start && end >= start ? end - start : 0;
  }
  rinzu_jit_options = NULL;
  rinzu_jit_application = NULL;
  *report = rinzu_report_bytes;
  *length = rinzu_report_length;
  rinzu_report_bytes = NULL;
  rinzu_report_length = rinzu_report_capacity = 0;
  return result;
}

void rinzu_jit_report_free(char *report) {
  free(report);
}
