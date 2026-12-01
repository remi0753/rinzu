import assert from "node:assert/strict";
import { runProgram } from "../src/runtime.mjs";

function wasm(name, hex) {
  return { name: name + ".wasm", bytes: Buffer.from(hex, "hex") };
}

// The math provider has private state and unbounded memory and table declarations.
// fresh checks that each call starts from zero and that growth beyond the limits fails.
const math = wasm(
  "math",
  "0061736d010000000123076000006000017f60027e7e017e60017f017f60037d7e7c017c60017e01" +
    "7e6000017e030b0a000102030403050101060404017000010503010001060b027f0141000b7e0042" +
    "2a0b07770b086e6f745f66756e63030105746f75636800000566726573680001076164645f693634" +
    "0002066e6172726f7700030b666c6f61745f76616c75650004066269747333320005066269747336" +
    "3400060f6e6172726f775f6f766572666c6f7700070c696e76616c69645f626f6f6c000804747261" +
    "7000090a560a0600410124000b1a002300454180024000417f4671d070418008fc0f00417f46710b" +
    "0700200020017c0b040020000b0c002000bb2001b9a02002a00b040020000b040020000b05004180" +
    "010b040041020b0300000b0011046e616d65070a010007636f756e746572",
);
// (module (func (export "offset") (result i64) i64.const 2))
const offset = wasm(
  "offset",
  "0061736d010000000105016000017e03020100070a01066f666673657400000a0601040042020b",
);

const entry = "main.rinzu";

function project(source, nativeWasm) {
  return { entry, files: { [entry]: source }, nativeWasm };
}

export async function verifyNativeWasm(compile) {
  const workspace = project(
    `
import math;
import rinzu.stdio;
async fn main() {
    try {
        let result = await spawn math.total(20, 20);
        rinzu.stdio.writeLine(result);
    }
    catch errors { panic("output failed"); }
}
`,
    [offset, math],
  );
  workspace.files["math.rinzu"] = `
native {
    fn touch() -> Unit symbol "touch";
    fn fresh() -> Bool symbol "fresh";
    fn add(left: Int, right: Int) -> Int symbol "add_i64";
    fn offset() -> Int symbol "offset";
    fn narrow(value: CInt8) -> CInt8 symbol "narrow";
    fn floatValue(value: CFloat, offset: Int, tail: Float) -> Float symbol "float_value";
    fn bits32(value: CUInt32) -> CUInt32 symbol "bits32";
    fn bits64(value: CUInt64) -> CUInt64 symbol "bits64";
}
fn total(left: Int, right: Int) -> Int {
    touch();
    if !fresh() { panic("Wasm state or limits escaped the call"); }
    try {
        if narrow(CInt8(-7)) != CInt8(-7) || floatValue(CFloat(1.25), 2, 0.5) != 3.75 {
            panic("incorrect signed or floating point conversion");
        }
        let max32: CUInt32 = 4294967295;
        let max64: CUInt64 = 18446744073709551615;
        if bits32(max32) != max32 || bits64(max64) != max64 {
            panic("incorrect unsigned integer conversion");
        }
    }
    catch errors { panic("unexpected numeric conversion error"); }
    return add(left, right) + offset();
}
export total;
`;
  const linked = compile(workspace);
  assert.ok(linked.program, JSON.stringify(linked.diagnostics));
  let text = "";
  await runProgram(linked.program, (chunk, newline) => {
    text += chunk + (newline ? "\n" : "");
  });
  assert.equal(text, "42\n");

  const declaration =
    'native { fn value() -> Int symbol "offset"; } fn main() {}';
  for (const [source, uploads, expected] of [
    [declaration, [], /unresolved native symbol `offset`/],
    [
      declaration,
      [offset, { ...offset, name: "duplicate.wasm" }],
      /duplicate definitions of Wasm export `offset` in offset\.wasm and duplicate\.wasm/,
    ],
    [declaration.replace("-> Int", "-> CInt"), [offset], /signature mismatch/],
    [
      declaration.replace('"offset"', '"not_func"'),
      [math],
      /export is not a function/,
    ],
    [
      declaration.replace("value()", "value(text: String)"),
      [offset],
      /expects scalar arguments/,
    ],
  ]) {
    const [diagnostic] = compile(project(source, uploads)).diagnostics;
    assert.equal(diagnostic.file, entry);
    assert.equal(diagnostic.code, "RZ0407");
    assert.match(diagnostic.message, expected);
  }

  for (const [upload, expected] of [
    [wasm("invalid", "ff"), /expected a core Wasm binary module/],
    [
      wasm(
        "imports",
        "0061736d010000000108026000006000017e020d0104686f73740466756e63000003020101070901" +
          "0576616c756500010a06010400422a0b",
      ),
      /zero imports/,
    ],
    [
      wasm(
        "start",
        "0061736d010000000108026000006000017e03030200010709010576616c756500010801000a0a02" +
          "0300000b0400422a0b",
      ),
      /start section/,
    ],
  ]) {
    const [diagnostic] = compile(project("fn main() {}", [upload])).diagnostics;
    assert.equal(diagnostic.file, upload.name);
    assert.match(diagnostic.message, expected);
  }

  for (const [symbol, result, expected] of [
    [
      "trap",
      "Int",
      /main\.rinzu:\d+:\d+: Wasm math\.wasm export trap: .*unreachable/i,
    ],
    ["narrow_overflow", "CInt8", /result is out of range/],
    ["invalid_bool", "Bool", /result is out of range for Bool/],
  ]) {
    const { program, diagnostics } = compile(
      project(
        `native { fn value() -> ${result} symbol "${symbol}"; }
fn main() { let result = value(); }`,
        [math],
      ),
    );
    assert.ok(program, JSON.stringify(diagnostics));
    assert.throws(() => runProgram(program), expected);
  }
}
