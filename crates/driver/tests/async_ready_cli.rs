#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn ready_snapshots_preserve_creation_order_aliases_and_gc() {
    use std::{path::Path, process::Command};
    for name in [
        "async_ready_order.rinzu",
        "async_ready_alias.rinzu",
        "async_task_environment.rinzu",
        "async_result_roots.rinzu",
        "async_gc_survivor.rinzu",
        "virtual_bytes_option.rinzu",
        "dead_temporary_roots.rinzu",
        "dead_local_roots.rinzu",
        "fresh_return_consumption.rinzu",
    ] {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        for stress in ["0", "1"] {
            let result = Command::new(frozen_cli::path())
                .arg("verify-aot")
                .arg(&source)
                .env("RINZU_GC_STRESS", stress)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{name}, stress={stress}: {result:?}"
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("outcome=success"));
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn static_ready_snapshots_survive_nested_resume_and_retired_handles() {
    use std::{fs, path::Path, process::Command};
    let root = std::env::temp_dir().join(format!("rinzu-ready-guards-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/async_ready_order.rinzu");
    let built = Command::new(frozen_cli::path())
        .arg("build")
        .arg(source)
        .arg("--output")
        .arg(root.join("fixture"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(!root.join("fixture.runtime.c").exists());
    for sanitized in [false, true] {
        let mut command = Command::new("clang");
        command
            .args(["-std=c11", "-pthread", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(manifest.join("../../include"))
            .arg(manifest.join("tests/fixtures/ready_snapshot_guards.c"))
            .arg(manifest.join("../runtime/src/standalone_interrupt.c"))
            .arg(root.join("fixture.o"));
        if sanitized {
            command.args(["-O1", "-g", "-fsanitize=address,undefined"]);
        } else {
            command.arg("-O2");
        }
        let built = command.arg("-o").arg(root.join("guards")).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        for mode in [
            "empty",
            "forward",
            "reverse",
            "mixed",
            "mixed-sparse",
            "deferred",
            "deferred-reentrant",
            "reentrant",
            "retired",
            "control",
        ] {
            let result = Command::new(root.join("guards"))
                .arg(mode)
                .env("ASAN_OPTIONS", "detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1")
                .output()
                .unwrap();
            assert!(result.status.success(), "{mode}: {result:?}");
            assert_eq!(
                String::from_utf8_lossy(&result.stdout).trim(),
                format!("READY_SNAPSHOT={mode}")
            );
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(stderr.starts_with("READY_SIZES:"), "{result:?}");
            assert!(
                !stderr.contains("Sanitizer") && !stderr.contains("runtime error:"),
                "{result:?}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
