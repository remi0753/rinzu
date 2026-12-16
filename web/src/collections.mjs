import { createError, option, some } from "./errors.mjs";
import { collectionOp } from "./wire.mjs";

// Key is checked by the compiler. A length-prefixed encoding keeps structural
// keys distinct and gives the built-in Map a single string to hash.
function keyId(key) {
  const parts = [];
  const pending = [key];
  while (pending.length) {
    const value = pending.pop();
    switch (typeof value) {
      case "string":
        parts.push("s", value.length, ":", value);
        break;
      case "bigint":
        parts.push("i", value, ";");
        break;
      case "boolean":
        parts.push(value ? "t" : "f");
        break;
      default:
        if (value instanceof Uint8Array) {
          parts.push("b", value.length, ":");
          for (const byte of value) parts.push(String.fromCharCode(byte));
        } else {
          parts.push("r", value.variant, "/", value.fields.length, ":");
          for (let index = value.fields.length - 1; index >= 0; index--) {
            pending.push(value.fields[index]);
          }
        }
        break;
    }
  }
  return parts.join("");
}

export class RinzuMap {
  constructor() {
    this.entries = [];
    this.index = new Map();
    this.mutable = false;
  }

  static literal(values) {
    const map = new RinzuMap();
    for (let i = 0; i < values.length; i += 2)
      map.put(values[i], values[i + 1]);
    return map;
  }

  put(key, value) {
    const id = keyId(key);
    const position = this.index.get(id);
    if (position === undefined) {
      this.index.set(id, this.entries.length);
      this.entries.push([key, value]);
    } else {
      this.entries[position] = [this.entries[position][0], value];
    }
  }

  insert(key, value, buffer) {
    const result = buffer && this.mutable ? this : new RinzuMap();
    if (result !== this) {
      result.entries = this.entries.slice();
      result.index = new Map(this.index);
    }
    result.mutable = buffer;
    result.put(key, value);
    return result;
  }

  remove(key) {
    const position = this.index.get(keyId(key));
    if (position === undefined) return this;
    const result = new RinzuMap();
    for (const [i, pair] of this.entries.entries()) {
      if (i !== position) result.put(...pair);
    }
    return result;
  }
}

class ListBuffer {
  constructor(values) {
    this.values = values.slice();
  }
}

export function collection(operation, [source, argument, value]) {
  switch (operation) {
    case collectionOp.mapLength:
      return BigInt(source.entries.length);
    case collectionOp.mapContainsKey:
      return source.index.has(keyId(argument));
    case collectionOp.mapGet: {
      const position = source.index.get(keyId(argument));
      return position === undefined
        ? option()
        : some(source.entries[position][1]);
    }
    case collectionOp.mapInsert:
      return source.insert(argument, value, false);
    case collectionOp.mapRemove:
      return source.remove(argument);
    case collectionOp.mapKeys:
      return source.entries.map(([key]) => key);
    case collectionOp.mapEntries:
      return source.entries.map((pair) => ({ fields: pair.slice() }));
    case collectionOp.mapBufferInsert:
      return source.insert(argument, value, true);
    case collectionOp.mapBufferIncrement: {
      // The first increment promotes the empty literal to a private buffer.
      if (!source.mutable) return source.insert(argument, 1n, true);
      const id = keyId(argument);
      const position = source.index.get(id);
      if (position === undefined) {
        source.index.set(id, source.entries.length);
        source.entries.push([argument, 1n]);
      } else {
        source.entries[position][1] += 1n;
      }
      return source;
    }
    case collectionOp.mapBufferIndex:
      return BigInt(source.index.get(keyId(argument)) ?? -1);
    case collectionOp.listAt: {
      if (argument < 0n || argument >= BigInt(source.length))
        throw createError(1n, "list index out of range");
      return source[Number(argument)];
    }
    case collectionOp.listSorted:
      return source.slice().sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    case collectionOp.listSlice: {
      const start = argument > 0n ? Number(argument) : 0;
      const end = value > 0n ? Number(value) : 0;
      return !start && end >= source.length ? source : source.slice(start, end);
    }
    case collectionOp.listIndex:
    case collectionOp.listCount: {
      const search = operation === collectionOp.listIndex;
      const primitive = typeof argument !== "object";
      if (search && primitive) return BigInt(source.indexOf(argument));
      let count = 0;
      for (let i = 0; i < source.length; i++) {
        if (primitive ? source[i] === argument : equal(source[i], argument)) {
          if (search) return BigInt(i);
          count++;
        }
      }
      return search ? -1n : BigInt(count);
    }
    case collectionOp.listGet:
      return argument < 0n || argument >= source.length
        ? option()
        : some(source[Number(argument)]);
    case collectionOp.listAppend:
      return [...source, argument];
    case collectionOp.listSet:
    case collectionOp.listRemove: {
      if (argument < 0n || argument >= source.length) return option();
      const result = source.slice();
      if (operation === collectionOp.listSet) result[Number(argument)] = value;
      else result.splice(Number(argument), 1);
      return some(result);
    }
    case collectionOp.listConcatAll:
      return source.flat();
    case collectionOp.listBufferReserve:
      return new ListBuffer(source);
    case collectionOp.listBufferAppend: {
      const buffer =
        source instanceof ListBuffer ? source : new ListBuffer(source);
      buffer.values.push(argument);
      return buffer;
    }
    case collectionOp.finish:
      if (source instanceof ListBuffer) return source.values.slice();
      if (source instanceof RinzuMap) source.mutable = false;
      return source;
    default:
      throw new Error("Unknown Rinzu collection operation");
  }
}

export function equal(left, right) {
  const pending = [[left, right]];
  while (pending.length) {
    let [left, right] = pending.pop();
    if (typeof left !== "object") {
      if (left !== right) return false;
      continue;
    }
    if (left instanceof RinzuMap) {
      if (left.entries.length !== right.entries.length) return false;
      for (const [id, index] of left.index) {
        const other = right.index.get(id);
        if (other === undefined) return false;
        pending.push([left.entries[index][1], right.entries[other][1]]);
      }
      continue;
    }
    if (left instanceof Uint8Array) {
      if (
        left.length !== right.length ||
        !left.every((byte, i) => byte === right[i])
      )
        return false;
      continue;
    }
    if (!Array.isArray(left)) {
      if (left.variant !== right.variant) return false;
      [left, right] = [left.fields, right.fields];
    }
    if (left.length !== right.length) return false;
    for (let index = 0; index < left.length; index++) {
      pending.push([left[index], right[index]]);
    }
  }
  return true;
}
