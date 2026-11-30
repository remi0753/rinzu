import { RinzuMap } from "./collections.mjs";

// The type checker has already verified Transferable for this value's type.
// Copy the graph iteratively to keep the transferred references independent.
export function snapshotTransferable(value) {
  const copies = new Map();
  const pending = [];

  function copy(source) {
    if (typeof source !== "object") return source;
    if (copies.has(source)) return copies.get(source);

    let target;
    if (source instanceof Uint8Array) {
      target = source.slice();
      copies.set(source, target);
      return target;
    }
    if (source instanceof RinzuMap) target = new RinzuMap();
    else if (Array.isArray(source)) target = [];
    else if (Array.isArray(source?.fields))
      target = { variant: source.variant, fields: [] };
    else
      throw new Error(
        "Cannot transfer this value across a Rinzu Worker boundary",
      );

    copies.set(source, target);
    pending.push([source, target]);
    return target;
  }

  const result = copy(value);
  while (pending.length) {
    const [source, target] = pending.pop();
    if (source instanceof RinzuMap) {
      target.index = new Map(source.index);
      target.entries = source.entries.map(([key, item]) => [
        copy(key),
        copy(item),
      ]);
    } else if (Array.isArray(source)) {
      for (const item of source) target.push(copy(item));
    } else {
      target.fields = source.fields.map(copy);
    }
  }
  return result;
}
