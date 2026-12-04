#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "../../../tests/support/process.rs"]
mod process;
#[path = "support/scratch.rs"]
#[allow(dead_code)]
mod scratch;

use process::{bounded, bounded_tool};
use scratch::Scratch;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output};

const WAMR_LICENSE: &[u8] = include_bytes!("../vendor/wamr/LICENSE");
const WAMR_LICENSE_NAME: &str = "LICENSE-WAMR.txt";
const APP: &str = "[package]\nname = \"app\"\nlanguage = \"0.5\"\n";
const SDK: &str = "[package]\nname = \"math\"\nkind = \"sdk\"\nlanguage = \"0.5\"\n";
const VALUE: &str = r#"
native {
    fn raw() -> Int symbol "value";
}

fn value() -> Int {
    return raw();
}

export value;
"#;
const VALUE_WASM: &str = r#"(module (func (export "value") (result i64) i64.const 42))"#;
const VALUE_MAIN: &str = r#"
import math;

fn main() {
    if math.value() != 42 {
        panic("unexpected Wasm result");
    }
}
"#;
const DIRECT_MAIN: &str = r#"
native {
    fn raw() -> Int symbol "value";
}

fn main() {
    if raw() != 42 {
        panic("unexpected Wasm result");
    }
}
"#;

fn fixture(root: &Path, source: &str, main: &str, input: &str) {
    for directory in ["sdk/src", "sdk/native", "app/src", "app/tests"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    fs::write(root.join("sdk/rinzu.toml"), format!("{SDK}{input}")).unwrap();
    fs::write(root.join("sdk/src/math.rinzu"), source).unwrap();
    fs::write(
        root.join("app/rinzu.toml"),
        format!("{APP}\n[dependencies]\nmath = {{ path = \"../sdk\" }}\n"),
    )
    .unwrap();
    fs::write(root.join("app/src/main.rinzu"), main).unwrap();
}

fn wasm(root: &Path, path: &str, wat: &str) {
    fs::write(
        root.join("sdk/native").join(path),
        wat::parse_str(wat).unwrap(),
    )
    .unwrap();
}

fn cli(root: &Path, args: &[&str]) -> Output {
    bounded_tool(
        Command::new(env!("CARGO_BIN_EXE_rinzu"))
            .current_dir(root)
            .env("RINZU_CACHE_DIR", root.join("cache"))
            .env_remove("RINZU_TOOLCHAIN_ROOT")
            .args(args),
    )
}

fn success(output: Output) {
    assert!(output.status.success(), "{output:?}");
}

fn rejected(output: Output, expected: &str) {
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(expected),
        "expected {expected:?}: {output:?}"
    );
}

#[test]
fn standalone_file_uses_repeated_wasm_inputs_and_embeds_them_in_aot() {
    let scratch = Scratch::new("rinzu-native-wasm-file");
    let root = scratch.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/main.rinzu"),
        r#"
native {
    fn value() -> Int symbol "value";
    fn offset() -> Int symbol "offset";
}

fn main() {
    if value() + offset() != 44 {
        panic("unexpected Wasm result");
    }
}
"#,
    )
    .unwrap();
    fs::write(root.join("math.wasm"), wat::parse_str(VALUE_WASM).unwrap()).unwrap();
    fs::write(
        root.join("offset.wasm"),
        wat::parse_str(r#"(module (func (export "offset") (result i64) i64.const 2))"#).unwrap(),
    )
    .unwrap();
    let inputs = [
        "src/main.rinzu",
        "--native-wasm",
        "math.wasm",
        "--native-wasm",
        "offset.wasm",
    ];
    let run = |command, extra: &[&str]| cli(root, &[&[command][..], &inputs, extra].concat());
    for command in ["check", "run", "verify-aot"] {
        success(run(command, &[]));
    }
    rejected(
        run("build", &["--output", "math.wasm"]),
        "output collides with input",
    );
    success(run("build", &["--output", "program"]));

    fs::write(
        root.join("math.wasm"),
        wat::parse_str(VALUE_WASM.replace("42", "41")).unwrap(),
    )
    .unwrap();
    rejected(run("run", &[]), "unexpected Wasm result");
    fs::remove_file(root.join("math.wasm")).unwrap();
    fs::remove_file(root.join("offset.wasm")).unwrap();
    success(bounded(&mut Command::new(root.join("program"))));
}

#[test]
fn application_wasm_inputs_reach_file_tests_and_package_locks() {
    let scratch = Scratch::new("rinzu-native-wasm-app");
    let root = scratch.path();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::create_dir_all(root.join("app/tests")).unwrap();
    fs::write(root.join("app/rinzu.toml"), APP).unwrap();
    fs::write(root.join("app/src/main.rinzu"), DIRECT_MAIN).unwrap();
    fs::write(root.join("app/tests/math.test.rinzu"), DIRECT_MAIN).unwrap();
    let module = root.join("app/math.wasm");
    fs::write(&module, wat::parse_str(VALUE_WASM).unwrap()).unwrap();
    success(cli(root, &["lock", "app", "--native-wasm", "math.wasm"]));
    success(cli(root, &["run", "app", "--native-wasm", "math.wasm"]));
    success(cli(
        root,
        &[
            "test",
            "app/tests",
            "--native-wasm",
            "math.wasm",
            "--timeout-ms",
            "600000",
        ],
    ));
    fs::write(
        &module,
        wat::parse_str(VALUE_WASM.replace("42", "41")).unwrap(),
    )
    .unwrap();
    rejected(
        cli(
            root,
            &["lock", "app", "--check", "--native-wasm", "math.wasm"],
        ),
        "package lock mismatch",
    );
}

#[test]
fn cli_wasm_inputs_stay_in_the_root_scope() {
    let scratch = Scratch::new("rinzu-native-wasm-scope");
    let root = scratch.path();
    fixture(root, VALUE, VALUE_MAIN, "");
    fs::write(
        root.join("app/math.wasm"),
        wat::parse_str(VALUE_WASM).unwrap(),
    )
    .unwrap();
    rejected(
        cli(root, &["check", "app", "--native-wasm", "math.wasm"]),
        "unresolved native symbol `value`",
    );
}

#[test]
fn sdk_calls_wasm_and_c_with_the_same_jit_and_aot_results() {
    let scratch = Scratch::new("rinzu-native-wasm");
    let root = scratch.path();
    let source = r#"
native {
    fn wasmAdd(left: Int, right: Int) -> Int symbol "add_i64";
    fn touch() -> Unit symbol "touch";
    fn fresh() -> Bool symbol "fresh";
    fn narrow(value: CInt8) -> CInt8 symbol "narrow";
    fn floatValue(value: CFloat, offset: Int, tail: Float) -> Float symbol "float_value";
    fn hostOffset() -> Int symbol "host_offset";
}

fn score(value: Int) -> Int {
    touch();
    if !fresh() {
        panic("Wasm instance state escaped its call");
    }
    try {
        if narrow(CInt8(-7)) != CInt8(-7) || floatValue(CFloat(1.25), 2, 0.5) != 3.75 {
            panic("incorrect Wasm scalar ABI");
        }
    }
    catch problems {
        panic("unexpected scalar conversion failure");
    }
    return wasmAdd(value, hostOffset());
}

export score;
"#;
    let main = r#"
import math;

fn main() {
    if math.score(40) != 42 || math.score(-44) != -42 {
        panic("wrong SDK value");
    }
}
"#;
    fixture(
        root,
        source,
        main,
        "[native]\nsources = [\"native/math.wasm\", \"native/offset.c\"]\nheaders = [\"native/offset.h\"]\n",
    );
    fs::write(
        root.join("sdk/native/offset.h"),
        "#include <stdint.h>\nint64_t host_offset(void);\n",
    )
    .unwrap();
    fs::write(
        root.join("sdk/native/offset.c"),
        "int64_t host_offset(void) { return 2; }\n",
    )
    .unwrap();
    wasm(
        root,
        "math.wasm",
        r#"(module
            (memory 1)
            (global $counter (mut i32) (i32.const 0))
            (func (export "touch") i32.const 1 global.set $counter)
            (func (export "fresh") (result i32)
                global.get $counter i32.eqz
                i32.const 256 memory.grow i32.const -1 i32.eq
                i32.and)
            (func (export "narrow") (param i32) (result i32) local.get 0)
            (func (export "float_value") (param f32 i64 f64) (result f64)
                local.get 0 f64.promote_f32
                local.get 1 f64.convert_i64_s
                f64.add
                local.get 2 f64.add)
            (func (export "add_i64") (param i64 i64) (result i64)
                local.get 0 local.get 1 i64.add))"#,
    );
    fs::write(root.join("app/tests/math.test.rinzu"), main).unwrap();
    success(cli(root, &["check", "app"]));
    success(cli(root, &["run", "app"]));
    success(cli(root, &["test", "app/tests", "--timeout-ms", "600000"]));
    success(cli(root, &["verify-aot", "app"]));
    fs::write(
        root.join("app/src/main.rinzu"),
        r#"
import math;

async fn main() {
    let first = spawn math.score(40);
    let second = spawn math.score(-44);
    let left = await first;
    let right = await second;
    if left != 42 || right != -42 {
        panic("wrong Wasm Worker result");
    }
}
"#,
    )
    .unwrap();
    success(cli(root, &["verify-aot", "app"]));
    success(cli(root, &["build", "app", "--output", "program"]));
    let license = fs::read_dir(root.join("program.source-packages"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join(WAMR_LICENSE_NAME))
        .find(|path| path.is_file())
        .expect("AOT source package bundle must include the WAMR license");
    assert_eq!(fs::read(license).unwrap(), WAMR_LICENSE);
    fs::rename(root.join("sdk"), root.join("moved-sdk")).unwrap();
    fs::rename(root.join("app"), root.join("moved-app")).unwrap();
    success(bounded(&mut Command::new(root.join("program"))));
}

#[test]
fn wasm_lock_and_published_sdk_cover_the_module_bytes() {
    let scratch = Scratch::new("rinzu-native-wasm-package");
    let root = scratch.path();
    fixture(
        root,
        VALUE,
        VALUE_MAIN,
        "[native]\nsources = [\"native/math.wasm\"]\n",
    );
    wasm(root, "math.wasm", VALUE_WASM);
    success(cli(root, &["run", "app"]));
    success(cli(root, &["lock", "app"]));
    wasm(root, "math.wasm", &VALUE_WASM.replace("42", "41"));
    rejected(
        cli(root, &["lock", "app", "--check"]),
        "package lock mismatch",
    );
    fs::write(
        root.join("app/src/main.rinzu"),
        VALUE_MAIN.replace("42", "41"),
    )
    .unwrap();
    success(cli(root, &["lock", "app"]));
    success(cli(root, &["run", "app"]));
    success(cli(
        root,
        &["build", "sdk", "--public", "--output", "math.tar.gz"],
    ));
    let target = rinzu_abi::target::Target::host().unwrap();
    let license_path = Path::new(rinzu_compiler::NATIVE_ARTIFACT_DIRECTORY)
        .join(target.triple())
        .join(WAMR_LICENSE_NAME);
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        fs::File::open(root.join("math.tar.gz")).unwrap(),
    ));
    let mut license = archive
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.path().unwrap().as_ref() == license_path.as_path())
        .expect("published SDK must include the WAMR license");
    let mut bytes = Vec::new();
    license.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, WAMR_LICENSE);
    fs::rename(root.join("sdk"), root.join("old-sdk")).unwrap();
    let old_lock = if cfg!(target_os = "linux") {
        "app/rinzu.lock.x86_64-unknown-linux-gnu"
    } else {
        "app/rinzu.lock"
    };
    fs::remove_file(root.join(old_lock)).unwrap();
    fs::write(root.join("app/rinzu.toml"), APP).unwrap();
    success(cli(
        &root.join("app"),
        &["modules", "add", "math", "../math.tar.gz"],
    ));
    success(cli(root, &["verify-aot", "app"]));
}

#[test]
fn check_rejects_invalid_and_ambiguous_wasm_providers() {
    let scratch = Scratch::new("rinzu-native-wasm-rejected");
    let root = scratch.path();
    fixture(
        root,
        VALUE,
        VALUE_MAIN,
        "[native]\nsources = [\"native/math.wasm\"]\n",
    );
    fs::write(root.join("sdk/native/math.wasm"), b"invalid").unwrap();
    rejected(
        cli(root, &["check", "app"]),
        "expected a core Wasm binary module",
    );
    for (module, diagnostic) in [
        (
            r#"(module (func (export "value") (result i32) i32.const 1))"#,
            "signature mismatch",
        ),
        (
            r#"(module (global (export "value") i64 (i64.const 42)))"#,
            "not a function",
        ),
        (
            r#"(module (func (export "other") (result i64) i64.const 42))"#,
            "unresolved native symbol",
        ),
        (
            r#"(module (import "host" "function" (func)) (func (export "value") (result i64) i64.const 42))"#,
            "zero imports",
        ),
        (
            r#"(module (start $start) (func $start unreachable) (func (export "value") (result i64) i64.const 42))"#,
            "start section",
        ),
    ] {
        wasm(root, "math.wasm", module);
        rejected(cli(root, &["check", "app"]), diagnostic);
    }
    wasm(root, "math.wasm", VALUE_WASM);
    wasm(root, "other.wasm", VALUE_WASM);
    fs::write(
        root.join("sdk/rinzu.toml"),
        format!("{SDK}[native]\nsources = [\"native/math.wasm\", \"native/other.wasm\"]\n"),
    )
    .unwrap();
    rejected(
        cli(root, &["check", "app"]),
        "duplicate definitions of Wasm export",
    );

    fs::write(
        root.join("sdk/rinzu.toml"),
        format!("{SDK}[native]\nsources = [\"native/math.wasm\", \"native/other.c\"]\n"),
    )
    .unwrap();
    fs::write(
        root.join("sdk/native/other.c"),
        "#include <stdint.h>\nint64_t value(void) { return 11; }\n",
    )
    .unwrap();
    rejected(
        cli(root, &["check", "app"]),
        "duplicate definitions native symbol",
    );
}

#[test]
fn wasm_traps_and_instruction_exhaustion_are_native_failures() {
    let scratch = Scratch::new("rinzu-native-wasm-traps");
    let root = scratch.path();
    fixture(
        root,
        VALUE,
        VALUE_MAIN,
        "[native]\nsources = [\"native/math.wasm\"]\n",
    );
    for (body, diagnostic) in [
        ("unreachable", "unreachable"),
        ("loop br 0 end i64.const 0", "instruction limit exceeded"),
    ] {
        wasm(
            root,
            "math.wasm",
            &format!(r#"(module (func (export "value") (result i64) {body}))"#),
        );
        success(cli(root, &["check", "app"]));
        let jit = cli(root, &["run", "app"]);
        assert_eq!(jit.status.code(), Some(86), "{jit:?}");
        rejected(jit, diagnostic);
        if body == "unreachable" {
            success(cli(root, &["build", "app", "--output", "program"]));
            let aot = bounded(&mut Command::new(root.join("program")));
            assert_eq!(aot.status.code(), Some(86), "{aot:?}");
            rejected(aot, diagnostic);
        }
    }
}
