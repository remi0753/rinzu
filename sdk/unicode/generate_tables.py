"""Generate the Rinzu Unicode property table from an extracted Unicode 17 UCD."""

import argparse
import sys
from array import array
from itertools import groupby
from pathlib import Path

VERSION = "17.0.0"
SCALAR_LIMIT = 0x110000
GRAPHEME = (
    "Other",
    "CR",
    "LF",
    "Control",
    "Extend",
    "ZWJ",
    "Regional_Indicator",
    "Prepend",
    "SpacingMark",
    "L",
    "V",
    "T",
    "LV",
    "LVT",
)
INDIC = ("None", "Consonant", "Extend", "Linker")
WIDTH = ("N", "A", "H", "F", "Na", "W")


def fields(root, path, version=VERSION):
    data = (root / path).read_text(encoding="utf-8")
    if version not in "\n".join(data.splitlines()[:16]):
        raise ValueError(f"{path} does not identify Unicode {version}")
    for line in data.splitlines():
        line = line.partition("#")[0].strip()
        if line:
            yield [value.strip() for value in line.split(";")]


def set_range(properties, span, value):
    first, _, last = span.partition("..")
    for scalar in range(int(first, 16), int(last or first, 16) + 1):
        properties[scalar] |= value


def generate(root):
    properties = array("H", [0]) * SCALAR_LIMIT
    for span, kind in fields(root, "auxiliary/GraphemeBreakProperty.txt"):
        set_range(properties, span, GRAPHEME.index(kind))
    for span, kind, *value in fields(root, "DerivedCoreProperties.txt"):
        if kind == "InCB":
            set_range(properties, span, INDIC.index(value[0]) << 4)
    for span, width in fields(root, "EastAsianWidth.txt"):
        set_range(properties, span, WIDTH.index(width) << 6)
    for span, kind in fields(root, "emoji/emoji-data.txt", "Version: 17.0"):
        if kind == "Extended_Pictographic":
            set_range(properties, span, 1 << 9)
        elif kind == "Emoji_Presentation":
            set_range(properties, span, 1 << 10)

    table = bytearray()
    start = 0
    for value, group in groupby(properties):
        end = start + sum(1 for _ in group)
        if value:
            table.extend(start.to_bytes(3, "little"))
            table.extend(end.to_bytes(3, "little"))
            table.extend(value.to_bytes(2, "little"))
        start = end
    return table


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ucd", type=Path)
    args = parser.parse_args()
    table = generate(args.ucd)
    print(f"// Generated from Unicode {VERSION} by sdk/unicode/generate_tables.py.")
    print("// Unicode data license: sdk/unicode/LICENSE-Unicode.")
    print("import rinzu.bytes;\n")
    print("fn ranges() -> ByteArray {\n    return rinzu.bytes.concatAll(\n        [")
    for offset in range(0, len(table), 240):
        literal = "".join(f"\\x{byte:02x}" for byte in table[offset : offset + 240])
        print(f'            rinzu.bytes.from(b"{literal}"),')
    print("        ]\n    );\n}\n\nexport ranges;")


if __name__ == "__main__":
    sys.exit(main())
