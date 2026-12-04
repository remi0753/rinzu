#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn virtual_option_payloads_preserve_jit_aot_and_worker_roots() {
    use std::{fs, path::Path, process::Command};
    let root = std::env::temp_dir().join(format!("rinzu-virtual-jit-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/virtual_bytes_option.rinzu");
    let built = Command::new(frozen_cli::path())
        .arg("build")
        .arg(&source)
        .arg("--output")
        .arg(root.join("options"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let bytes = fs::read(root.join("options.o")).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};
    let symbols: Vec<_> = object
        .symbols()
        .filter_map(|symbol| symbol.name().ok())
        .collect();
    assert!(
        symbols
            .iter()
            .any(|name| name.ends_with("_chooseWord_option"))
    );
    assert!(
        symbols
            .iter()
            .any(|name| name.ends_with("_chooseEntry_option"))
    );
    assert!(
        !symbols
            .iter()
            .any(|name| name.ends_with("_withCleanup_option"))
    );
    let calls: Vec<_> = object
        .sections()
        .flat_map(|section| section.relocations())
        .filter_map(|(_, relocation)| match relocation.target() {
            RelocationTarget::Symbol(index) => object.symbol_by_index(index).ok()?.name().ok(),
            _ => None,
        })
        .collect();
    for operation in [
        "indexed_option",
        "bytes_slice",
        "bytes_find_option",
        "map_get_option",
    ] {
        let symbol = format!("_rinzu_baseline_polled_{operation}_owner_proven");
        assert!(calls.contains(&symbol.as_str()), "{symbol}");
    }
    for (stress, cache) in [("0", "1"), ("1", "1"), ("0", "0")] {
        let report = root.join(format!("resources-{stress}-{cache}.jsonl"));
        let result = Command::new(frozen_cli::path())
            .arg("run")
            .arg(&source)
            .arg("--resource-report")
            .arg(&report)
            .args(["--resource-interval-ms", "0"])
            .env("RINZU_GC_STRESS", stress)
            .env("RINZU_MANAGED_LOOKUP_CACHE", cache)
            .env("RINZU_ERROR_TRACE", "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "stress={stress} cache={cache}: {result:?}"
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("compiled JIT continuation runtime")
        );
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("C06:bytes-option:bounds:escape:gc:worker:alias:OK")
        );
        let verify = Command::new(frozen_cli::path())
            .arg("verify-aot")
            .arg(&source)
            .env("RINZU_GC_STRESS", stress)
            .env("RINZU_MANAGED_LOOKUP_CACHE", cache)
            .env("RINZU_ERROR_TRACE", "1")
            .output()
            .unwrap();
        assert!(
            verify.status.success(),
            "AOT stress={stress} cache={cache}: {verify:?}"
        );
        assert!(String::from_utf8_lossy(&verify.stdout).contains("outcome=success"));
        let rows = fs::read_to_string(&report).unwrap();
        let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
        for category in last["categories"].as_array().unwrap() {
            if !matches!(
                category["id"].as_str(),
                Some("rss" | "virtual" | "footprint")
            ) {
                assert_eq!(category["live"].as_u64().unwrap_or(0), 0, "{category}");
            }
        }
    }
    let limited = root.join("option-limit.rinzu");
    fs::write(
        &limited,
        r#"
fn select(value: Int) -> Option<Int> {
    return Option<Int>.Some(value: value);
}
fn read(value: Int) -> Int {
    switch select(value) {
        case Option.Some(item): { return item; }
        case Option.None: { return -1; }
    }
}
fn main() {
    let first = read(1);
    let second = read(2);
}
"#,
    )
    .unwrap();
    let verify = Command::new(frozen_cli::path())
        .arg("verify-aot")
        .arg(&limited)
        .args(["--max-allocations", "1"])
        .output()
        .unwrap();
    assert!(verify.status.success(), "{verify:?}");
    assert!(String::from_utf8_lossy(&verify.stdout).contains("outcome=overloaded"));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn static_runtime_slice_payloads_preserve_owner_oom_and_moving_gc_guards() {
    use std::{fs, path::Path, process::Command};
    let root = std::env::temp_dir().join(format!("rinzu-virtual-guards-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let built = Command::new(frozen_cli::path())
        .arg("build")
        .arg(repo.join("crates/driver/tests/fixtures/virtual_bytes_option_kernel.rinzu"))
        .arg("--output")
        .arg(root.join("program"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let source = repo.join("crates/driver/tests/fixtures/virtual_bytes_option_guards.c");
    for sanitized in [false, true] {
        let mut command = Command::new("clang");
        command
            .args([
                "-target",
                "arm64-apple-macos11",
                "-std=c11",
                "-O2",
                "-pthread",
                "-I",
            ])
            .arg(repo.join("include"))
            .arg(&source)
            .arg(root.join("program.o"))
            .arg(repo.join("crates/runtime/src/standalone_interrupt.c"));
        if sanitized {
            command.args(["-fsanitize=address,undefined", "-fno-sanitize-recover=all"]);
        }
        let built = command.arg("-o").arg(root.join("guards")).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        for mode in [
            "normal",
            "oom1",
            "oom2",
            "oom3",
            "legacy-oom1",
            "legacy-oom2",
            "legacy-oom3",
            "owner",
            "foreign",
            "zero",
            "kind",
            "overflow",
            "negative-type",
            "large-type",
            "scalar-type",
            "stale",
            "borrow",
            "writing",
        ] {
            let result = Command::new(root.join("guards"))
                .arg(mode)
                .env("ASAN_OPTIONS", "detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1")
                .output()
                .unwrap();
            let expected = if matches!(mode, "normal" | "oom3") {
                0
            } else if mode.starts_with("oom") || mode.starts_with("legacy-oom") {
                71
            } else {
                70
            };
            assert_eq!(result.status.code(), Some(expected), "{mode}: {result:?}");
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(
                !stderr.contains("Sanitizer") && !stderr.contains("runtime error:"),
                "{result:?}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
