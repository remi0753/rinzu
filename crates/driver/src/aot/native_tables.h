#ifndef RINZU_AOT_NATIVE_TABLES_H
#define RINZU_AOT_NATIVE_TABLES_H

/* Private objects serialized by codegen/src/clif/app_descriptor/native.rs. */
typedef struct {
  rinzu_native_record_layout_t layout;
  uint64_t wide;
} RinzuAotRecord;

typedef struct {
  const char *path;
  unsigned char digest[32];
} RinzuAotFile;

typedef struct {
  const char *digest;
  const RinzuNativeImage *images;
  size_t image_count;
  const RinzuNativeSlot *slots;
  size_t slot_count;
} RinzuAotProvider;

typedef struct {
  RinzuAotFile file;
  const unsigned char *wire;
  size_t wire_length;
  const RinzuExpectedImport *imports;
  size_t import_count;
  const char *identity;
  const RinzuAotProvider *provider;
} RinzuAotLibrary;

typedef struct {
  size_t library, import;
} RinzuAotBinding;

typedef struct {
  const char *sidecar;
  const RinzuAotFile *files;
  size_t file_count;
  const RinzuAotLibrary *libraries;
  size_t library_count;
  const RinzuAotBinding *calls, *targets;
} RinzuAotDeployment;

typedef struct {
  uint64_t key;
  rinzu_native_function_v1_t address;
} RinzuAotStaticImport;

struct rinzu_aot_native {
  const RinzuNativePlan *calls;
  size_t call_count;
  const void **addresses;
  const RinzuNativeTarget *targets;
  size_t target_count;
  const void **target_addresses;
  const RinzuAotRecord *records;
  size_t record_count;
  const RinzuAotDeployment *deployment;
  const RinzuAotStaticImport *imports;
  size_t import_count;
  const uint64_t *file_read_keys;
  size_t file_read_count;
};

#define RINZU_NATIVE_LAYOUT(type, size)                                                            \
  _Static_assert(sizeof(type) == (size) && _Alignof(type) == 8, #type " layout")
#define RINZU_NATIVE_OFFSET(type, field, offset)                                                   \
  _Static_assert(offsetof(type, field) == (offset), #type "." #field " offset")
RINZU_NATIVE_LAYOUT(struct rinzu_aot_native, 104);
RINZU_NATIVE_OFFSET(struct rinzu_aot_native, deployment, 64);
RINZU_NATIVE_LAYOUT(RinzuNativePlan, 64);
RINZU_NATIVE_OFFSET(RinzuNativePlan, result_type, 24);
RINZU_NATIVE_OFFSET(RinzuNativePlan, supplant, 40);
RINZU_NATIVE_LAYOUT(RinzuNativeParameter, 40);
RINZU_NATIVE_OFFSET(RinzuNativeParameter, targets, 16);
RINZU_NATIVE_LAYOUT(RinzuNativeCallbackPlan, 48);
RINZU_NATIVE_OFFSET(RinzuNativeCallbackPlan, capture_type, 40);
RINZU_NATIVE_LAYOUT(RinzuNativeTarget, 80);
RINZU_NATIVE_OFFSET(RinzuNativeTarget, buffer, 40);
RINZU_NATIVE_LAYOUT(RinzuCallbackBufferConstant, 32);
RINZU_NATIVE_LAYOUT(RinzuAotRecord, 48);
RINZU_NATIVE_OFFSET(RinzuAotRecord, wide, 40);
RINZU_NATIVE_LAYOUT(rinzu_native_record_field_t, 16);
RINZU_NATIVE_LAYOUT(RinzuAotFile, 40);
RINZU_NATIVE_LAYOUT(RinzuAotProvider, 40);
RINZU_NATIVE_LAYOUT(RinzuAotLibrary, 88);
RINZU_NATIVE_OFFSET(RinzuAotLibrary, imports, 56);
RINZU_NATIVE_LAYOUT(RinzuAotBinding, 16);
RINZU_NATIVE_LAYOUT(RinzuAotDeployment, 56);
RINZU_NATIVE_LAYOUT(RinzuExpectedImport, 40);
RINZU_NATIVE_LAYOUT(RinzuNativeImage, 64);
RINZU_NATIVE_OFFSET(RinzuNativeImage, digest, 28);
RINZU_NATIVE_LAYOUT(RinzuNativeSlot, 88);
RINZU_NATIVE_OFFSET(RinzuNativeSlot, digest, 52);
RINZU_NATIVE_LAYOUT(RinzuAotStaticImport, 16);
#undef RINZU_NATIVE_LAYOUT
#undef RINZU_NATIVE_OFFSET

#define rinzu_native_plans (rinzu_app_v5.native->calls)
#define rinzu_native_plan_count (rinzu_app_v5.native->call_count)
#define rinzu_native_addresses (rinzu_app_v5.native->addresses)
#define rinzu_native_targets (rinzu_app_v5.native->targets)
#define rinzu_native_target_count (rinzu_app_v5.native->target_count)
#define rinzu_native_target_addresses (rinzu_app_v5.native->target_addresses)

static const rinzu_native_record_layout_t *rinzu_native_record_layout(uint64_t);
static int rinzu_native_receive_record_prepared(rinzu_managed_data_t *,
                                                const rinzu_managed_root_set_t *, uint64_t,
                                                const unsigned char *, uint64_t *);
#endif
