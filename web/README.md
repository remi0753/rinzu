# Rinzu browser playground

Write and run Rinzu in a browser workspace with a Monaco editor, a file list,
and a read-only output panel. Open **Docs** to read the language guide beside
your code.

[Open the hosted playground](https://remi0753.github.io/rinzu/).

## Execution in the browser

**Run** compiles and executes Rinzu in a browser Worker. The loaded Worker
can run code offline. **Stop** replaces the Worker and reloads the compiler
assets. **Docs** loads the documentation when you first open it. Rinzu source
files, attached Wasm files, and program output stay in the browser tab.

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
**Hello World** example writes `Hello, World!` to **Output**. Use
**Ctrl+Enter** (**⌘+Enter** on macOS) to run from the editor and **Stop** to
interrupt a run. **Ctrl+C** in the terminal stops the local HTTP server.

Use **Examples** to switch the editor, source files, and Native Wasm
attachments together. Press **Run** to execute the selected example.
Edits and attachments stay with their example in the current tab. Reloading
the page starts a fresh **Hello World** workspace.

## Build for static hosting

```sh
sh web/serve.sh --build-only
```

Upload the contents of `target/playground` to an HTTP or HTTPS static host
and preserve its directory structure. The editor, grammar, documentation,
fonts, workers, and Wasm compiler are served from that directory.

## Publish on GitHub Pages

In the repository's **Settings → Pages**, select **GitHub Actions** as the
publishing source. The **Publish playground** workflow builds and verifies the
static site on every push to `main`. You can also run it manually against `main`
from the **Actions** tab. [GitHub Pages publishing settings](https://docs.github.com/en/pages/getting-started-with-github-pages/configuring-a-publishing-source-for-your-github-pages-site#publishing-with-a-custom-github-actions-workflow)

After deployment, open the project site at [remi0753.github.io/rinzu](https://remi0753.github.io/rinzu/).

## Edit a workspace

The entry file is `main.rinzu`. In **Modules**, it uses
`import greeting as greet;` to call `greet.message` from `greeting.rinzu`.
The samples use `import rinzu.stdio as io;` so they can write
`io.writeLine` in place of `rinzu.stdio.writeLine`.

```rinzu
fn message(name: String) -> String {
    return f"Hello, {name}!";
}

export message;
```

Choose **New file** in the file list and enter a path such as
`math/totals.rinzu`. Define and export symbols in that file, then import them
in `main.rinzu` with `import math.totals as totals;` or
`import "math/totals.rinzu" as totals;`. Relative paths are resolved from
the importing file.

Each file has its own Monaco model and undo history. The workspace lives in
the current tab's memory and resets on reload. The editor underlines syntax
errors as you edit, including in files that the entry file does not import.
Hover over an underline to read the error. **Run** compiles the entry file
and its imports. Select a compiler diagnostic in **Output** to open the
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

The **Native Wasm** example comes with `math.wasm`, the binary form of this WAT.

```wat
(module
  (func (export "add_i64") (param i64 i64) (result i64)
    local.get 0
    local.get 1
    i64.add))
```

The example declares and calls its `add_i64` export.

```rinzu
import rinzu.stdio as io;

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
  `rinzu.future`, `rinzu.list`, `rinzu.map`, `rinzu.number`, `rinzu.shutdown`, `rinzu.stdio`,
  `rinzu.string`, and `rinzu.timer`. The error helpers cover creation, code,
  message, and cause. Alongside byte and scalar lengths, the playground supports
  String predicates, ASCII case conversion and trimming, `join`, `count`,
  `afterLast`, `repeat`, and
  `rinzu.number.tryParseInt`.

`supplant`, native object files, and disk-installed SDKs remain outside the browser
runtime. The compiler reports source diagnostics for unsupported imports and
operations.

## Spawn a Worker function

```rinzu
import rinzu.stdio as io;

fn twice(value: Int) -> Int {
    return value * 2;
}

async fn main() {
    let result = await spawn twice(21);
    try {
        io.writeLine(result);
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
and editing configuration. `src/examples.mjs` defines the example workspaces.
`build.mjs` renders the repository's Markdown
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
