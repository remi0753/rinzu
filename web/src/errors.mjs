// Option and record shapes match the enum tags and field order of verified IR.
export function option(value) {
  return value === undefined ? { variant: 0, fields: [] } : some(value);
}

export function some(value) {
  return { variant: 1, fields: [value] };
}

export function readLocation(reader) {
  const file = reader.text();
  if (!file) return option();
  const line = BigInt(reader.word());
  const column = BigInt(reader.word());
  return option({ fields: [file, line, column] });
}

export function createError(code, message, source = option(), hostCause) {
  return {
    identity: "",
    code,
    fields: ["Error", message, source, option()],
    hostCause,
  };
}

export function matchErrors(errors, types, rest) {
  const lengthMatches = rest
    ? errors.length >= types.length
    : errors.length === types.length;
  return (
    errors.length > 0 &&
    lengthMatches &&
    types.every((type, index) => !type || errors[index].identity === type)
  );
}
