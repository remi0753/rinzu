use super::*;
use crate::{
    error_value::ErrorValue,
    scalar::{ScalarKind, ScalarValue},
    value::{Value, ValueType},
};
use rinzu_abi::data_operation::DataOperation;

fn members(text: &str, set: &str, any: bool) -> bool {
    fn test<T>(
        mut items: impl Iterator<Item = T>,
        any: bool,
        member: impl FnMut(T) -> bool,
    ) -> bool {
        if any {
            items.any(member)
        } else {
            items.all(member)
        }
    }
    if text.is_empty() || set.is_empty() {
        return !any && text.is_empty();
    }
    if set.is_ascii() {
        // In UTF-8 a non-ASCII scalar consists entirely of bytes above 127.
        let mut table = [false; 256];
        for byte in set.bytes() {
            table[byte as usize] = true;
        }
        return test(text.bytes(), any, |byte| table[byte as usize]);
    }
    if set.len() <= 32 {
        return test(text.chars(), any, |c| set.contains(c));
    }
    let table: std::collections::HashSet<_> = set.chars().collect();
    test(text.chars(), any, |c| table.contains(&c))
}

impl ManagedData {
    fn join_strings(
        &mut self,
        heap: &mut DomainHeap,
        input: usize,
        slots: &[ManagedSlot],
    ) -> Result<ManagedSlot, DataError> {
        let [
            ManagedSlot::Reference(list),
            ManagedSlot::Reference(separator),
        ] = slots
        else {
            return Err(DataError::WrongKind);
        };
        let ValueType::List(element) = self.value_schema()?.ty(input)? else {
            return Err(DataError::WrongKind);
        };
        if !matches!(self.value_schema()?.ty(*element)?, ValueType::String) {
            return Err(DataError::WrongKind);
        }
        let source = self.reference(heap, *list, DataKind::Composite(input))?;
        let separator =
            Self::string_view(heap, self.reference(heap, *separator, DataKind::String)?)?;
        let (_, fields) = self.composite_fields_iter(heap, source, input)?;
        let count = fields.len();
        let mut parts = Vec::with_capacity(if count == 1 { 0 } else { count });
        let mut length = count
            .saturating_sub(1)
            .checked_mul(separator.len())
            .ok_or(DataError::AddressSpaceExhausted)?;
        for field in fields {
            let HeapValue::Reference(reference) = field else {
                return Err(DataError::WrongKind);
            };
            let part = Self::string_view(heap, reference)?;
            if count == 1 {
                return self
                    .root(heap, reference, DataKind::String)
                    .map(ManagedSlot::Reference);
            }
            length = length
                .checked_add(part.len())
                .filter(|n| *n <= i64::MAX as usize)
                .ok_or(DataError::AddressSpaceExhausted)?;
            parts.push(part);
        }
        let mut output = String::with_capacity(length);
        for (index, part) in parts.into_iter().enumerate() {
            if index != 0 {
                output.push_str(separator);
            }
            output.push_str(part);
        }
        self.create_string(heap, &output)
            .map(ManagedSlot::Reference)
    }

    pub(super) fn text_operation(
        &mut self,
        heap: &mut DomainHeap,
        op: DataOperation,
        result: usize,
        types: &[usize],
        slots: &[ManagedSlot],
    ) -> Result<ManagedSlot, DataError> {
        use DataOperation::*;
        let integer = |index: usize| match slots[index] {
            ManagedSlot::Scalar(v) if v.kind() == ScalarKind::I64 => Ok(v.bits() as i64),
            _ => Err(DataError::WrongKind),
        };
        let scalar = |value: i64| {
            ManagedSlot::Scalar(ScalarValue::from_bits(ScalarKind::I64, value as u64).unwrap())
        };
        if op == FormatHex {
            let value = integer(0)?;
            let width = integer(1)?;
            if value < 0 || !(1..=16).contains(&width) {
                return Err(DataError::Thrown(
                    ErrorValue::new(204, "invalid hexadecimal value or width")
                        .with_context("formatHex".into()),
                ));
            }
            let digits = format!("{value:0width$x}", width = width as usize);
            return self
                .create_string(heap, &digits)
                .map(ManagedSlot::Reference);
        }
        if op == FormatInt {
            return Ok(ManagedSlot::Reference(
                self.create_string(heap, &integer(0)?.to_string())?,
            ));
        }
        if op == Utf8Decode {
            let Value::Bytes(bytes) = self.snapshot(heap, types[0], slots[0])? else {
                return Err(DataError::WrongKind);
            };
            return match std::str::from_utf8(&bytes) {
                Ok(text) => Ok(ManagedSlot::Reference(self.create_string(heap, text)?)),
                Err(_) => Err(DataError::Thrown(
                    ErrorValue::new(200, "invalid UTF-8").with_context("utf8Decode".into()),
                )),
            };
        }
        if op == StringJoin {
            return self.join_strings(heap, types[0], slots);
        }
        let text_ref = |slot| match slot {
            ManagedSlot::Reference(handle) => self.reference(heap, handle, DataKind::String),
            _ => Err(DataError::WrongKind),
        };
        let source = text_ref(slots[0])?;
        let text = Self::string_view(heap, source)?;
        let boolean = |value| Ok(ManagedSlot::Scalar(ScalarValue::from_bool(value)));
        match op {
            StringUtf16Length => {
                return Ok(scalar(text.encode_utf16().count() as i64));
            }
            StringUtf8OffsetAtUtf16 => {
                let offset = usize::try_from(integer(1)?)
                    .ok()
                    .and_then(|mut remaining| {
                        if remaining > text.len() {
                            return None;
                        }
                        for (index, ch) in text.char_indices() {
                            if remaining == 0 {
                                return Some(index);
                            }
                            remaining = remaining.checked_sub(ch.len_utf16())?;
                        }
                        (remaining == 0).then_some(text.len())
                    })
                    .map(|index| scalar(index as i64));
                return self
                    .create_composite(
                        heap,
                        result,
                        Some(u32::from(offset.is_some())),
                        offset.as_slice(),
                    )
                    .map(ManagedSlot::Reference);
            }
            StringCompare => {
                let other = Self::string_view(heap, text_ref(slots[1])?)?;
                return Ok(scalar(text.cmp(other) as i64));
            }
            StringStripPrefix => {
                let prefix = Self::string_view(heap, text_ref(slots[1])?)?;
                let value = if text.starts_with(prefix) {
                    let suffix = if prefix.is_empty() {
                        source
                    } else {
                        heap.copy_packed_bytes(STRING_TYPE, source, prefix.len()..text.len())?
                    };
                    Some(ManagedSlot::Reference(self.root(
                        heap,
                        suffix,
                        DataKind::String,
                    )?))
                } else {
                    None
                };
                let option = self.create_composite(
                    heap,
                    result,
                    Some(u32::from(value.is_some())),
                    value.as_slice(),
                );
                if let Some(ManagedSlot::Reference(handle)) = value {
                    self.release(heap, handle)?;
                }
                return option.map(ManagedSlot::Reference);
            }
            StringCount => {
                let needle = Self::string_view(heap, text_ref(slots[1])?)?;
                let count = match needle.as_bytes() {
                    [] => 0,
                    [byte] => text.bytes().filter(|b| b == byte).count(),
                    _ => text.matches(needle).count(),
                };
                return Ok(scalar(count as i64));
            }
            StringAfterLast => {
                let separator = Self::string_view(heap, text_ref(slots[1])?)?;
                let suffix = if !separator.is_empty()
                    && let Some(index) = text.rfind(separator)
                {
                    heap.copy_packed_bytes(
                        STRING_TYPE,
                        source,
                        index + separator.len()..text.len(),
                    )?
                } else {
                    source
                };
                return self
                    .root(heap, suffix, DataKind::String)
                    .map(ManagedSlot::Reference);
            }
            StringRepeat => {
                let count = integer(1)?.max(0) as usize;
                if count == 1 || text.is_empty() {
                    return self
                        .root(heap, source, DataKind::String)
                        .map(ManagedSlot::Reference);
                }
                if count > isize::MAX as usize / text.len() {
                    return Err(DataError::Thrown(
                        ErrorValue::new(203, "repeated string too long")
                            .with_context("stringRepeat".into()),
                    ));
                }
                let repeated = text.repeat(count);
                return self
                    .create_string(heap, &repeated)
                    .map(ManagedSlot::Reference);
            }
            StringIsEmpty => return boolean(text.is_empty()),
            StringLength => return Ok(scalar(text.chars().count() as i64)),
            StringContains | StringStartsWith | StringEndsWith | StringContainsAny
            | StringAllIn => {
                let needle = Self::string_view(heap, text_ref(slots[1])?)?;
                return boolean(match op {
                    StringContains => text.contains(needle),
                    StringStartsWith => text.starts_with(needle),
                    StringEndsWith => text.ends_with(needle),
                    _ => members(text, needle, op == StringContainsAny),
                });
            }
            StringLowerAscii | StringUpperAscii | StringTrimAscii => {
                let changed = match op {
                    StringLowerAscii if text.bytes().any(|b| b.is_ascii_uppercase()) => {
                        text.to_ascii_lowercase()
                    }
                    StringUpperAscii if text.bytes().any(|b| b.is_ascii_lowercase()) => {
                        text.to_ascii_uppercase()
                    }
                    StringTrimAscii => {
                        let whitespace = [' ', '\t', '\n', '\u{b}', '\u{c}', '\r'];
                        let tail = text.trim_start_matches(whitespace);
                        let part = tail.trim_end_matches(whitespace);
                        let reference = if part.len() == text.len() {
                            source
                        } else {
                            let start = text.len() - tail.len();
                            heap.copy_packed_bytes(STRING_TYPE, source, start..start + part.len())?
                        };
                        return self
                            .root(heap, reference, DataKind::String)
                            .map(ManagedSlot::Reference);
                    }
                    _ => {
                        return self
                            .root(heap, source, DataKind::String)
                            .map(ManagedSlot::Reference);
                    }
                };
                return self
                    .create_string(heap, &changed)
                    .map(ManagedSlot::Reference);
            }
            TryParseInt => {
                let value = text.parse::<i64>().ok().map(scalar);
                return self
                    .create_composite(
                        heap,
                        result,
                        Some(u32::from(value.is_some())),
                        value.as_slice(),
                    )
                    .map(ManagedSlot::Reference);
            }
            ParseInt => {
                return text.parse::<i64>().map(scalar).map_err(|_| {
                    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
                    let (code, message) =
                        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                            (202, "integer overflow")
                        } else {
                            (201, "invalid decimal integer")
                        };
                    DataError::Thrown(
                        ErrorValue::new(code, message).with_context("parseInt".into()),
                    )
                });
            }
            _ => {}
        }
        // Operations below allocate while still reading text.
        let text = text.to_owned();
        if op == Utf8Encode {
            return Ok(ManagedSlot::Reference(self.create_bytes(
                heap,
                text.len() as u64,
                text.as_bytes(),
            )?));
        }
        let ascii = text.is_ascii();
        let offset = |n: i64| {
            let n = usize::try_from(n).ok()?;
            if ascii {
                (n <= text.len()).then_some(n)
            } else {
                text.char_indices()
                    .map(|(i, _)| i)
                    .chain(std::iter::once(text.len()))
                    .nth(n)
            }
        };
        let child = match op {
            StringGet => {
                let index = integer(1)?;
                match offset(index).zip(index.checked_add(1).and_then(offset)) {
                    Some((0, b)) if b == text.len() => Some(slots[0]),
                    Some((a, b)) => Some(ManagedSlot::Reference(
                        self.create_string(heap, &text[a..b])?,
                    )),
                    None => None,
                }
            }
            StringSlice => {
                let start = integer(1)?;
                let end = integer(2)?;
                match offset(start).zip(offset(end)).filter(|_| start <= end) {
                    Some((0, b)) if b == text.len() => Some(slots[0]),
                    Some((a, b)) => Some(ManagedSlot::Reference(
                        self.create_string(heap, &text[a..b])?,
                    )),
                    None => None,
                }
            }
            StringFind | StringSplit => {
                let Value::String(needle) = self.snapshot(heap, types[1], slots[1])? else {
                    return Err(DataError::WrongKind);
                };
                if op == StringFind {
                    let start = integer(2)?;
                    offset(start).and_then(|a| {
                        text[a..].find(&needle).map(|n| {
                            scalar(
                                start
                                    + if ascii {
                                        n
                                    } else {
                                        text[a..a + n].chars().count()
                                    } as i64,
                            )
                        })
                    })
                } else {
                    let mut children = Vec::new();
                    if needle.is_empty() {
                        for (a, c) in text.char_indices() {
                            children.push(ManagedSlot::Reference(
                                self.create_string(heap, &text[a..a + c.len_utf8()])?,
                            ));
                        }
                    } else {
                        for part in text.split(&needle) {
                            children.push(ManagedSlot::Reference(self.create_string(heap, part)?));
                        }
                    }
                    return Ok(ManagedSlot::Reference(
                        self.create_composite(heap, result, None, &children)?,
                    ));
                }
            }
            _ => return Err(DataError::WrongKind),
        };
        Ok(ManagedSlot::Reference(self.create_composite(
            heap,
            result,
            Some(u32::from(child.is_some())),
            child.as_slice(),
        )?))
    }
}
