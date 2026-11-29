#ifndef RINZU_AOT_APP_H
#define RINZU_AOT_APP_H

#include "rinzu/callback_entry.h"
#include "rinzu/display.h"
#include "rinzu/json.h"
#include "rinzu/managed_data.h"

/* Private 64-bit little-endian object ABI. See codegen/src/clif/app_descriptor.rs.
 * All pointers refer to immutable, linker-relocated app data or code. */
#define RINZU_AOT_APP_ABI 5

struct RinzuContext;
struct RinzuAsyncState;
struct rinzu_async_future;
struct rinzu_aot_native;

typedef struct {
  rinzu_callback_stats_t pool;
  size_t live_calls, prepared, released, copied_bytes;
} rinzu_aot_native_resource_t;

typedef struct {
  int (*valid)(const struct rinzu_aot_native *);
  void (*startup)(void);
  int (*baseline)(void);
  void (*evidence)(void);
  void (*resource)(rinzu_aot_native_resource_t *);
} rinzu_aot_native_api_t;

typedef struct {
  void (*address)(void);
  const char *name;
  uint64_t file;
  uint32_t start, end;
} rinzu_aot_function_t;

enum { RINZU_AOT_CALL_WORKER = 1, RINZU_AOT_CALL_TASK };

typedef struct rinzu_aot_async_call {
  const size_t *parameters;
  size_t count, result_type;
  uint32_t result_kind, kind;
  int64_t (*invoke)(void *, const uint64_t *);
  const char *label;
} rinzu_aot_async_call_t;

typedef struct {
  void (*observe)(void *, const rinzu_failure_t *);
  int64_t (*task_control)(void *, int64_t, int64_t);
  void *(*callback_parent_scope)(struct RinzuContext *);
  void *(*callback_enter_scope)(struct RinzuContext *, void *);
  void (*callback_leave_scope)(struct RinzuContext *, void *);
  void (*native_event)(void *, int);
} rinzu_aot_async_api_t;

typedef struct {
  void (*init)(struct RinzuAsyncState *);
  void (*finish)(struct RinzuAsyncState *);
  int (*drive)(struct RinzuContext *);
  int (*cancel)(struct RinzuContext *, struct rinzu_async_future *);
} rinzu_aot_supplant_api_t;

typedef struct {
  const uint32_t *errors;
  const RinzuJsonType *types;
  const RinzuJsonField *fields;
  const unsigned char *names;
  size_t type_count, field_count, name_count;
  int64_t (*operation)(struct RinzuContext *, rinzu_managed_data_t *, int64_t, size_t,
                       const uint64_t *, const uint64_t *, rinzu_managed_value_t *const *);
} rinzu_aot_json_t;

typedef struct {
  uint32_t size, abi;
  const rinzu_aot_function_t *functions;
  size_t function_count, entry;
  const rinzu_value_type_t *types;
  const rinzu_display_type_t *display;
  const unsigned char *slot_references;
  size_t type_count;
  const rinzu_source_entry_t *sources;
  size_t source_count;
  const char *source_files_json;
  size_t list_length_overflow, map_length_overflow;
  const rinzu_aot_json_t *json;
  const rinzu_aot_async_call_t *async_calls;
  const rinzu_aot_async_api_t *async_runtime;
  int (*start)(int, char **, const rinzu_aot_function_t *);
  const struct rinzu_aot_native *native;
  const rinzu_aot_native_api_t *native_api;
  const rinzu_aot_supplant_api_t *supplant;
  int64_t (*file_read)(void *, int64_t);
  int64_t (*timer)(void *, int64_t);
} rinzu_aot_app_t;

#ifdef RINZU_PRECOMPILED_JIT
extern __attribute__((visibility("hidden"))) const rinzu_aot_app_t *rinzu_jit_application;
#define rinzu_app_v5 (*rinzu_jit_application)
#else
extern const rinzu_aot_app_t rinzu_app_v5;
#endif
extern const rinzu_aot_async_api_t rinzu_aot_async_api;

#define RINZU_LAYOUT(type, size, alignment)                                                        \
  _Static_assert(sizeof(type) == (size) && _Alignof(type) == (alignment), #type " layout")
#define RINZU_OFFSET(type, field, offset)                                                          \
  _Static_assert(offsetof(type, field) == (offset), #type "." #field " offset")

RINZU_LAYOUT(rinzu_aot_app_t, 176, 8);
RINZU_OFFSET(rinzu_aot_app_t, abi, 4);
RINZU_OFFSET(rinzu_aot_app_t, functions, 8);
RINZU_OFFSET(rinzu_aot_app_t, type_count, 56);
RINZU_OFFSET(rinzu_aot_app_t, list_length_overflow, 88);
RINZU_OFFSET(rinzu_aot_app_t, json, 104);
RINZU_OFFSET(rinzu_aot_app_t, async_calls, 112);
RINZU_OFFSET(rinzu_aot_app_t, async_runtime, 120);
RINZU_OFFSET(rinzu_aot_app_t, start, 128);
RINZU_OFFSET(rinzu_aot_app_t, native, 136);
RINZU_OFFSET(rinzu_aot_app_t, native_api, 144);
RINZU_OFFSET(rinzu_aot_app_t, supplant, 152);
RINZU_OFFSET(rinzu_aot_app_t, file_read, 160);
RINZU_LAYOUT(rinzu_aot_async_call_t, 48, 8);
RINZU_OFFSET(rinzu_aot_async_call_t, kind, 28);
RINZU_OFFSET(rinzu_aot_async_call_t, invoke, 32);
RINZU_OFFSET(rinzu_aot_async_call_t, label, 40);
RINZU_LAYOUT(rinzu_aot_function_t, 32, 8);
RINZU_OFFSET(rinzu_aot_function_t, name, 8);
RINZU_OFFSET(rinzu_aot_function_t, start, 24);
RINZU_LAYOUT(rinzu_value_type_t, 80, 8);
RINZU_OFFSET(rinzu_value_type_t, identity, 8);
RINZU_OFFSET(rinzu_value_type_t, variants, 48);
RINZU_LAYOUT(rinzu_key_variant_t, 16, 8);
RINZU_OFFSET(rinzu_key_variant_t, types, 8);
RINZU_LAYOUT(rinzu_display_type_t, 72, 8);
RINZU_OFFSET(rinzu_display_type_t, name, 8);
RINZU_OFFSET(rinzu_display_type_t, variants, 40);
RINZU_LAYOUT(rinzu_display_field_t, 24, 8);
RINZU_LAYOUT(rinzu_display_variant_t, 32, 8);
RINZU_OFFSET(rinzu_display_variant_t, fields, 16);
RINZU_LAYOUT(rinzu_source_entry_t, 40, 8);
RINZU_OFFSET(rinzu_source_entry_t, name, 24);
RINZU_LAYOUT(rinzu_aot_json_t, 64, 8);
RINZU_OFFSET(rinzu_aot_json_t, operation, 56);
RINZU_LAYOUT(RinzuJsonType, 16, 4);
RINZU_LAYOUT(RinzuJsonField, 12, 4);

#undef RINZU_LAYOUT
#undef RINZU_OFFSET
#endif
