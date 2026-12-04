#include <stdlib.h>
#include <string.h>
static size_t allocations;
static void *counted_calloc(size_t count, size_t size) {
  ++allocations;
  return calloc(count, size);
}
static inline void *counted_malloc(size_t size) {
  ++allocations;
  void *result = malloc(size);
  if (result)
    memset(result, 165, size);
  return result;
}
#define calloc counted_calloc
#define malloc counted_malloc
#include "rinzu/managed_composite.h"
#include <assert.h>
#include <stdio.h>
#include <sys/wait.h>

static void *wrong_owner(void *raw) {
  uint64_t result;
  rinzu_managed_bytes(raw, 0, NULL, 0, &result);
  return NULL;
}
static void check_short_slices(void) {
  const rinzu_value_type_t types[] = {{.kind = RINZU_VALUE_DYNAMIC_BYTES}};
  rinzu_value_schema_t schema = {0};
  rinzu_managed_data_t data = {0};
  rinzu_managed_roots_t roots = {0};
  assert(!rinzu_value_schema_init(&schema, types, 1));
  assert(!rinzu_managed_configure_values(&data, &schema));
  rinzu_managed_enter(&roots);
  unsigned char text[] = "a short UTF-8 slice";
  size_t length = sizeof(text) - 1;
  rinzu_managed_value_t *last = NULL;
  for (unsigned i = 0; i < 32; ++i)
    last = rinzu_managed_slice_bytes_owned(&data, text, length);
  uint64_t handle = last->identity;
  assert(last->sequence_key_hash && data.byte_slices);
  rinzu_managed_publish(&roots, &handle, 1);
  data.gc.stress = 1;
  rinzu_managed_collect(&data, &roots);
  assert(data.objects == 1);
  assert(rinzu_managed_slice_bytes_owned(&data, text, length)->identity == handle);
  uint64_t hash;
  rinzu_key_hasher_t expected = rinzu_key_init();
  assert(!rinzu_key_bytes(&expected, text, length));
  assert(!rinzu_managed_value_hash(&data, 0, (rinzu_managed_slot_t){handle, 1}, &hash));
  assert(hash == expected.hash);
  text[0] = 'A';
  assert(rinzu_managed_slice_bytes_owned(&data, text, length)->identity != handle);
  text[0] = 'a';
  /* A matching fingerprint and a live weak reference still require equality. */
  size_t bucket = last->sequence_slice_slot - 1;
  text[0] = 'A';
  rinzu_managed_value_t *different = rinzu_managed_slice_bytes_owned(&data, text, length);
  text[0] = 'a';
  data.byte_slices[bucket].value = different;
  rinzu_managed_value_t *replacement = rinzu_managed_slice_bytes_owned(&data, text, length);
  assert(replacement->identity != different->identity);
  /* Simulate eviction of an older entry. Its metadata remembers the same
     bucket and must not invalidate the replacement when it is retired. */
  size_t replacement_bucket = replacement->sequence_slice_slot - 1;
  if (replacement_bucket != bucket) {
    data.byte_slices[bucket] = data.byte_slices[replacement_bucket];
    data.byte_slices[replacement_bucket].value = NULL;
    replacement->sequence_slice_slot = bucket + 1;
  }
  uint64_t replacement_handle = replacement->identity;
  rinzu_managed_publish(&roots, &replacement_handle, 1);
  rinzu_managed_collect(&data, &roots);
  /* The old metadata remembers this bucket too. Its retirement must keep the
     replacement weak entry, whose payload can move during the collection. */
  assert(data.objects == 1 && !rinzu_managed_lookup_owned(&data, handle));
  assert(data.byte_slices[bucket].value == replacement);
  assert(rinzu_managed_slice_bytes_owned(&data, text, length) == replacement);
  for (size_t size = 0; size <= RINZU_MANAGED_SLICE_LENGTH; ++size) {
    unsigned char *bytes = size ? calloc(size, 1) : NULL;
    unsigned char *storage = size ? calloc(size + 1, 1) : NULL;
    const unsigned char *unaligned = size ? storage + 1 : NULL;
    assert(rinzu_managed_sequence_equal(bytes, unaligned, size));
    for (size_t index = 0; index < size; ++index) {
      bytes[index] = 1;
      assert(!rinzu_managed_sequence_equal(bytes, unaligned, size));
      bytes[index] = 0;
    }
    free(storage);
    rinzu_managed_value_t *first = rinzu_managed_slice_bytes_owned(&data, bytes, size);
    assert(rinzu_managed_slice_bytes_owned(&data, bytes, size)->identity == first->identity);
    free(bytes);
  }
  memset(data.byte_slices, 0, RINZU_MANAGED_SLICE_CAPACITY * sizeof(*data.byte_slices));
  for (unsigned index = 0; index < 128; ++index) {
    unsigned char key[32];
    int size = snprintf((char *)key, sizeof(key), "Weather station %03u", index);
    assert(size > 0 && (size_t)size < sizeof(key));
    (void)rinzu_managed_slice_bytes_owned(&data, key, (size_t)size);
  }
  size_t occupied = 0;
  for (size_t index = 0; index < RINZU_MANAGED_SLICE_CAPACITY; ++index)
    occupied += data.byte_slices[index].value != NULL;
  assert(occupied >= 64);
  rinzu_managed_publish(&roots, NULL, 0);
  rinzu_managed_collect(&data, &roots);
  assert(!data.objects && !rinzu_managed_lookup_owned(&data, replacement_handle));
  for (size_t index = 0; index < RINZU_MANAGED_SLICE_CAPACITY; ++index)
    assert(!data.byte_slices[index].value);
  /* Two different slices with the same starting bucket can both stay cached.
     After GC clears the first entry, probing still finds the second one. */
  unsigned char first_key[20] = {1}, second_key[20] = {2};
  size_t first_bucket = rinzu_managed_index_bucket(
      rinzu_managed_slice_fingerprint(first_key, sizeof(first_key)), RINZU_MANAGED_SLICE_CAPACITY);
  uint32_t candidate;
  for (candidate = 0; candidate <= UINT16_MAX; ++candidate) {
    second_key[1] = (unsigned char)candidate;
    second_key[2] = (unsigned char)(candidate >> 8);
    size_t second_bucket =
        rinzu_managed_index_bucket(rinzu_managed_slice_fingerprint(second_key, sizeof(second_key)),
                                   RINZU_MANAGED_SLICE_CAPACITY);
    if (second_bucket == first_bucket)
      break;
  }
  assert(candidate <= UINT16_MAX);
  rinzu_managed_value_t *first =
      rinzu_managed_slice_bytes_owned(&data, first_key, sizeof(first_key));
  rinzu_managed_value_t *second =
      rinzu_managed_slice_bytes_owned(&data, second_key, sizeof(second_key));
  uint64_t first_id = first->identity, second_id = second->identity;
  assert(first->sequence_slice_slot != second->sequence_slice_slot);
  assert(rinzu_managed_slice_bytes_owned(&data, first_key, sizeof(first_key))->identity ==
         first_id);
  rinzu_managed_publish(&roots, &second_id, 1);
  rinzu_managed_collect(&data, &roots);
  assert(!data.byte_slices[first_bucket].value && !rinzu_managed_lookup_owned(&data, first_id));
  assert(rinzu_managed_slice_bytes_owned(&data, second_key, sizeof(second_key))->identity ==
         second_id);
  assert(rinzu_managed_slice_bytes_owned(&data, text, length)->identity != replacement_handle);
  rinzu_managed_leave(&roots);
  rinzu_managed_dispose(&roots);
  rinzu_managed_data_dispose(&data);
  rinzu_value_schema_dispose(&schema);
}

int main(void) {
  atomic_store(&rinzu_resource_enabled, 1);
  check_short_slices();
  const rinzu_value_type_t types[] = {{.kind = RINZU_VALUE_DYNAMIC_BYTES}};
  rinzu_value_schema_t schema = {0};
  assert(!rinzu_value_schema_init(&schema, types, 1));
  rinzu_managed_data_t data = {0}, foreign = {0};
  rinzu_managed_roots_t roots = {0};
  assert(!rinzu_managed_configure_values(&data, &schema));
  assert(!rinzu_managed_configure_values(&foreign, &schema));
  rinzu_managed_index_resize(&data, 128);
  rinzu_managed_enter(&roots);
  const size_t sizes[] = {0, 1, 15, 16, 256, 4096, 65536};
  uint64_t handles[sizeof(sizes) / sizeof(*sizes) + 1] = {0};
  for (size_t i = 0; i < sizeof(sizes) / sizeof(*sizes); ++i) {
    size_t before = allocations;
    rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(&data, sizes[i]);
    int inline_payload = data.inline_bytes_enabled && sizes[i] < sizeof(value->inline_bytes);
    assert(allocations == before + (inline_payload ? 1 : 2));
    assert((value->bytes == value->inline_bytes) == inline_payload);
    assert(value->gc_bytes == sizeof(*value) + (inline_payload ? 0 : sizes[i] + 1));
    for (size_t j = 0; j < sizes[i]; ++j)
      value->bytes[j] = (unsigned char)j;
    assert(!value->bytes[sizes[i]]);
    handles[i] = value->identity;
    assert(!rinzu_managed_slot_valid(&data, 0, (rinzu_managed_slot_t){handles[i], 1}));
    assert(rinzu_managed_slot_valid(&foreign, 0, (rinzu_managed_slot_t){handles[i], 1}) ==
           RINZU_VALUE_TYPE);
  }
  unsigned char native[] = {0, 255, 128, 42};
  uint64_t snapshot;
  assert(!rinzu_managed_bytes(&data, sizeof(native), native, sizeof(native), &snapshot));
  handles[sizeof(sizes) / sizeof(*sizes)] = snapshot;
  memset(native, 0, sizeof(native));
  assert(rinzu_managed_find(&data, snapshot)->bytes[1] == 255);
  size_t before = data.objects;
  assert(rinzu_managed_bytes(&data, 2, NULL, 2, &snapshot) == RINZU_VALUE_TYPE);
  assert(rinzu_managed_bytes(&data, 1, native, 2, &snapshot) == RINZU_VALUE_TYPE);
  assert(rinzu_managed_bytes(&data, 0, NULL, 0, NULL) == RINZU_VALUE_TYPE);
  assert(data.objects == before);
  rinzu_managed_publish(&roots, handles, sizeof(handles) / sizeof(*handles));
  data.gc.stress = 1; /* This fixture specifically verifies payload relocation. */
  for (unsigned repeat = 0; repeat < 3; ++repeat) {
    unsigned char *old = rinzu_managed_find(&data, handles[6])->bytes;
    unsigned char *short_old = rinzu_managed_find(&data, handles[1])->bytes;
    rinzu_managed_collect(&data, &roots);
    assert(rinzu_managed_find(&data, handles[6])->bytes != old);
    assert(rinzu_managed_find(&data, handles[1])->bytes != short_old);
    assert(!memcmp(rinzu_managed_find(&data, snapshot)->bytes, "\0\xff\x80\x2a", 4));
    for (size_t i = 0; i < sizeof(sizes) / sizeof(*sizes); ++i) {
      rinzu_managed_value_t *value = rinzu_managed_find(&data, handles[i]);
      assert(value->length == sizes[i] && !value->bytes[sizes[i]]);
      for (size_t j = 0; j < sizes[i]; ++j)
        assert(value->bytes[j] == (unsigned char)j);
    }
    assert(rinzu_resource_counters[RINZU_RESOURCE_MANAGED].live ==
           data.heap_bytes + data.index_accounted_bytes);
  }
  pid_t child = fork();
  assert(child >= 0);
  if (!child) {
    pthread_t thread;
    assert(!pthread_create(&thread, NULL, wrong_owner, &data));
    pthread_join(thread, NULL);
    _Exit(1);
  }
  int status;
  assert(waitpid(child, &status, 0) == child);
  assert(WIFEXITED(status) && WEXITSTATUS(status) == 70);
  rinzu_managed_leave(&roots);
  rinzu_managed_collect(&data, &roots);
  assert(!data.objects && !data.heap_bytes);
  rinzu_managed_dispose(&roots);
  rinzu_managed_data_dispose(&data);
  rinzu_managed_data_dispose(&foreign);
  rinzu_value_schema_dispose(&schema);
  assert(!rinzu_resource_counters[RINZU_RESOURCE_MANAGED].live);
  assert(!rinzu_resource_counters[RINZU_RESOURCE_MANAGED_OBJECTS].live);
  puts("PASS final byte payload, snapshots, binary/zero padding, moving GC, Owner and Domain");
}
