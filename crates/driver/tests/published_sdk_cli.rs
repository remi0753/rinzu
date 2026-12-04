#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[allow(dead_code)]
#[path = "support/scratch.rs"]
mod scratch;

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use rinzu_abi::target::Target;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ENVIRONMENT: &str = r#"
import rinzu.process;
import rinzu.stdio;
fn main() {
    try {
        let value = rinzu.process.environment("RINZU_PUBLISHED_SDK_TEST");
        switch value {
            case Option.None: { panic("environmentUnavailable"); }
            case Option.Some(text): { rinzu.stdio.writeLine(text); }
        }
    }
    catch errors { panic("environmentFailed"); }
}
"#;

const SDK: &str = r#"
import rinzu.option;
native {
    fn apply(value: CInt, callback: fn (CInt) -> CInt) -> CInt symbol "publish_apply";
}
export apply;
"#;

const CALLBACK_IMPLEMENTATION: &str = r#"
#include "api.h"

int publish_apply(int value, int (*callback)(int)) {
  return callback(value) + 1;
}
"#;

const OBJC_LOAD_PROBE: &str = r#"
#import <Foundation/Foundation.h>
#include <stdio.h>
#include <stdlib.h>

@interface RinzuPublishedCallbackProbe : NSObject
@end

@implementation RinzuPublishedCallbackProbe
@end

__attribute__((constructor)) static void record_published_callback_load(void) {
  if (getenv("RINZU_TEST_PUBLISHED_OBJC_LOAD") != NULL) {
    fputs("RinzuPublishedCallbackProbe loaded\n", stderr);
  }
}
"#;

const APPLICATION: &str = r#"
import example.callback as callbacks;
import rinzu.bytes;
import rinzu.io;
import rinzu.sqlite;
import rinzu.stdio;

fn triple(value: CInt) -> CInt fallback 0 { return value * CInt(3); }
fn worker() -> Int {
    var result = 0;
    try { result = Int(callbacks.apply(CInt(7), triple)); }
    catch errors { panic("callbackFailed"); }
    return result;
}
async fn main() {
    try {
        let future = spawn worker();
        let value = await future;
        let text = await rinzu.io.readText("payload.txt", 100);
        let connection = rinzu.sqlite.openMemory();
        try {
            let rows = connection.queryByteRows("SELECT X'2a'", 1);
            if rows != [rinzu.bytes.from(b"*")] { panic("sqliteWrong"); }
        }
        finally { let closed = connection.close(); }
        rinzu.stdio.writeLine(f"{value}:{text}");
    }
    catch errors { panic("publishedSdkFailed"); }
}
"#;

fn success(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    output
}

fn failure(command: &mut Command, expected: &str) -> Output {
    let output = command.output().unwrap();
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(expected),
        "{command:?}: {output:?}"
    );
    output
}

fn application(path: &Path, name: &str, source: &str) {
    fs::create_dir_all(path.join("src")).unwrap();
    fs::write(
        path.join("rinzu.toml"),
        format!("[package]\nname = {name:?}\nlanguage = \"0.5\"\n"),
    )
    .unwrap();
    fs::write(path.join("src/main.rinzu"), source).unwrap();
}

fn archive_files(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    tar::Archive::new(GzDecoder::new(fs::File::open(path).unwrap()))
        .entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (path, bytes)
        })
        .collect()
}

fn archive(path: &Path, files: &BTreeMap<PathBuf, Vec<u8>>) {
    let mut output = tar::Builder::new(GzEncoder::new(
        fs::File::create(path).unwrap(),
        Compression::fast(),
    ));
    for (file, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        output
            .append_data(&mut header, file, bytes.as_slice())
            .unwrap();
    }
    output.into_inner().unwrap().finish().unwrap();
}

fn without_compiler<'a>(command: &'a mut Command, tools: &Path) -> &'a mut Command {
    let path = std::env::join_paths(
        std::iter::once(tools.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    command
        .env("PATH", path)
        .env("RINZU_CLANG", tools.join("clang"))
}

fn consumer_command(cli: &Path, cwd: &Path, cache: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        .current_dir(cwd)
        .env("RINZU_CACHE_DIR", cache)
        .env("RINZU_PUBLISHED_SDK_TEST", "配布済み SDK")
        .env_remove("RINZU_TOOLCHAIN_ROOT")
        .env_remove("RINZU_AOT_LINKER");
    command
}

#[test]
fn public_sdks_work_after_removing_author_inputs_and_reject_bad_payloads() {
    let scratch = scratch::Scratch::new("rinzu-published-sdk-cli");
    let root = scratch.path();
    let cache = root.join("cache");
    let installation = root.join("toolchain");
    let resources = installation.join("share/rinzu");
    let cli = installation.join("bin/rinzu");
    let tools = root.join("no-compiler");
    fs::create_dir(&tools).unwrap();
    for name in ["clang", "xcrun", "ld"] {
        let path = tools.join(name);
        fs::write(
            &path,
            "#!/bin/sh\necho unexpected native tool >&2\nexit 117\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let producer = frozen_cli::path();
    success(
        consumer_command(producer, root, &cache)
            .args(["toolchain-bundle", "--output"])
            .arg(&installation)
            .args([
                "--precompile-sdk",
                "rinzu.process",
                "--precompile-sdk",
                "rinzu.io",
                "--precompile-sdk",
                "rinzu.sqlite",
            ]),
    );
    for package in ["packages/process", "packages/io", "sdk/rinzu.sqlite"] {
        assert!(!resources.join(package).join("native").exists());
    }
    let process = root.join("process");
    application(&process, "env_app", ENVIRONMENT);
    let process_cli = || consumer_command(&cli, &process, &cache);
    let jit = success(without_compiler(process_cli().arg("run"), &tools));
    assert_eq!(jit.stdout, "配布済み SDK\n".as_bytes());
    let process_binary = process.join("env_app");
    success(
        process_cli()
            .args(["build", "--output"])
            .arg(&process_binary),
    );
    let aot = success(consumer_command(&process_binary, root, &cache).env("RINZU_GC_STRESS", "1"));
    assert_eq!(aot.stdout, jit.stdout);

    let author = root.join("author");
    fs::create_dir_all(author.join("src")).unwrap();
    let mut implementation = CALLBACK_IMPLEMENTATION.to_owned();
    let (native_file, frameworks) = if cfg!(target_os = "macos") {
        implementation.push_str(OBJC_LOAD_PROBE);
        ("api.m", "frameworks = [\"Foundation\"]\n")
    } else {
        ("api.c", "")
    };
    fs::write(
        author.join("rinzu.toml"),
        format!(
            r#"[package]
name = "example.callback"
language = "0.5"
kind = "sdk"
[native]
sources = ["{native_file}"]
headers = ["api.h"]
{frameworks}"#,
        ),
    )
    .unwrap();
    fs::write(author.join("src/callback.rinzu"), SDK).unwrap();
    fs::write(
        author.join("api.h"),
        "int publish_apply(int value, int (*callback)(int));\n",
    )
    .unwrap();
    fs::write(author.join(native_file), implementation).unwrap();
    let published = root.join("callback.tar.gz");
    let exported = success(
        consumer_command(producer, root, &cache)
            .arg("build")
            .arg(&author)
            .args(["--public", "--output"])
            .arg(&published)
            .env("RINZU_TEST_PUBLISHED_OBJC_LOAD", "1"),
    );
    if cfg!(target_os = "macos") {
        let diagnostics = String::from_utf8_lossy(&exported.stderr);
        assert_eq!(
            diagnostics
                .matches("RinzuPublishedCallbackProbe loaded")
                .count(),
            1,
            "{diagnostics}"
        );
    }
    fs::remove_dir_all(author).unwrap();
    let files = archive_files(&published);
    assert!(files.keys().all(|path| !matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("c" | "h" | "m")
    )));

    let app = root.join("app");
    application(&app, "published_app", APPLICATION);
    fs::write(app.join("payload.txt"), "published-files").unwrap();
    let app_cli = || consumer_command(&cli, &app, &cache);
    success(without_compiler(
        app_cli().args(["modules", "add", "example.callback", "../callback.tar.gz"]),
        &tools,
    ));
    fs::remove_dir_all(app.join("modules")).unwrap();
    success(without_compiler(
        app_cli().args(["modules", "sync", "--offline"]),
        &tools,
    ));
    success(without_compiler(app_cli().arg("check"), &tools));
    fs::create_dir(app.join("tests")).unwrap();
    let test_source = APPLICATION.replace(
        "\"payload.txt\"",
        &serde_json::to_string(&app.join("payload.txt")).unwrap(),
    );
    fs::write(app.join("tests/public.test.rinzu"), test_source).unwrap();
    success(without_compiler(
        app_cli().args(["test", "tests/public.test.rinzu", "--timeout-ms", "30000"]),
        &tools,
    ));
    let jit = success(without_compiler(
        app_cli().arg("run").env("RINZU_GC_STRESS", "1"),
        &tools,
    ));
    assert_eq!(jit.stdout, b"22:published-files\n");
    let binary = app.join("published_app");
    let built = success(
        app_cli()
            .args(["build", "--output"])
            .arg(&binary)
            .env("RINZU_COMPILE_TIMINGS", "1"),
    );
    let timings = String::from_utf8_lossy(&built.stderr);
    assert!(timings.contains("native.package.published"), "{timings}");
    assert!(
        !timings.contains("native.contract.validate") && !timings.contains("native.package.link"),
        "{timings}"
    );
    assert_eq!(timings.matches("\"phase\":\"aot.link\"").count(), 1);
    assert_eq!(
        success(&mut consumer_command(&binary, &app, &cache)).stdout,
        jit.stdout
    );

    let relative = Path::new("native-artifacts").join(Target::host().unwrap().triple());
    let descriptor_path = relative.join("source-package-v2.json");
    let receipt_path = relative.join("source-input-receipt.json");
    let mut bad_dependency = files.clone();
    let mut receipt: Value = serde_json::from_slice(&bad_dependency[&receipt_path]).unwrap();
    assert!(receipt["sdk_dependencies"]["rinzu.option"].is_string());
    receipt["sdk_dependencies"]["rinzu.option"] = "0".repeat(64).into();
    bad_dependency.insert(receipt_path.clone(), serde_json::to_vec(&receipt).unwrap());
    archive(&root.join("bad-dependency.tar.gz"), &bad_dependency);
    let incompatible = root.join("incompatible-dependency");
    application(&incompatible, "bad_dependency_app", "fn main(");
    let bad_cli = || consumer_command(&cli, &incompatible, &cache);
    success(bad_cli().args([
        "modules",
        "add",
        "example.callback",
        "../bad-dependency.tar.gz",
    ]));
    for args in [
        &["run", "--progress=always"][..],
        &["check"],
        &["build", "--output", "unexpected"],
    ] {
        let output = failure(
            bad_cli().args(args),
            "published SDK dependency `rinzu.option` does not match its published identity (SDK `example.callback`)",
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Parsing application sources"), "{stderr}");
        assert!(
            !stderr.contains("Preparing native dependencies"),
            "{stderr}"
        );
    }
    assert!(!incompatible.join("unexpected").exists());

    let mut bad_abi = files.clone();
    let mut abi: Value = serde_json::from_slice(&bad_abi[&descriptor_path]).unwrap();
    abi["minor"] = 99.into();
    let abi = serde_json::to_vec(&abi).unwrap();
    let mut receipt: Value = serde_json::from_slice(&bad_abi[&receipt_path]).unwrap();
    receipt["files"]["source-package-v2.json"] = rinzu_bindgen::source_package::sha256(&abi).into();
    bad_abi.insert(descriptor_path, abi);
    bad_abi.insert(receipt_path, serde_json::to_vec(&receipt).unwrap());
    archive(&root.join("bad-abi.tar.gz"), &bad_abi);
    let incompatible = root.join("incompatible");
    application(
        &incompatible,
        "bad_abi_app",
        "import example.callback; fn main() {}",
    );
    let bad_cli = || consumer_command(&cli, &incompatible, &cache);
    success(bad_cli().args(["modules", "add", "example.callback", "../bad-abi.tar.gz"]));
    failure(
        bad_cli().arg("check"),
        "unsupported source-package schema/version",
    );

    let process_payload = resources.join("packages/process").join(&relative);
    let warm_args = ["run", "--progress=always"];
    let warm = success(process_cli().args(warm_args));
    let stderr = String::from_utf8_lossy(&warm.stderr);
    assert!(stderr.contains("Verifying cached IR"), "{stderr}");
    let bundled_receipt = process_payload.join("source-input-receipt.json");
    let original = fs::read(&bundled_receipt).unwrap();
    let mut modified = original.clone();
    modified.push(b'\n');
    fs::write(&bundled_receipt, modified).unwrap();
    let stale = failure(
        process_cli().args(warm_args),
        "SDK input differs from its verified inventory",
    );
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(!stderr.contains("Verifying cached IR"), "{stderr}");
    assert!(!stderr.contains("Checking application types"), "{stderr}");
    fs::write(&bundled_receipt, original).unwrap();

    let facade = fs::read_dir(process_payload)
        .unwrap()
        .map(Result::unwrap)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("source-")
                && matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("dylib" | "so")
                )
        })
        .unwrap();
    let original = fs::read(&facade).unwrap();
    let mut modified = original.clone();
    modified.push(0);
    fs::write(&facade, modified).unwrap();
    failure(process_cli().arg("check"), "input changed after checking");
    fs::write(&facade, original).unwrap();

    #[cfg(target_os = "macos")]
    {
        fs::write(app.join("macos-app.json"), r#"{"schema":"rinzu.macos-app-v1","identifier":"dev.rinzu.published","name":"Published SDK"}"#).unwrap();
        let bundle = root.join("Published.app");
        success(
            app_cli()
                .args(["bundle", ".", "--output"])
                .arg(&bundle)
                .env("RINZU_AOT_LINKER", "direct"),
        );
        let relocated = root.join("Relocated.app");
        fs::rename(bundle, &relocated).unwrap();
        fs::copy(app.join("payload.txt"), root.join("payload.txt")).unwrap();
        fs::remove_dir_all(app).unwrap();
        fs::rename(installation, root.join("retired-toolchain")).unwrap();
        success(
            consumer_command(producer, root, &cache)
                .arg("bundle-verify")
                .arg(&relocated),
        );
        assert_eq!(
            success(&mut consumer_command(
                &relocated.join("Contents/MacOS/published_app"),
                root,
                &cache
            ))
            .stdout,
            jit.stdout
        );
    }
}
