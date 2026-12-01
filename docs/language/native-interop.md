# Native interoperability

A `native` block declares functions implemented by a C-compatible provider or
a WebAssembly module. Supply SDK build inputs through a package manifest. For
standalone calls to C-compatible providers, select object files and libraries
through CLI inputs.

## Call a system symbol

Save this complete program as `absolute.rinzu`:

```rinzu
native {
    fn absolute(value: CInt) -> CInt symbol "abs";
}

fn main() {
    try {
        let result = absolute(CInt(-42));
        if Int(result) != 42 {
            panic("wrong native result");
        }
    }
    catch problems {
        panic("native operation failed");
    }
}
```

On macOS, explicitly select the system library for each command.

```sh
rinzu check absolute.rinzu -lSystem
rinzu run absolute.rinzu -lSystem
rinzu build absolute.rinzu -lSystem --output ./absolute
```

On x86_64 Linux, build against glibc and run the generated ELF.

```sh
rinzu build absolute.rinzu -lc --output ./absolute
./absolute
```

A caller's native scope is empty by default. Runtime or SDK dependencies do not grant direct access to their symbols. `-L` supplies search paths and `-l` selects libraries. Repeat `--native-object` to select individual native inputs. Both supported targets accept `.o` object files and `.a` static archives. Use `.dylib` on macOS arm64 or `.so` on x86_64 Linux for compatible shared libraries. An optional `--native-header` checks declarations; a header or search path alone grants no symbol access.

## Call a Wasm export

For a standalone file, declare the Wasm export with `native`, as with a C
symbol. Save this program as `main.rinzu`.

```rinzu
native {
    fn wasmAdd(left: Int, right: Int) -> Int symbol "add_i64";
}

fn main() {
    if wasmAdd(20, 22) != 42 {
        panic("unexpected Wasm result");
    }
}
```

Pass the linked Core Wasm binary that exports `add_i64`.

```sh
rinzu check main.rinzu --native-wasm math.wasm
rinzu run main.rinzu --native-wasm math.wasm
rinzu build main.rinzu --native-wasm math.wasm --output ./math-example
```

Repeat `--native-wasm` for additional `.wasm` modules. The same option works
with an application package. Each module belongs to the current build's root
package or file, and its exports are available to declarations in that scope.
Relative CLI paths start at the working directory for a standalone file and at
the package root for a package. Use the same inputs for checking, running,
testing, locking a package, and building.

To provide a Wasm implementation as part of an SDK, list the binary in the SDK
manifest and declare its exports in the SDK source.

```toml
[native]
sources = ["native/math.wasm"]
```

The module's `add_i64` export must take two `i64` arguments and return an
`i64`. `rinzu check` validates the Wasm binary and its function signatures.
An export must have a unique provider in the declaring package or file scope,
including its C-family link inputs.

Wasm bindings accept synchronous scalar arguments and a scalar or `Unit`
result. Integer types up to 32 bits and `Bool` use `i32`. Signed narrow
integers are sign-extended and unsigned values are zero-extended. Narrow
integer results must fit their declared type, and `Bool` results must be 0
or 1. The 64-bit integer types use `i64`, `CFloat` uses `f32`, `Float`
uses `f64`, and `Unit` uses zero return values.

Use a module with zero imports and no start section. Each call gets a fresh
instance with up to 16 MiB of linear memory and a fixed instruction budget.
A trap, exhausted budget, or out-of-range result produces a native diagnostic
and exit status 86. Published SDKs and AOT builds carry the module in their
native provider for the selected host target.

## Data at the boundary

`opaque Handle;` declares a native reference without fields. A native record declares nonempty ABI scalar fields:

```rinzu
native {
    opaque Handle;

    record NativeResult {
        status: CInt,
        value: Int
    }

    fn calculate(value: Int, output: NativeResult) -> Unit symbol "example_calculate";
}
```

A native record is a shared reference borrowed during the call and written back automatically. Reading its contents or borrowing it again while it is loaned can fail with Error. Opaque values and native records can be retained in the same Domain but cannot cross a Worker boundary.

Validate the complete record argument list before acquiring its loans. A busy
argument causes preparation to fail before native entry. Earlier validated
arguments preserve their prior ownership. The Call holding the active loan keeps
its buffer and staged writes through its own writeback boundary.

A language record passed through the native boundary is a checked call-context token, not a C struct expanded by value. Classes and enums have no direct native ABI mapping; use a supported wrapper. Native opaque values and native records cannot define methods.

## Callbacks, ownership, and cleanup

Supported call-lifetime Main callbacks can capture same-Domain class state. Function expressions can specify a checked native fallback, for example `fn(value: Int) -> Int fallback 0 { return value; }`. Linux callbacks run on the invoking native call's Owner thread. A callback from another thread without a compatible Origin fails with exit status 86.

Native resource ownership includes physical thread/Owner requirements. GC does not substitute for close, finalize, or native completion. Await resource users before closing handles. Borrowed callback values must not escape their allowed lifetime.

Cancellation does not end a native user's access to its environment. A completion carrier, managed captures, callback receipts, and retained wake targets have separate retirement conditions. A parent's finally may run before its children physically settle. See [Native lifetime during cancellation](../abi/native-lifetime.md) for the normative state machines and provider requirements.

Closed synchronous native consumers can support more precise callback return cleanup when the toolchain proves their usage. Unknown consumers retain the conservative lifetime contract. This does not provide general persistent capturing callback registration.

## Author a native SDK

Use [SDK authoring](../packages/authoring.md) for manifests and typed C/C++/ObjC++ scaffolds. See [C ABI](../abi/README.md) for headers and schema resources. Unresolved or duplicate providers, incompatible targets, and checked prototype mismatches are rejected. Incorrect ABI declarations, invalid pointers, and arbitrary native crashes are not generally converted into recoverable Errors.

Continue with [Standard libraries](../libraries/overview.md).
