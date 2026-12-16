# Unicode SDK

Import `rinzu.unicode` to work with Unicode scalars, extended grapheme clusters,
and fixed-width text. `version` reports the Unicode Character Database version.
The SDK uses [Unicode 17.0.0](https://www.unicode.org/versions/Unicode17.0.0/) data
and follows the default extended grapheme boundary rules in
[Unicode Text Segmentation (UAX #29)](https://www.unicode.org/reports/tr29/tr29-47.html).

## UTF-8 and scalars

- `scalars(text)` returns the scalar values in a `String`. `fromScalars(values)`
  builds a `String`, and `encode(scalar)` returns that scalar's UTF-8 bytes.
  Encoding rejects values outside the Unicode scalar range, including surrogates.
- `Utf8Decoder.create()` starts an incremental decoder. `add(byte)` takes an
  integer byte and returns a nonnegative scalar, `needMore`, `invalid`, or
  `interrupted`. On `interrupted`, the pending sequence has ended and the
  caller can process the same byte again. `invalid` consumes the supplied
  byte. A literal U+FFFD is returned as a scalar.
- `isPending()` reports whether bytes are still expected at a chunk boundary.
  Call `reset()` to discard the partial sequence. The caller chooses what to
  do with malformed input and an incomplete stream at EOF.

## Graphemes and width

`Tables.create()` loads the property data for reuse. `tables.get(scalar)`
returns the grapheme break, Indic conjunct break, East Asian width, extended
pictographic, and emoji presentation properties. It raises an Error for
values outside the Unicode scalar range.

`graphemes(tables, text)` returns a list of graphemes with their original text
and scalar values. For incremental segmentation, create a breaker with
`Breaker.create()` and pass each scalar's properties to `breaker.add(properties)`.
It returns `true` at a boundary before the scalar, including the first one.
Call `breaker.reset()` before starting an independent text.

`properties.columnWidth()` estimates a scalar's width in fixed-width columns.
It applies these rules in order.

1. The grapheme break classes `CR`, `LF`, `Control`, `Extend`, `ZWJ`, and `Prepend` use zero columns.
2. Scalars with [East Asian Width](https://www.unicode.org/reports/tr11/tr11-44.html) `Wide` or `Fullwidth`, or with default emoji presentation, use two columns.
3. All remaining scalars use one column, including those with ambiguous width.

`columns(tables, scalars)` estimates the width of **one grapheme**. It takes
the widest scalar, using two columns if the grapheme contains U+FE0F (emoji
presentation selector), U+20E3 (combining enclosing keycap), or at least two
regional indicators. To estimate a line, sum the widths of its graphemes.

```rinzu-test
import rinzu.unicode as unicode;

fn displayWidth(tables: unicode.Tables, text: String) -> Int {
    var width = 0;
    for grapheme in unicode.graphemes(tables, text) {
        width = width + unicode.columns(tables, grapheme.scalars);
    }
    return width;
}

fn main() {
    try {
        let tables = unicode.Tables.create();
        if displayWidth(tables, "e\u{301}界") != 3 || displayWidth(tables, "🇯🇵") != 2 {
            panic("unexpected display width");
        }
    }
    catch errors {
        panic("could not measure text");
    }
}
```

## Update the property data

Extract the [Unicode 17.0.0 UCD archive](https://www.unicode.org/Public/17.0.0/ucd/UCD.zip).
Its SHA-256 is
`2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e`.
Generate the table from the repository root and format it with Rinzu.

```sh
python3 sdk/unicode/generate_tables.py /path/to/extracted-ucd > sdk/unicode/src/tables.rinzu
rinzu fmt --write sdk/unicode/src/tables.rinzu
rinzu test ./sdk/unicode/tests
```
