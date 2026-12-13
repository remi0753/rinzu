#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[path = "support/scratch.rs"]
#[allow(dead_code)]
mod scratch;

use scratch::Scratch;
use std::{fs, process::Command};

#[test]
fn check_and_run_a_relocated_template_without_build_tools() {
    let scratch = Scratch::new("rinzu-script");
    let root = scratch.path();
    let template = root.join("template");
    let package = template.join("jit-entry.resources");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        package.join("rinzu.toml"),
        "[package]\nname=\"host_fixture\"\nlanguage=\"0.5\"\n",
    )
    .unwrap();
    let sample = r#"import rinzu.process;
async fn main() {
    try { let printed = rinzu.process.writeErrorLine("initial"); }
    catch errors { panic("write failed"); }
}"#;
    fs::write(package.join("src/main.rinzu"), sample).unwrap();
    let prepared = Command::new(frozen_cli::path())
        .args(["__script-host", "prepare"])
        .arg(&template)
        .env_remove("RINZU_TOOLCHAIN_ROOT")
        .env("RINZU_CACHE_DIR", root.join("compiler"))
        .output()
        .unwrap();
    assert!(prepared.status.success(), "{prepared:?}");

    let installed = root.join("host with spaces");
    fs::rename(template, &installed).unwrap();
    let source = root.join("input");
    let invoke = |mode: &str| {
        Command::new(frozen_cli::path())
            .args(["__script-host", mode])
            .arg(&installed)
            .arg(&source)
            .env("RINZU_TOOLCHAIN_ROOT", installed.join("stdlib"))
            .env("RINZU_CACHE_DIR", root.join("unused"))
            .env("PATH", "")
            .env_remove("RINZU_COMPILE_TIMINGS")
            .output()
            .unwrap()
    };
    for text in ["first", "second"] {
        fs::write(&source, sample.replace("initial", text)).unwrap();
        let checked = invoke("check");
        assert!(
            checked.status.success() && checked.stderr.is_empty(),
            "{checked:?}"
        );
        let run = invoke("run");
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stderr, format!("{text}\n").as_bytes());
    }
    fs::write(&source, sample.replace("writeErrorLine", "missing")).unwrap();
    for mode in ["run", "check"] {
        let result = invoke(mode);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("src/main.rinzu:3:"));
    }
    assert!(!root.join("unused").exists());
    assert_eq!(
        fs::read_to_string(installed.join("jit-entry.resources/src/main.rinzu")).unwrap(),
        sample
    );
}
