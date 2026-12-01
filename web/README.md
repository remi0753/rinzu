# Rinzu browser playground

Write and run Rinzu in a browser workspace with a Monaco editor, a file list,
and a read-only output panel. Open **Docs** to read the language guide beside
your code.

## Run locally

With Rustup, Node.js 20 or later, npm, and Python 3 installed, run the launcher
from the repository root.

```sh
sh web/serve.sh
```

The launcher builds the Wasm compiler with the toolchain selected by
`rust-toolchain.toml`, bundles the editor and documentation, and serves
`target/playground` over HTTP. If you set `CARGO_TARGET_DIR`, the launcher uses
its `playground` subdirectory. Dependencies come from npm at build time.

Open [the local playground](http://127.0.0.1:8080) and press **Run**. The
sample writes `Hello, World!` from `greeting.rinzu` and `42` from the
preloaded `math.wasm` to **Output**. Use **Ctrl+Enter** (**⌘+Enter** on macOS)
to run from the editor and **Stop** to interrupt a run. **Ctrl+C** in the
terminal stops the local HTTP server.

## Build for static hosting

```sh
sh web/serve.sh --build-only
```

Upload the contents of `target/playground` to an HTTP or HTTPS static host
and preserve its directory structure. The editor, grammar, documentation,
fonts, workers, and Wasm compiler are served from that directory. Compilation
and execution use a browser Worker.

## Edit a workspace

The entry file is `main.rinzu`. It uses `import greeting;` to call the function
exported by `greeting.rinzu`.

```rinzu
fn message(name: String) -> String {
    return f"Hello, {name}!";
}

export message;
```

Choose **New file** in the file list and enter a path such as
`math/totals.rinzu`. Define and export symbols in that file, then import them
in `main.rinzu` with `import math.totals;` or
`import "math/totals.rinzu" as totals;`. Relative paths are resolved from
the importing file.

Each file has its own Monaco model and undo history. The workspace lives in
the current tab's memory and resets on reload. **Run** compiles a snapshot of
all its source files. Select a compiler diagnostic in **Output** to open the
corresponding source location.

## Attach Native Wasm files

Use the folder icon under **Native Wasm** at the bottom of the **Files**
sidebar to select one or more `.wasm` files. Selecting a file with the same
name replaces the previous selection. Remove a file from the list to exclude
it from the next **Run**. The question-mark icon opens **Native Wasm help**.

The files stay in the current tab. **Run** resolves each `native` symbol to a
unique export across the selected files, as with repeated `--native-wasm`
options. The compiler checks the module and the declaration's ABI before the
browser executes the program.

The preloaded `math.wasm` is the binary form of this WAT.

```wat
(module
  (func (export "add_i64") (param i64 i64) (result i64)
    local.get 0
    local.get 1
    i64.add))
```

The initial `main.rinzu` declares and calls its `add_i64` export.

```rinzu
import greeting;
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
```

Each call gets a fresh instance in the execution Worker. Native declarations
use scalar arguments and a scalar or `Unit` result. Use linked Core Wasm files
with zero imports and no start section. Traps appear in **Output**, and **Stop**
terminates the Worker running a long call.

## Supported programs

- Synchronous and asynchronous functions, parameters, return values, recursion,
  closures, `Future<T>`, and `await`.
- `spawn` of synchronous WorkerSafe functions with Transferable arguments and results.
- Synchronous scalar native calls to uploaded Core Wasm modules.
- Scalar values, fixed bytes, numeric operations and conversions, and formatted strings.
- `if`, `while`, iteration over a List, and enum `switch`.
- Record construction and updates, class construction and mutation, and enum payloads.
- List and Map operations, structural equality, and typed output through
  `rinzu.stdio.write` and `writeLine`.
- `throw`, typed and catch-all `catch`, `rethrow`, `try all`, `finally`,
  Error source and cause, and `panic`.
- `rinzu.timer.sleep`, `rinzu.future.isReady`, `cancel`, `timeout`, and
  `rinzu.shutdown.request`.
- Portable built-in imports of `rinzu.bytes`, `rinzu.core`, `rinzu.error`,
  `rinzu.future`, `rinzu.list`, `rinzu.map`, `rinzu.shutdown`, `rinzu.stdio`,
  `rinzu.string`, and `rinzu.timer`. The error helpers cover creation, code,
  message, and cause. The string and bytes modules provide length operations.

`supplant`, native object files, and disk-installed SDKs remain outside the browser
runtime. The compiler reports source diagnostics for unsupported imports and
operations.

## Spawn a Worker function

```rinzu
import rinzu.stdio;

fn twice(value: Int) -> Int {
    return value * 2;
}

async fn main() {
    let result = await spawn twice(21);
    try {
        rinzu.stdio.writeLine(result);
    }
    catch errors {
        panic("output failed");
    }
}
```

The playground schedules Worker jobs cooperatively inside its browser execution
worker. Arguments and successful results are copied at the Rinzu Worker boundary.

## Source layout

`index.html`, `src/playground.css`, and `src/app.mjs` provide the interface
and output. `src/editor.mjs` uses the VS Code extension's TextMate grammar
and editing configuration. `build.mjs` renders the repository's Markdown
documentation for the browser. A browser Worker in `src/worker.mjs` keeps
compilation and execution off the UI thread.
`src/compiler.mjs` reads the versioned binary IR from the
[Wasm compiler](../crates/compiler-wasm), which uses the standard Rinzu parser,
type checker, and IR verifier. `src/runtime.mjs` executes the reachable IR
functions. The cleanup state and cooperative task scheduler live in
`src/failure.mjs` and `src/tasks.mjs`.

## Verification

Check the built compiler and measure the static files with the server stopped.

```sh
node web/tests/playground.mjs target/playground/rinzu_compiler_wasm.wasm
wc -c target/playground/index.html target/playground/src/*.mjs target/playground/*.wasm
gzip -n -9 -c target/playground/rinzu_compiler_wasm.wasm | wc -c
```
