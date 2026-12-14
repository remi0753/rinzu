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
    let pack = installed.join("jit-functions.bin");
    let prepared_code = fs::read(&pack).unwrap();
    let command = |mode: &str| {
        let mut cmd = Command::new(frozen_cli::path());
        cmd.args(["__script-host", mode])
            .arg(&installed)
            .arg(&source)
            .env("RINZU_TOOLCHAIN_ROOT", installed.join("stdlib"))
            .env("RINZU_CACHE_DIR", root.join("unused"))
            .env("PATH", "")
            .env_remove("RINZU_COMPILE_TIMINGS");
        cmd
    };
    let invoke = |mode: &str| command(mode).output().unwrap();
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
    assert_eq!(fs::read(&pack).unwrap(), prepared_code);
    let reused = || {
        let timed = command("run")
            .env("RINZU_COMPILE_TIMINGS", "1")
            .output()
            .unwrap();
        assert!(timed.status.success(), "{timed:?}");
        let lowering = timed
            .stderr
            .split(|&b| b == b'\n')
            .filter_map(|line| line.strip_prefix(b"RINZU_COMPILE_TIMING="))
            .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
            .find(|row| row["phase"] == "jit.managed.lower")
            .unwrap();
        lowering["counters"]["reused"].as_u64().unwrap()
    };
    assert!(reused() > 0);
    // A different program still needs its own code and diagnostics.
    fs::write(&source, sample.replace("writeErrorLine", "missing")).unwrap();
    for mode in ["run", "check"] {
        let result = invoke(mode);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("src/main.rinzu:3:"));
    }
    fs::write(&source, sample.replace("initial", "changed")).unwrap();
    let mut broken = prepared_code.clone();
    broken[0] ^= 1;
    fs::write(&pack, broken).unwrap();
    assert!(invoke("check").status.success());
    let rejected = invoke("run");
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("invalid prepared script functions")
    );

    // A valid pack for another compiler or ISA must fall back to ordinary
    // compilation, without publishing replacement code.
    let mut different = prepared_code;
    different.truncate(different.len() - 128);
    different.extend_from_slice(rinzu_bindgen::source_package::sha256(b"other ISA").as_bytes());
    different.extend_from_slice(rinzu_bindgen::source_package::sha256(&different).as_bytes());
    fs::write(&pack, &different).unwrap();
    assert_eq!(reused(), 0);
    assert_eq!(fs::read(&pack).unwrap(), different);

    let target = root.join("separate.bin");
    fs::rename(&pack, &target).unwrap();
    std::os::unix::fs::symlink(&target, &pack).unwrap();
    assert!(!invoke("run").status.success());

    // A relocated host can also execute an older template without a pack.
    fs::remove_file(&pack).unwrap();
    let uncached = invoke("run");
    assert!(uncached.status.success());
    assert_eq!(uncached.stderr, b"changed\n");
    assert!(!pack.exists());
    assert!(!root.join("unused").exists());
    assert_eq!(
        fs::read_to_string(installed.join("jit-entry.resources/src/main.rinzu")).unwrap(),
        sample
    );
}
