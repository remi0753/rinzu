/* JSON codec, selected by the application's JSON descriptor relocation. */
#include "runtime.h"

#define RINZU_PROGRAM_API
#define RINZU_AOT_HAS_JSON 1
#define rinzu_program_json_errors (rinzu_app_v6.json->errors)
#define rinzu_program_json_types (rinzu_app_v6.json->types)
#define rinzu_program_json_fields (rinzu_app_v6.json->fields)
#define rinzu_program_json_names (rinzu_app_v6.json->names)

static inline int64_t rinzu_aot_poll_context(RinzuContext *context) {
  return rinzu_baseline_poll(context, 0);
}

#include "../aot_json.c"
