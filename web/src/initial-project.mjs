// (module (func (export "add_i64") (param i64 i64) (result i64)
//   local.get 0 local.get 1 i64.add))
const mathWasm = Uint8Array.from(
  atob("AGFzbQEAAAABBwFgAn5+AX4DAgEABwsBB2FkZF9pNjQAAAoJAQcAIAAgAXwL"),
  (byte) => byte.charCodeAt(0),
);

export const initialProject = {
  entry: "main.rinzu",
  files: {
    "main.rinzu": `import greeting;
import rinzu.stdio;

native {
    fn add(left: Int, right: Int) -> Int symbol "add_i64";
}

fn main() {
    try {
        rinzu.stdio.writeLine(greeting.message("World"));
        rinzu.stdio.writeLine(add(20, 22));
    }
    catch errors {
        panic("output failed");
    }
}
`,
    "greeting.rinzu": `fn message(name: String) -> String {
    return f"Hello, {name}!";
}

export message;
`,
  },
  nativeWasm: [{ name: "math.wasm", bytes: mathWasm }],
};
