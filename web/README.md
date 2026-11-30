# Rinzu browser playground

## Run locally

With Rustup and Python 3 installed, run the launcher from the repository root.

```sh
sh web/serve.sh
```

The launcher builds the Wasm compiler with the toolchain selected by
`rust-toolchain.toml`, copies the static files to `target/playground`, and
serves them over HTTP. If you set `CARGO_TARGET_DIR`, the launcher uses
its `playground` subdirectory.

Open [the local playground](http://127.0.0.1:8080) and press **Run**. The sample
writes `Hello, World!` to the page and browser console. Press **Stop** to
interrupt a run. Press **Ctrl+C** in the terminal to stop the HTTP server.

Chrome requires HTTP or HTTPS to load the playground's JavaScript modules,
Worker, and Wasm compiler. Opening `web/index.html` directly shows the launch
instructions. Compilation and execution run in the browser.

To publish the playground, upload the contents of `target/playground` to a
static host, preserving the `src/` directory.

## Edit a workspace

The entry file is `main.rinzu`. To add a module, enter a path such as
`math/totals.rinzu` and select **Add file**. Define and export symbols in that
file. Switch to `main.rinzu` to import them with `import math.totals;` or
`import "math/totals.rinzu" as totals;`. Relative paths are resolved from the
importing file. Select **Run** to compile the workspace snapshot. Diagnostics
show the path and position of the affected source.

## Supported programs

- Synchronous and asynchronous functions, parameters, return values, recursion,
  closures, `Future<T>`, and `await`.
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

Rinzu Workers and `spawn`, `supplant`, native bindings, and disk-installed SDKs
remain outside the browser runtime. The compiler reports source diagnostics for
unsupported imports and operations.

## Source layout

`index.html` and `src/app.mjs` contain the editor and output UI. A browser
Worker in `src/worker.mjs` keeps compilation and execution off the UI thread.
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
