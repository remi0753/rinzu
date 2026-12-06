#ifndef RINZU_BYTE_SCAN_H
#define RINZU_BYTE_SCAN_H

#include <stddef.h>
#include <stdint.h>

#if defined(__aarch64__)
#include <arm_neon.h>
#elif defined(__SSE2__)
#include <emmintrin.h>
#endif

#if defined(__aarch64__) || defined(__SSE2__)
#include <string.h>

#define RINZU_BYTE_BLOCK(base)                                                                     \
  base, (base) + 1, (base) + 2, (base) + 3, (base) + 4, (base) + 5, (base) + 6, (base) + 7,        \
      (base) + 8, (base) + 9, (base) + 10, (base) + 11, (base) + 12, (base) + 13, (base) + 14,     \
      (base) + 15
static const unsigned char rinzu_byte_sequence[256] = {
    RINZU_BYTE_BLOCK(0),   RINZU_BYTE_BLOCK(16),  RINZU_BYTE_BLOCK(32),  RINZU_BYTE_BLOCK(48),
    RINZU_BYTE_BLOCK(64),  RINZU_BYTE_BLOCK(80),  RINZU_BYTE_BLOCK(96),  RINZU_BYTE_BLOCK(112),
    RINZU_BYTE_BLOCK(128), RINZU_BYTE_BLOCK(144), RINZU_BYTE_BLOCK(160), RINZU_BYTE_BLOCK(176),
    RINZU_BYTE_BLOCK(192), RINZU_BYTE_BLOCK(208), RINZU_BYTE_BLOCK(224), RINZU_BYTE_BLOCK(240)};
#undef RINZU_BYTE_BLOCK

static inline size_t rinzu_byte_find_range(const unsigned char *source, size_t length, size_t start,
                                           unsigned char low, unsigned char span, int in_set) {
#if defined(__aarch64__)
  const uint8x16_t lower = vdupq_n_u8(low);
  const uint8x16_t limit = vdupq_n_u8(span);
  const uint8x16_t invert = vdupq_n_u8(in_set ? 0 : UINT8_MAX);
  while (length - start >= 16) {
    /* For a nonwrapping interval, values below low wrap above span. */
    uint8x16_t delta = vsubq_u8(vld1q_u8(source + start), lower);
    if (vmaxvq_u8(veorq_u8(vcleq_u8(delta, limit), invert)))
      break;
    start += 16;
  }
#else
  const __m128i lower = _mm_set1_epi8((char)low);
  const __m128i limit = _mm_set1_epi8((char)span);
  unsigned invert = in_set ? 0 : UINT16_MAX;
  while (length - start >= 16) {
    __m128i bytes = _mm_loadu_si128((const __m128i_u *)(source + start));
    /* Delta wraps below the range, as in the NEON comparison above. */
    __m128i delta = _mm_sub_epi8(bytes, lower);
    __m128i members = _mm_cmpeq_epi8(delta, _mm_min_epu8(delta, limit));
    unsigned hits = (unsigned)_mm_movemask_epi8(members) ^ invert;
    if (hits)
      return start + (size_t)__builtin_ctz(hits);
    start += 16;
  }
#endif
  for (size_t i = start; i < length; ++i) {
    int member = (unsigned char)(source[i] - low) <= span;
    if (member == in_set)
      return i;
  }
  return SIZE_MAX;
}
#endif

/* A singleton set needs only a vector comparison followed by a bit scan. */
static inline size_t rinzu_byte_find_one(const unsigned char *source, size_t length, size_t start,
                                         unsigned char needle, int in_set) {
#if defined(__aarch64__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
  uint8x16_t byte = vdupq_n_u8(needle);
  uint8x16_t invert = vdupq_n_u8(in_set ? 0 : UINT8_MAX);
  while (length - start >= 16) {
    uint8x16_t match = veorq_u8(vceqq_u8(vld1q_u8(source + start), byte), invert);
    uint8x8_t packed = vshrn_n_u16(vreinterpretq_u16_u8(match), 4);
    uint64_t hits = vget_lane_u64(vreinterpret_u64_u8(packed), 0);
    if (hits)
      return start + (size_t)__builtin_ctzll(hits) / 4;
    start += 16;
  }
#elif defined(__SSE2__)
  const __m128i byte = _mm_set1_epi8((char)needle);
  unsigned invert = in_set ? 0 : UINT16_MAX;
  while (length - start >= 16) {
    __m128i bytes = _mm_loadu_si128((const __m128i_u *)(source + start));
    unsigned hits = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(bytes, byte)) ^ invert;
    if (hits)
      return start + (size_t)__builtin_ctz(hits);
    start += 16;
  }
#endif
  for (size_t i = start; i < length; ++i)
    if ((source[i] == needle) == in_set)
      return i;
  return SIZE_MAX;
}

static inline size_t rinzu_byte_find_set(const unsigned char *source, size_t length,
                                         const unsigned char *set, size_t count, size_t start,
                                         int in_set) {
  if (start >= length)
    return SIZE_MAX;
  if (count == 1)
    return rinzu_byte_find_one(source, length, start, set[0], in_set);
#if defined(__aarch64__) || defined(__SSE2__)
  /* Endpoint equality keeps the comparison within the table. Check the whole set
     before interpreting it as a consecutive range. */
  if (count >= 16 && count <= sizeof(rinzu_byte_sequence) &&
      (size_t)set[0] + count - 1 == set[count - 1] &&
      !memcmp(set, rinzu_byte_sequence + set[0], count))
    return rinzu_byte_find_range(source, length, start, set[0], (unsigned char)(count - 1), in_set);
#endif
  uint64_t members[4] = {0};
  for (size_t i = 0; i < count; ++i)
    members[set[i] >> 6] |= UINT64_C(1) << (set[i] & 63);
  for (size_t i = start; i < length; ++i) {
    int member = !!(members[source[i] >> 6] & (UINT64_C(1) << (source[i] & 63)));
    if (member == in_set)
      return i;
  }
  return SIZE_MAX;
}

#endif
