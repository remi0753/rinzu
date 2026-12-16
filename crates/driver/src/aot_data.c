#include "rinzu/managed_errors.h"
#include "rinzu/byte_scan.h"

RINZU_PROGRAM_API void rinzu_aot_throw_error(RinzuContext *, uint64_t);
/* String payloads are validated UTF-8. All indexes below count scalar values. */
static size_t rinzu_text_next(const rinzu_managed_value_t *text, size_t offset) {
  if (offset >= text->length)
    return text->length;
  offset++;
  while (offset < text->length && (text->bytes[offset] & 0xc0) == 0x80)
    offset++;
  return offset;
}
static int rinzu_text_offset(const rinzu_managed_value_t *text, int64_t index, size_t *output) {
  if (index < 0 || (uint64_t)index > text->scalar_length)
    return 0;
  if (text->scalar_length == text->length) {
    *output = (size_t)index;
    return 1;
  }
  size_t offset = 0;
  while (index && offset < text->length) {
    offset = rinzu_text_next(text, offset);
    index--;
  }
  *output = offset;
  return index == 0;
}
static size_t rinzu_text_match(const rinzu_managed_value_t *text,
                               const rinzu_managed_value_t *needle, size_t start) {
  if (!needle->length)
    return start;
  if (start > text->length || needle->length > text->length - start)
    return SIZE_MAX;
  size_t last = text->length - needle->length;
  /* A validated UTF-8 needle cannot begin with a continuation byte. Searching
     for its first byte therefore only finds scalar boundaries in valid text. */
  while (start <= last) {
    const unsigned char *found = memchr(text->bytes + start, needle->bytes[0], last - start + 1);
    if (!found)
      break;
    size_t offset = (size_t)(found - text->bytes);
    if (!memcmp(found, needle->bytes, needle->length))
      return offset;
    start = offset + 1;
  }
  return SIZE_MAX;
}
/* The one-byte case includes LF and NUL. A simple reduction lets the compiler
   vectorize the scan without allocating a list of matching substrings. */
static int64_t rinzu_text_count(const rinzu_managed_value_t *text,
                                const rinzu_managed_value_t *needle) {
  if (!needle->length)
    return 0;
  int64_t count = 0;
  if (needle->length == 1) {
    for (size_t i = 0; i < text->length; ++i)
      count += text->bytes[i] == needle->bytes[0];
  } else {
    size_t start = 0, hit;
    while ((hit = rinzu_text_match(text, needle, start)) != SIZE_MAX) {
      ++count;
      start = hit + needle->length;
    }
  }
  return count;
}

static int64_t rinzu_text_after_last(RinzuContext *context, rinzu_managed_data_t *data,
                                     const rinzu_managed_value_t *text,
                                     const rinzu_managed_value_t *separator) {
  if (!separator->length || separator->length > text->length)
    return (int64_t)text->identity;
  size_t end = text->length;
  while (end >= separator->length) {
    const unsigned char *start = text->bytes + (end - separator->length);
    if (*start == separator->bytes[0] &&
        (separator->length == 1 || !memcmp(start, separator->bytes, separator->length))) {
      const size_t length = text->length - end;
      const unsigned char *bytes = text->bytes + end;
      const size_t scalars =
          text->scalar_length == text->length ? length : rinzu_utf8_scalar_length(bytes, length);
      context->allocations++;
      return (int64_t)rinzu_managed_string_copy_owned(data, bytes, length, scalars);
    }
    --end;
  }
  return (int64_t)text->identity;
}

/* Read one scalar from a managed String whose UTF-8 was validated at creation. */
static uint32_t rinzu_text_scalar(const unsigned char *bytes, size_t *offset) {
  uint32_t value = bytes[(*offset)++];
  if (value < 0x80)
    return value;
  unsigned tail = value < 0xe0 ? 1 : value < 0xf0 ? 2 : 3;
  value &= 0x3f >> tail;
  while (tail--)
    value = (value << 6) | (bytes[(*offset)++] & 0x3f);
  return value;
}

static int rinzu_text_members(const rinzu_managed_value_t *text, const rinzu_managed_value_t *set,
                              int any) {
  if (!text->length)
    return !any;
  if (!set->length)
    return 0;
  if (text->scalar_length == 1)
    return rinzu_text_match(set, text, 0) != SIZE_MAX;
  /* ASCII bytes occur only as single-scalar sequences in valid UTF-8. */
  if (set->length == set->scalar_length) {
    size_t hit = rinzu_byte_find_set(text->bytes, text->length, set->bytes, set->length, 0, any);
    return (hit != SIZE_MAX) == any;
  }
  /* Small Unicode sets stay on the stack. Bound the cost of scanning larger
     sets with a bitmap indexed by scalar, including supplementary planes. */
  uint32_t small[16];
  unsigned char *bitmap = set->scalar_length > 16 ? rinzu_failure_allocate(0x110000 / 8) : NULL;
  size_t count = 0;
  for (size_t i = 0; i < set->length;) {
    uint32_t c = rinzu_text_scalar(set->bytes, &i);
    if (bitmap)
      bitmap[c >> 3] |= (unsigned char)(1u << (c & 7));
    else
      small[count++] = c;
  }
  int answer = !any;
  for (size_t i = 0; i < text->length;) {
    uint32_t c = rinzu_text_scalar(text->bytes, &i);
    int member = 0;
    if (bitmap)
      member = (bitmap[c >> 3] >> (c & 7)) & 1;
    else
      for (size_t j = 0; j < count; j++)
        member |= c == small[j];
    if (member == any) {
      answer = any;
      break;
    }
  }
  free(bitmap);
  return answer;
}

static int rinzu_text_space(unsigned char byte) {
  return byte == ' ' || (byte >= 9 && byte <= 13);
}

static int64_t rinzu_text_ascii(RinzuContext *context, rinzu_managed_data_t *data,
                                int64_t operation, const rinzu_managed_value_t *text) {
  size_t start = 0, end = text->length;
  if (operation == RINZU_DATA_STRING_TRIM_ASCII) {
    while (start < end && rinzu_text_space(text->bytes[start]))
      start++;
    while (start < end && rinzu_text_space(text->bytes[end - 1]))
      end--;
    if (!start && end == text->length)
      return (int64_t)text->identity;
    context->allocations++;
    return (int64_t)rinzu_managed_string_copy_owned(
        data, text->bytes + start, end - start, text->scalar_length - start - (text->length - end));
  }
  unsigned first = operation == RINZU_DATA_STRING_LOWER_ASCII ? 'A' : 'a';
  while (start < end && (unsigned)text->bytes[start] - first >= 26)
    start++;
  if (start == end)
    return (int64_t)text->identity;
  rinzu_managed_value_t *out = rinzu_managed_string_allocate_owned(data, end, text->scalar_length);
  memcpy(out->bytes, text->bytes, start);
  for (size_t i = start; i < end; ++i) {
    unsigned c = text->bytes[i];
    out->bytes[i] = (unsigned char)(c - first < 26 ? c ^ 32 : c);
  }
  context->allocations++;
  return (int64_t)out->identity;
}

static int64_t rinzu_text_join(RinzuContext *context, rinzu_managed_data_t *data,
                               const rinzu_managed_value_t *parts,
                               const rinzu_managed_value_t *separator) {
  if (!parts || parts->kind != RINZU_MANAGED_COMPOSITE || parts->collection_building ||
      parts->type >= data->schema->count || !separator || separator->kind != RINZU_MANAGED_STRING ||
      separator->scalar_length == SIZE_MAX)
    rinzu_failure_fatal();
  const rinzu_value_type_t *layout = &data->schema->types[parts->type];
  if (layout->kind != RINZU_VALUE_LIST ||
      data->schema->types[layout->element].kind != RINZU_VALUE_STRING)
    rinzu_failure_fatal();
  const rinzu_managed_value_t *saved[16];
  size_t gaps = parts->count ? parts->count - 1 : 0;
  if (gaps && separator->length > INT64_MAX / gaps)
    rinzu_failure_fatal();
  size_t length = gaps * separator->length;
  size_t scalars = gaps * separator->scalar_length;
  for (size_t i = 0; i < parts->count; ++i) {
    const rinzu_managed_value_t *part = rinzu_managed_string_value(data, parts->slots[i].bits);
    if (part->length > INT64_MAX - length)
      rinzu_failure_fatal();
    length += part->length;
    scalars += part->scalar_length;
    if (i < 16)
      saved[i] = part;
  }
  if (parts->count == 1)
    return (int64_t)saved[0]->identity;
  /* No collection or reentry between resolving the strings and copying them. */
  rinzu_managed_value_t *out = rinzu_managed_string_allocate_owned(data, length, scalars);
  unsigned char *next = out->bytes;
  for (size_t i = 0; i < parts->count; ++i) {
    const rinzu_managed_value_t *part =
        i < 16 ? saved[i] : rinzu_managed_find_owned(data, parts->slots[i].bits);
    if (i && separator->length) {
      memcpy(next, separator->bytes, separator->length);
      next += separator->length;
    }
    memcpy(next, part->bytes, part->length);
    next += part->length;
  }
  context->allocations++;
  return (int64_t)out->identity;
}

/* Preserve parseInt's syntax-before-overflow diagnostic, even for a bad suffix. */
static int rinzu_text_decimal(const rinzu_managed_value_t *text, uint64_t *out) {
  const unsigned char *s = text->bytes;
  int negative = text->length && s[0] == '-';
  size_t i = negative || (text->length && s[0] == '+');
  if (i == text->length)
    return 201;
  uint64_t limit = negative ? UINT64_C(1) << 63 : INT64_MAX, value = 0;
  for (; i < text->length; ++i) {
    unsigned digit = (unsigned)s[i] - '0';
    if (digit > 9)
      return 201;
    if (value > (limit - digit) / 10) {
      for (++i; i < text->length; ++i)
        if ((unsigned)s[i] - '0' > 9)
          return 201;
      return 202;
    }
    value = value * 10 + digit;
  }
  *out = negative ? UINT64_C(0) - value : value;
  return 0;
}

static int64_t rinzu_data_failure(RinzuContext *context, int64_t code, const char *message,
                                  const char *name) {
  rinzu_error_buffer_t blob = {0};
  rinzu_error_write(&blob, 1, 4);
  rinzu_error_node_t node = {.code = code,
                             .message = (const unsigned char *)message,
                             .message_length = strlen(message),
                             .context = (const unsigned char *)name,
                             .context_length = strlen(name),
                             .cause = UINT32_MAX};
  rinzu_error_encode_node(&blob, &node, 0);
  rinzu_managed_data_t *data = rinzu_context_data(context);
  uint64_t error = rinzu_managed_rich_error(data, blob.bytes, blob.length);
  free(blob.bytes);
  context->allocations++;
  rinzu_aot_throw_error(context, error);
  return 0;
}
RINZU_PROGRAM_API int64_t rinzu_aot_record_busy(RinzuContext *context) {
  return rinzu_data_failure(context, 4, "native record is already in use", "");
}
static uint64_t rinzu_data_option(RinzuContext *context, rinzu_managed_data_t *data, size_t result,
                                  int present, rinzu_managed_slot_t child) {
  uint64_t output = 0;
  if (rinzu_managed_composite(data, result, present, &child, (size_t)present, &output))
    rinzu_failure_fatal();
  context->allocations++;
  return output;
}

/* Both payload kinds own their destination. Each copy at most doubles the
   initialized prefix, so no transient repeated blocks or overlapping copies. */
static void rinzu_repeat_bytes(unsigned char *out, const unsigned char *source, size_t size,
                               size_t length) {
  if (!length)
    return;
  if (size == 1) {
    memset(out, source[0], length);
    return;
  }
  memcpy(out, source, size);
  for (size_t done = size; done < length;) {
    size_t chunk = done < length - done ? done : length - done;
    memcpy(out + done, out, chunk);
    done += chunk;
  }
}

static int rinzu_utf16_offset(const rinzu_managed_value_t *text, uint64_t units, size_t *index) {
  if (units > text->length)
    return 0;
  if (text->scalar_length == text->length) {
    *index = (size_t)units;
    return 1;
  }
  size_t i = 0;
  while (units && i < text->length) {
    unsigned char c = text->bytes[i];
    if (c >= 0xf0) {
      if (units < 2)
        return 0;
      --units;
    }
    i += c < 0x80 ? 1 : c < 0xe0 ? 2 : c < 0xf0 ? 3 : 4;
    --units;
  }
  *index = i;
  return units == 0;
}

static int64_t rinzu_text_operation(RinzuContext *context, rinzu_managed_data_t *data,
                                    int64_t operation, size_t result, const uint64_t *bits,
                                    rinzu_managed_value_t *const *resolved) {
  uint64_t output = 0;
  if (operation == RINZU_DATA_STRING_JOIN)
    return rinzu_text_join(context, data, resolved[0], resolved[1]);
  if (operation == RINZU_DATA_FORMAT_HEX) {
    if ((int64_t)bits[0] < 0 || !bits[1] || bits[1] > 16)
      return rinzu_data_failure(context, 204, "invalid hexadecimal value or width", "formatHex");
    unsigned char buffer[16];
    size_t i = 16;
    uint64_t n = bits[0];
    do {
      buffer[--i] = (unsigned char)"0123456789abcdef"[n & 15];
      n >>= 4;
    } while (n || 16 - i < bits[1]);
    context->allocations++;
    return (int64_t)rinzu_managed_string_copy_owned(data, buffer + i, 16 - i, 16 - i);
  }
  if (operation == RINZU_DATA_FORMAT_INT) {
    char buffer[32];
    int length = snprintf(buffer, sizeof buffer, "%lld", (long long)(int64_t)bits[0]);
    if (length < 0 || (size_t)length >= sizeof buffer)
      rinzu_failure_fatal();
    output = rinzu_managed_string_copy_owned(data, (const unsigned char *)buffer, (size_t)length,
                                             (size_t)length);
  } else {
    rinzu_managed_value_t *text = resolved[0];
    if (!text)
      rinzu_failure_fatal();
    if (operation == RINZU_DATA_UTF8_DECODE) {
      if (text->kind != RINZU_MANAGED_BYTES)
        rinzu_failure_fatal();
      size_t scalars = rinzu_utf8_scalar_length(text->bytes, text->length);
      if (scalars == SIZE_MAX)
        return rinzu_data_failure(context, 200, "invalid UTF-8", "utf8Decode");
      output = rinzu_managed_string_copy_owned(data, text->bytes, text->length, scalars);
    } else {
      if (text->kind != RINZU_MANAGED_STRING || text->scalar_length > INT64_MAX)
        rinzu_failure_fatal();
      if (operation == RINZU_DATA_STRING_LENGTH) {
        return (int64_t)text->scalar_length;
      }
      if (operation == RINZU_DATA_STRING_IS_EMPTY)
        return text->length == 0;
      if (operation == RINZU_DATA_STRING_UTF16_LENGTH) {
        size_t units = text->scalar_length;
        if (units != text->length)
          for (size_t i = 0; i < text->length; i++)
            units += text->bytes[i] >= 0xf0;
        return (int64_t)units;
      }
      if (operation == RINZU_DATA_STRING_UTF8_OFFSET_AT_UTF16) {
        size_t index = 0;
        int present = rinzu_utf16_offset(text, bits[1], &index);
        return (int64_t)rinzu_data_option(context, data, result, present,
                                          (rinzu_managed_slot_t){index, 0});
      }
      if (operation == RINZU_DATA_STRING_COMPARE || operation == RINZU_DATA_STRING_STRIP_PREFIX) {
        const rinzu_managed_value_t *other = resolved[1];
        if (!other || other->kind != RINZU_MANAGED_STRING || other->scalar_length > INT64_MAX)
          rinzu_failure_fatal();
        size_t common = text->length < other->length ? text->length : other->length;
        int cmp = common ? memcmp(text->bytes, other->bytes, common) : 0;
        if (operation == RINZU_DATA_STRING_COMPARE)
          return cmp ? (cmp > 0) - (cmp < 0)
                     : (text->length > other->length) - (text->length < other->length);
        int match = !cmp && other->length <= text->length;
        uint64_t suffix = text->identity;
        if (match && other->length) {
          suffix = rinzu_managed_string_copy_owned(data, text->bytes + other->length,
                                                   text->length - other->length,
                                                   text->scalar_length - other->scalar_length);
          context->allocations++;
        }
        return (int64_t)rinzu_data_option(context, data, result, match,
                                          (rinzu_managed_slot_t){suffix, 1});
      }
      if (operation == RINZU_DATA_STRING_REPEAT) {
        size_t times = (int64_t)bits[1] > 0 ? (size_t)bits[1] : 0;
        if (times == 1 || !text->length)
          return (int64_t)text->identity;
        if (times > INT64_MAX / text->length)
          return rinzu_data_failure(context, 203, "repeated string too long", "stringRepeat");
        size_t length = times * text->length;
        rinzu_managed_value_t *out =
            rinzu_managed_string_allocate_owned(data, length, times * text->scalar_length);
        rinzu_repeat_bytes(out->bytes, text->bytes, text->length, length);
        context->allocations++;
        return (int64_t)out->identity;
      }
      if ((operation >= RINZU_DATA_STRING_CONTAINS && operation <= RINZU_DATA_STRING_ALL_IN) ||
          operation == RINZU_DATA_STRING_COUNT || operation == RINZU_DATA_STRING_AFTER_LAST) {
        const rinzu_managed_value_t *needle = resolved[1];
        if (!needle || needle->kind != RINZU_MANAGED_STRING || needle->scalar_length == SIZE_MAX)
          rinzu_failure_fatal();
        if (operation == RINZU_DATA_STRING_COUNT)
          return rinzu_text_count(text, needle);
        if (operation == RINZU_DATA_STRING_AFTER_LAST)
          return rinzu_text_after_last(context, data, text, needle);
        if (operation == RINZU_DATA_STRING_CONTAINS_ANY || operation == RINZU_DATA_STRING_ALL_IN)
          return rinzu_text_members(text, needle, operation == RINZU_DATA_STRING_CONTAINS_ANY);
        if (operation == RINZU_DATA_STRING_CONTAINS)
          return rinzu_text_match(text, needle, 0) != SIZE_MAX;
        if (needle->length > text->length)
          return 0;
        size_t start =
            operation == RINZU_DATA_STRING_STARTS_WITH ? 0 : text->length - needle->length;
        return !memcmp(text->bytes + start, needle->bytes, needle->length);
      }
      if (operation >= RINZU_DATA_STRING_LOWER_ASCII && operation <= RINZU_DATA_STRING_TRIM_ASCII)
        return rinzu_text_ascii(context, data, operation, text);
      if (operation == RINZU_DATA_UTF8_ENCODE) {
        if (rinzu_managed_bytes(data, text->length, text->bytes, text->length, &output))
          rinzu_failure_fatal();
      } else if (operation == RINZU_DATA_PARSE_INT || operation == RINZU_DATA_TRY_PARSE_INT) {
        rinzu_managed_slot_t slot = {0};
        int error = rinzu_text_decimal(text, &slot.bits);
        if (operation == RINZU_DATA_PARSE_INT) {
          if (error)
            return rinzu_data_failure(context, error,
                                      error == 201 ? "invalid decimal integer" : "integer overflow",
                                      "parseInt");
          return (int64_t)slot.bits;
        }
        if (rinzu_managed_composite_owned(data, result, !error, &slot, !error, &output))
          rinzu_failure_fatal();
      } else if (operation == RINZU_DATA_STRING_SPLIT) {
        rinzu_managed_value_t *needle = resolved[1];
        if (!needle || needle->kind != RINZU_MANAGED_STRING || needle->scalar_length == SIZE_MAX)
          rinzu_failure_fatal();
        size_t count = 0;
        if (!needle->length) {
          for (size_t offset = 0; offset < text->length; offset = rinzu_text_next(text, offset))
            count++;
        } else {
          count = 1;
          size_t offset = 0, found;
          while ((found = rinzu_text_match(text, needle, offset)) != SIZE_MAX) {
            count++;
            offset = found + needle->length;
          }
        }
        if (count > SIZE_MAX / sizeof(rinzu_managed_slot_t))
          rinzu_failure_fatal();
        rinzu_managed_slot_t *slots = count ? rinzu_failure_allocate(count * sizeof(*slots)) : NULL;
        size_t offset = 0;
        for (size_t i = 0; i < count; i++) {
          size_t end = !needle->length ? rinzu_text_next(text, offset)
                                       : rinzu_text_match(text, needle, offset);
          if (end == SIZE_MAX)
            end = text->length;
          slots[i] = (rinzu_managed_slot_t){
              rinzu_managed_string(data, text->bytes ? text->bytes + offset : NULL, end - offset),
              1};
          context->allocations++;
          offset = end + needle->length;
        }
        if (rinzu_managed_composite_owned(data, result, -1, slots, count, &output))
          rinzu_failure_fatal();
        free(slots);
      } else {
        rinzu_managed_slot_t slot = {0};
        int valid = 0;
        size_t begin = 0, end = 0;
        if (operation == RINZU_DATA_STRING_FIND) {
          rinzu_managed_value_t *needle = resolved[1];
          if (!needle || needle->kind != RINZU_MANAGED_STRING || needle->scalar_length == SIZE_MAX)
            rinzu_failure_fatal();
          valid = rinzu_text_offset(text, (int64_t)bits[2], &begin);
          size_t found = valid ? rinzu_text_match(text, needle, begin) : SIZE_MAX;
          valid = found != SIZE_MAX;
          if (valid) {
            if (text->scalar_length == text->length)
              slot.bits = found;
            else {
              slot.bits = bits[2];
              while (begin < found) {
                begin = rinzu_text_next(text, begin);
                slot.bits++;
              }
            }
          }
        } else if (operation == RINZU_DATA_STRING_GET || operation == RINZU_DATA_STRING_SLICE) {
          valid = rinzu_text_offset(text, (int64_t)bits[1], &begin);
          if (operation == RINZU_DATA_STRING_GET) {
            valid = valid && begin < text->length;
            end = rinzu_text_next(text, begin);
          } else {
            valid = valid && (int64_t)bits[2] >= (int64_t)bits[1] && bits[2] <= text->scalar_length;
            if (valid) {
              end = begin;
              if (text->scalar_length == text->length)
                end = (size_t)bits[2];
              else
                for (uint64_t scalar = bits[1]; scalar < bits[2]; scalar++)
                  end = rinzu_text_next(text, end);
            }
          }
          if (valid) {
            if (begin == 0 && end == text->length)
              slot = (rinzu_managed_slot_t){text->identity, 1};
            else {
              size_t scalars = operation == RINZU_DATA_STRING_GET ? 1 : bits[2] - bits[1];
              slot = (rinzu_managed_slot_t){
                  rinzu_managed_string_copy_owned(data, text->bytes + begin, end - begin, scalars),
                  1};
              context->allocations++;
            }
          }
        } else
          rinzu_failure_fatal();
        if (rinzu_managed_composite_owned(data, result, valid, &slot, (size_t)valid, &output))
          rinzu_failure_fatal();
      }
    }
  }
  context->allocations++;
  return (int64_t)output;
}

static int64_t rinzu_numeric_operation(RinzuContext *context, int64_t operation,
                                       const uint64_t *types, const uint64_t *bits) {
  rinzu_managed_data_t *data = rinzu_context_data(context);
  unsigned kind = data->schema->types[types[0]].scalar_kind;
  if (operation == RINZU_DATA_MATH_ABS || operation == RINZU_DATA_MATH_SQRT ||
      operation == RINZU_DATA_FLOAT_IS_NAN ||
      (operation >= RINZU_DATA_MATH_FLOOR && operation <= RINZU_DATA_MATH_ROUND)) {
    if (kind == RINZU_SCALAR_F32) {
      float n = rinzu_scalar_f32(bits[0]);
      if (operation == RINZU_DATA_FLOAT_IS_NAN)
        return isnan(n) != 0;
      if (operation == RINZU_DATA_MATH_FLOOR)
        return (int64_t)rinzu_scalar_f32_bits(floorf(n));
      if (operation == RINZU_DATA_MATH_CEIL)
        return (int64_t)rinzu_scalar_f32_bits(ceilf(n));
      if (operation == RINZU_DATA_MATH_ROUND)
        return (int64_t)rinzu_scalar_f32_bits(roundf(n));
      return (int64_t)rinzu_scalar_f32_bits(operation == RINZU_DATA_MATH_ABS ? fabsf(n) : sqrtf(n));
    }
    if (kind == RINZU_SCALAR_F64) {
      double n = rinzu_scalar_f64(bits[0]);
      if (operation == RINZU_DATA_FLOAT_IS_NAN)
        return isnan(n) != 0;
      if (operation == RINZU_DATA_MATH_FLOOR)
        return (int64_t)rinzu_scalar_f64_bits(floor(n));
      if (operation == RINZU_DATA_MATH_CEIL)
        return (int64_t)rinzu_scalar_f64_bits(ceil(n));
      if (operation == RINZU_DATA_MATH_ROUND)
        return (int64_t)rinzu_scalar_f64_bits(round(n));
      return (int64_t)rinzu_scalar_f64_bits(operation == RINZU_DATA_MATH_ABS ? fabs(n) : sqrt(n));
    }
    rinzu_failure_fatal();
  }
  if (kind >= RINZU_SCALAR_F32)
    rinzu_failure_fatal();
  unsigned width = rinzu_scalar_width(kind);
  uint64_t mask = UINT64_MAX >> (64 - width), a = bits[0], b = 0, value = 0;

  if (operation != RINZU_DATA_BIT_NOT)
    b = bits[1];
  switch (operation) {
  case RINZU_DATA_BIT_AND:
    value = a & b;
    break;
  case RINZU_DATA_BIT_OR:
    value = a | b;
    break;
  case RINZU_DATA_BIT_XOR:
    value = a ^ b;
    break;
  case RINZU_DATA_BIT_NOT:
    value = ~a;
    break;
  case RINZU_DATA_WRAPPING_ADD:
    value = a + b;
    break;
  case RINZU_DATA_WRAPPING_SUB:
    value = a - b;
    break;
  case RINZU_DATA_WRAPPING_MUL:
    value = a * b;
    break;
  case RINZU_DATA_SHIFT_LEFT:
  case RINZU_DATA_SHIFT_RIGHT:
    if ((int64_t)b < 0 || b >= width)
      return rinzu_data_failure(context, 301, "invalid shift count",
                                operation == RINZU_DATA_SHIFT_LEFT ? "shiftLeft" : "shiftRight");
    if (operation == RINZU_DATA_SHIFT_LEFT)
      value = a << b;
    else {
      value = a >> b;
      if (b && rinzu_scalar_signed(kind) && (a & (UINT64_C(1) << (width - 1))))
        value |= UINT64_MAX << (64 - b);
    }
    break;
  case RINZU_DATA_CHECKED_ADD:
  case RINZU_DATA_CHECKED_SUB:
  case RINZU_DATA_CHECKED_MUL: {
    unsigned arithmetic = (unsigned)(operation - RINZU_DATA_CHECKED_ADD) + 1;
    rinzu_scalar_result_t calculated = rinzu_scalar_arithmetic(kind, arithmetic, a, b);
    if (calculated.status) {
      if (calculated.status != 1)
        rinzu_failure_fatal();
      const char *name = operation == RINZU_DATA_CHECKED_ADD   ? "checkedAdd"
                         : operation == RINZU_DATA_CHECKED_SUB ? "checkedSub"
                                                               : "checkedMul";
      return rinzu_data_failure(context, 300, "integer overflow", name);
    }
    value = calculated.bits;
    break;
  }
  default:
    rinzu_failure_fatal();
  }
  value &= mask;
  if (rinzu_scalar_signed(kind) && width < 64 && (value & (UINT64_C(1) << (width - 1))))
    value |= ~mask;
  return (int64_t)value;
}

static uint64_t rinzu_error_prefix(rinzu_managed_data_t *data, const unsigned char *bytes,
                                   size_t length, uint32_t index) {
  rinzu_error_node_t node = rinzu_error_node(bytes, length, index);
  rinzu_error_buffer_t copy = {0};
  rinzu_error_write(&copy, (uint64_t)index + 1, 4);
  rinzu_error_append(&copy, bytes + 4, node.end - 4);
  uint64_t result = rinzu_managed_rich_error(data, copy.bytes, copy.length);
  free(copy.bytes);
  return result;
}
static int64_t rinzu_error_operation(RinzuContext *context, int64_t operation, size_t result,
                                     const uint64_t *bits) {
  rinzu_managed_data_t *data = rinzu_context_data(context);
  uint64_t output = 0;
  rinzu_error_buffer_t blob = {0};
  if (operation == RINZU_DATA_ERROR_MESSAGE) {
    if (rinzu_managed_find(data, bits[0])->kind == RINZU_MANAGED_RICH_ERROR)
      context->allocations++;
    return (int64_t)rinzu_managed_message(data, bits[0]);
  }
  if (operation == RINZU_DATA_ERROR_CREATE || operation == RINZU_DATA_NATIVE_STATUS) {
    rinzu_managed_value_t *text = rinzu_managed_string_value(data, bits[1]);
    int64_t code = (int64_t)bits[0];
    if (operation == RINZU_DATA_NATIVE_STATUS && code == 0) {
      return 0;
    } else {
      if (operation == RINZU_DATA_ERROR_CREATE)
        blob = rinzu_error_single(code, text->bytes, text->length);
      else {
        rinzu_error_write(&blob, 1, 4);
        static const unsigned char message[] = "native operation failed";
        rinzu_error_node_t n = {.code = 100,
                                .message = message,
                                .message_length = sizeof(message) - 1,
                                .context = text->bytes,
                                .context_length = text->length,
                                .native_present = 1,
                                .native_status = code,
                                .cause = UINT32_MAX};
        rinzu_error_encode_node(&blob, &n, 0);
      }
      output = rinzu_managed_rich_error(data, blob.bytes, blob.length);
      if (operation == RINZU_DATA_NATIVE_STATUS) {
        free(blob.bytes);
        context->allocations++;
        rinzu_aot_throw_error(context, output);
        return 0;
      }
    }
  } else {
    rinzu_managed_value_t *error = rinzu_managed_find(data, bits[0]);
    if (operation == RINZU_DATA_ERROR_CAUSE) {
      size_t before = data->objects;
      uint64_t cause = rinzu_managed_error_metadata(data, result, bits[0], 3);
      context->allocations += data->objects - before;
      return (int64_t)cause;
    }
    if (operation >= RINZU_DATA_ERROR_SOURCE_FILE && operation <= RINZU_DATA_ERROR_SOURCE_END) {
      rinzu_source_position_t source = rinzu_managed_error_source(data, bits[0]);
      uint64_t field = operation == RINZU_DATA_ERROR_SOURCE_FILE    ? source.file
                       : operation == RINZU_DATA_ERROR_SOURCE_START ? source.start_byte
                                                                    : source.end_byte;
      return (int64_t)rinzu_data_option(context, data, result, (int)source.present,
                                        (rinzu_managed_slot_t){field, 0});
    }
    int optional = operation >= RINZU_DATA_ERROR_CODE_OPTION &&
                   operation <= RINZU_DATA_ERROR_WITH_CAUSE_OPTION;
    if (optional && (error->kind == RINZU_MANAGED_COMPOSITE ||
                     (operation == RINZU_DATA_ERROR_WITH_CAUSE_OPTION &&
                      rinzu_managed_find(data, bits[1])->kind == RINZU_MANAGED_COMPOSITE)))
      return (int64_t)rinzu_data_option(context, data, result, 0, (rinzu_managed_slot_t){0});
    if (error->kind == RINZU_MANAGED_COMPOSITE) {
      if (operation == RINZU_DATA_ERROR_CLEANUP) {
        if (rinzu_managed_composite(data, result, -1, NULL, 0, &output))
          rinzu_failure_fatal();
        context->allocations++;
        return (int64_t)output;
      }
      if (operation == RINZU_DATA_ERROR_NATIVE_STATUS)
        return (int64_t)rinzu_data_option(context, data, result, 0, (rinzu_managed_slot_t){0});
    }
    blob = rinzu_managed_error_blob(data, error);
    uint32_t count = (uint32_t)rinzu_error_integer(blob.bytes, 4);
    rinzu_error_node_t root = rinzu_error_node(blob.bytes, blob.length, count - 1);
    if (operation == RINZU_DATA_ERROR_CODE_OPTION) {
      free(blob.bytes);
      return (int64_t)rinzu_data_option(context, data, result, 1,
                                        (rinzu_managed_slot_t){(uint64_t)root.code, 0});
    }
    if (operation == RINZU_DATA_ERROR_CONTEXT_OPTION) {
      output = rinzu_managed_string(data, root.context, root.context_length);
    } else if (operation == RINZU_DATA_ERROR_WITH_CONTEXT_OPTION) {
      rinzu_managed_value_t *text = rinzu_managed_string_value(data, bits[1]);
      root.context = text->bytes;
      root.context_length = text->length;
      rinzu_error_buffer_t copy = {0};
      rinzu_error_append(&copy, blob.bytes, root.begin);
      rinzu_error_encode_node(&copy, &root, 0);
      output = rinzu_managed_rich_error(data, copy.bytes, copy.length);
      free(copy.bytes);
    } else if (operation == RINZU_DATA_ERROR_WITH_CAUSE_OPTION) {
      rinzu_error_buffer_t cause =
          rinzu_managed_error_blob(data, rinzu_managed_find(data, bits[1]));
      uint32_t other = (uint32_t)rinzu_error_integer(cause.bytes, 4);
      int variant = 0;
      rinzu_error_buffer_t copy = {0};
      if (count > 64 || other > 64 - count) {
        static const unsigned char message[] = "Error cause graph exceeds 64 nodes";
        copy = rinzu_error_single(101, message, sizeof(message) - 1);
        variant = 1;
      } else {
        rinzu_error_write(&copy, count + other, 4);
        rinzu_error_append(&copy, blob.bytes + 4, root.begin - 4);
        rinzu_error_cursor_t cursor = {cause.bytes, cause.length, 4};
        for (uint32_t i = 0; i < other; i++) {
          rinzu_error_node_t n;
          if (rinzu_error_node_read(&cursor, i, &n))
            rinzu_failure_fatal();
          rinzu_error_encode_node(&copy, &n, count - 1);
        }
        root.cause = count + other - 2;
        rinzu_error_encode_node(&copy, &root, 0);
      }
      output = rinzu_managed_rich_error(data, copy.bytes, copy.length);
      free(copy.bytes);
      free(cause.bytes);
      if (variant) {
        free(blob.bytes);
        context->allocations++;
        rinzu_aot_throw_error(context, output);
        return 0;
      }
    } else if (operation == RINZU_DATA_ERROR_CLEANUP) {
      size_t cleanup_bytes;
      if (__builtin_mul_overflow((size_t)root.cleanup_count, sizeof(rinzu_managed_slot_t),
                                 &cleanup_bytes))
        rinzu_failure_fatal();
      rinzu_managed_slot_t *slots = cleanup_bytes ? rinzu_failure_allocate(cleanup_bytes) : NULL;
      for (uint32_t i = 0; i < root.cleanup_count; i++) {
        slots[i] = (rinzu_managed_slot_t){
            rinzu_error_prefix(data, blob.bytes, blob.length,
                               (uint32_t)rinzu_error_integer(root.cleanup + 4 * (size_t)i, 4)),
            1};
        context->allocations++;
      }
      if (rinzu_managed_composite(data, result, -1, slots, root.cleanup_count, &output))
        rinzu_failure_fatal();
      free(slots);
    } else {
      if (operation != RINZU_DATA_ERROR_NATIVE_STATUS)
        rinzu_failure_fatal();
      free(blob.bytes);
      return (int64_t)rinzu_data_option(context, data, result, (int)root.native_present,
                                        (rinzu_managed_slot_t){(uint64_t)root.native_status, 0});
    }
    if (optional) {
      free(blob.bytes);
      context->allocations++;
      if (operation != RINZU_DATA_ERROR_CONTEXT_OPTION)
        (void)rinzu_managed_first_error_trace(data, output,
                                              rinzu_managed_error_trace(data, bits[0]));
      return (int64_t)rinzu_data_option(context, data, result, 1,
                                        (rinzu_managed_slot_t){output, 1});
    }
  }
  free(blob.bytes);
  context->allocations++;
  return (int64_t)output;
}

/* The operation entry has checked the Owner and every typed argument. Keep
   those resolutions local: this path cannot yield, reenter native code or GC. */
/* Keep bulk traversal separate from the established byte operations. */
static __attribute__((noinline)) int64_t rinzu_bytes_concat_all_cached(RinzuContext *context,
                                                                       rinzu_managed_data_t *data,
                                                                       size_t element,
                                                                       rinzu_managed_value_t *input,
                                                                       size_t maximum) {
  enum { RINZU_CONCAT_SAVED_PARTS = 256 };
  rinzu_managed_value_t *parts[RINZU_CONCAT_SAVED_PARTS];
  size_t total = 0, nonempty = 0, tail = 0;
  rinzu_managed_value_t *shared = NULL;
  for (size_t index = 0; index < input->count; ++index) {
    rinzu_managed_value_t *part = NULL;
    if (rinzu_managed_slot_resolve_owned(data, element, input->slots[index], &part) || !part ||
        part->kind != RINZU_MANAGED_BYTES)
      rinzu_failure_fatal();
    if (part->length > maximum - total)
      return 0;
    total += part->length;
    if (part->length) {
      shared = part;
      if (nonempty < RINZU_CONCAT_SAVED_PARTS) {
        parts[nonempty] = part;
        tail = index + 1;
      }
      ++nonempty;
    } else if (!shared)
      shared = part;
  }
  if (nonempty <= 1 && shared)
    return (int64_t)shared->identity;
  rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, total);
  size_t offset = 0;
  /* These borrowed pointers cannot move: allocation may resize the identity
     index, but cannot collect, yield or reenter. Only initialized, nonempty
     entries are read. Keep stack space bounded and no heap scratch is needed. */
  size_t saved = nonempty < RINZU_CONCAT_SAVED_PARTS ? nonempty : RINZU_CONCAT_SAVED_PARTS;
  for (size_t index = 0; index < saved; ++index) {
    rinzu_managed_value_t *part = parts[index];
    memcpy(value->bytes + offset, part->bytes, part->length);
    offset += part->length;
  }
  /* Large Lists reuse the saved prefix too; only the remaining suffix needs
     another handle lookup. All slots were validated before allocating. */
  if (nonempty > saved)
    for (size_t index = tail; index < input->count; ++index) {
      rinzu_managed_value_t *part = rinzu_managed_lookup_owned(data, input->slots[index].bits);
      if (part->length)
        memcpy(value->bytes + offset, part->bytes, part->length);
      offset += part->length;
    }
  context->allocations++;
  return (int64_t)value->identity;
}

/* Empty and single-element Lists need no pointer scratch or stack canary.
   Validate the same closed-schema boundary before selecting either path. */
static __attribute__((noinline)) int64_t
rinzu_bytes_concat_all(RinzuContext *context, rinzu_managed_data_t *data, size_t result,
                       const uint64_t *types, rinzu_managed_value_t *input, size_t maximum) {
  if (!input || input->collection_building)
    rinzu_failure_fatal();
  const rinzu_value_type_t *layout = &data->schema->types[types[0]];
  if (input->kind != RINZU_MANAGED_COMPOSITE || layout->kind != RINZU_VALUE_LIST ||
      layout->element >= data->schema->count ||
      data->schema->types[layout->element].kind != RINZU_VALUE_DYNAMIC_BYTES ||
      data->schema->types[result].kind != RINZU_VALUE_DYNAMIC_BYTES)
    rinzu_failure_fatal();
  if (input->count > 1)
    return rinzu_bytes_concat_all_cached(context, data, layout->element, input, maximum);
  if (input->count) {
    rinzu_managed_value_t *part = NULL;
    if (rinzu_managed_slot_resolve_owned(data, layout->element, input->slots[0], &part) || !part ||
        part->kind != RINZU_MANAGED_BYTES || part->length > (size_t)INT64_MAX)
      rinzu_failure_fatal();
    return part->length <= maximum ? (int64_t)part->identity : 0;
  }
  rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, 0);
  context->allocations++;
  return (int64_t)value->identity;
}

/* Bounds are checked by either the public operation or its closed compiler
   entry. This kernel owns the same immutable slice/copy and logical charge. */
static inline uint64_t rinzu_bytes_slice_value_owned(RinzuContext *context,
                                                     rinzu_managed_data_t *data,
                                                     const rinzu_managed_value_t *input,
                                                     uint64_t start, uint64_t end) {
  size_t n = (size_t)(end - start);
  if (n == input->length)
    return input->identity;
  rinzu_managed_value_t *value = rinzu_managed_slice_bytes_owned(data, input->bytes + start, n);
  context->allocations++;
  return value->identity;
}

/* Bounds are checked without an overflowing end-index addition. memcpy
   permits every byte alignment and never exposes the movable address. */
static inline int rinzu_read_int64_le(const unsigned char *source, size_t length, uint64_t start,
                                      uint64_t *word) {
  *word = 0;
  if ((int64_t)start < 0 || length < sizeof(*word) || start > length - sizeof(*word))
    return 0;
  memcpy(word, source + start, sizeof(*word));
#if __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
  *word = __builtin_bswap64(*word);
#endif
  return 1;
}

static const unsigned char rinzu_base64_chars[] =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

static unsigned rinzu_base64_value(unsigned c) {
  if (c >= 'A' && c <= 'Z')
    return c - 'A';
  if (c >= 'a' && c <= 'z')
    return c - 'a' + 26;
  if (c >= '0' && c <= '9')
    return c - '0' + 52;
  return c == '+' ? 62 : c == '/' ? 63 : 255;
}

static uint64_t rinzu_base64_encode(RinzuContext *context, rinzu_managed_data_t *data,
                                    const unsigned char *src, size_t n) {
  size_t size = ((n + 2) / 3) * 4;
  rinzu_managed_value_t *out = rinzu_managed_bytes_allocate_owned(data, size);
  context->allocations++;
  unsigned char *dst = out->bytes;
  for (size_t i = 0; i < n; i += 3) {
    unsigned a = src[i], b = i + 1 < n ? src[i + 1] : 0, c = i + 2 < n ? src[i + 2] : 0;
    *dst++ = rinzu_base64_chars[a >> 2];
    *dst++ = rinzu_base64_chars[((a & 3) << 4) | (b >> 4)];
    *dst++ = i + 1 < n ? rinzu_base64_chars[((b & 15) << 2) | (c >> 6)] : '=';
    *dst++ = i + 2 < n ? rinzu_base64_chars[c & 63] : '=';
  }
  return out->identity;
}

/* Only the final quartet may have padding. Check the unused bits as well,
   so alternate encodings of the same input are never accepted. */
static uint64_t rinzu_base64_decode(RinzuContext *context, rinzu_managed_data_t *data,
                                    const unsigned char *src, size_t n) {
  if (n % 4)
    return 0;
  size_t pad = 0;
  if (n && src[n - 1] == '=')
    pad = src[n - 2] == '=' ? 2 : 1;
  size_t size = n / 4 * 3 - pad;
  rinzu_managed_value_t *out = rinzu_managed_bytes_allocate_owned(data, size);
  context->allocations++;
  unsigned char *dst = out->bytes;
  for (size_t i = 0; i < n; i += 4) {
    size_t padding = i + 4 == n ? pad : 0;
    unsigned a = rinzu_base64_value(src[i]), b = rinzu_base64_value(src[i + 1]);
    unsigned c = padding == 2 ? 0 : rinzu_base64_value(src[i + 2]);
    unsigned d = padding ? 0 : rinzu_base64_value(src[i + 3]);
    if ((a | b | c | d) > 63 || (padding == 2 && (b & 15)) || (padding == 1 && (c & 3)))
      return 0;
    *dst++ = (unsigned char)((a << 2) | (b >> 4));
    if (padding < 2)
      *dst++ = (unsigned char)((b << 4) | (c >> 2));
    if (!padding)
      *dst++ = (unsigned char)((c << 6) | d);
  }
  return out->identity;
}

static int rinzu_parse_uint(const unsigned char *src, size_t n, uint64_t base, uint64_t maximum,
                            uint64_t *out) {
  if (!n || base < 2 || base > 16 || maximum > INT64_MAX)
    return 0;
  uint64_t value = 0, limit = maximum / base, last = maximum % base;
  for (size_t i = 0; i < n; i++) {
    unsigned c = src[i], lower = c | 32;
    unsigned digit = c >= '0' && c <= '9'           ? c - '0'
                     : lower >= 'a' && lower <= 'f' ? lower - 'a' + 10
                                                    : 16;
    if (digit >= base || value > limit || (value == limit && digit > last))
      return 0;
    value = value * base + digit;
  }
  *out = value;
  return 1;
}

static int64_t rinzu_byte_operation(RinzuContext *context, rinzu_managed_data_t *data,
                                    int64_t operation, size_t result, const uint64_t *types,
                                    const uint64_t *bits, rinzu_managed_value_t *const *resolved) {
  rinzu_managed_value_t *input = resolved[0];
  if (!input || (input->kind != RINZU_MANAGED_COMPOSITE && input->kind != RINZU_MANAGED_BYTES))
    rinzu_failure_fatal();
  size_t length = input->kind == RINZU_MANAGED_COMPOSITE ? input->count : input->length;
  if (length > INT64_MAX)
    rinzu_failure_fatal();
  if (operation == RINZU_DATA_BYTES_LENGTH)
    return (int64_t)length;
  if (input->kind == RINZU_MANAGED_COMPOSITE) {
    if (operation != RINZU_DATA_BYTE_ARRAY ||
        data->schema->types[types[0]].kind != RINZU_VALUE_LIST ||
        data->schema->types[result].kind != RINZU_VALUE_DYNAMIC_BYTES)
      rinzu_failure_fatal();
    rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, length);
    unsigned char *destination = value->bytes;
    const rinzu_managed_slot_t *slots = input->slots;
    for (size_t i = 0; i < length; i++)
      destination[i] = (unsigned char)slots[i].bits;
    context->allocations++;
    return (int64_t)value->identity;
  }
  const unsigned char *source = input->bytes;
  if (operation == RINZU_DATA_BYTES_INT_AT) {
    if (bits[1] >= length)
      return rinzu_data_failure(context, 1, "byte index out of range", "bytesIntAt");
    return source[bits[1]];
  }
  if (operation == RINZU_DATA_BYTES_REPEAT) {
    size_t times = (int64_t)bits[1] > 0 ? (size_t)bits[1] : 0;
    if (times == 1 || !length)
      return (int64_t)input->identity;
    if (times > INT64_MAX / length)
      return rinzu_data_failure(context, 203, "repeated bytes too long", "bytesRepeat");
    size_t size = times * length;
    rinzu_managed_value_t *out = rinzu_managed_bytes_allocate_owned(data, size);
    rinzu_repeat_bytes(out->bytes, source, length, size);
    context->allocations++;
    return (int64_t)out->identity;
  }
  if (operation == RINZU_DATA_BYTES_ENCODE_BASE64) {
    if (length > (size_t)INT64_MAX / 4 * 3)
      return rinzu_data_failure(context, 203, "encoded bytes too long", "bytesEncodeBase64");
    return (int64_t)rinzu_base64_encode(context, data, source, length);
  }
  if (operation == RINZU_DATA_BYTES_DECODE_BASE64) {
    uint64_t out = rinzu_base64_decode(context, data, source, length);
    return (int64_t)rinzu_data_option(context, data, result, out != 0,
                                      (rinzu_managed_slot_t){out, 1});
  }
  if (operation == RINZU_DATA_BYTES_PARSE_UINT || operation == RINZU_DATA_BYTES_READ_UINT_LE ||
      operation == RINZU_DATA_BYTES_READ_UINT_BE) {
    uint64_t value = 0;
    int present = 0;
    if (operation == RINZU_DATA_BYTES_PARSE_UINT) {
      present = rinzu_parse_uint(source, length, bits[1], bits[2], &value);
    } else if (bits[2] >= 1 && bits[2] <= 7 && bits[1] <= length && bits[2] <= length - bits[1]) {
      if (bits[2] == 4) {
        uint32_t word;
        memcpy(&word, source + bits[1], sizeof(word));
        if ((operation == RINZU_DATA_BYTES_READ_UINT_BE) !=
            (__BYTE_ORDER__ == __ORDER_BIG_ENDIAN__))
          word = __builtin_bswap32(word);
        value = word;
      } else if (operation == RINZU_DATA_BYTES_READ_UINT_BE) {
        for (size_t i = 0; i < bits[2]; i++)
          value = (value << 8) | source[bits[1] + i];
      } else {
        for (size_t i = 0; i < bits[2]; i++)
          value |= (uint64_t)source[bits[1] + i] << (8 * i);
      }
      present = 1;
    }
    return (int64_t)rinzu_data_option(context, data, result, present,
                                      (rinzu_managed_slot_t){value, 0});
  }
  if (operation == RINZU_DATA_BYTES_TRIM) {
    rinzu_managed_value_t *set = resolved[1];
    if (!set || set->kind != RINZU_MANAGED_BYTES ||
        data->schema->types[result].kind != RINZU_VALUE_DYNAMIC_BYTES)
      rinzu_failure_fatal();
    uint64_t members[4] = {0};
    for (size_t i = 0; i < set->length; ++i)
      members[set->bytes[i] >> 6] |= UINT64_C(1) << (set->bytes[i] & 63);
    size_t start = 0, end = length;
    while (start < end && (members[source[start] >> 6] & (UINT64_C(1) << (source[start] & 63))))
      start++;
    while (end > start && (members[source[end - 1] >> 6] & (UINT64_C(1) << (source[end - 1] & 63))))
      end--;
    if (!start && end == length)
      return (int64_t)input->identity;
    rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, end - start);
    if (end > start)
      memcpy(value->bytes, source + start, end - start);
    context->allocations++;
    return (int64_t)value->identity;
  }
  uint64_t output = 0;
  if (operation == RINZU_DATA_BYTES_FIND_ANY || operation == RINZU_DATA_BYTES_FIND_NOT_ANY ||
      operation == RINZU_DATA_BYTES_CONTAINS_ANY || operation == RINZU_DATA_BYTES_ALL_IN) {
    rinzu_managed_value_t *set = resolved[1];
    if (!set || set->kind != RINZU_MANAGED_BYTES)
      rinzu_failure_fatal();
    int predicate =
        operation == RINZU_DATA_BYTES_CONTAINS_ANY || operation == RINZU_DATA_BYTES_ALL_IN;
    int in_set =
        operation == RINZU_DATA_BYTES_FIND_ANY || operation == RINZU_DATA_BYTES_CONTAINS_ANY;
    size_t found = SIZE_MAX;
    if (predicate || ((int64_t)bits[2] >= 0 && bits[2] <= length))
      found = rinzu_byte_find_set(source, length, set->bytes, set->length,
                                  predicate ? 0 : (size_t)bits[2], in_set);
    if (predicate) {
      if (data->schema->types[result].kind != RINZU_VALUE_SCALAR ||
          data->schema->types[result].scalar_kind != RINZU_SCALAR_BOOL)
        rinzu_failure_fatal();
      return operation == RINZU_DATA_BYTES_CONTAINS_ANY ? found != SIZE_MAX : found == SIZE_MAX;
    }
    rinzu_managed_slot_t slot = {found == SIZE_MAX ? 0 : found, 0};
    if (rinzu_managed_composite_owned(data, result, found != SIZE_MAX, &slot, found != SIZE_MAX,
                                      &output))
      rinzu_failure_fatal();
  } else if (operation == RINZU_DATA_BYTES_LOWER_ASCII) {
    rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, length);
    unsigned char *destination = value->bytes;
    for (size_t i = 0; i < length; ++i) {
      unsigned char byte = source[i];
      destination[i] = byte >= 'A' && byte <= 'Z' ? byte + ('a' - 'A') : byte;
    }
    output = value->identity;
  } else if (operation == RINZU_DATA_BYTES_READ_INT64_LE) {
    rinzu_managed_slot_t slot = {0};
    int present = rinzu_read_int64_le(source, length, bits[1], &slot.bits);
    if (rinzu_managed_composite_owned(data, result, present, &slot, (size_t)present, &output))
      rinzu_failure_fatal();
  } else if (operation == RINZU_DATA_BYTES_GET || operation == RINZU_DATA_BYTES_SLICE) {
    int valid = (int64_t)bits[1] >= 0 && bits[1] <= length;
    if (operation == RINZU_DATA_BYTES_GET)
      valid = valid && bits[1] < length;
    else
      valid = valid && (int64_t)bits[2] >= 0 && bits[1] <= bits[2] && bits[2] <= length;
    rinzu_managed_slot_t slot = {0};
    if (valid) {
      if (operation == RINZU_DATA_BYTES_GET)
        slot.bits = source[bits[1]];
      else {
        slot.bits = rinzu_bytes_slice_value_owned(context, data, input, bits[1], bits[2]);
        slot.reference = 1;
      }
    }
    if (rinzu_managed_composite_owned(data, result, valid, &slot, (size_t)valid, &output))
      rinzu_failure_fatal();
  } else {
    if (operation == RINZU_DATA_BYTES_CONCAT) {
      rinzu_managed_value_t *other = resolved[1];
      if (!other || other->kind != RINZU_MANAGED_BYTES ||
          other->length > (size_t)INT64_MAX - length)
        rinzu_failure_fatal();
      /* All arguments were checked at entry. Immutable values have content
         equality; sharing inside this Domain exposes no writable address. */
      if (!length)
        return (int64_t)other->identity;
      if (!other->length)
        return (int64_t)input->identity;
      size_t n = length + other->length;
      rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, n);
      unsigned char *destination = value->bytes;
      if (length)
        memcpy(destination, source, length);
      if (other->length)
        memcpy(destination + length, other->bytes, other->length);
      output = value->identity;
    } else if (operation == RINZU_DATA_BYTES_XOR) {
      rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, length);
      unsigned char *destination = value->bytes;
      for (size_t i = 0; i < length; ++i)
        destination[i] = source[i] ^ (unsigned char)bits[1];
      output = value->identity;
    } else if (operation == RINZU_DATA_BYTE_ARRAY) {
      if (data->schema->types[result].kind != RINZU_VALUE_DYNAMIC_BYTES)
        rinzu_failure_fatal();
      /* Fixed and dynamic bytes are the same immutable, owned payload. Entry
         validated the source kind/length/Owner; typed caller roots retain it. */
      return (int64_t)input->identity;
    } else if (operation != RINZU_DATA_BYTES_COPY)
      rinzu_failure_fatal();
    if (!output) {
      rinzu_managed_value_t *value = rinzu_managed_bytes_allocate_owned(data, length);
      if (length)
        memcpy(value->bytes, source, length);
      output = value->identity;
    }
  }
  context->allocations++;
  return (int64_t)output;
}

static inline size_t rinzu_aot_map_probe_owned(rinzu_managed_data_t *data,
                                               const rinzu_managed_value_t *map, size_t key_type,
                                               rinzu_managed_slot_t key, uint64_t *hash) {
  size_t bucket = 0, selected = SIZE_MAX;
  if (rinzu_managed_map_find_owned(data, key_type, map->slots, map->map_index, key, hash, &bucket,
                                   &selected))
    rinzu_failure_fatal();
  return selected;
}

static inline size_t rinzu_aot_map_lookup_owned(rinzu_managed_data_t *data,
                                                const rinzu_managed_value_t *map, size_t key_type,
                                                rinzu_managed_slot_t key) {
  size_t selected;
  if (rinzu_managed_map_lookup_typed_owned(data, map, key_type, key, &selected))
    rinzu_failure_fatal();
  return selected;
}

/* Both operands are already resolved. Scan the immutable slots in place and
   preserve ordinary Equality, including NaNs and nested structural values. */
static int64_t rinzu_list_query(rinzu_managed_data_t *data, const rinzu_managed_value_t *list,
                                size_t type, rinzu_managed_slot_t wanted,
                                const rinzu_managed_value_t *sequence, int search) {
  if (!list || list->kind != RINZU_MANAGED_COMPOSITE || list->collection_building ||
      !data->schema->equality[type] || list->count > INT64_MAX)
    rinzu_failure_fatal();
  const rinzu_value_type_t *element = &data->schema->types[type];
  int64_t count = 0;
  for (size_t i = 0; i < list->count; i++) {
    rinzu_managed_slot_t item = list->slots[i];
    int equal = 0;
    if (element->kind == RINZU_VALUE_SCALAR) {
      equal = element->scalar_kind == RINZU_SCALAR_I64
                  ? item.bits == wanted.bits
                  : rinzu_scalar_compare(element->scalar_kind, 0, item.bits, wanted.bits);
    } else if (element->kind == RINZU_VALUE_STRING || element->kind == RINZU_VALUE_BYTES ||
               element->kind == RINZU_VALUE_DYNAMIC_BYTES) {
      const rinzu_managed_value_t *value = rinzu_managed_find_owned(data, item.bits);
      equal = value->length == sequence->length &&
              rinzu_managed_sequence_equal(value->bytes, sequence->bytes, value->length);
    } else if (rinzu_managed_values_equal_owned(data, type, item, wanted, &equal)) {
      rinzu_failure_fatal();
    }
    if (equal) {
      if (search)
        return (int64_t)i;
      count++;
    }
  }
  return search ? -1 : count;
}

static int rinzu_compare_int_slots(const void *left, const void *right) {
  int64_t a = (int64_t)((const rinzu_managed_slot_t *)left)->bits;
  int64_t b = (int64_t)((const rinzu_managed_slot_t *)right)->bits;
  return (a > b) - (a < b);
}

/* The sign-bit transform implements the same total order as f64::total_cmp. */
static int rinzu_compare_float_slots(const void *left, const void *right) {
  int64_t a = (int64_t)((const rinzu_managed_slot_t *)left)->bits;
  int64_t b = (int64_t)((const rinzu_managed_slot_t *)right)->bits;
  if (a < 0)
    a ^= INT64_MAX;
  if (b < 0)
    b ^= INT64_MAX;
  return (a > b) - (a < b);
}

static int64_t rinzu_sorted_list(RinzuContext *context, rinzu_managed_data_t *data, size_t result,
                                 const rinzu_managed_value_t *list) {
  const rinzu_value_type_t *element = &data->schema->types[data->schema->types[result].element];
  if (element->kind != RINZU_VALUE_SCALAR ||
      (element->scalar_kind != RINZU_SCALAR_I64 && element->scalar_kind != RINZU_SCALAR_F64))
    rinzu_failure_fatal();
  int (*compare)(const void *, const void *) = element->scalar_kind == RINZU_SCALAR_I64
                                                   ? rinzu_compare_int_slots
                                                   : rinzu_compare_float_slots;
  size_t count = list->count;
  size_t i = 1;
  while (i < count && compare(list->slots + i - 1, list->slots + i) <= 0)
    i++;
  if (i >= count)
    return (int64_t)list->identity;
  rinzu_managed_value_t *out = rinzu_managed_collection_allocate_owned(data, result, count);
  memcpy(out->slots, list->slots, count * sizeof(*out->slots));
  if (count <= 16) {
    for (; i < count; i++) {
      rinzu_managed_slot_t value = out->slots[i];
      size_t j = i;
      while (j && compare(&value, out->slots + j - 1) < 0) {
        out->slots[j] = out->slots[j - 1];
        j--;
      }
      out->slots[j] = value;
    }
  } else {
    qsort(out->slots, count, sizeof(*out->slots), compare);
  }
  out->count = count;
  context->allocations++;
  return (int64_t)out->identity;
}

/* The closed catalog supplies slot tags; numeric bits never imply references. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_data_operation_owner_mode(
    void *raw, int64_t operation, int64_t result_type, const uint64_t *types, const uint64_t *bits,
    int64_t count, unsigned owner_proven) {
  RinzuContext *context = raw;
  rinzu_managed_data_t *data = rinzu_context_data(context);
  if (result_type < 0 || (uint64_t)result_type >= data->schema->count)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  if (operation == RINZU_DATA_PROCESS_ARGUMENTS && count == 0)
    return rinzu_aot_program_arguments(context, data, (size_t)result_type);
#ifdef RINZU_AOT_HAS_JSON
  if (operation == RINZU_DATA_JSON_NULL && count == 0)
    return rinzu_aot_json_operation(context, data, operation, (size_t)result_type, NULL, NULL,
                                    NULL);
#endif
  if (count < 1 || count > 3 || !types || !bits)
    rinzu_failure_fatal();
  size_t input = (size_t)types[0], result = (size_t)result_type;
  if (input >= data->schema->count)
    rinzu_failure_fatal();
  const rinzu_value_type_t *layout = &data->schema->types[input];
  rinzu_managed_value_t *resolved[3] = {0};
  for (size_t index = 0; index < (size_t)count; index++) {
    if (types[index] >= data->schema->count)
      rinzu_failure_fatal();
    if (rinzu_managed_slot_resolve_owned(
            data, (size_t)types[index],
            (rinzu_managed_slot_t){bits[index], rinzu_program_slot_references[types[index]]},
            &resolved[index]))
      rinzu_failure_fatal();
  }
#ifdef RINZU_AOT_HAS_JSON
  if (operation >= RINZU_DATA_JSON_PARSE && operation <= RINZU_DATA_JSON_FLOAT_VALUE)
    return rinzu_aot_json_operation(context, data, operation, result, types, bits, resolved);
#endif
  if (operation == RINZU_DATA_PANIC) {
    rinzu_managed_value_t *message = resolved[0];
    if (count != 1 || !message || message->kind != RINZU_MANAGED_STRING ||
        data->schema->types[result].kind != RINZU_VALUE_UNIT)
      rinzu_failure_fatal();
    /* Copy before entering native-safe state. Collection must never invalidate
       the bytes while stderr blocks or another Domain makes progress. */
    size_t length = message->length;
    unsigned char *bytes = rinzu_failure_allocate(length ? length : 1);
    if (length)
      memcpy(bytes, message->bytes, length);
    rinzu_failure_fail(&context->pending, 16, context->source);
    rinzu_owner_native_frame_t native = {0};
    rinzu_owner_native_enter(rinzu_context_transitions(context), &native, context->roots.depth,
                             rinzu_context_native_roots(context));
    rinzu_stdio_panic(bytes, length);
    rinzu_owner_native_leave(rinzu_context_transitions(context), &native);
    free(bytes);
    return 0;
  }
  if (operation == RINZU_DATA_LIST_AT) {
    const rinzu_managed_value_t *list = resolved[0];
    if (count != 2 || layout->kind != RINZU_VALUE_LIST || result != layout->element || !list ||
        list->kind != RINZU_MANAGED_COMPOSITE || list->collection_building ||
        data->schema->types[types[1]].kind != RINZU_VALUE_SCALAR ||
        data->schema->types[types[1]].scalar_kind != RINZU_SCALAR_I64)
      rinzu_failure_fatal();
    if (bits[1] >= list->count)
      return rinzu_data_failure(context, 1, "list index out of range", "listAt");
    return (int64_t)list->slots[bits[1]].bits;
  }
  if (operation == RINZU_DATA_LIST_SORTED) {
    if (count != 1 || result != input || layout->kind != RINZU_VALUE_LIST || !resolved[0] ||
        resolved[0]->collection_building)
      rinzu_failure_fatal();
    return rinzu_sorted_list(context, data, result, resolved[0]);
  }
  if (operation >= RINZU_DATA_STRING_UTF16_LENGTH && operation <= RINZU_DATA_FORMAT_HEX)
    return rinzu_text_operation(context, data, operation, result, bits, resolved);
  if (operation == RINZU_DATA_BYTES_PACK_UINT32_LE ||
      operation == RINZU_DATA_BYTES_PACK_UINT32_BE) {
    const rinzu_managed_value_t *list = resolved[0];
    if (!list || list->kind != RINZU_MANAGED_COMPOSITE || list->collection_building ||
        layout->kind != RINZU_VALUE_LIST ||
        data->schema->types[layout->element].kind != RINZU_VALUE_SCALAR ||
        data->schema->types[layout->element].scalar_kind != RINZU_SCALAR_I64 ||
        list->count > INT64_MAX / 4)
      rinzu_failure_fatal();
    for (size_t i = 0; i < list->count; i++)
      if (list->slots[i].bits > UINT32_MAX)
        return (int64_t)rinzu_data_option(context, data, result, 0, (rinzu_managed_slot_t){0});
    rinzu_managed_value_t *out = rinzu_managed_bytes_allocate_owned(data, list->count * 4);
    for (size_t i = 0; i < list->count; i++) {
      uint32_t word = (uint32_t)list->slots[i].bits;
      if ((operation == RINZU_DATA_BYTES_PACK_UINT32_BE) !=
          (__BYTE_ORDER__ == __ORDER_BIG_ENDIAN__))
        word = __builtin_bswap32(word);
      memcpy(out->bytes + 4 * i, &word, 4);
    }
    context->allocations++;
    return (int64_t)rinzu_data_option(context, data, result, 1,
                                      (rinzu_managed_slot_t){out->identity, 1});
  }
  if ((operation >= RINZU_DATA_BYTES_INT_AT && operation <= RINZU_DATA_BYTES_READ_UINT_LE) ||
      operation == RINZU_DATA_BYTES_READ_UINT_BE)
    return rinzu_byte_operation(context, data, operation, result, types, bits, resolved);
  if (operation == RINZU_DATA_BYTES_PACK_INT64_LE) {
    rinzu_managed_value_t *input = resolved[0];
    if (!input || input->kind != RINZU_MANAGED_COMPOSITE || layout->kind != RINZU_VALUE_LIST ||
        layout->element >= data->schema->count ||
        data->schema->types[layout->element].kind != RINZU_VALUE_SCALAR ||
        data->schema->types[layout->element].scalar_kind != RINZU_SCALAR_I64 ||
        data->schema->types[result].kind != RINZU_VALUE_DYNAMIC_BYTES ||
        input->count > (size_t)INT64_MAX / sizeof(uint64_t))
      rinzu_failure_fatal();
    rinzu_managed_value_t *value =
        rinzu_managed_bytes_allocate_owned(data, input->count * sizeof(uint64_t));
    unsigned char *destination = value->bytes;
    for (size_t i = 0; i < input->count; ++i) {
      uint64_t word = input->slots[i].bits;
      for (unsigned shift = 0; shift < 64; shift += 8)
        *destination++ = (unsigned char)(word >> shift);
    }
    context->allocations++;
    return (int64_t)value->identity;
  }
  if (operation == RINZU_DATA_BYTES_CONCAT_ALL_WITH_LIMIT) {
    const rinzu_value_type_t *option = &data->schema->types[result];
    if (count != 2 || option->kind != RINZU_VALUE_ENUM || option->variant_count != 2 ||
        option->variants[0].count || option->variants[1].count != 1 ||
        data->schema->types[types[1]].kind != RINZU_VALUE_SCALAR ||
        data->schema->types[types[1]].scalar_kind != RINZU_SCALAR_I64)
      rinzu_failure_fatal();
    size_t bytes = option->variants[1].types[0];
    int64_t joined = (int64_t)bits[1] < 0 ? 0
                                          : rinzu_bytes_concat_all(context, data, bytes, types,
                                                                   resolved[0], bits[1]);
    return (int64_t)rinzu_data_option(context, data, result, joined != 0,
                                      (rinzu_managed_slot_t){(uint64_t)joined, 1});
  }
  if (operation == RINZU_DATA_BYTES_XOR || operation == RINZU_DATA_BYTES_FIND_ANY ||
      operation == RINZU_DATA_BYTES_FIND_NOT_ANY || operation == RINZU_DATA_BYTES_LOWER_ASCII ||
      operation == RINZU_DATA_BYTES_CONTAINS_ANY || operation == RINZU_DATA_BYTES_ALL_IN ||
      operation == RINZU_DATA_BYTES_TRIM || operation == RINZU_DATA_BYTES_CONCAT_ALL ||
      operation == RINZU_DATA_BYTES_READ_INT64_LE) {
    if (operation == RINZU_DATA_BYTES_CONCAT_ALL) {
      int64_t joined = rinzu_bytes_concat_all(context, data, result, types, resolved[0], INT64_MAX);
      if (!joined)
        rinzu_failure_fatal();
      return joined;
    }
    return rinzu_byte_operation(context, data, operation, result, types, bits, resolved);
  }
  if ((operation >= RINZU_DATA_LIST_CONCAT_ALL && operation <= RINZU_DATA_COLLECTION_FINISH) ||
      operation == RINZU_DATA_MAP_BUFFER_INCREMENT)
    return rinzu_aot_collection_construction(context, data, operation, result, types, bits,
                                             (size_t)count, resolved[0]);
  if (operation >= RINZU_DATA_ERROR_CODE_OPTION && operation <= RINZU_DATA_ERROR_WITH_CAUSE_OPTION)
    return rinzu_error_operation(context, operation, result, bits);
  if ((operation >= RINZU_DATA_STRING_IS_EMPTY && operation <= RINZU_DATA_TRY_PARSE_INT) ||
      (operation >= RINZU_DATA_STRING_COUNT && operation <= RINZU_DATA_STRING_REPEAT))
    return rinzu_text_operation(context, data, operation, result, bits, resolved);
  if (operation == RINZU_DATA_LIST_SLICE) {
    const rinzu_managed_value_t *list = resolved[0];
    if (count != 3 || input != result || layout->kind != RINZU_VALUE_LIST || !list ||
        list->collection_building || types[1] != types[2] ||
        data->schema->types[types[1]].kind != RINZU_VALUE_SCALAR ||
        data->schema->types[types[1]].scalar_kind != RINZU_SCALAR_I64)
      rinzu_failure_fatal();
    size_t start = (int64_t)bits[1] > 0 ? (size_t)bits[1] : 0;
    size_t end = (int64_t)bits[2] > 0 ? (size_t)bits[2] : 0;
    if (end > list->count)
      end = list->count;
    if (!start && end == list->count)
      return (int64_t)list->identity;
    size_t length = start < end ? end - start : 0;
    rinzu_managed_value_t *out = rinzu_managed_collection_allocate_owned(data, result, length);
    if (length)
      memcpy(out->slots, list->slots + start, length * sizeof(*out->slots));
    out->count = length;
    context->allocations++;
    return (int64_t)out->identity;
  }
  if (operation == RINZU_DATA_LIST_INDEX || operation == RINZU_DATA_LIST_COUNT) {
    if (count != 2 || layout->kind != RINZU_VALUE_LIST || types[1] != layout->element)
      rinzu_failure_fatal();
    rinzu_managed_slot_t wanted = {bits[1], rinzu_program_slot_references[types[1]]};
    return rinzu_list_query(data, resolved[0], layout->element, wanted, resolved[1],
                            operation == RINZU_DATA_LIST_INDEX);
  }
  if (operation == RINZU_DATA_MAP_CONTAINS_KEY) {
    if (count != 2 || layout->kind != RINZU_VALUE_MAP || types[1] != layout->key || !resolved[0] ||
        resolved[0]->collection_building)
      rinzu_failure_fatal();
    rinzu_managed_slot_t wanted = {bits[1], rinzu_program_slot_references[types[1]]};
    return rinzu_aot_map_lookup_owned(data, resolved[0], layout->key, wanted) != SIZE_MAX;
  }
  if (operation >= RINZU_DATA_BIT_AND)
    return rinzu_numeric_operation(context, operation, types, bits);
  if (operation >= RINZU_DATA_STRING_LENGTH)
    return rinzu_text_operation(context, data, operation, result, bits, resolved);
  if (operation >= RINZU_DATA_ERROR_CREATE)
    return rinzu_error_operation(context, operation, result, bits);
  if (operation >= RINZU_DATA_BYTE_ARRAY)
    return rinzu_byte_operation(context, data, operation, result, types, bits, resolved);
  rinzu_managed_value_t *value = resolved[0];
  if (!value || value->kind != RINZU_MANAGED_COMPOSITE || value->type != input ||
      (layout->kind != RINZU_VALUE_LIST && layout->kind != RINZU_VALUE_MAP))
    rinzu_failure_fatal();
  size_t length = layout->kind == RINZU_VALUE_MAP ? value->count / 2 : value->count;
  if (operation == RINZU_DATA_LIST_LENGTH || operation == RINZU_DATA_MAP_LENGTH) {
    if (length > INT64_MAX)
      rinzu_failure_fatal();
    return (int64_t)length;
  }
  if (value->collection_building)
    rinzu_failure_fatal();
  if (operation == RINZU_DATA_MAP_GET || operation == RINZU_DATA_MAP_INSERT ||
      operation == RINZU_DATA_MAP_REMOVE) {
    rinzu_managed_slot_t wanted = {bits[1], rinzu_program_slot_references[types[1]]};
    uint64_t hash = 0, output = 0;
    if (operation == RINZU_DATA_MAP_GET) {
      size_t selected = rinzu_aot_map_lookup_owned(data, value, layout->key, wanted);
      rinzu_managed_slot_t child =
          selected == SIZE_MAX ? (rinzu_managed_slot_t){0} : value->slots[selected + 1];
      if (rinzu_managed_composite_owned(data, result, selected != SIZE_MAX, &child,
                                        selected != SIZE_MAX, &output))
        rinzu_failure_fatal();
    } else {
      size_t selected = rinzu_aot_map_probe_owned(data, value, layout->key, wanted, &hash);
      if (operation == RINZU_DATA_MAP_INSERT && selected == SIZE_MAX &&
          !rinzu_collection_length_fits(length, 1))
        return rinzu_aot_collection_overflow(context, rinzu_map_length_overflow, length, 1);
      rinzu_managed_slot_t replacement =
          operation == RINZU_DATA_MAP_INSERT
              ? (rinzu_managed_slot_t){bits[2], rinzu_program_slot_references[types[2]]}
              : (rinzu_managed_slot_t){0};
      output = rinzu_managed_map_update_owned(data, value, selected, wanted, replacement, hash,
                                              operation == RINZU_DATA_MAP_REMOVE);
    }
    context->allocations++;
    return (int64_t)output;
  }
  if (operation == RINZU_DATA_LIST_APPEND || operation == RINZU_DATA_LIST_SET ||
      operation == RINZU_DATA_LIST_REMOVE) {
    int append = operation == RINZU_DATA_LIST_APPEND;
    int remove = operation == RINZU_DATA_LIST_REMOVE;
    /* IR verifies the exact arity. Do not keep count live past operand
       validation: that adds induction/comparison work to every operation. */
    if (layout->kind != RINZU_VALUE_LIST)
      rinzu_failure_fatal();
    if (append ? (result != input || types[1] != layout->element)
               : (data->schema->types[types[1]].kind != RINZU_VALUE_SCALAR ||
                  data->schema->types[types[1]].scalar_kind != RINZU_SCALAR_I64 ||
                  (!remove && types[2] != layout->element)))
      rinzu_failure_fatal();
    if (append && !rinzu_collection_length_fits(length, 1))
      return rinzu_aot_collection_overflow(context, rinzu_list_length_overflow, length, 1);
    size_t selected = SIZE_MAX;
    int found = !append && (int64_t)bits[1] >= 0 && bits[1] < length;
    if (found)
      selected = (size_t)bits[1];
    uint64_t output = 0;
    if (append || found) {
      size_t replacement_index = append ? 1 : 2;
      rinzu_managed_slot_t replacement =
          remove ? (rinzu_managed_slot_t){0}
                 : (rinzu_managed_slot_t){bits[replacement_index],
                                          rinzu_program_slot_references[types[replacement_index]]};
      output = rinzu_managed_list_update_owned(data, value, selected, replacement, remove);
      context->allocations++;
    }
    if (!append) {
      rinzu_managed_slot_t child = {output, 1};
      if (rinzu_managed_composite_owned(data, result, found, &child, (size_t)found, &output))
        rinzu_failure_fatal();
      context->allocations++;
    }
    return (int64_t)output;
  }
  if (operation == RINZU_DATA_MAP_KEYS) {
    const rinzu_value_type_t *list = &data->schema->types[result];
    if (layout->kind != RINZU_VALUE_MAP || list->kind != RINZU_VALUE_LIST ||
        list->element != layout->key || count != 1)
      rinzu_failure_fatal();
    rinzu_managed_value_t *output = rinzu_managed_collection_allocate_owned(data, result, length);
    /* Keys were validated on insertion and the completed Map roots them. */
    for (size_t index = 0; index < length; index++)
      output->slots[index] = value->slots[2 * index];
    output->count = length;
    context->allocations++;
    return (int64_t)output->identity;
  }
  if (operation != RINZU_DATA_LIST_GET || layout->kind != RINZU_VALUE_LIST || count != 2)
    rinzu_failure_fatal();
  int present = (int64_t)bits[1] >= 0 && bits[1] < length;
  rinzu_managed_slot_t child = present ? value->slots[bits[1]] : (rinzu_managed_slot_t){0};
  uint64_t output = 0;
  if (rinzu_managed_composite_owned(data, result, present, &child, (size_t)present, &output))
    rinzu_failure_fatal();
  context->allocations++;
  return (int64_t)output;
}
int64_t rinzu_baseline_data_operation(void *raw, int64_t operation, int64_t result_type,
                                      const uint64_t *types, const uint64_t *bits, int64_t count) {
  return rinzu_aot_data_operation_owner_mode(raw, operation, result_type, types, bits, count, 0);
}
int64_t rinzu_baseline_data_operation_owner_proven(void *raw, int64_t operation,
                                                   int64_t result_type, const uint64_t *types,
                                                   const uint64_t *bits, int64_t count) {
  return rinzu_aot_data_operation_owner_mode(raw, operation, result_type, types, bits, count, 1);
}

/* Closed, verified IR length signatures supply no dynamic type metadata.
   Keep the actual operand's Owner/Domain, kind and representable length checks.
   These helpers do not allocate, yield, reenter or change publication/poll order. */
int64_t rinzu_baseline_bytes_int_length(void *raw, int64_t bits) {
  rinzu_managed_value_t *value = rinzu_managed_find(rinzu_context_data(raw), (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_BYTES || value->length > INT64_MAX)
    rinzu_failure_fatal();
  return (int64_t)value->length;
}
int64_t rinzu_baseline_string_scalar_length(void *raw, int64_t bits) {
  rinzu_managed_value_t *value = rinzu_managed_find(rinzu_context_data(raw), (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_STRING || value->scalar_length > INT64_MAX)
    rinzu_failure_fatal();
  return (int64_t)value->scalar_length;
}
static inline __attribute__((always_inline)) int64_t rinzu_aot_collection_length_owner_mode(
    void *raw, int64_t bits, int64_t type, unsigned owner_proven) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  if (!owner_proven)
    rinzu_managed_owner(data);
  if (type < 0 || (uint64_t)type >= data->schema->count)
    rinzu_failure_fatal();
  unsigned kind = data->schema->types[type].kind;
  if (kind != RINZU_VALUE_LIST && kind != RINZU_VALUE_MAP)
    rinzu_failure_fatal();
  rinzu_managed_value_t *value = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  if (!value || value->kind != RINZU_MANAGED_COMPOSITE || value->type != (size_t)type ||
      value->has_variant || (kind == RINZU_VALUE_MAP && value->count % 2))
    rinzu_failure_fatal();
  size_t length = kind == RINZU_VALUE_MAP ? value->count / 2 : value->count;
  if (length > INT64_MAX)
    rinzu_failure_fatal();
  return (int64_t)length;
}
int64_t rinzu_baseline_collection_length(void *raw, int64_t bits, int64_t type) {
  return rinzu_aot_collection_length_owner_mode(raw, bits, type, 0);
}
int64_t rinzu_baseline_collection_length_owner_proven(void *raw, int64_t bits, int64_t type) {
  return rinzu_aot_collection_length_owner_mode(raw, bits, type, 1);
}

static size_t rinzu_data_type(int64_t type) {
  if (type < 0 || (uint64_t)type >= rinzu_program_schema.count)
    rinzu_failure_fatal();
  return (size_t)type;
}
static rinzu_managed_slot_t rinzu_data_slot(size_t type, uint64_t bits) {
  return (rinzu_managed_slot_t){bits, rinzu_program_slot_references[type]};
}

/* Both entries use the same nominal layout and child validation. A native
   pair keeps the full payload word and makes the presence test independent
   of its bits. Materialized Options keep the ordinary managed identity. */
static inline const rinzu_value_type_t *rinzu_aot_option_layout(rinzu_managed_data_t *data,
                                                                size_t type) {
  const rinzu_value_type_t *layout = &data->schema->types[type];
  if (layout->kind != RINZU_VALUE_ENUM || layout->variant_count != 2 ||
      layout->variants[0].count != 0 || layout->variants[1].count != 1)
    rinzu_failure_fatal();
  return layout;
}

static inline __attribute__((always_inline)) int64_t rinzu_aot_construct_option_owner_mode(
    void *raw, int64_t type, int64_t present, uint64_t bits, int64_t boxed, unsigned owner_proven) {
  RinzuContext *context = raw;
  rinzu_managed_data_t *data = rinzu_context_data(context);
  size_t index = rinzu_data_type(type);
  const rinzu_value_type_t *layout = rinzu_aot_option_layout(data, index);
  if ((uint64_t)present > 1)
    rinzu_failure_fatal();
  if (context->max_allocations && context->allocations >= context->max_allocations) {
    rinzu_failure_fail(&context->pending, 3, context->source);
    return 0;
  }
  if (!owner_proven)
    rinzu_managed_owner(data);
  size_t child = layout->variants[1].types[0];
  rinzu_managed_slot_t slot = present ? rinzu_data_slot(child, bits) : (rinzu_managed_slot_t){0};
  if (present && rinzu_managed_slot_resolve_owned(data, child, slot, NULL))
    rinzu_failure_fatal();
  uint64_t result = boxed ? rinzu_managed_small_composite_owned(data, index, layout, present, &slot,
                                                                (size_t)present, 1)
                          : (uint64_t)present;
  context->allocations += 1;
  return (int64_t)result;
}

int64_t rinzu_baseline_construct_option(void *raw, int64_t type, int64_t present, uint64_t bits,
                                        int64_t boxed) {
  return rinzu_aot_construct_option_owner_mode(raw, type, present, bits, boxed, 0);
}

int64_t rinzu_baseline_construct_option_owner_proven(void *raw, int64_t type, int64_t present,
                                                     uint64_t bits, int64_t boxed) {
  return rinzu_aot_construct_option_owner_mode(raw, type, present, bits, boxed, 1);
}

/* Pattern binding is the first action on the Some edge. Resolve the parent
   only once. The caller's typed roots still retain that parent and child. */
int64_t rinzu_baseline_unpack_option(void *raw, int64_t bits, int64_t type, uint64_t *payload) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  rinzu_managed_owner(data);
  const rinzu_value_type_t *layout = rinzu_aot_option_layout(data, index);
  rinzu_managed_value_t *value = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  if (!payload || !value || value->kind != RINZU_MANAGED_COMPOSITE || value->type != index ||
      !value->has_variant || value->variant > 1 || value->count != (size_t)value->variant)
    rinzu_failure_fatal();
  *payload = 0;
  if (value->variant == 1) {
    rinzu_managed_slot_t slot = value->slots[0];
    if (rinzu_managed_slot_resolve_owned(data, layout->variants[1].types[0], slot, NULL))
      rinzu_failure_fatal();
    *payload = slot.bits;
  }
  return (int64_t)value->variant;
}
/* Only a verified leaf switch uses this representation. Both None (zero) and
   Some (a managed ByteArray identity) fit the existing reference root slots.
   The original logical Option charge is retained even though its physical
   object and its repeated tag/payload resolution are unnecessary. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_bytes_slice_payload_owner_mode(
    RinzuContext *context, rinzu_managed_data_t *data, int64_t result_type, int64_t bits,
    int64_t start, int64_t end, unsigned owner_proven) {
  size_t result = rinzu_data_type(result_type);
  const rinzu_value_type_t *option = &data->schema->types[result];
  if (option->kind != RINZU_VALUE_ENUM || option->variant_count != 2 ||
      option->variants[0].count != 0 || option->variants[1].count != 1)
    rinzu_failure_fatal();
  size_t element = option->variants[1].types[0];
  if (element >= data->schema->count ||
      data->schema->types[element].kind != RINZU_VALUE_DYNAMIC_BYTES)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *input = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  if (!input || input->kind != RINZU_MANAGED_BYTES || input->length > INT64_MAX)
    rinzu_failure_fatal();
  int valid = start >= 0 && end >= 0 && start <= end && (uint64_t)end <= input->length;
  uint64_t output =
      valid ? rinzu_bytes_slice_value_owned(context, data, input, (uint64_t)start, (uint64_t)end)
            : 0;
  context->allocations++;
  return (int64_t)output;
}
int64_t rinzu_baseline_bytes_slice_payload(void *raw, int64_t result_type, int64_t bits,
                                           int64_t start, int64_t end) {
  return rinzu_aot_bytes_slice_payload_owner_mode(raw, rinzu_context_data(raw), result_type, bits,
                                                  start, end, 0);
}
int64_t rinzu_baseline_bytes_slice_payload_owner_proven(void *raw, int64_t result_type,
                                                        int64_t bits, int64_t start, int64_t end) {
  return rinzu_aot_bytes_slice_payload_owner_mode(raw, rinzu_context_data(raw), result_type, bits,
                                                  start, end, 1);
}

/* The verified switch receives the presence tag separately from the payload.
   Keep checked lookups and the logical charge of the original Option. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_indexed_option_owner_mode(
    RinzuContext *context, rinzu_managed_data_t *data, int64_t type, int64_t bits, int64_t index,
    uint64_t *payload, unsigned owner_proven) {
  size_t input_type = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[input_type];
  if (!payload || (layout->kind != RINZU_VALUE_DYNAMIC_BYTES && layout->kind != RINZU_VALUE_LIST))
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *input;
  if (rinzu_managed_slot_resolve_owned(data, input_type, (rinzu_managed_slot_t){(uint64_t)bits, 1},
                                       &input))
    rinzu_failure_fatal();
  size_t length;
  if (layout->kind == RINZU_VALUE_LIST) {
    if (input->collection_building)
      rinzu_failure_fatal();
    length = input->count;
  } else {
    length = input->length;
  }
  int64_t present = index >= 0 && (uint64_t)index < length;
  *payload = 0;
  if (present) {
    if (layout->kind == RINZU_VALUE_LIST) {
      rinzu_managed_slot_t slot = input->slots[index];
      if (rinzu_managed_slot_resolve_owned(data, layout->element, slot, NULL))
        rinzu_failure_fatal();
      *payload = slot.bits;
    } else {
      *payload = input->bytes[index];
    }
  }
  context->allocations++;
  return present;
}
int64_t rinzu_baseline_indexed_option(void *raw, int64_t type, int64_t bits, int64_t index,
                                      uint64_t *payload) {
  return rinzu_aot_indexed_option_owner_mode(raw, rinzu_context_data(raw), type, bits, index,
                                             payload, 0);
}
int64_t rinzu_baseline_indexed_option_owner_proven(void *raw, int64_t type, int64_t bits,
                                                   int64_t index, uint64_t *payload) {
  return rinzu_aot_indexed_option_owner_mode(raw, rinzu_context_data(raw), type, bits, index,
                                             payload, 1);
}

/* Immediate Option<Int> switches consume this presence and scalar word
   directly. Keep the same logical Option allocation charge. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_bytes_read_int64_le_owner_mode(
    RinzuContext *context, rinzu_managed_data_t *data, int64_t type, int64_t bits, int64_t index,
    uint64_t *payload, unsigned owner_proven) {
  size_t input_type = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[input_type];
  if (!payload || layout->kind != RINZU_VALUE_DYNAMIC_BYTES)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *input = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  if (!input || input->kind != RINZU_MANAGED_BYTES || input->length > INT64_MAX)
    rinzu_failure_fatal();
  int present = rinzu_read_int64_le(input->bytes, input->length, (uint64_t)index, payload);
  context->allocations++;
  return present;
}

int64_t rinzu_baseline_bytes_read_int64_le(void *raw, int64_t type, int64_t bits, int64_t index,
                                           uint64_t *payload) {
  return rinzu_aot_bytes_read_int64_le_owner_mode(raw, rinzu_context_data(raw), type, bits, index,
                                                  payload, 0);
}

int64_t rinzu_baseline_bytes_read_int64_le_owner_proven(void *raw, int64_t type, int64_t bits,
                                                        int64_t index, uint64_t *payload) {
  return rinzu_aot_bytes_read_int64_le_owner_mode(raw, rinzu_context_data(raw), type, bits, index,
                                                  payload, 1);
}

/* A verified immediate switch can consume scalar scan results without an
   allocated Option. Keep the same bounds and logical allocation charge. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_bytes_find_option_owner_mode(
    RinzuContext *context, rinzu_managed_data_t *data, int64_t in_set, int64_t bits,
    int64_t set_bits, int64_t start, uint64_t *payload, unsigned owner_proven) {
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *input = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  rinzu_managed_value_t *set = rinzu_managed_lookup_owned(data, (uint64_t)set_bits);
  if (!payload || !input || input->kind != RINZU_MANAGED_BYTES || input->length > INT64_MAX ||
      !set || set->kind != RINZU_MANAGED_BYTES || set->length > INT64_MAX)
    rinzu_failure_fatal();
  size_t found = SIZE_MAX;
  if ((uint64_t)start < input->length)
    found = rinzu_byte_find_set(input->bytes, input->length, set->bytes, set->length, (size_t)start,
                                (int)in_set);
  *payload = found == SIZE_MAX ? 0 : found;
  context->allocations++;
  return found != SIZE_MAX;
}

int64_t rinzu_baseline_bytes_find_option(void *raw, int64_t in_set, int64_t bits, int64_t set,
                                         int64_t start, uint64_t *payload) {
  return rinzu_aot_bytes_find_option_owner_mode(raw, rinzu_context_data(raw), in_set, bits, set,
                                                start, payload, 0);
}
int64_t rinzu_baseline_bytes_find_option_owner_proven(void *raw, int64_t in_set, int64_t bits,
                                                      int64_t set, int64_t start,
                                                      uint64_t *payload) {
  return rinzu_aot_bytes_find_option_owner_mode(raw, rinzu_context_data(raw), in_set, bits, set,
                                                start, payload, 1);
}

/* The verified switch has distinct result storage for the tag and payload,
   including scalar zero and managed references. No GC occurs inside this entry. */
static inline __attribute__((always_inline)) int64_t rinzu_aot_map_get_option_owner_mode(
    RinzuContext *context, rinzu_managed_data_t *data, int64_t type, int64_t bits, int64_t key_bits,
    uint64_t *payload, unsigned owner_proven) {
  size_t input_type = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[input_type];
  if (!payload || layout->kind != RINZU_VALUE_MAP)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *input = rinzu_managed_lookup_owned(data, (uint64_t)bits);
  if (!input || input->kind != RINZU_MANAGED_COMPOSITE || input->type != input_type ||
      input->has_variant || input->count % 2 || input->collection_building)
    rinzu_failure_fatal();
  rinzu_managed_slot_t key = rinzu_data_slot(layout->key, (uint64_t)key_bits);
  size_t selected = rinzu_aot_map_lookup_owned(data, input, layout->key, key);
  *payload = 0;
  if (selected != SIZE_MAX) {
    rinzu_managed_slot_t child = input->slots[selected + 1];
    if (rinzu_managed_slot_resolve_owned(data, layout->value, child, NULL))
      rinzu_failure_fatal();
    *payload = child.bits;
  }
  context->allocations++;
  return selected != SIZE_MAX;
}

int64_t rinzu_baseline_map_get_option(void *raw, int64_t type, int64_t bits, int64_t key,
                                      uint64_t *payload) {
  return rinzu_aot_map_get_option_owner_mode(raw, rinzu_context_data(raw), type, bits, key, payload,
                                             0);
}
int64_t rinzu_baseline_map_get_option_owner_proven(void *raw, int64_t type, int64_t bits,
                                                   int64_t key, uint64_t *payload) {
  return rinzu_aot_map_get_option_owner_mode(raw, rinzu_context_data(raw), type, bits, key, payload,
                                             1);
}

/* The compiler supplies the completed, proven root vector from the Allocation
   safepoint for this very operation. A pending poll status prevents the
   operation and its logical allocation charge. None and Some remain 0 and 1. */
static inline __attribute__((always_inline)) int
rinzu_aot_poll_option(RinzuContext *context, uint64_t publication, rinzu_managed_data_t **data) {
  uint64_t count =
      ((publication & ~RINZU_AOT_REUSE_ROOTS) >> 1) | (publication & RINZU_AOT_REUSE_ROOTS);
  if (rinzu_aot_publish_root_frame(context, count, 0, 1, data))
    return 1;
  if (publication & 1)
    context->failure_origin = 0;
  return 0;
}
int64_t rinzu_baseline_polled_indexed_option_owner_proven(void *raw, int64_t type, int64_t bits,
                                                          int64_t index, uint64_t *payload,
                                                          uint64_t publication) {
  rinzu_managed_data_t *data;
  if (rinzu_aot_poll_option(raw, publication, &data))
    return -1;
  return rinzu_aot_indexed_option_owner_mode(raw, data, type, bits, index, payload, 1);
}
int64_t rinzu_baseline_polled_bytes_read_int64_le_owner_proven(void *raw, int64_t type,
                                                               int64_t bits, int64_t index,
                                                               uint64_t *payload,
                                                               uint64_t publication) {
  rinzu_managed_data_t *data;
  if (rinzu_aot_poll_option(raw, publication, &data))
    return -1;
  return rinzu_aot_bytes_read_int64_le_owner_mode(raw, data, type, bits, index, payload, 1);
}
int64_t rinzu_baseline_polled_bytes_find_option_owner_proven(void *raw, int64_t in_set,
                                                             int64_t bits, int64_t set,
                                                             int64_t start, uint64_t *payload,
                                                             uint64_t publication) {
  rinzu_managed_data_t *data;
  if (rinzu_aot_poll_option(raw, publication, &data))
    return -1;
  return rinzu_aot_bytes_find_option_owner_mode(raw, data, in_set, bits, set, start, payload, 1);
}
int64_t rinzu_baseline_polled_map_get_option_owner_proven(void *raw, int64_t type, int64_t bits,
                                                          int64_t key, uint64_t *payload,
                                                          uint64_t publication) {
  rinzu_managed_data_t *data;
  if (rinzu_aot_poll_option(raw, publication, &data))
    return -1;
  return rinzu_aot_map_get_option_owner_mode(raw, data, type, bits, key, payload, 1);
}
int64_t rinzu_baseline_polled_bytes_slice_owner_proven(void *raw, int64_t result, int64_t bits,
                                                       int64_t start, int64_t end,
                                                       uint64_t publication) {
  rinzu_managed_data_t *data;
  if (rinzu_aot_poll_option(raw, publication, &data))
    return -1;
  return rinzu_aot_bytes_slice_payload_owner_mode(raw, data, result, bits, start, end, 1);
}

/* The caller has checked the exact fixed layout and the Owner. Validate
   each child while writing its final slot, then publish the complete object. */
static inline uint64_t rinzu_aot_construct_fields_owned(rinzu_managed_data_t *data, size_t type,
                                                        const size_t *fields, const uint64_t *bits,
                                                        size_t count) {
  size_t bytes = count * sizeof(rinzu_managed_slot_t);
  rinzu_managed_slot_t *slots = rinzu_failure_allocate(bytes);
  for (size_t field = 0; field < count; ++field) {
    size_t child = fields[field];
    rinzu_managed_slot_t slot = rinzu_data_slot(child, bits[field]);
    if (rinzu_managed_slot_resolve_owned(data, child, slot, NULL))
      rinzu_failure_fatal();
    slots[field] = slot;
  }
  rinzu_managed_value_t *value = rinzu_managed_new_owned(data, RINZU_MANAGED_COMPOSITE);
  value->type = type;
  value->count = count;
  value->slots = slots;
  rinzu_managed_account_payload(data, value, bytes);
  return value->identity;
}

static inline __attribute__((always_inline)) int64_t
rinzu_aot_construct_owner_mode(void *raw, int64_t type, int64_t variant, const uint64_t *bits,
                               int64_t count, unsigned owner_proven) {
  RinzuContext *context = raw;
  rinzu_managed_data_t *data = rinzu_context_data(context);
  size_t index = rinzu_data_type(type);
  if (count < 0 || (uint64_t)count > SIZE_MAX / sizeof(rinzu_managed_slot_t) || (count && !bits))
    rinzu_failure_fatal();
  const rinzu_value_type_t *layout = &rinzu_program_schema.types[index];
  if (rinzu_managed_layout(layout, variant, (size_t)count))
    rinzu_failure_fatal();
  if (context->max_allocations && context->allocations >= context->max_allocations) {
    rinzu_failure_fail(&context->pending, 3, context->source);
    return 0;
  }
  if (count > 1 && data->schema == &rinzu_program_schema &&
      (layout->kind == RINZU_VALUE_RECORD || layout->kind == RINZU_VALUE_STATE)) {
    if (!owner_proven)
      rinzu_managed_owner(data);
    uint64_t result =
        rinzu_aot_construct_fields_owned(data, index, layout->fields, bits, (size_t)count);
    context->allocations += 1;
    return (int64_t)result;
  }
  rinzu_managed_slot_t small[16];
  rinzu_managed_slot_t *slots =
      (uint64_t)count <= 16 ? small : rinzu_failure_allocate((size_t)count * sizeof *slots);
  for (size_t field = 0; field < (size_t)count; field++) {
    size_t child = rinzu_managed_child_type(layout, variant, field);
    slots[field] = rinzu_data_slot(child, bits[field]);
  }
  uint64_t result = 0;
  int status = owner_proven ? rinzu_managed_composite_impl_owned(data, index, variant, slots,
                                                                 (size_t)count, &result, 3)
                            : rinzu_managed_constructor_charged(data, index, variant, slots,
                                                                (size_t)count, &result);
  if (slots != small)
    free(slots);
  if (status)
    rinzu_failure_fatal();
  context->allocations += 1;
  return (int64_t)result;
}
int64_t rinzu_baseline_construct(void *raw, int64_t type, int64_t variant, const uint64_t *bits,
                                 int64_t count) {
  return rinzu_aot_construct_owner_mode(raw, type, variant, bits, count, 0);
}
int64_t rinzu_baseline_construct_owner_proven(void *raw, int64_t type, int64_t variant,
                                              const uint64_t *bits, int64_t count) {
  return rinzu_aot_construct_owner_mode(raw, type, variant, bits, count, 1);
}
int64_t rinzu_baseline_update_record_field(void *raw, int64_t bits, int64_t type, int64_t field,
                                           int64_t replacement) {
  RinzuContext *context = raw;
  size_t index = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &rinzu_program_schema.types[index];
  if (layout->kind != RINZU_VALUE_RECORD || field < 0 || (uint64_t)field >= layout->field_count)
    rinzu_failure_fatal();
  if (context->max_allocations && context->allocations >= context->max_allocations) {
    rinzu_failure_fail(&context->pending, 3, context->source);
    return 0;
  }
  rinzu_managed_slot_t slot = rinzu_data_slot(layout->fields[field], (uint64_t)replacement);
  uint64_t result = 0;
  int status = rinzu_managed_update_record_field(rinzu_context_data(context), (uint64_t)bits, index,
                                                 (size_t)field, slot, &result);
  if (status == RINZU_VALUE_BUSY)
    return rinzu_aot_record_busy(context);
  if (status)
    rinzu_failure_fatal();
  context->allocations += 1;
  return (int64_t)result;
}
/* Named members have a fixed non-variant layout. The caller has checked the
   schema descriptor's kind. Retain the exact handle/type/shape checks. */
static inline rinzu_managed_value_t *rinzu_aot_field_object_owned(rinzu_managed_data_t *data,
                                                                  uint64_t bits, size_t type,
                                                                  const rinzu_value_type_t *layout,
                                                                  uint64_t field) {
  if (field >= layout->field_count)
    rinzu_failure_fatal();
  rinzu_managed_value_t *value = rinzu_managed_lookup_owned(data, bits);
  if (!value || value->kind != RINZU_MANAGED_COMPOSITE || value->type != type ||
      value->has_variant || value->count != layout->field_count)
    rinzu_failure_fatal();
  return value;
}

static inline __attribute__((always_inline)) int64_t rinzu_aot_store_field(void *raw, uint64_t bits,
                                                                           int64_t type,
                                                                           uint64_t field,
                                                                           uint64_t replacement,
                                                                           unsigned owner_proven) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[index];
  if (layout->kind != RINZU_VALUE_STATE)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *value = rinzu_aot_field_object_owned(data, bits, index, layout, field);
  size_t child = layout->fields[field];
  rinzu_managed_slot_t slot = rinzu_data_slot(child, replacement);
  if (rinzu_managed_slot_resolve_owned(data, child, slot, NULL))
    rinzu_failure_fatal();
  value->slots[field] = slot;
  return 0;
}
int64_t rinzu_baseline_store_field(void *raw, int64_t bits, int64_t type, int64_t field,
                                   int64_t value) {
  return rinzu_aot_store_field(raw, (uint64_t)bits, type, (uint64_t)field, (uint64_t)value, 0);
}
int64_t rinzu_baseline_store_field_owner_proven(void *raw, int64_t bits, int64_t type,
                                                int64_t field, int64_t value) {
  return rinzu_aot_store_field(raw, (uint64_t)bits, type, (uint64_t)field, (uint64_t)value, 1);
}

/* A full-width scalar accepts every bit pattern and keeps its non-reference
   tag. The verified caller stores the word without a safepoint or reentry. */
int64_t rinzu_baseline_state_word_slots_owner_proven(void *raw, int64_t bits, int64_t type,
                                                     int64_t field) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[index];
  if (layout->kind != RINZU_VALUE_STATE)
    rinzu_failure_fatal();
  rinzu_managed_value_t *value =
      rinzu_aot_field_object_owned(data, (uint64_t)bits, index, layout, (uint64_t)field);
  const rinzu_value_type_t *child = &data->schema->types[layout->fields[field]];
  if (child->kind != RINZU_VALUE_SCALAR || rinzu_transfer_width(child->scalar_kind) != 8 ||
      !value->slots || value->slots[field].reference)
    rinzu_failure_fatal();
  return (int64_t)(uintptr_t)value->slots;
}

static inline __attribute__((always_inline)) int64_t rinzu_aot_project_field(
    void *raw, uint64_t bits, int64_t type, uint64_t field, unsigned owner_proven) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  const rinzu_value_type_t *layout = &data->schema->types[index];
  if (layout->kind != RINZU_VALUE_STATE && layout->kind != RINZU_VALUE_RECORD &&
      layout->kind != RINZU_VALUE_ERROR_RECORD)
    rinzu_failure_fatal();
  if (!owner_proven)
    rinzu_managed_owner(data);
  rinzu_managed_value_t *value = rinzu_aot_field_object_owned(data, bits, index, layout, field);
  if (rinzu_managed_record_busy(data, bits))
    return rinzu_aot_record_busy(raw);
  rinzu_managed_slot_t slot = value->slots[field];
  /* Constructors, State writes and native copyback install canonical scalar
     slots. References still go through typed same-Domain resolution. */
  if (slot.reference && rinzu_managed_slot_resolve_owned(data, layout->fields[field], slot, NULL))
    rinzu_failure_fatal();
  return (int64_t)slot.bits;
}
int64_t rinzu_baseline_project_field(void *raw, int64_t bits, int64_t type, int64_t field) {
  return rinzu_aot_project_field(raw, (uint64_t)bits, type, (uint64_t)field, 0);
}
int64_t rinzu_baseline_project_field_owner_proven(void *raw, int64_t bits, int64_t type,
                                                  int64_t field) {
  return rinzu_aot_project_field(raw, (uint64_t)bits, type, (uint64_t)field, 1);
}

int64_t rinzu_baseline_project(void *raw, int64_t bits, int64_t type, int64_t variant,
                               int64_t field) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  if (field < 0)
    rinzu_failure_fatal();
  rinzu_managed_slot_t result = {0};
  int status = rinzu_managed_project(data, (uint64_t)bits, index, variant, (size_t)field, &result);
  if (status == RINZU_VALUE_BUSY)
    return rinzu_aot_record_busy(raw);
  if (status)
    rinzu_failure_fatal();
  return (int64_t)result.bits;
}
int64_t rinzu_baseline_enum_variant(void *raw, int64_t bits, int64_t type) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  uint32_t result = 0;
  if (rinzu_managed_enum_variant(data, (uint64_t)bits, rinzu_data_type(type), &result))
    rinzu_failure_fatal();
  return (int64_t)result;
}
int64_t rinzu_baseline_value_compare(void *raw, int64_t type, int64_t operation, int64_t left,
                                     int64_t right) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  if (operation != 0 && operation != 1)
    rinzu_failure_fatal();
  int equal = 0;
  if (rinzu_managed_values_equal(data, index, rinzu_data_slot(index, (uint64_t)left),
                                 rinzu_data_slot(index, (uint64_t)right), &equal))
    rinzu_failure_fatal();
  return equal ^ (operation == 1);
}
int64_t rinzu_baseline_bytes(void *raw, const unsigned char *bytes, int64_t length) {
  RinzuContext *context = raw;
  if (length < 0)
    rinzu_failure_fatal();
  uint64_t result = rinzu_managed_bytes_literal(rinzu_context_data(context), bytes, (size_t)length);
  context->allocations += 1;
  return (int64_t)result;
}
int64_t rinzu_baseline_bytes_pad(void *raw, int64_t bits, int64_t from_bits, int64_t to_bits) {
  RinzuContext *context = raw;
  rinzu_managed_data_t *data = rinzu_context_data(context);
  uint64_t from = (uint64_t)from_bits, to = (uint64_t)to_bits;
  rinzu_managed_value_t *value = rinzu_managed_find(data, (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_BYTES || value->length != from || to < from || to >= SIZE_MAX)
    rinzu_failure_fatal();
  rinzu_managed_value_t *padded = rinzu_managed_bytes_allocate_owned(data, (size_t)to);
  if (from)
    memcpy(padded->bytes, value->bytes, (size_t)from);
  context->allocations += 1;
  return (int64_t)padded->identity;
}
int64_t rinzu_baseline_bytes_length(void *raw, int64_t bits, int64_t expected) {
  rinzu_managed_value_t *value = rinzu_managed_find(rinzu_context_data(raw), (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_BYTES ||
      ((uint64_t)expected != UINT64_MAX && value->length != (uint64_t)expected))
    rinzu_failure_fatal();
  return (int64_t)value->length;
}

/* Private C compiler contract: selected Data/Owner was checked earlier in the
   same closed operation region. Keep exact Domain membership and typed shape. */
static inline rinzu_managed_value_t *rinzu_aot_find_owner_proven(void *raw, uint64_t bits) {
  rinzu_managed_value_t *value = rinzu_managed_lookup_owned(rinzu_context_data(raw), bits);
  if (!value)
    rinzu_failure_fatal();
  return value;
}
int64_t rinzu_baseline_bytes_int_length_owner_proven(void *raw, int64_t bits) {
  rinzu_managed_value_t *value = rinzu_aot_find_owner_proven(raw, (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_BYTES || value->length > INT64_MAX)
    rinzu_failure_fatal();
  return (int64_t)value->length;
}
int64_t rinzu_baseline_string_scalar_length_owner_proven(void *raw, int64_t bits) {
  rinzu_managed_value_t *value = rinzu_aot_find_owner_proven(raw, (uint64_t)bits);
  if (value->kind != RINZU_MANAGED_STRING || value->scalar_length > INT64_MAX)
    rinzu_failure_fatal();
  return (int64_t)value->scalar_length;
}
int64_t rinzu_baseline_project_owner_proven(void *raw, int64_t bits, int64_t type, int64_t variant,
                                            int64_t field) {
  rinzu_managed_data_t *data = rinzu_context_data(raw);
  size_t index = rinzu_data_type(type);
  if (field < 0)
    rinzu_failure_fatal();
  rinzu_managed_slot_t result = {0};
  int status =
      rinzu_managed_project_owned(data, (uint64_t)bits, index, variant, (size_t)field, &result);
  if (status == RINZU_VALUE_BUSY)
    return rinzu_aot_record_busy(raw);
  if (status)
    rinzu_failure_fatal();
  return (int64_t)result.bits;
}
