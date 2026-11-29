#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[path = "support/source_platform.rs"]
#[allow(dead_code)]
mod platform;

#[test]
fn observed_ledgers_keep_future_aliases_results_failures_and_physical_pins() {
    use std::{fs, path::Path, process::Command};
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest.join("../codegen/tests/fixtures/observed-ledger-alias.rinzu");
    for stress in ["0", "1"] {
        let output = Command::new(frozen_cli::path())
            .arg("run")
            .arg(&fixture)
            .env("RINZU_GC_STRESS", stress)
            .output()
            .unwrap();
        assert!(output.status.success(), "JIT stress={stress}: {output:?}");
        assert_eq!(output.stdout, b"returned-future-ok\n");
        let output = Command::new(frozen_cli::path())
            .arg("verify-aot")
            .arg(&fixture)
            .env("RINZU_GC_STRESS", stress)
            .output()
            .unwrap();
        assert!(output.status.success(), "AOT stress={stress}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("outcome=success"));
    }
    let root = std::env::temp_dir().join(format!("rinzu-observed-ledger-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let output = Command::new(frozen_cli::path())
        .arg("build")
        .arg(&fixture)
        .arg("--output")
        .arg(root.join("fixture"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("fixture.runtime.c").exists());
    for flags in [
        vec!["-O2"],
        vec![
            "-O2",
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
        ],
        vec!["-O2", "-fsanitize=thread"],
    ] {
        let mut compiler = platform::clang();
        compiler
            .args([
                "-std=c11",
                "-pthread",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wno-unused-label",
            ])
            .args(&flags)
            .arg(manifest.join("tests/fixtures/observed_ledger_guards.c"))
            .arg(root.join("fixture.o"));
        platform::link_static_aot_support(&mut compiler);
        let output = compiler
            .arg("-o")
            .arg(root.join("guards"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{flags:?}: {output:?}");
        let output = Command::new(root.join("guards"))
            .env("ASAN_OPTIONS", "detect_leaks=0:abort_on_error=1")
            .env("UBSAN_OPTIONS", "halt_on_error=1")
            .env("TSAN_OPTIONS", "halt_on_error=1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{flags:?}: {output:?}");
        assert_eq!(output.stdout, b"OBSERVED_LEDGER_ALIAS_PINS=6:ok\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
    fs::remove_dir_all(root).unwrap();
}
