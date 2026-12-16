# Core API reference

The compiler supplies the modules below. Import a module to use its qualified name or give it an alias with `as`. The unqualified spellings listed below are available without imports.

| Module           | Public functions                                                                                                                                                                                                                                                                                                                            |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `rinzu.error`    | `create`, `message`, `code`, `context`, `withContext`, `withCause`, `cause`, `cleanup`, `sourceFileId`, `sourceStartByte`, `sourceEndByte`, `nativeStatus`                                                                                                                                                                                  |
| `rinzu.string`   | `length`, `isEmpty`, `get`, `slice`, `find`, `split`, `count`, `afterLast`, `repeat`, `join`, `contains`, `startsWith`, `stripPrefix`, `endsWith`, `compare`, `containsAny`, `allIn`, `trimAscii`, `lowerAscii`, `upperAscii`, `utf8ByteLength`, `utf16Length`, `utf8OffsetAtUtf16`, `encodeUtf8`, `decodeUtf8`                             |
| `rinzu.bytes`    | `from`, `byteLength`, `length`, `get`, `intAt`, `repeat`, `encodeBase64`, `decodeBase64`, `parseUInt`, `packUInt32LE`, `packUInt32BE`, `readUIntBE`, `readUIntLE`, `packInt64LE`, `readInt64LE`, `slice`, `concat`, `concatAll`, `concatAllWithLimit`, `copy`, `xor`, `findAny`, `findNotAny`, `containsAny`, `allIn`, `trim`, `lowerAscii` |
| `rinzu.number`   | `parseInt`, `tryParseInt`, `formatInt`, `formatHex`, `floor`, `ceil`, `round`, `bitAnd`, `bitOr`, `bitXor`, `bitNot`, `shiftLeft`, `shiftRight`, `wrappingAdd`, `wrappingSub`, `wrappingMul`, `checkedAdd`, `checkedSub`, `checkedMul`, `abs`, `sqrt`, `isNaN`                                                                              |
| `rinzu.future`   | `isReady`, `cancel`, `timeout`                                                                                                                                                                                                                                                                                                              |
| `rinzu.native`   | `completed`, `transferred`, `checkStatus`                                                                                                                                                                                                                                                                                                   |
| `rinzu.shutdown` | `request`, alongside the existing SDK exports                                                                                                                                                                                                                                                                                               |
| `rinzu.core`     | `panic`                                                                                                                                                                                                                                                                                                                                     |

Use `rinzu.io.readSize` for packaged resource size and `rinzu.process.setExitStatus` for process exit status.

List and Map operations are documented in the [collection API reference](collections.md).
Use `rinzu.option.require(value, message)` to unwrap an `Option<T>` or raise
an Error with the supplied message when it is `None`. Use
`rinzu.option.requireWithCode(value, code, message)` to choose the Error code.

## Text and binary data

| Function                                                                                      | Result                                        |
| --------------------------------------------------------------------------------------------- | --------------------------------------------- |
| `rinzu.string.length(String)` / `rinzu.string.utf8ByteLength(String)`                         | Int scalar count / CSize byte count           |
| `rinzu.string.get(String, Int)` / `rinzu.string.slice(String, Int, Int)`                      | Option<String>                                |
| `rinzu.string.find(String, String, Int)`                                                      | Option<Int>                                   |
| `rinzu.string.split(String, String)`                                                          | List<String>                                  |
| `rinzu.string.count(text, needle)`                                                            | Int                                           |
| `rinzu.string.afterLast(text, separator)`                                                     | String                                        |
| `rinzu.string.repeat(text, count)`                                                            | String                                        |
| `rinzu.string.isEmpty(String)`                                                                | Bool                                          |
| `rinzu.string.contains(text, needle)` / `startsWith(text, needle)` / `endsWith(text, needle)` | Bool                                          |
| `rinzu.string.containsAny(text, characters)` / `allIn(text, characters)`                      | Bool                                          |
| `rinzu.string.lowerAscii(String)` / `upperAscii(String)` / `trimAscii(String)`                | String                                        |
| `rinzu.string.join(List<String>, String)`                                                     | String                                        |
| `rinzu.number.tryParseInt(String)`                                                            | Option<Int>                                   |
| `rinzu.number.parseInt(String)` / `rinzu.number.formatInt(Int)`                               | Int, throwing on invalid input / String       |
| `rinzu.string.encodeUtf8(String)` / `rinzu.string.decodeUtf8(ByteArray)`                      | ByteArray / String, throwing on invalid UTF-8 |
| `rinzu.bytes.from(Bytes(N))` / `rinzu.bytes.from(List<CUInt8>)`                               | ByteArray                                     |
| `rinzu.bytes.length(ByteArray)` / `rinzu.bytes.byteLength(Bytes(N) or ByteArray)`             | Int / CSize                                   |
| `rinzu.bytes.get(ByteArray, Int)`                                                             | Option<CUInt8>                                |
| `rinzu.bytes.slice(ByteArray, Int, Int)`                                                      | Option<ByteArray>                             |
| `rinzu.bytes.concat(ByteArray, ByteArray)` / `rinzu.bytes.concatAll(List<ByteArray>)`         | ByteArray                                     |
| `rinzu.bytes.concatAllWithLimit(List<ByteArray>, Int)`                                        | Option<ByteArray>                             |
| `rinzu.bytes.copy(ByteArray)` / `rinzu.bytes.xor(ByteArray, CUInt8)`                          | ByteArray                                     |

### String queries and transformations

`rinzu.string.compare(a, b)` returns −1, 0 or 1 in Unicode scalar order.
It performs no normalization or locale-specific collation.
`stripPrefix(text, prefix)` returns the remaining string in `Some` or `None`
for a mismatch. An empty prefix matches every string.

`utf16Length(text)` counts UTF-16 code units directly from UTF-8.
`utf8OffsetAtUtf16(text, index)` returns an `Option<Int>` containing the
corresponding byte offset. Both endpoints are valid. Negative indices,
positions beyond the end and positions between surrogates return `None`.
For `"a😀"`, indices 1, 2 and 3 yield `Some(1)`, `None` and `Some(5)`.

`contains`, `startsWith`, and `endsWith` match literal strings, including embedded NUL.
An empty needle matches every string. Use `find` when you also need the scalar index.

`count` counts non-overlapping matches from left to right without constructing
substrings. An empty needle gives zero. For LF-delimited editor text,
`count(text, "\n") + 1` includes an empty final line, even for an empty document.

`afterLast` returns the suffix after the rightmost occurrence of a separator.
A trailing separator gives an empty string. An absent or empty separator leaves
the input unchanged. For example, `afterLast("aaa", "aa")` returns `""`.

`repeat` concatenates the input the requested number of times. Nonpositive
counts give an empty string. A byte length that would overflow Int raises an Error.

`rinzu.bytes.concatAllWithLimit(parts, maxBytes)` measures the parts before
allocating the combined buffer. A negative limit or a total above the limit
returns `None`. Otherwise the result is `Some(concatAll(parts))`, including
an empty buffer when the list is empty and the limit is zero.

`containsAny` tests whether at least one scalar of the input occurs in the second
String. `allIn` tests every scalar. The empty input gives `false` and `true`, respectively.
Matching is case-sensitive and preserves differences in Unicode normalization.
For example, `allIn("a09", "0123456789")` is false.

`lowerAscii` and `upperAscii` change only ASCII letters. `trimAscii` removes
space and U+0009 through U+000D from both ends. Other scalars are preserved.

`join(parts, separator)` inserts the separator between adjacent parts, including
empty parts. An empty list produces `""`. The native implementation sizes the
output first and writes directly into the result.

```rinzu-test
import rinzu.core;
import rinzu.string as text;
import rinzu.number;

fn main() {
    let value = text.join(["Rinzu", "日本語"], "/");
    if !text.startsWith(value, "Rinzu/") || !text.endsWith(value, "日本語") {
        rinzu.core.panic("unexpected path");
    }
    if rinzu.number.tryParseInt(text.trimAscii(" 42 ")) != Option<Int>.Some(value: 42) {
        rinzu.core.panic("unexpected integer");
    }
}
```

### Binary fields

`rinzu.bytes.intAt(data, index)` reads one unsigned byte as an `Int` or
throws error 1 for an invalid index. `repeat(data, count)` repeats the
bytes, yielding an empty array for nonpositive counts. Length overflow
raises error 203.

`encodeBase64(data)` returns a padded ASCII `ByteArray` using the standard
alphabet. `decodeBase64(data)` returns an `Option<ByteArray>`. It rejects
whitespace, missing or misplaced padding and nonzero unused bits.

`parseUInt(data, radix, maximum)` returns an `Option<Int>` for a nonempty
sequence of ASCII digits in bases 2 through 16. Letters can use either
case. Signs, whitespace, out-of-range digits and results above the
inclusive maximum give `None`.

`packUInt32LE(words)` returns `Some` with four bytes per `Int`, or `None`
if any input is outside 0 through 4294967295. `rinzu.bytes.readUIntLE`
has the same contract as the endian SDK function below. The corresponding
`packUInt32BE` and `readUIntBE` functions use big-endian byte order and the
same bounds.

`rinzu.bytes.packInt64LE(words)` packs each `Int` in a `List<Int>` as eight little-endian bytes, using its two's-complement bit pattern. An empty list produces an empty `ByteArray`. `rinzu.bytes.readInt64LE(data, offset)` reads eight bytes at a byte offset as a two's-complement `Int`. It returns `None` when the offset is negative or fewer than eight bytes remain.

Import the source SDK `rinzu.bytes.endian` to work with unsigned little-endian fields.

| Function                          | Result                                                                                       |
| --------------------------------- | -------------------------------------------------------------------------------------------- |
| `readUIntLE(data, offset, width)` | `Option<Int>`. Returns `None` for an invalid width, negative offset, or incomplete field.    |
| `packUIntLE(value, width)`        | `Option<ByteArray>`. Returns `None` for an invalid width or a value outside the field range. |

Widths are in bytes and range from 1 through 7. Every value in those widths fits a nonnegative `Int`.

Binary scanning helpers accept a byte-set ByteArray. `rinzu.bytes.findAny(data,set,start)` and `rinzu.bytes.findNotAny(data,set,start)` return Option<Int>. `rinzu.bytes.containsAny(data,set)` and `rinzu.bytes.allIn(data,set)` return Bool. `rinzu.bytes.trim(data,set)` trims matching bytes at both ends. `rinzu.bytes.lowerAscii(data)` changes ASCII uppercase bytes and preserves other bytes.

See [Strings and bytes](../language/strings-and-bytes.md) for scalar indexing, raw text, strict parsing, and binary lengths.

## Numeric operations

In `rinzu.number`, `bitAnd/Or/Xor/Not`, `shiftLeft/Right`, `wrappingAdd/Sub/Mul`, `checkedAdd/Sub/Mul`, `abs`, `sqrt`, and `isNaN` follow the concrete scalar type. Checked overflow and invalid shifts throw Error. See [Operators](../language/operators.md).

Import the source SDK `rinzu.int` for `minimum(a, b)`, `maximum(a, b)`,
`between(value, low, high)`, and `clamp(value, low, high)`. Bounds are inclusive.
`between` returns false for reversed bounds. `clamp` raises an Error for reversed bounds.

Use `rinzu.int.validRange(start, end, length)` for half-open indices satisfying
`0 <= start <= end <= length`. When you have an offset and a count, use
`rinzu.int.validSpan(offset, size, length)`. It rejects negative values and
checks the available space without adding untrusted integers. Both allow an
empty range at the end.

`rinzu.number.tryParseInt(text)` accepts the same decimal syntax as `parseInt`.
An optional ASCII sign must be followed by one or more ASCII decimal digits.
Invalid input and values outside the signed 64-bit range return `None`. Use
`parseInt` when you need to distinguish syntax and overflow Errors.

`rinzu.int.hexDigit(value)` converts the scalar or byte value of an ASCII
hexadecimal digit to `Some(0)` through `Some(15)`. It accepts both letter cases
and returns `None` for other values. `rinzu.int.sum(values)` adds a `List<Int>`
in order starting at zero. Ordinary integer overflow traps.

`rinzu.int.abs(value)` throws on the smallest representable integer.
`fromBool(value)` returns 1 or 0. `hasAnyBits(value, mask)` tests for an
overlap and `withBits(value, mask, enabled)` sets or clears all masked bits.
`isAsciiDigit` and `isAsciiLetter` accept an integer scalar or byte value.

`rinzu.number.formatHex(value, minimumWidth)` formats a nonnegative `Int`
in lowercase with leading zeros. The width must be 1 through 16. The result
keeps all significant digits. Invalid arguments raise error 204.

### Floating point

`rinzu.number.floor`, `ceil` and `round` preserve the floating-point type.
They round toward negative infinity, toward positive infinity and to the
nearest integer respectively. Halfway values round away from zero.

Import `rinzu.float` for the following `Float` functions.

| Function                                | Behavior                                                                                           |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `isFinite(value)` / `isInfinite(value)` | Classify finite values and either infinity. Both return false for NaN.                             |
| `minimum(a, b)` / `maximum(a, b)`       | Propagate either NaN. With opposite zero signs, the minimum is −0 and the maximum is +0.           |
| `between(value, low, high)`             | Inclusive interval. Reversed bounds or any NaN give false.                                         |
| `clamp(value, low, high)`               | Reject reversed or NaN bounds with an Error. Preserve NaN values and the sign of an in-range zero. |
| `sum(values)`                           | Add a `List<Float>` from left to right with ordinary Float rounding, starting at +0.               |

## Errors

`rinzu.error.create(code: Int, message: String)` constructs a generic Error. `rinzu.error.message(problem: Error) nothrow -> String` returns the same value as `problem.message` for both generic and named Errors, including Errors with type arguments. The compatibility names are `error` and `errorMessage`. The message accessor evaluates its argument once and propagates any Error from that evaluation.

| `rinzu.error` accessor                                                    | Result                                                                                                                                                                                                           |
| ------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `code(Error)` / `context(Error)`                                          | `Option<Int>` / `Option<String>`. Generic Errors have both values, including an empty context. Named Errors return `None`.                                                                                       |
| `cause(Error)`                                                            | `Option<Error>`, with the same value as `.cause`.                                                                                                                                                                |
| `nativeStatus(Error)`                                                     | `Option<Int>`, present when the Error carries native status.                                                                                                                                                     |
| `sourceFileId(Error)` / `sourceStartByte(Error)` / `sourceEndByte(Error)` | Optional low-level positions. For display, use `.source`.                                                                                                                                                        |
| `cleanup(Error)`                                                          | `List<Error>` stored on this Error. Catch the failure list to handle every Error from the current execution.                                                                                                     |
| `withContext(Error, String)` / `withCause(Error, Error)`                  | `Option<Error>`. On success, a copy retains source and trace. Both updates return `None` for a named target, and `withCause` also returns `None` for a named cause. Existing bounds on cause graphs still apply. |

`rinzu.core.panic(message: String)` signals an unrecoverable failure and still follows required settlement. See [Errors](../language/errors.md).

## Tasks and native services

`rinzu.future.isReady`, `rinzu.future.cancel`, and `rinzu.future.timeout` operate on supported Main Futures. `rinzu.shutdown.request` and `rinzu.process.setExitStatus` control application shutdown. See [Async](../language/async.md).

`rinzu.native.completed(opaque)` and `rinzu.native.transferred(opaque)` are completion bridges for SDK implementations. Their inputs must use the supported native completion protocols. `rinzu.native.checkStatus(status: Int, context: String)` returns a successful status or throws for native failure. Applications should use declared Error types when recovery depends on a specific condition.

`rinzu.io.readSize` reads the size of a packaged resource. Use the file APIs in `rinzu.io` for ordinary file I/O.

## Compatibility names

The unqualified spellings below also resolve. Use the module on the right in new imports.

| Old name               | Canonical API                 |
| ---------------------- | ----------------------------- |
| `panic`                | `rinzu.core.panic`            |
| `error`                | `rinzu.error.create`          |
| `errorMessage`         | `rinzu.error.message`         |
| `errorCause`           | `rinzu.error.cause`           |
| `errorCleanup`         | `rinzu.error.cleanup`         |
| `errorSourceFile`      | `rinzu.error.sourceFileId`    |
| `errorSourceStart`     | `rinzu.error.sourceStartByte` |
| `errorSourceEnd`       | `rinzu.error.sourceEndByte`   |
| `errorNativeStatus`    | `rinzu.error.nativeStatus`    |
| `stringLength`         | `rinzu.string.length`         |
| `stringGet`            | `rinzu.string.get`            |
| `stringSlice`          | `rinzu.string.slice`          |
| `stringFind`           | `rinzu.string.find`           |
| `stringSplit`          | `rinzu.string.split`          |
| `utf8ByteLength`       | `rinzu.string.utf8ByteLength` |
| `utf8Encode`           | `rinzu.string.encodeUtf8`     |
| `utf8Decode`           | `rinzu.string.decodeUtf8`     |
| `byteArray`            | `rinzu.bytes.from`            |
| `byteLength`           | `rinzu.bytes.byteLength`      |
| `bytesLength`          | `rinzu.bytes.length`          |
| `bytesGet`             | `rinzu.bytes.get`             |
| `bytesSlice`           | `rinzu.bytes.slice`           |
| `bytesConcat`          | `rinzu.bytes.concat`          |
| `bytesConcatAll`       | `rinzu.bytes.concatAll`       |
| `bytesCopy`            | `rinzu.bytes.copy`            |
| `bytesXor`             | `rinzu.bytes.xor`             |
| `bytesFindAny`         | `rinzu.bytes.findAny`         |
| `bytesFindNotAny`      | `rinzu.bytes.findNotAny`      |
| `bytesContainsAny`     | `rinzu.bytes.containsAny`     |
| `bytesAllIn`           | `rinzu.bytes.allIn`           |
| `bytesTrim`            | `rinzu.bytes.trim`            |
| `bytesLowerAscii`      | `rinzu.bytes.lowerAscii`      |
| `parseInt`             | `rinzu.number.parseInt`       |
| `formatInt`            | `rinzu.number.formatInt`      |
| `bitAnd`               | `rinzu.number.bitAnd`         |
| `bitOr`                | `rinzu.number.bitOr`          |
| `bitXor`               | `rinzu.number.bitXor`         |
| `bitNot`               | `rinzu.number.bitNot`         |
| `shiftLeft`            | `rinzu.number.shiftLeft`      |
| `shiftRight`           | `rinzu.number.shiftRight`     |
| `wrappingAdd`          | `rinzu.number.wrappingAdd`    |
| `wrappingSub`          | `rinzu.number.wrappingSub`    |
| `wrappingMul`          | `rinzu.number.wrappingMul`    |
| `checkedAdd`           | `rinzu.number.checkedAdd`     |
| `checkedSub`           | `rinzu.number.checkedSub`     |
| `checkedMul`           | `rinzu.number.checkedMul`     |
| `mathAbs`              | `rinzu.number.abs`            |
| `mathSqrt`             | `rinzu.number.sqrt`           |
| `floatIsNan`           | `rinzu.number.isNaN`          |
| `futureReady`          | `rinzu.future.isReady`        |
| `cancelFuture`         | `rinzu.future.cancel`         |
| `timeoutFuture`        | `rinzu.future.timeout`        |
| `nativeCompleted`      | `rinzu.native.completed`      |
| `nativeTransferred`    | `rinzu.native.transferred`    |
| `nativeStatus`         | `rinzu.native.checkStatus`    |
| `requestShutdown`      | `rinzu.shutdown.request`      |
| `readResourceSize`     | `rinzu.io.readSize`           |
| `setProcessExitStatus` | `rinzu.process.setExitStatus` |

The compiler and ABI define the operation identities in [core.rs](../../crates/compiler/src/core.rs) and [data_operation.rs](../../crates/abi/src/data_operation.rs).
