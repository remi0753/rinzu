import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { compilerFor } from "../src/compiler.mjs";
import { examples } from "../src/examples.mjs";
import { runProgram } from "../src/runtime.mjs";
import { snapshotTransferable } from "../src/transfer.mjs";
import { verifyNativeWasm } from "./native-wasm.mjs";

const path = process.argv[2];
assert.ok(path, "pass the path to rinzu_compiler_wasm.wasm");
const module = await WebAssembly.compile(await readFile(path));
assert.deepEqual(WebAssembly.Module.imports(module), []);
const { compile, checkSyntax } = compilerFor(
  await WebAssembly.instantiate(module),
);

function compileProgram(source) {
  const result = compile(source);
  assert.ok(result.program, JSON.stringify(result.diagnostics));
  return result.program;
}

function stdout(source) {
  let output = "";
  runProgram(compileProgram(source), (text, newline) => {
    output += text + (newline ? "\n" : "");
  });
  return output;
}

function source(message) {
  return [
    "import rinzu.stdio;",
    "fn main() {",
    "    try {",
    "        let message = " + JSON.stringify(message) + ";",
    "        rinzu.stdio.writeLine(message);",
    "    }",
    "    catch problems {",
    '        panic("output failed");',
    "    }",
    "}",
  ].join("\n");
}

const hello = compileProgram(source("Hello, World!"));
const greeting = "\uFEFFこんにちは、Rinzu 🌿";
const unicode = compileProgram(source(greeting));
const output = [];
for (const program of [hello, unicode]) {
  runProgram(program, (text) => output.push(text));
}
assert.deepEqual(output, ["Hello, World!", greeting]);
assert.throws(
  () =>
    runProgram(hello, () => {
      throw new Error("closed stream");
    }),
  /panic: output failed/,
);

const syntaxError = compile("fn main(").diagnostics[0];
assert.equal(syntaxError.file, "main.rinzu");
assert.equal(syntaxError.line, 1);
assert.equal(syntaxError.code, "RZ0101");
assert.deepEqual(syntaxError.range, {
  start: { line: 0, character: 7 },
  end: { line: 0, character: 8 },
});

const unexpectedLine = 'fn main() { let label = "😀"; return else; }';
const unexpectedSource = `\uFEFF// Heading\r\n${unexpectedLine}\r\n`;
const unexpected = checkSyntax(unexpectedSource)[0];
const afterEmoji = unexpectedLine.indexOf("else");
assert.equal(unexpected.code, "RZ0101");
assert.equal(
  unexpected.column,
  [...unexpectedLine.slice(0, afterEmoji)].length + 1,
);
assert.deepEqual(unexpected.range, {
  start: { line: 1, character: afterEmoji },
  end: { line: 1, character: afterEmoji + "else".length },
});
assert.deepEqual(compile(unexpectedSource).diagnostics, [unexpected]);

const statement = '    let label = "😀"';
const missingSemicolon = checkSyntax(`fn main() {\n${statement}\n}\n`)[0];
assert.equal(missingSemicolon.code, "RZ0102");
assert.equal(missingSemicolon.line, 2);
assert.deepEqual(missingSemicolon.range, {
  start: { line: 1, character: statement.length - 1 },
  end: { line: 1, character: statement.length },
});
assert.deepEqual(checkSyntax(`fn main() {\n${statement};\n}\n`), []);

const comment = checkSyntax("fn main() {}\r\n/* 未完😀\r\n続き")[0];
assert.equal(comment.code, "RZ0003");
assert.deepEqual(comment.range, {
  start: { line: 1, character: 0 },
  end: { line: 2, character: 2 },
});
for (const [badBinding, token] of [
  ['native { fn add() alias "add"; }', "alias"],
  ["native { fn add() symbol 42; }", "42"],
]) {
  const character = badBinding.indexOf(token);
  assert.deepEqual(checkSyntax(badBinding)[0].range, {
    start: { line: 0, character },
    end: { line: 0, character: character + token.length },
  });
}
assert.deepEqual(
  checkSyntax("import missing; fn bad() { let x: Bool = 42; }"),
  [],
);

assert.equal(
  compile('fn main() { let n: Bool = "text"; }').diagnostics[0].code,
  "RZ0301",
);
assert.equal(
  compile("import rinzu.io;\nfn main() {}").diagnostics[0].code,
  "RZ0410",
);
runProgram(compileProgram(source("one more run")), (text) =>
  assert.equal(text, "one more run"),
);

const workspace = {
  entry: "main.rinzu",
  files: {
    "main.rinzu": `
import lib.gateway as api;
import "lib/numbers.rinzu" as numbers;
import rinzu.stdio;
fn main() {
    try {
        let value: numbers.Number = api.make();
        rinzu.stdio.writeLine(value.read());
    }
    catch problems { panic("workspace output failed"); }
}
`,
    "lib/gateway.rinzu": `
import "./numbers.rinzu" as numbers;
export numbers.make;
`,
    "lib/numbers.rinzu": `
class Number {
    const value: Int
    fn read(self: Number) -> Int { return self.value; }
}
fn secret() -> Int { return 42; }
fn make() -> Number { return Number(value: secret()); }
export Number;
export make;
`,
    "unused.rinzu": "fn not_parsed(",
  },
};
assert.equal(stdout(workspace), "42\n");
assert.deepEqual(
  checkSyntax(workspace).map(({ file }) => file),
  ["unused.rinzu"],
);
const broken = {
  ...workspace,
  files: { ...workspace.files, "lib/numbers.rinzu": "fn broken(" },
};
assert.equal(compile(broken).diagnostics[0].file, "lib/numbers.rinzu");
assert.deepEqual(
  checkSyntax(broken).map(({ file }) => file),
  ["lib/numbers.rinzu", "unused.rinzu"],
);
assert.ok(
  compile({
    entry: "main.rinzu",
    files: {
      "main.rinzu": "import lib; fn main() {}",
      "lib.rinzu": "import main;",
    },
  }).diagnostics.some(
    ({ code, file }) => code === "RZ0604" && file === "lib.rinzu",
  ),
);
assert.ok(
  compile({
    entry: "main.rinzu",
    files: {
      ...workspace.files,
      "main.rinzu":
        "import lib.numbers as numbers; fn main() { let illegal = numbers.secret(); }",
    },
  }).diagnostics.some(({ file }) => file === "main.rinzu"),
);
assert.equal(
  compile("import missing; fn main() {}").diagnostics[0].code,
  "RZ0605",
);

assert.equal(
  stdout(String.raw`
import rinzu.bytes;
import rinzu.stdio;
import rinzu.string;
fn main() {
    try {
        let max: CUInt64 = 18446744073709551615;
        let bytes: Bytes(3) = b"\xff";
        rinzu.stdio.write(f"{max}|{-9223372036854775808}|{6 * 7}|{!false}|{bytes}");
        rinzu.stdio.writeLine(f"|{rinzu.string.length("a🌿")}|{rinzu.string.utf8ByteLength("a🌿")}|{rinzu.bytes.byteLength(bytes)}");
        rinzu.stdio.writeLine(f"{CFloat(0.1)}|{0.1}|{-0.0}|{1.0}|{0.0 / 0.0}|{1.0 / 0.0}|{-1.0 / 0.0}");
        rinzu.stdio.writeLine(f"{1.0e-6}|{1.0e20}|{0.5}|{1.25}");
    }
    catch problems { panic("scalar output failed"); }
}
`),
  '18446744073709551615|-9223372036854775808|42|true|b"\\xff\\x00\\x00"|2|5|3\n' +
    "0.100000001|0.10000000000000001|-0.0|1.0|NaN|inf|-inf\n" +
    "9.9999999999999995e-07|1e+20|0.5|1.25\n",
);

assert.equal(
  stdout(`
import rinzu.stdio;
fn sum(n: Int) -> Int {
    if n == 0 { return 0; }
    return n + sum(n - 1);
}
fn main() {
    var index = 0;
    var total = 0;
    while index < 8 {
        index = index + 1;
        if index == 2 { continue; }
        if index == 6 { break; }
        total = total + index;
    }
    try {
        if (false && 1 / 0 == 0) || (true || 1 / 0 == 0) {
            rinzu.stdio.writeLine(f"{total}|{sum(2000)}");
        }
        else { panic("short circuit failed"); }
    }
    catch problems { panic("loop output failed"); }
}
`),
  "13|2001000\n",
);

assert.equal(
  stdout(`
import rinzu.list;
import rinzu.stdio;
type Point = { x: Int, y: Int };
enum Choice { empty, item(value: Int) }
class Counter {
    count: Int
    fn add(self: Counter, value: Int) { self.count = self.count + value; }
}
fn apply(operation: fn (Int) -> Int, value: Int) -> Int {
    return operation(value);
}
fn main() {
    let point: Point = { x = 1, y = 2 };
    let moved = { ...point, x = 7 };
    let counter = Counter(count: point.x);
    let alias = counter;
    let values: List<Int> = [3, 4];
    for value in values { alias.add(value); }
    let choice = Choice.item(value: counter.count);
    switch choice {
        case Choice.item(value): {
            var base = value;
            let addBase = fn (n: Int) -> Int { return base + n; };
            base = 100;
            try {
                rinzu.stdio.writeLine(f"{apply(addBase, moved.x)}|{point.x}|{rinzu.list.length(values)}");
            }
            catch problems { panic("aggregate output failed"); }
        }
        case Choice.empty: { panic("missing value"); }
    }
}
`),
  "15|1|2\n",
);

assert.equal(
  stdout(`
import rinzu.stdio;
fn narrow(value: Int) -> CInt8 { return CInt8(value); }
fn main() {
    try {
        let bad = narrow(128);
        panic("conversion should fail");
    }
    catch problems {
        try {
            let wide: CUInt64 = 9223372586610589697;
            rinzu.stdio.writeLine(CUInt64(CFloat(wide)));
        }
        catch outputProblems { panic("conversion output failed"); }
    }
}
`),
  "9223373136366403584\n",
);

const typedErrors = `
import rinzu.error;
import rinzu.stdio;
error Missing { payload: Int }
fn reject() {
    throw Missing(message: "missing", payload: 42, cause: rinzu.error.create(7, "inner"));
}
fn relay() {
    try { reject(); }
    catch [first: Missing, ...rest] { rethrow [first, ...rest]; }
}
fn report(problem: Missing) {
    let common: Error = problem;
    if !(common is Missing) { panic("wrong Error identity"); }
    switch common.source {
        case Option.Some(location): {
            rinzu.stdio.write(f"{problem.name}:{problem.message}:{problem.payload}@{location.file}:{location.line}:{location.column}");
        }
        case Option.None: { panic("missing Error source"); }
    }
    switch rinzu.error.cause(common) {
        case Option.Some(cause): {
            switch rinzu.error.code(cause) {
                case Option.Some(code): { rinzu.stdio.writeLine(f":{rinzu.error.message(cause)}:{code}"); }
                case Option.None: { panic("missing cause code"); }
            }
        }
        case Option.None: { panic("missing Error cause"); }
    }
}
fn main() {
    try {
        try { relay(); }
        catch [problem: Missing, ...others] { report(problem); }
    }
    catch unexpected { panic("Error test failed"); }
}
`;
const throwLine =
  typedErrors.split("\n").findIndex((line) => line.includes("throw Missing")) +
  1;
assert.equal(
  stdout(typedErrors),
  "Missing:missing:42@main.rinzu:" + throwLine + ":5:inner:7\n",
);

for (const body of [
  "let n = 9223372036854775807; let overflow = n + 1;",
  "let n: CUInt8 = 0; let underflow = n - 1;",
  "let n = -9223372036854775808; let invalid = n % -1;",
  "let n = -9223372036854775808; let invalid = -n;",
  "let invalid = 1 / 0;",
]) {
  assert.throws(
    () => runProgram(compileProgram("fn main() { " + body + " }")),
    /invalid or overflowing integer arithmetic/,
  );
}

assert.equal(
  stdout(`
import rinzu.map as map;
import rinzu.stdio;
type Label = {name: String, number: Int};
fn unit() {}
fn main() {
    try {
        let original: Map<String, Int> = {"z": 0, "a": 1, "z": 3};
        let updated = map.insert(original, "z", 5);
        let changed = map.insert(map.remove(updated, "z"), "z", 5);
        if original != {"a": 1, "z": 3} || map.keys(original) != ["z", "a"] {
            panic("map literal or snapshot changed");
        }
        if changed != updated || map.keys(changed) != ["a", "z"] || map.length(changed) != 2 {
            panic("map update ordering");
        }
        let copied = map.fromEntries(map.entries(updated));
        if copied != updated { panic("entry snapshot changed"); }
        let key: Label = {name = "first:1", number = 2};
        let equivalent: Label = {number = 2, name = "first:1"};
        let labels: Map<Label, Int> = {key: 9};
        switch map.get(labels, equivalent) {
            case Option.Some(number): { if number != 9 { panic("wrong value"); } }
            case Option.None: { panic("structural key missing"); }
        }
        let units: Map<String, Unit> = {"present": unit()};
        switch map.get(units, "present") {
            case Option.Some(value): {}
            case Option.None: { panic("Unit disappeared"); }
        }
        let indexed = map.fromList([7, 9], fn (value: Int) -> Int { return value - 1; });
        if indexed != {6: 7, 8: 9} { panic("fromList result"); }
        try {
            let duplicate = map.fromList([3, 4, 5], fn (value: Int) -> Int {
                if value == 5 { return 1; }
                return value % 2;
            });
            panic("duplicate accepted");
        }
        catch [problem: map.DuplicateKey<Int>] {
            if problem.payload.firstIndex != 0 || problem.payload.duplicateIndex != 2 ||
               problem.payload.key != 1 {
                panic("duplicate payload");
            }
        }
        rinzu.stdio.writeLine(f"{updated}|{map.keys(original)}");
    }
    catch problems { panic("map output failed"); }
}
`),
  '{"a": 1, "z": 5}|["z", "a"]\n',
);
assert.equal(
  stdout(`
import rinzu.list;
import rinzu.stdio;
error Reject {}
fn note(text: String) { rinzu.stdio.writeLine(text); }
fn result() -> Int {
    var value = 7;
    try all {
        throw Reject(message: "return");
        return value;
    }
    catch problems {
        if rinzu.list.length(problems) != 1 { panic("bad return catch"); }
        value = 9;
        note("return catch");
    }
    finally {
        try { throw Reject(message: "local"); }
        catch checked { note("return finally"); }
    }
    return 0;
}
fn main() {
    try {
        var index = 0;
        while index < 3 {
            try {
                index = index + 1;
                if index == 1 { continue; }
                break;
            }
            finally { note(f"loop {index}"); }
        }
        note(f"result {result()}");
        try all {
            let unavailable = CInt8(256);
            let read = unavailable;
            try { throw Reject(message: "body"); }
            finally { throw Reject(message: "inner cleanup"); }
            note("continued");
        }
        catch failures {
            if rinzu.list.length(failures) != 4 { panic("wrong Error count"); }
            note(f"{failures}");
        }
        finally { note("finished"); }
    }
    catch unexpected { panic("cleanup output failed"); }
}
`),
  "loop 1\nloop 2\nreturn catch\nreturn finally\nresult 7\ncontinued\n" +
    '[Error(message: "numeric conversion is out of range or loses required integer precision"), Error(message: "local binding has no value"), Error(message: "body"), Error(message: "inner cleanup")]\nfinished\n',
);
assert.equal(
  stdout(`
import rinzu.stdio;
error Declined {}
fn pending() -> Int {
    try all {
        throw Declined(message: "override");
        return 9;
    }
    finally {}
    return 0;
}
fn main() {
    try {
        try {
            let value = pending();
            panic("returned through an unhandled Error");
        }
        catch [problem: Declined] { rinzu.stdio.writeLine(problem.message); }
    }
    catch io { panic("output failed"); }
}
`),
  "override\n",
);
const fatalCleanup = compileProgram(`
import rinzu.stdio;
fn main() {
    try {
        try all {
            let failure = 1 / 0;
            panic("continued after arithmetic trap");
        }
        catch errors { panic("caught an arithmetic trap"); }
        finally { rinzu.stdio.writeLine("fatal finally"); }
    }
    catch io { panic("output failed"); }
}
`);
const cleaned = [];
assert.throws(
  () => runProgram(fatalCleanup, (text) => cleaned.push(text)),
  /invalid or overflowing integer arithmetic/,
);
assert.deepEqual(cleaned, ["fatal finally"]);
compileProgram("async fn unused() {}\nfn main() {}");

async function asyncOutput(source, onExit) {
  let output = "";
  await runProgram(
    compileProgram(source),
    (text, newline) => {
      output += text + (newline ? "\n" : "");
    },
    onExit,
  );
  return output;
}

const exampleOutput = {
  hello: "Hello, World!\n",
  modules: "Hello, Rinzu!\n",
  errors: "count must be nonnegative (-1)\n",
  "try-all":
    'continued\n[Error(message: "first"), Error(message: "second")]\ncleanup\n',
  worker: "42\n",
  "native-wasm": "42\n",
};
assert.deepEqual(
  examples.map(({ id }) => id),
  Object.keys(exampleOutput),
);
for (const example of examples)
  assert.equal(
    await asyncOutput(example),
    exampleOutput[example.id],
    example.title,
  );

assert.equal(
  await asyncOutput(`
import rinzu.stdio;
import rinzu.timer as clock;
import rinzu.future as future;
class State { step: Int }
async fn compute(state: State) -> Int {
    state.step = 1;
    await clock.sleep(0);
    state.step = 2;
    return 42;
}
async fn main() {
    try {
        let state = State(step: 0);
        let pending = compute(state);
        if state.step != 0 || future.isReady(pending) { panic("task ran inline"); }
        let first = await pending;
        let second = await pending;
        if first != second || !future.isReady(pending) || state.step != 2 {
            panic("Future result changed");
        }
        let increment = async fn (base: Int) -> Int { return base + first; };
        let result = await increment(1);
        rinzu.stdio.writeLine(result);
    }
    catch errors { panic("async output failed"); }
}
`),
  "43\n",
);

assert.equal(
  await asyncOutput(`
import rinzu.list;
import rinzu.stdio;
error Rejected {}
async fn reject() { throw Rejected(message: "from task"); }
async fn main() {
    try {
        try all {
            let pending = reject();
            await pending;
            await pending;
            throw Rejected(message: "independent");
        }
        catch failures {
            if rinzu.list.length(failures) != 2 { panic("Future failure was duplicated"); }
            rinzu.stdio.writeLine(failures);
        }
    }
    catch io { panic("error output failed"); }
}
`),
  '[Error(message: "from task"), Error(message: "independent")]\n',
);

assert.equal(
  await asyncOutput(`
import rinzu.stdio;
import rinzu.timer;
async fn tail() nothrow {
    try {
        await rinzu.timer.sleep(0);
        rinzu.stdio.writeLine("detached");
    }
    catch errors { panic("detached task failed"); }
}
async fn parent() nothrow { tail(); }
async fn main() {
    try {
        await parent();
        rinzu.stdio.writeLine("main");
    }
    catch io { panic("output failed"); }
}
`),
  "main\ndetached\n",
);

assert.equal(
  await asyncOutput(`
import rinzu.stdio;
import rinzu.timer;
import rinzu.future;
async fn held() nothrow -> Int { return 7; }
async fn task() nothrow {
    let settled = held();
    try { await rinzu.timer.sleep(60000); }
    catch impossible { panic("cancel became an Error"); }
    finally {
        try { let value = await settled; rinzu.stdio.writeLine(value); }
        catch io { panic("cleanup failed"); }
    }
}
async fn main() {
    try {
        let pending = task();
        await rinzu.timer.sleep(0);
        if !rinzu.future.cancel(pending) || rinzu.future.cancel(pending) {
            panic("cancel did not win exactly once");
        }
        try { await rinzu.timer.sleep(-1); panic("negative duration was accepted"); }
        catch [problem: Error, ...rest] {
            if problem.message == "" { panic("missing timer error"); }
        }
    }
    catch errors { panic("cancellation setup failed"); }
}
`),
  "7\n",
);

await assert.rejects(async () => {
  await runProgram(
    compileProgram(`
import rinzu.timer;
import rinzu.future;
async fn main() {
    try {
        let timer = rinzu.timer.sleep(60000);
        if !rinzu.future.timeout(timer) || rinzu.future.cancel(timer) {
            panic("timeout did not win exactly once");
        }
        await timer;
    }
    catch errors { panic("timer cancellation became an Error"); }
}
`),
  );
}, /task was cancelled/);

assert.equal(
  await asyncOutput(`
import rinzu.stdio;
async fn queued() nothrow -> Int { return 11; }
async fn main() {
    let pending = queued();
    try { return; }
    finally {
        try {
            let value = await pending;
            rinzu.stdio.writeLine(value);
        }
        catch io { panic("suspended cleanup failed"); }
    }
}
`),
  "11\n",
);

let exitStatus;
assert.equal(
  await asyncOutput(
    `
import rinzu.shutdown;
import rinzu.stdio;
fn cleanupMessage() -> String { return "shutdown cleanup"; }
async fn main() {
    try {
        try {
            if !setProcessExitStatus(7) { panic("invalid exit status"); }
            let requested = rinzu.shutdown.request();
            panic("continued after shutdown");
        }
        finally { rinzu.stdio.writeLine(await spawn cleanupMessage()); }
    }
    catch problems { panic("shutdown was caught as an Error"); }
}
`,
    (status) => {
      exitStatus = status;
    },
  ),
  "shutdown cleanup\n",
);
assert.equal(exitStatus, 7);

assert.equal(
  await asyncOutput(`
import rinzu.stdio;
fn twice(value: Int) -> Int { return value * 2; }
async fn main() {
    let pending = spawn twice(21);
    let result = await pending;
    if await pending != result { panic("Worker result changed"); }
    try { rinzu.stdio.writeLine(result); }
    catch errors { panic("output failed"); }
}
`),
  "42\n",
);

assert.equal(
  await asyncOutput(`
import rinzu.map;
import rinzu.stdio;
fn count(values: Map<String, List<Int>>) -> Map<String, Int> {
    switch rinzu.map.get(values, "items") {
        case Option.None: { return {"total": 0}; }
        case Option.Some(items): {
            var total = 0;
            for item in items { total = total + item; }
            return {"total": total};
        }
    }
}
async fn main() {
    let result = await spawn count({"items": [20, 22]});
    switch rinzu.map.get(result, "total") {
        case Option.None: { panic("Worker result is missing"); }
        case Option.Some(total): {
            try { rinzu.stdio.writeLine(total); }
            catch errors { panic("output failed"); }
        }
    }
}
`),
  "42\n",
);

const workerTrap = compileProgram(`
fn fail() { panic("worker failed"); }
async fn main() { await spawn fail(); }
`);
await assert.rejects(
  async () => runProgram(workerTrap),
  /panic: worker failed/,
);

const invalidWorker = compile(`
class State { value: Int }
fn read(input: State) -> Int { return input.value; }
async fn main() { let result = await spawn read(State(value: 42)); }
`);
assert.ok(
  invalidWorker.diagnostics.some(({ message }) =>
    message.includes("Transferable"),
  ),
);

const originalBytes = Uint8Array.of(42);
const [copiedRecord, copiedBytes] = snapshotTransferable([
  { fields: [originalBytes] },
  originalBytes,
]);
assert.equal(copiedRecord.fields[0], copiedBytes);
copiedBytes[0] = 0;
assert.equal(originalBytes[0], 42);

assert.equal(
  stdout(String.raw`
import rinzu.string as text;
import rinzu.number;
import rinzu.map;
import rinzu.list;
import rinzu.stdio;

fn main() {
    let word = text.trimAscii("\tA日🙂z\u{b}");
    if text.isEmpty(word) || !text.contains(word, "日🙂") || !text.startsWith(word, "A") || !text.endsWith(word, "z") {
        panic("string predicates");
    }
    if !text.allIn(word, "🙂日Az") || text.containsAny(word, "🙃") {
        panic("scalar membership");
    }
    if rinzu.number.tryParseInt("+0000000000000000000001") != Option<Int>.Some(value: 1)
        || rinzu.number.tryParseInt("-9223372036854775809") != Option<Int>.None()
        || rinzu.number.tryParseInt("1\n") != Option<Int>.None() {
        panic("optional decimal");
    }
    let values = ["🙂", "a", "🙂"];
    let counts = rinzu.list.frequencies(values);
    if text.utf16Length("日🙂") != 3 || text.utf8OffsetAtUtf16("日🙂", 2) != Option<Int>.None()
        || text.utf8OffsetAtUtf16("日🙂", 3) != Option<Int>.Some(value: 7)
        || text.stripPrefix("日🙂", "日") != Option<String>.Some(value: "🙂")
        || text.compare("🙂", "\u{ffff}") != 1 || rinzu.list.sorted([3, -1, 3]) != [-1, 3, 3] {
        panic("text and ordering");
    }
    try {
        if rinzu.number.formatHex(255, 4) != "00ff" || rinzu.list.at(values, 0) != "🙂" { panic("hex or at"); }
    }
    catch errors { panic("unexpected error"); }
    try { let outside = rinzu.list.at(values, 3); panic("index"); }
    catch errors {}
    if text.count("aaaaa", "aa") != 2 || text.count(word, "") != 0
        || text.afterLast("a🙂b🙂日", "🙂") != "日" || text.afterLast("aaa", "aa") != "" {
        panic("substring operations");
    }
    if rinzu.list.drop(values, 1) != ["a", "🙂"] || rinzu.list.take(values, 2) != ["🙂", "a"] {
        panic("list slices");
    }
    try {
        if text.repeat("日🙂", 2) != "日🙂日🙂" || text.repeat("x", -1) != "" {
            panic("string repeat");
        }
    }
    catch errors { panic("repeat"); }
    try {
        let overflow = text.repeat("日", 9223372036854775807);
        panic("repeat overflow");
    }
    catch errors {}
    if rinzu.map.get(counts, "🙂") != Option<Int>.Some(value: 2) || rinzu.list.indexOf(values, "a") != Option<Int>.Some(value: 1) {
        panic("frequencies and index");
    }
    if !rinzu.map.containsKey(counts, "a") || rinzu.map.containsKey(counts, "A")
        || rinzu.list.count([[1], [2], [1]], [1]) != 2 || !rinzu.list.contains(values, "🙂") {
        panic("structural equality and key membership");
    }
    try {
        rinzu.stdio.writeLine(text.join([text.lowerAscii(word), text.upperAscii(word)], "|"));
    }
    catch errors { panic("output"); }
}`),
  "a日🙂z|A日🙂Z\n",
);

await verifyNativeWasm(compile);
console.log("Rinzu Wasm compiler and JavaScript interpreter passed");
