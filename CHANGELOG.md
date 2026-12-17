# Changelog

## 0.7.0

Rinzu 0.7.0 adds Unicode text segmentation, numeric and binary helpers, mutable collections, and bounded file reads. It also speeds up compiler analysis and fixes an addressing problem in the Apple Silicon JIT. The source language remains `0.5`.

### Upgrade from 0.6.2

- Install the complete toolchain bundle for your target. Update exact `[toolchain]` pins to `0.7.0`, refresh existing `rinzu.lock` files with `rinzu lock`, and rebuild native SDK and AOT artifacts. [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)
- If your SDK uses the new standard APIs, set `toolchain = "0.7.0"` under `[requires]` so consumers with older toolchains get a compatibility diagnostic. [SDK version requirements](docs/packages/manifest.md#sdk-version-requirements)

### New and improved

- **Unicode and strings.** Use `rinzu.unicode` to decode UTF-8 incrementally, split text into grapheme clusters, and estimate display widths with Unicode 17.0.0 data. `rinzu.string` can convert UTF-16 positions to UTF-8 byte offsets. [Unicode SDK](docs/libraries/unicode.md) · [String operations](docs/libraries/core.md#string-queries-and-transformations)
- **Numbers and binary data.** `rinzu.int` and `rinzu.float` add range checks, clamping, and sums. Read and pack unsigned fields in either byte order, encode and decode Base64, and parse integers with `tryParseInt`. [Numeric operations](docs/libraries/core.md#numeric-operations) · [Binary fields](docs/libraries/core.md#binary-fields)
- **Collections and JSON.** `rinzu.collections` provides indexed `Slots<T>` and a bounded FIFO `Ring<T>`. Lists gain sorting, indexed mapping, filtering with `filterMap`, and frequency counts. Build JSON arrays directly from lists of integers or strings. [Collections](docs/libraries/collections.md) · [JSON](docs/libraries/json.md#inspect-and-build-values)
- **File I/O.** Use `readExact` to read a frame, `readToEnd` to enforce a byte limit, and `writeChunks` to write buffers larger than 64 KiB. All three leave the file open. [Read and write bytes](docs/libraries/io.md#read-and-write-bytes)
- **Compiler and JIT.** The compiler reuses generic type checks and reduces repeated work when tracking Errors and Futures. The generic specialization limit rises from 256 to 512 instances. The AArch64 JIT now uses full-width addresses when code and data are far apart in memory. [Generics](docs/language/generics.md) · [Future observation](docs/language/future-observation.md)
- **macOS applications.** Declare signed arm64 helper executables in `executableResources`. Both `rinzu bundle` and `rinzu bundle-verify` check each helper's permissions and signature. [Build a macOS application](docs/tooling/distribution.md#build-a-macos-application)
- **Browser playground.** Try string searches, ASCII case conversion, trimming, joining, and `rinzu.number.tryParseInt` in the browser. [Supported programs](web/README.md#supported-programs)

## 0.6.2

Rinzu 0.6.2 reduces native execution overhead on macOS arm64 and x86_64 Linux. The source language remains `0.5`.

### Upgrade from 0.6.1

- Update exact `[toolchain]` pins to `0.6.2`, refresh existing `rinzu.lock` files with `rinzu lock`, and rebuild native SDK and AOT artifacts. Install the complete toolchain bundle for your target. [Manifests and dependencies](docs/packages/manifest.md#sdk-version-requirements) · [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)

### New and improved

- **Native execution.** Synchronous AOT reduces GC safepoint overhead by reusing published root frames. Native loops reuse checked List and State accesses, keep typed floats and bounded integer indices in registers, and preserve registers across infrequent calls. [AOT builds](docs/tooling/distribution.md#build-an-executable)
- **Linux x86_64.** Linux uses the native managed-object and polling fast paths, plus SSE2 byte searches. Exact floating-point-to-integer conversions avoid a library call on baseline x86_64 and retain the existing Error behavior for invalid conversions. [Supported platforms](docs/reference/support.md#versions-and-targets) · [Core APIs](docs/libraries/core.md)
- **File I/O and byte slices.** Native file reads do less work, and native polls check Worker cancellation inline. The weak cache for short byte slices grows from 32 KiB to 128 KiB per Domain that allocates it. [File I/O](docs/libraries/io.md)

## 0.6.1

Rinzu 0.6.1 speeds up compilation and native execution, reports SDK compatibility problems earlier, and improves editor diagnostics. The source language remains `0.5`.

### Upgrade from 0.6.0

- Update exact `[toolchain]` pins to `0.6.1`, refresh existing `rinzu.lock` files with `rinzu lock`, and rebuild native SDK and AOT artifacts. Install the entire toolchain bundle for your target. [Manifests and dependencies](docs/packages/manifest.md#sdk-version-requirements) · [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)
- Use `rinzu modules sync` to restore pinned SDKs. Remove `rinzu modules relock` from scripts. Update consumers of documentation-only JSON test reports to read version 2 and its `entries` array. [Module dependencies](docs/packages/manifest.md#add-a-source-archive) · [Test reports](docs/tooling/testing.md#read-test-results)

### New and improved

- **Compiler and runtime performance.** Reuse Future observation analysis across call paths. Native code reuses validated field and collection access, optimizes bounded integer arithmetic and byte scans, and reduces work in garbage collection and loop polling. The I/O SDK snapshots only the bytes read. [Compiler diagnostics](docs/tooling/diagnostics.md) · [File I/O](docs/libraries/io.md)
- **SDK compatibility.** The compiler checks the minimum toolchain required by dependencies and validates published SDK dependency identities before compiling application code. [SDK version requirements](docs/packages/manifest.md#sdk-version-requirements)
- **Editor diagnostics.** Rinzu Source `0.3.1` and the browser playground underline syntax errors while editing. The VS Code extension resolves SDK and local imports in standalone files and checks helper files without `main`. [Editor guide](docs/tooling/editor.md) · [Playground guide](web/README.md)

## 0.6.0

Rinzu 0.6.0 adds precompiled SDK distribution, scalar Native Wasm providers, and a browser playground. The source language remains `0.5`.

### Upgrade from 0.5.0

- Update exact `[toolchain]` pins to `0.6.0`, refresh existing `rinzu.lock` files with `rinzu lock`, and rebuild native SDK and AOT artifacts. Install each toolchain bundle as a complete directory so the executable can find its matching runtime archive. [Manifests and dependencies](docs/packages/manifest.md#sdk-version-requirements) · [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)
- AOT builds link through Clang by default. Set `RINZU_AOT_LINKER=direct` to select the system linker directly. [Installation and environment](docs/getting-started/installation.md#prepare-the-toolchain)

### New and improved

- **SDK distribution.** `rinzu build --public` can publish checked native SDKs as target-specific archives. `rinzu toolchain-bundle --precompile-sdk` can include precompiled standard and official SDKs. [SDK archives](docs/packages/manifest.md#publish-an-sdk-archive) · [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)
- **Native Wasm.** Use linked Core Wasm in SDK manifests or pass it directly with `--native-wasm`. Scalar native declarations work with JIT and AOT on both supported hosts. The playground accepts Wasm attachments. [Native interoperability](docs/language/native-interop.md#call-a-wasm-export)
- **Browser playground.** Edit multiple Rinzu files in Monaco and run examples with a Wasm compiler and a browser Worker. The playground includes the language guide. [Playground guide](web/README.md)
- **Runtime and CLI.** Precompiled AOT and async JIT runtimes reduce repeated native compilation. The toolchain reuses build fingerprints and optimizes byte and managed collection operations. `rinzu help <command>` shows command-specific options and examples. [CLI reference](docs/tooling/cli.md)

## 0.5.0

Rinzu 0.5.0 adds file-based tests, speeds up repeated JIT and AOT builds, and tightens the rules for observing asynchronous Errors. The source language remains `0.5`.

### Upgrade from 0.4.0

- Move source `test_*` functions into `tests/*.test.rinzu` files with their own `main`. Call `rinzu.testing.runCase` or `runAsyncCase` for named cases. Run `rinzu test ./app/tests` in place of `rinzu test ./app --unit`. File-based JSON reports use schema version 2. [Testing guide](docs/tooling/testing.md)
- Update exact `[toolchain]` pins to `0.5.0`, refresh native build locks with `rinzu lock`, and rebuild generated SDK and AOT artifacts. [Manifests and dependencies](docs/packages/manifest.md#sdk-version-requirements)
- Review diagnostics for fallible Futures that can be dropped, overwritten, or delegated to a receiver that can be cancelled before observing them. Await the result or transfer responsibility through a checked path. [Future observation](docs/language/future-observation.md)

### New and improved

- **Test files and named cases.** Discover and filter individual test files, run a named case with `--case`, and include explicit `rinzu-test` documentation examples in the same run. Each file has its own worker process and timeout. [Testing guide](docs/tooling/testing.md)
- **JIT startup and AOT builds.** Reuse checked inputs and compiled code across runs, reuse AOT runtime objects across compatible builds, and show JIT startup stages with `rinzu run --progress=always`. [JIT progress](docs/tooling/cli.md#jit-progress) · [Local compiler cache](docs/tooling/cli.md#local-compiler-cache)
- **Native async lifetimes.** Cancellation and timeout preserve the physical drain of work already started. The C ABI reference specifies when SDKs may reuse completion storage and release callback or notification resources. [Native lifetime](docs/abi/native-lifetime.md)
- **Bytes and editor support.** `rinzu.bytes.packInt64LE` encodes a list of integers as little-endian bytes. The local VS Code extension `0.3.0` improves syntax highlighting and retains diagnostics for multiple open packages. [Core APIs](docs/libraries/core.md) · [Editor setup](docs/tooling/editor.md#use-the-local-vs-code-extension)

## 0.4.0

Rinzu 0.4.0 adds x86_64 Linux with glibc and supports native SDK archives in the module manager. The source language remains `0.5`.

### Upgrade from 0.3.0

- Register the separately versioned `rinzu.macos` v0.1.0 with `rinzu modules add`. Keep `import rinzu.macos;` and commit the application manifest and modules lock. [macOS SDK migration](docs/libraries/macos.md)
- Update exact `[toolchain]` pins, refresh native build locks with `rinzu lock`, and rebuild generated SDK and AOT artifacts. [Manifests and dependencies](docs/packages/manifest.md)
- Install a toolchain bundle for your host. Both bundles include codec, log, SQLite, and SDL2. [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)

### New and improved

- **Native SDK archives.** Register native source packages with `rinzu modules add`. The modules lock pins the archive and file inventory. Builds check the native inputs, including headers discovered through include paths, and `rinzu modules sync --offline` can restore cached packages. [Source archives](docs/packages/manifest.md#add-a-source-archive)
- **x86_64 Linux.** Run JIT and AOT with synchronous and asynchronous Main, Workers, and native SDKs. Keep the executable and ELF source-package sidecars together when distributing applications. [Installation](docs/getting-started/installation.md) · [Supported platforms](docs/reference/support.md)

## 0.3.0

Rinzu 0.3.0 adds an HTTP/1.1 server, locked SDK dependencies, and whole-file I/O on macOS arm64. The source language level remains `0.5`; review the updated Error contract syntax before upgrading.

### Upgrade from 0.2.0

- Move Error contracts immediately after the parameters. For example, change `fn read() -> String throws ReadFailed` to `fn read() throws(ReadFailed) -> String`, and `fn reset() -> Bool nothrow` to `fn reset() nothrow -> Bool`. This applies to declarations, callbacks, and interface requirements. [Error contracts](docs/language/errors.md#declare-an-error-upper-bound)
- Prefer the new `rinzu.error`, `rinzu.string`, `rinzu.bytes`, `rinzu.number`, `rinzu.future`, and `rinzu.native` modules. Legacy built-in spellings still resolve. When adopting `rinzu.error.code`, `context`, `withContext`, or `withCause`, handle their `Option` results. [Compatibility names](docs/libraries/core.md#compatibility-names)
- Install the matching toolchain bundle for direct imports of `rinzu.codec`, `rinzu.log`, `rinzu.macos`, `rinzu.sqlite`, and `rinzu.sdl2`. Explicit local SDK paths remain available for source checkouts. If your project uses `rinzu.lock`, review the changes and run `rinzu lock` to refresh it. Rebuild native SDK and AOT artifacts with the new toolchain. Projects that set an exact `[toolchain]` version must update it before building. [Manifests](docs/packages/manifest.md#sdk-version-requirements) · [Toolchain bundles](docs/tooling/distribution.md#export-the-toolchain)
- For the local VS Code extension (`0.2.0`), rebuild or select the updated Rinzu executable and reload the VS Code window. [Editor setup](docs/tooling/editor.md#use-the-local-vs-code-extension)

### New and improved

- **HTTP and TCP:** `rinzu.http.server` adds routing, sync and async handlers and middleware, in-memory requests for testing, and a plain HTTP/1.1 listener with keep-alive, ordered pipelining, deadlines, and graceful shutdown. The HTTP client adds method and header support, including reusable prepared headers. The codec can decode requests incrementally from borrowed socket buffers. The [inventory example](examples/inventory/README.md) shows the server and client working together. [Networking guide](docs/libraries/networking.md)
- **SDK dependencies:** Add pure Rinzu SDK archives from HTTPS URLs or local files. `rinzu.modules.lock` records the pinned dependency graph and hashes; `rinzu modules sync --offline` can restore it from sources already available locally. SDK authors can specify a minimum toolchain version with `[requires]`. [Manifests and dependencies](docs/packages/manifest.md)
- **File I/O:** `readBytes` and `readText` read a whole file with an explicit size limit; `replaceBytes` and `replaceText` atomically install a replacement. Text reads validate UTF-8. [File I/O guide](docs/libraries/io.md)
- **Language:** Function types can declare callback Error bounds, function type aliases can be exported, and dotted imports can use `as`. `rethrow` forwards all or selected caught Errors in their original order, preserving source information and traces. [Errors](docs/language/errors.md) · [Modules](docs/packages/modules.md#import-with-an-alias)
- **Diagnostics and editor:** CLI diagnostics share a renderer and show the source of Error contract failures and Future replacement paths. VS Code discovers the closest package, highlights Rinzu modules, and shows checked types and Error bounds on hover. Hover can answer without waiting for full diagnostics. [Diagnostics](docs/tooling/diagnostics.md) · [Editor guide](docs/tooling/editor.md)
