const entry = "main.rinzu";

// (module (func (export "add_i64") (param i64 i64) (result i64)
//   local.get 0 local.get 1 i64.add))
const mathWasm = Uint8Array.from(
  atob("AGFzbQEAAAABBwFgAn5+AX4DAgEABwsBB2FkZF9pNjQAAAoJAQcAIAAgAXwL"),
  (byte) => byte.charCodeAt(0),
);

export const examples = [
  {
    id: "hello",
    title: "Hello World",
    entry,
    files: {
      [entry]: `import rinzu.stdio as io;

fn main() {
    try {
        io.writeLine("Hello, World!");
    }
    catch errors {
        panic("output failed");
    }
}
`,
    },
  },
  {
    id: "modules",
    title: "Modules",
    entry,
    files: {
      [entry]: `import greeting as greet;
import rinzu.stdio as io;

fn main() {
    try {
        io.writeLine(greet.message("Rinzu"));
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
  },
  {
    id: "errors",
    title: "Typed Errors",
    entry,
    files: {
      [entry]: `import rinzu.stdio as io;

error InvalidCount {
    payload: Int
}

fn main() {
    try {
        try {
            throw InvalidCount(message: "count must be nonnegative", payload: -1);
        }
        catch [problem: InvalidCount] {
            io.writeLine(f"{problem.message} ({problem.payload})");
        }
    }
    catch errors {
        panic("output failed");
    }
}
`,
    },
  },
  {
    id: "try-all",
    title: "Try All & Finally",
    entry,
    files: {
      [entry]: `import rinzu.stdio as io;

error Rejected {}

fn main() {
    try {
        try all {
            throw Rejected(message: "first");
            throw Rejected(message: "second");
            io.writeLine("continued");
        }
        catch problems {
            io.writeLine(problems);
        }
        finally {
            io.writeLine("cleanup");
        }
    }
    catch errors {
        panic("output failed");
    }
}
`,
    },
  },
  {
    id: "worker",
    title: "Async & Worker",
    entry,
    files: {
      [entry]: `import rinzu.stdio as io;

fn sum(values: List<Int>) -> Int {
    var total = 0;
    for value in values {
        total = total + value;
    }
    return total;
}

async fn main() {
    let pending: Future<Int> = spawn sum([10, 20, 12]);
    let total = await pending;
    try {
        io.writeLine(total);
    }
    catch errors {
        panic("output failed");
    }
}
`,
    },
  },
  {
    id: "native-wasm",
    title: "Native Wasm",
    entry,
    files: {
      [entry]: `import rinzu.stdio as io;

native {
    fn add(left: Int, right: Int) -> Int symbol "add_i64";
}

fn main() {
    try {
        io.writeLine(add(20, 22));
    }
    catch errors {
        panic("output failed");
    }
}
`,
    },
    nativeWasm: [{ name: "math.wasm", bytes: mathWasm }],
  },
];
