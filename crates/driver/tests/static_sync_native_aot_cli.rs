#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[path = "fixtures/native_record_sdk/setup.rs"]
mod records;
#[path = "support/scratch.rs"]
#[allow(dead_code)]
mod scratch;

use object::{Object, ObjectSymbol};
use std::fs;
use std::process::Command;

#[test]
fn static_native_descriptor_relocates_and_verifies_its_sdk() {
    let scratch = scratch::Scratch::new("rinzu-static-sync-native");
    let root = scratch.path();
    records::create(root);
    let app = root.join("app");
    fs::write(
        app.join("src/main.rinzu"),
        r#"
import records;
import rinzu.stdio;
fn main() {
    try {
        let sample = records.exercise();
        rinzu.stdio.writeLine(sample.caught);
    } catch errors {
        panic("unexpected native record error");
    }
}
"#,
    )
    .unwrap();
    let binary = root.join("example");
    let build = Command::new(frozen_cli::path())
        .env("RINZU_CACHE_DIR", root.join("cache"))
        .arg("build")
        .arg(&app)
        .arg("--output")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    assert!(!binary.with_extension("runtime.c").exists());

    let object = fs::read(binary.with_extension("o")).unwrap();
    let object = object::File::parse(object.as_slice()).unwrap();
    assert!(object.symbols().any(|symbol| {
        symbol.is_undefined()
            && symbol
                .name()
                .is_ok_and(|name| name.trim_start_matches('_') == "rinzu_aot_native_api")
    }));
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(binary.with_extension("metadata.json")).unwrap()).unwrap();
    assert_eq!(
        metadata["aotRuntime"]["abi"],
        rinzu_codegen::AOT_APP_ABI_VERSION
    );

    let moved = root.join("moved");
    fs::create_dir(&moved).unwrap();
    let bundle = moved.join("example.source-packages");
    fs::rename(binary.with_extension("source-packages"), &bundle).unwrap();
    fs::rename(&binary, moved.join("example")).unwrap();
    let run = || {
        Command::new(moved.join("example"))
            .current_dir(root)
            .env("RINZU_GC_STRESS", "1")
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"2\n");
    let sdk = fs::read_dir(&bundle)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.join("source-package-v2.json").is_file())
        .unwrap();
    fs::write(sdk.join("source-package-v2.json"), b"{}").unwrap();
    let rejected = run();
    assert_eq!(rejected.status.code(), Some(78), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
}
