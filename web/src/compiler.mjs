import { Reader, version } from "./wire.mjs";
import { readLayouts } from "./display.mjs";
import { readNativeBindings } from "./native-link.mjs";

const encoder = new TextEncoder();

function encodeProject({ entry, files }, nativeWasm) {
  const name = encoder.encode(entry);
  const sources = Object.entries(files).map(([path, source]) => [
    encoder.encode(path),
    encoder.encode(source),
  ]);
  const modules = nativeWasm.map(({ name, bytes }) => [
    encoder.encode(name),
    bytes,
  ]);
  const groups = [sources, modules];
  let length = 5 + name.length;
  for (const entries of groups) {
    length += 4;
    for (const [path, data] of entries) length += 8 + path.length + data.length;
  }
  const bytes = new Uint8Array(length);
  const view = new DataView(bytes.buffer);
  bytes[0] = version;
  let offset = 1;
  function word(value) {
    view.setUint32(offset, value, true);
    offset += 4;
  }
  function field(value) {
    word(value.length);
    bytes.set(value, offset);
    offset += value.length;
  }
  field(name);
  for (const entries of groups) {
    word(entries.length);
    for (const [path, data] of entries) {
      field(path);
      field(data);
    }
  }
  return bytes;
}

export function compilerFor(instance) {
  const {
    memory,
    rinzu_source,
    rinzu_compile,
    rinzu_check_syntax,
    rinzu_result,
  } = instance.exports;
  function request(project, run, nativeWasm = []) {
    if (typeof project === "string")
      project = { entry: "main.rinzu", files: { "main.rinzu": project } };
    const input = encodeProject(project, nativeWasm);
    const start = rinzu_source(input.length) >>> 0;
    new Uint8Array(memory.buffer, start, input.length).set(input);

    const length = run() >>> 0;
    const result = rinzu_result() >>> 0;
    // Compilation can grow memory. Keep a copy so later calls cannot change this program.
    const reader = new Reader(
      new Uint8Array(memory.buffer, result, length).slice(),
    );
    if (reader.byte() !== version) {
      throw new Error("Unsupported Rinzu IR format");
    }
    const kind = reader.byte();
    if (kind === 1) {
      const diagnostics = reader.items(() => ({
        file: reader.text(),
        line: reader.word(),
        column: reader.word(),
        code: reader.text(),
        message: reader.text(),
        range: reader.byte()
          ? {
              start: { line: reader.word(), character: reader.word() },
              end: { line: reader.word(), character: reader.word() },
            }
          : null,
      }));
      return { diagnostics };
    }
    if (kind !== 0) {
      throw new Error("Unknown Rinzu compiler response");
    }
    const entry = reader.word();
    const layouts = readLayouts(reader);
    const native = readNativeBindings(reader, nativeWasm);
    const functions = reader.items(() => {
      const entry = reader.word();
      const isAsync = reader.byte() === 1;
      const failure = reader.word();
      const blocks = new Map(
        reader.items(() => [
          reader.word(),
          {
            catchInCleanup: reader.byte() === 1,
            terminator: reader.word(),
            bytes: reader.field(),
          },
        ]),
      );
      return { entry, isAsync, failure, blocks };
    });
    return { program: { entry, functions, layouts, native } };
  }
  return {
    compile: (project) => request(project, rinzu_compile, project.nativeWasm),
    checkSyntax: (project) => request(project, rinzu_check_syntax).diagnostics,
  };
}

export async function loadCompiler(
  url = new URL("../rinzu_compiler_wasm.wasm", import.meta.url),
) {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(
      "Could not load Rinzu compiler (HTTP " + response.status + ")",
    );
  }
  const { instance } = await WebAssembly.instantiate(
    await response.arrayBuffer(),
  );
  return compilerFor(instance);
}
