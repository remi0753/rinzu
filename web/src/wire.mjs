// Keep these tags in sync with crates/compiler-wasm/src/wire.rs.
export const version = 7;
export const none = 0xffffffff;
export const op = Object.freeze({
  string: 0,
  unit: 1,
  bool: 2,
  integer: 3,
  float: 4,
  bytes: 5,
  bytesPad: 6,
  loadLocal: 7,
  storeLocal: 8,
  parameter: 9,
  call: 10,
  negate: 11,
  not: 12,
  arithmetic: 13,
  compare: 14,
  convert: 15,
  format: 16,
  stdout: 17,
  catchErrors: 18,
  panic: 19,
  construct: 20,
  field: 21,
  storeField: 22,
  updateField: 23,
  list: 24,
  listElement: 25,
  length: 26,
  goto: 27,
  branch: 28,
  switch: 29,
  return: 30,
  fail: 31,
  unreachable: 32,
  namedError: 33,
  createError: 34,
  errorCode: 35,
  alias: 36,
  errorIs: 37,
  errorMatch: 38,
  errorIndex: 39,
  errorRest: 40,
  throw: 41,
  rethrow: 42,
  map: 43,
  collection: 44,
  routes: 45,
  beginCleanup: 46,
  enterErrorGroup: 47,
  recordError: 48,
  finishErrorGroup: 49,
  groupOutcome: 50,
  declareLocal: 51,
  checkLocal: 52,
  poll: 53,
  await: 54,
  timer: 55,
  taskControl: 56,
  spawn: 57,
  nativeWasmCall: 58,
  text: 59,
});

// Keep the scalar tags in sync with wire/instructions.rs.
export const kind = Object.freeze({
  i8: 0,
  i16: 1,
  i32: 2,
  i64: 3,
  u8: 4,
  u16: 5,
  u32: 6,
  u64: 7,
  f32: 8,
  f64: 9,
  bool: 10,
  unit: 11,
  string: 12,
  bytes: 13,
});

// Aggregate descriptors follow the scalar kinds.
export const layout = Object.freeze({
  list: 14,
  map: 15,
  record: 16,
  enum: 17,
  error: 18,
  marker: 19,
});

// These are the matching DataOperation tags from rinzu-abi.
export const textOp = Object.freeze({
  isEmpty: 99,
  contains: 100,
  startsWith: 101,
  endsWith: 102,
  containsAny: 103,
  allIn: 104,
  lowerAscii: 105,
  upperAscii: 106,
  trimAscii: 107,
  join: 108,
  tryParseInt: 109,
  count: 114,
  afterLast: 115,
  repeat: 116,
  utf16Length: 119,
  utf8OffsetAtUtf16: 120,
  compare: 121,
  stripPrefix: 122,
  formatHex: 123,
});

export const collectionOp = Object.freeze({
  listGet: 1,
  listAppend: 2,
  listSet: 3,
  listRemove: 4,
  mapLength: 5,
  mapGet: 6,
  mapInsert: 7,
  mapRemove: 8,
  mapKeys: 9,
  listConcatAll: 62,
  mapEntries: 63,
  listBufferReserve: 64,
  listBufferAppend: 65,
  mapBufferInsert: 66,
  mapBufferIndex: 67,
  finish: 68,
  mapBufferIncrement: 110,
  listIndex: 111,
  listCount: 112,
  mapContainsKey: 113,
  listSlice: 117,
  listSorted: 131,
  listAt: 135,
});

// Matches the compiler's TaskControlKind enumeration.
export const taskControl = Object.freeze({
  ready: 0,
  cancel: 1,
  timeout: 2,
  shutdown: 3,
  exitStatus: 4,
});

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export class Reader {
  constructor(bytes) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.offset = 0;
  }

  byte() {
    return this.view.getUint8(this.offset++);
  }

  word() {
    const value = this.view.getUint32(this.offset, true);
    this.offset += 4;
    return value;
  }

  integer(unsigned) {
    const value = unsigned
      ? this.view.getBigUint64(this.offset, true)
      : this.view.getBigInt64(this.offset, true);
    this.offset += 8;
    return value;
  }

  float() {
    const value = this.view.getFloat64(this.offset, true);
    this.offset += 8;
    return value;
  }

  field() {
    const length = this.word();
    const end = this.offset + length;
    if (end > this.bytes.length) {
      throw new Error("Truncated Rinzu IR field");
    }
    const field = this.bytes.subarray(this.offset, end);
    this.offset = end;
    return field;
  }

  text() {
    return decoder.decode(this.field());
  }

  items(read) {
    const length = this.word();
    const items = [];
    for (let index = 0; index < length; index++) {
      items.push(read());
    }
    return items;
  }
}
