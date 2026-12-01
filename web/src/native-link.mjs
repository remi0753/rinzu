import { convert } from "./values.mjs";
import { kind } from "./wire.mjs";

function boundedImage(bytes, sections) {
  if (!sections.length) return bytes;
  const length = sections.reduce(
    (size, { start, end, replacement }) =>
      size + replacement.length - (end - start),
    bytes.length,
  );
  const image = new Uint8Array(length);
  let from = 0;
  let to = 0;
  for (const { start, end, replacement } of sections) {
    image.set(bytes.subarray(from, start), to);
    to += start - from;
    image.set(replacement, to);
    to += replacement.length;
    from = end;
  }
  image.set(bytes.subarray(from), to);
  return image;
}

export function readNativeBindings(reader, uploads) {
  const boundedSections = reader.items(() =>
    reader.items(() => ({
      start: reader.word(),
      end: reader.word(),
      replacement: reader.field(),
    })),
  );
  const modules = new Map();
  return reader.items(() => {
    const index = reader.word();
    const symbol = reader.text();
    const parameters = reader.items(() => reader.byte());
    const result = reader.byte();
    const { name, bytes } = uploads[index];
    if (!modules.has(index)) {
      try {
        modules.set(
          index,
          new WebAssembly.Module(boundedImage(bytes, boundedSections[index])),
        );
      } catch (error) {
        throw new Error(`Wasm ${name}: ${error.message}`, { cause: error });
      }
    }
    return { module: modules.get(index), name, symbol, parameters, result };
  });
}

function fromWasm(type, value) {
  switch (type) {
    case kind.unit:
    case kind.i64:
    case kind.f32:
    case kind.f64:
      return value;
    case kind.u64:
      return BigInt.asUintN(64, value);
    case kind.u32:
      return BigInt(value >>> 0);
    case kind.bool:
      if (value === 0 || value === 1) return value === 1;
      throw new Error("result is out of range for Bool");
    default: {
      const integer = convert(type, value);
      if (integer !== undefined) return integer;
      throw new Error("result is out of range for its declared integer type");
    }
  }
}

export function invokeNative(
  { module, name, symbol, parameters, result },
  args,
) {
  try {
    const instance = new WebAssembly.Instance(module);
    const operands = args.map((value, index) => {
      const type = parameters[index];
      return type === kind.i64 || type === kind.u64 ? value : Number(value);
    });
    return fromWasm(result, instance.exports[symbol](...operands));
  } catch (error) {
    throw new Error(`Wasm ${name} export ${symbol}: ${error.message}`, {
      cause: error,
    });
  }
}
