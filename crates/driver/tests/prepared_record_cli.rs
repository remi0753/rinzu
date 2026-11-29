#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::path::Path;
use std::process::{Command, Output};

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn cli(app: &Path, command: &str) -> Output {
    Command::new(frozen_cli::path())
        .arg(command)
        .arg(app)
        .output()
        .unwrap()
}

#[test]
fn prepared_wide_and_generic_records_keep_callback_worker_and_snapshot_contracts() {
    let root = std::env::temp_dir().join(format!("rinzu-prepared-record-{}", std::process::id()));
    std::fs::create_dir_all(root.join("app/src")).unwrap();
    std::fs::create_dir_all(root.join("prepared/src")).unwrap();
    std::fs::write(root.join("app/rinzu.toml"), "[package]\nname=\"prepared_record_app\"\nlanguage=\"0.5\"\n[dependencies]\nprepared={path=\"../prepared\"}\n").unwrap();
    std::fs::write(root.join("prepared/rinzu.toml"), "[package]\nname=\"prepared\"\nlanguage=\"0.5\"\nkind=\"sdk\"\nentry=\"src/api.rinzu\"\n[native]\nsources=[\"api.c\"]\nheaders=[\"api.h\"]\n").unwrap();
    for (name, text) in [
        (
            "prepared/src/api.rinzu",
            include_str!("fixtures/prepared_record_sdk/api.rinzu"),
        ),
        (
            "prepared/api.h",
            include_str!("fixtures/prepared_record_sdk/api.h"),
        ),
        (
            "prepared/api.c",
            include_str!("fixtures/prepared_record_sdk/api.c"),
        ),
        (
            "app/src/main.rinzu",
            include_str!("fixtures/prepared_record_sdk/main.rinzu"),
        ),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let app = root.join("app");
    let entry = app.join("src/main.rinzu");
    std::fs::write(
        &entry,
        "import prepared; fn main() { if prepared.exercise() != 42 { panic(\"wrong\"); } }",
    )
    .unwrap();
    success(&cli(&app, "build"));
    let binary = app.join("build/prepared_record_app");
    assert!(!binary.with_extension("runtime.c").exists());
    success(
        &Command::new(&binary)
            .env("RINZU_GC_STRESS", "1")
            .output()
            .unwrap(),
    );
    std::fs::write(
        &entry,
        include_str!("fixtures/prepared_record_sdk/main.rinzu"),
    )
    .unwrap();
    success(&cli(&app, "build"));
    assert!(!app.join("build/prepared_record_app.runtime.c").exists());
    for stress in ["0", "1"] {
        let output = Command::new(app.join("build/prepared_record_app"))
            .env("RINZU_GC_STRESS", stress)
            .env("RINZU_TRANSPORT_EVIDENCE", "1")
            .output()
            .unwrap();
        success(&output);
        let report = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(report.contains("RINZU_FAILURE=none"), "{report}");
        let counts: Vec<usize> = report
            .lines()
            .find_map(|line| line.strip_prefix("RINZU_NATIVE_CALLS="))
            .unwrap()
            .split(',')
            .map(|v| v.parse().unwrap())
            .collect();
        assert_eq!(&counts[..6], &[54; 6], "{report}");
        assert_eq!(&counts[8..], &[0, 0, 0], "{report}");
    }
    // Source/JIT is a separate semantic reference. Its runtime-image ledger
    // need not have the same scope as the standalone AOT image.
    let source = Command::new(frozen_cli::path())
        .arg("run")
        .arg(&app)
        .env("RINZU_GC_STRESS", "1")
        .output()
        .unwrap();
    success(&source);
    std::fs::remove_dir_all(root).unwrap();
}
