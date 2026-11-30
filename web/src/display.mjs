import { kind, layout } from "./wire.mjs";
import { displayScalar } from "./values.mjs";

export function readLayouts(reader) {
  const fields = () => reader.items(() => [reader.text(), reader.word()]);
  return reader.items(() => {
    const tag = reader.byte();
    switch (tag) {
      case layout.list:
        return { tag, element: reader.word() };
      case layout.map:
        return { tag, key: reader.word(), value: reader.word() };
      case layout.record:
        return { tag, name: reader.text(), fields: fields() };
      case layout.enum:
        return {
          tag,
          name: reader.text(),
          variants: reader.items(() => [reader.text(), fields()]),
        };
      case layout.marker:
        return { tag, text: reader.text() };
      default:
        return { tag };
    }
  });
}

function quote(text) {
  const escaped = text.replace(/["\\\x00-\x1f\x7f]/g, (character) => {
    if (character === "\n") return "\\n";
    if (character === "\r") return "\\r";
    if (character === "\t") return "\\t";
    if (character === '"' || character === "\\") return "\\" + character;
    return "\\u{" + character.charCodeAt(0).toString(16).padStart(2, "0") + "}";
  });
  return '"' + escaped + '"';
}

const encoder = new TextEncoder();

function compareBytes(left, right) {
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.length - right.length;
}

export function display(layouts, type, value, nested = false) {
  const output = [];
  const pending = [{ type, value, nested }];

  function group(open, close, fields) {
    output.push(open);
    pending.push(close);
    for (let i = fields.length - 1; i >= 0; i--) {
      const [prefix, type, value] = fields[i];
      if (i < fields.length - 1) pending.push(", ");
      pending.push({ type, value, nested: true });
      if (prefix) pending.push(prefix);
    }
  }

  while (pending.length) {
    const task = pending.pop();
    if (typeof task === "string") {
      output.push(task);
      continue;
    }
    const format = layouts[task.type];
    const value = task.value;
    switch (format.tag) {
      case layout.list:
        group(
          "[",
          "]",
          value.map((item) => ["", format.element, item]),
        );
        break;
      case layout.map: {
        const entries = value.entries.map(([key, item]) => {
          const text = display(layouts, format.key, key, true);
          return {
            field: [text + ": ", format.value, item],
            bytes: encoder.encode(text),
          };
        });
        entries.sort((a, b) => compareBytes(a.bytes, b.bytes));
        group(
          "{",
          "}",
          entries.map(({ field }) => field),
        );
        break;
      }
      case layout.record: {
        const { name, fields } = format;
        group(
          name ? name + "(" : "{",
          name ? ")" : "}",
          fields.map(([field, type], i) => [
            field + (name ? ": " : "="),
            type,
            value.fields[i],
          ]),
        );
        break;
      }
      case layout.enum: {
        const [variant, fields] = format.variants[value.variant];
        const name = format.name + "." + variant;
        if (fields.length) {
          group(
            name + "(",
            ")",
            fields.map(([field, type], i) => [
              field + ": ",
              type,
              value.fields[i],
            ]),
          );
        } else {
          output.push(name);
        }
        break;
      }
      case layout.error:
        output.push("Error(message: " + quote(value.fields[1]) + ")");
        break;
      case layout.marker:
        output.push(format.text);
        break;
      case kind.string:
        output.push(task.nested ? quote(value) : value);
        break;
      default:
        output.push(displayScalar(format.tag, value));
        break;
    }
  }
  return output.join("");
}
