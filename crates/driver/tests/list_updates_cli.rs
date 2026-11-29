#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn immutable_list_updates_match_source_jit_aot_worker_and_gc() {
    use std::{path::Path, process::Command};
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/list_updates.rinzu");
    for stress in ["0", "1"] {
        let output = Command::new(frozen_cli::path())
            .arg("verify-aot")
            .arg(&source)
            .env("RINZU_GC_STRESS", stress)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("outcome=success"));
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn list_updates_preserve_guards_gc_and_remove_scratch_allocation() {
    use std::{fs, path::Path, process::Command};
    let root = std::env::temp_dir().join(format!("rinzu-list-updates-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(frozen_cli::path())
        .arg("build")
        .arg(manifest.join("tests/fixtures/list_updates.rinzu"))
        .arg("--output")
        .arg(root.join("fixture"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("fixture.runtime.c").exists());
    for sanitized in [false, true] {
        let mut command = Command::new("clang");
        command
            .args(["-std=c11", "-pthread", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(manifest.join("../../include"))
            .arg(manifest.join("tests/fixtures/list_update_guards.c"))
            .arg(manifest.join("../runtime/src/standalone_interrupt.c"))
            .arg(root.join("fixture.o"));
        if sanitized {
            command.args(["-O1", "-g", "-fsanitize=address,undefined"]);
        } else {
            command.arg("-O2");
        }
        let output = command.arg("-o").arg(root.join("guards")).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        for mode in [
            "normal",
            "scalar-tags",
            "references",
            "foreign-list",
            "foreign-value",
            "wrong-result",
            "wrong-element",
            "overflow",
            "owner",
            "oom-meta",
            "oom-slots",
            "oom-option",
        ] {
            let output = Command::new(root.join("guards"))
                .arg(mode)
                .env("ASAN_OPTIONS", "detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1")
                .output()
                .unwrap();
            let valid = ["normal", "scalar-tags", "references"].contains(&mode);
            let oom = mode.starts_with("oom-");
            assert_eq!(
                output.status.code(),
                Some(if valid {
                    0
                } else if oom {
                    71
                } else {
                    70
                }),
                "{mode}, sanitized={sanitized}: {output:?}"
            );
            if oom {
                assert_eq!(
                    output.stderr, b"rinzu: required runtime resource unavailable (71)\n",
                    "{mode}, sanitized={sanitized}: {output:?}"
                );
            } else {
                assert!(output.stderr.is_empty(), "{output:?}");
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}
