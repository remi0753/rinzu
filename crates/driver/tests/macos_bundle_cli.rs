#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[path = "support/source_platform.rs"]
#[allow(dead_code)]
mod platform;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let root = std::env::temp_dir().join(format!(
                "rinzu-macos-bundle-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", root.display()),
            }
        }
    }
    fn cli(&self, args: &[&std::ffi::OsStr]) -> Output {
        platform::bounded_tool(&mut self.command(args))
    }

    fn command(&self, args: &[&std::ffi::OsStr]) -> Command {
        let mut command = Command::new(frozen_cli::path());
        command
            .args(args)
            .current_dir(&self.0)
            .env("RINZU_CACHE_DIR", self.0.join("cache"))
            .env("RINZU_COMPILE_TIMINGS", "1");
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn rejected(output: Output, marker: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(marker),
        "{output:?}"
    );
}

fn timed(output: &Output, phase: &str, detail: Option<&str>) -> bool {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("RINZU_COMPILE_TIMING="))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|event| event["phase"] == phase && detail.is_none_or(|s| event["detail"] == s))
}

#[test]
fn bundle_reuses_checked_inputs_and_the_static_runtime_after_source_changes() {
    let f = Fixture::new();
    let package = f.0.join("app");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        package.join("rinzu.toml"),
        "[package]\nname = \"cache_app\"\nlanguage = \"0.5\"\n",
    )
    .unwrap();
    fs::write(
        package.join("macos-app.json"),
        r#"{"schema":"rinzu.macos-app-v1","identifier":"dev.rinzu.cache","name":"Cache App"}"#,
    )
    .unwrap();
    let source = package.join("src/main.rinzu");
    let write_source = |message| {
        fs::write(
            &source,
            format!("import rinzu.stdio;\nfn main() {{ try {{ rinzu.stdio.writeLine(\"{message}\"); }} catch errors {{ panic(\"stdout write failed\"); }} }}\n"),
        )
        .unwrap();
    };
    let bundle = |name, linker| {
        let output = f.0.join(name);
        let build = platform::bounded_tool(
            f.command(&[
                "bundle".as_ref(),
                package.as_os_str(),
                "--output".as_ref(),
                output.as_os_str(),
            ])
            .env("RINZU_AOT_LINKER", linker),
        );
        assert!(build.status.success(), "{build:?}");
        assert!(timed(&build, "aot.link", Some(linker)));
        platform::success(&f.cli(&["bundle-verify".as_ref(), output.as_os_str()]));
        (output, build)
    };

    write_source("before");
    platform::success(&f.cli(&["check".as_ref(), package.as_os_str()]));
    let (_, first) = bundle("First.app", "clang");
    assert!(timed(&first, "jit.frontend.cache.hit", None));
    let archive_dir = f.0.join("cache/aot-runtime/aarch64-apple-darwin");
    let archive = fs::read_dir(&archive_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("librinzu_aot.a");
    let original = fs::read(&archive).unwrap();
    let modified = fs::metadata(&archive).unwrap().modified().unwrap();
    let (direct_app, second) = bundle("Second.app", "direct");
    assert!(timed(&second, "jit.frontend.cache.hit", None));
    let moved = f.0.join("Moved.app");
    fs::rename(direct_app, &moved).unwrap();
    platform::success(&f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]));
    let run = platform::bounded(&mut Command::new(moved.join("Contents/MacOS/cache_app")));
    platform::success(&run);
    assert_eq!(run.stdout, b"before\n");

    write_source("after");
    let (changed, third) = bundle("Changed.app", "clang");
    assert!(timed(&third, "jit.frontend.cache.miss", None));
    for build in [&first, &second, &third] {
        assert!(timed(build, "aot.runtime_archive", None));
        assert!(!timed(
            build,
            "native.compile.preprocess",
            Some("AOT runtime shim")
        ));
    }
    assert_eq!(fs::read_dir(archive_dir).unwrap().count(), 1);
    assert_eq!(
        fs::metadata(&archive).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(fs::read(&archive).unwrap(), original);
    let output =
        platform::bounded(Command::new(changed.join("Contents/MacOS/cache_app")).current_dir(&f.0));
    platform::success(&output);
    assert_eq!(output.stdout, b"after\n");
}
fn baseline(path: &Path) {
    let record: serde_json::Value =
        serde_json::from_str(fs::read_to_string(path).unwrap().lines().last().unwrap()).unwrap();
    assert_eq!(record["phase"], "end");
    let categories = record["categories"].as_array().unwrap();
    for name in [
        "managed",
        "task",
        "future",
        "pending_operation",
        "transport",
        "native_calls",
    ] {
        assert_eq!(
            categories.iter().find(|c| c["id"] == name).unwrap()["live"],
            0,
            "{record}"
        );
    }
}

#[test]
fn only_declared_signed_helpers_remain_executable_after_relocation() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let package = platform::stage_fixture(&f.0, "crates/driver/tests/fixtures/macos_bundle");
    let config = package.join("macos-app.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    metadata["executableResources"] = serde_json::json!(["assets/tool"]);
    fs::write(config, serde_json::to_vec(&metadata).unwrap()).unwrap();

    let helper = package.join("assets/tool");
    let source = f.0.join("tool.c");
    fs::write(&source, "int main(void) { return 0; }").unwrap();
    platform::success(&platform::bounded_tool(
        Command::new("/usr/bin/clang")
            .arg(source)
            .arg("-o")
            .arg(&helper),
    ));
    platform::success(&platform::bounded_tool(
        Command::new("/usr/bin/codesign")
            .arg("--remove-signature")
            .arg(&helper),
    ));
    let bundle = f.0.join("Tools.app");
    let build = || {
        f.cli(&[
            "bundle".as_ref(),
            package.as_os_str(),
            "--output".as_ref(),
            bundle.as_os_str(),
        ])
    };
    rejected(build(), "codesign");
    assert!(!bundle.exists());

    platform::success(&platform::bounded_tool(
        Command::new("/usr/bin/codesign")
            .args(["--sign", "-"])
            .arg(&helper),
    ));
    fs::copy(&helper, package.join("assets/data")).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o600)).unwrap();
    platform::success(&build());
    let moved = f.0.join("Moved tools.app");
    fs::rename(bundle, &moved).unwrap();
    let verify = || f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]);
    platform::success(&verify());
    let assets = moved.join("Contents/Resources/app/assets");
    let tool = assets.join("tool");
    assert_eq!(fs::read(&tool).unwrap(), fs::read(&helper).unwrap());
    assert_eq!(
        fs::metadata(helper).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(assets.join("data"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    platform::success(&platform::bounded(&mut Command::new(&tool)));
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o777)).unwrap();
    rejected(verify(), "permissions");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o644)).unwrap();
    rejected(verify(), "inventory");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let receipt = moved.join("Contents/Resources/BundleReceipt.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    metadata["config"]["executableResources"] = serde_json::json!([]);
    fs::write(receipt, serde_json::to_vec(&metadata).unwrap()).unwrap();
    rejected(verify(), "unexpected executable resource");
}

#[test]
fn signed_app_relocates_without_sources_preserves_native_receipts_and_rejects_tampering() {
    let f = Fixture::new();
    let package = platform::stage_fixture(&f.0, "crates/driver/tests/fixtures/macos_bundle");
    let report = f.0.join("jit.jsonl");
    let jit = platform::bounded_tool(
        Command::new(frozen_cli::path())
            .arg("run")
            .arg(&package)
            .args(["--resource-interval-ms", "0", "--resource-report"])
            .arg(&report)
            .env("RINZU_CACHE_DIR", f.0.join("cache")),
    );
    platform::success(&jit);
    assert_eq!(jit.stdout, b"BUNDLE:runtime-data\n");
    baseline(&report);
    let bundle = f.0.join("Initial 日本語.app");
    platform::success(&f.cli(&[
        "bundle".as_ref(),
        package.as_os_str(),
        "--output".as_ref(),
        bundle.as_os_str(),
    ]));
    assert!(bundle.join("Contents/Resources/Icon.icns").is_file());
    assert_eq!(
        fs::read_to_string(bundle.join("Contents/Resources/app/assets/日本語.txt")).unwrap(),
        "Bundled resources 日本語 😀\n",
    );
    assert!(
        bundle
            .join("Contents/Resources/Runtime/data/probe.txt")
            .is_file()
    );
    for entry in fs::read_dir(bundle.join("Contents/Frameworks")).unwrap() {
        assert_eq!(entry.unwrap().path().extension().unwrap(), "dylib");
    }
    rejected(
        f.cli(&[
            "bundle".as_ref(),
            package.as_os_str(),
            "--output".as_ref(),
            bundle.as_os_str(),
        ]),
        "already exists",
    );
    // Exercise the ordinary AOT path as well as the new app layout.
    let bare = f.0.join("bare");
    platform::success(&f.cli(&[
        "build".as_ref(),
        package.as_os_str(),
        "--output".as_ref(),
        bare.as_os_str(),
    ]));
    let ordinary = platform::bounded_tool(
        Command::new(&bare)
            .current_dir(&f.0)
            .env("RINZU_RESOURCE_REPORT", f.0.join("bare.jsonl"))
            .env("RINZU_RESOURCE_INTERVAL_MS", "0"),
    );
    platform::success(&ordinary);
    assert_eq!(jit.stdout, ordinary.stdout);
    baseline(&f.0.join("bare.jsonl"));
    let moved = f.0.join("Moved 東京.app");
    fs::rename(&bundle, &moved).unwrap();
    fs::remove_dir_all(&package).unwrap();
    fs::remove_dir_all(f.0.join("cache")).unwrap();
    platform::success(&f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]));
    let executable = moved.join("Contents/MacOS/macos_bundle_probe");
    let aot = platform::bounded_tool(
        Command::new(&executable)
            .current_dir(&f.0)
            .env_remove("RINZU_TOOLCHAIN_ROOT")
            .env_remove("RINZU_CACHE_DIR")
            .env("RINZU_RESOURCE_REPORT", f.0.join("app.jsonl"))
            .env("RINZU_RESOURCE_INTERVAL_MS", "0"),
    );
    platform::success(&aot);
    assert_eq!(jit.stdout, aot.stdout);
    baseline(&f.0.join("app.jsonl"));
    let asset = moved.join("Contents/Resources/app/assets/日本語.txt");
    let bytes = fs::read(&asset).unwrap();
    fs::write(&asset, "tampered").unwrap();
    rejected(
        f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]),
        "inventory changed",
    );
    fs::write(&asset, bytes).unwrap();
    let source_packages: serde_json::Value = serde_json::from_slice(
        &fs::read(moved.join("Contents/Resources/SourcePackages/manifest.json")).unwrap(),
    )
    .unwrap();
    let io = source_packages["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["package"] == "rinzu.io")
        .unwrap();
    let library = Path::new(io["library"].as_str().unwrap())
        .file_name()
        .unwrap();
    let framework = moved.join("Contents/Frameworks").join(library);
    let bytes = fs::read(&framework).unwrap();
    let mut changed = bytes.clone();
    changed.push(0);
    fs::write(&framework, changed).unwrap();
    rejected(
        f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]),
        "inventory changed",
    );
    let failure = platform::bounded_tool(&mut Command::new(&executable));
    assert_eq!(failure.status.code(), Some(78), "{failure:?}");
    assert!(!failure.stdout.windows(7).any(|s| s == b"BUNDLE:"));
    fs::write(&framework, bytes).unwrap();
    platform::success(&f.cli(&["bundle-verify".as_ref(), moved.as_os_str()]));
}

#[test]
fn plain_apps_need_no_sdk_and_invalid_inputs_never_publish_output() {
    let f = Fixture::new();
    let package = f.0.join("plain");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        package.join("rinzu.toml"),
        "[package]\nname=\"plain_app\"\nlanguage=\"0.5\"\n",
    )
    .unwrap();
    fs::write(package.join("src/main.rinzu"), "fn main() {}\n").unwrap();
    let path = package.join("macos-app.json");
    fs::write(
        &path,
        r#"{"schema":"rinzu.macos-app-v1","identifier":"dev.rinzu.plain","name":"Plain App"}"#,
    )
    .unwrap();
    let bundle = f.0.join("Plain.app");
    platform::success(&f.cli(&[
        "bundle".as_ref(),
        package.as_os_str(),
        "--output".as_ref(),
        bundle.as_os_str(),
    ]));
    platform::success(&f.cli(&["bundle-verify".as_ref(), bundle.as_os_str()]));
    platform::success(&platform::bounded(
        Command::new(bundle.join("Contents/MacOS/plain_app")).current_dir(&f.0),
    ));
    fs::write(&path, r#"{"schema":"rinzu.macos-app-v1","identifier":"dev.rinzu.plain","name":"Plain App","resources":["../outside"]}"#).unwrap();
    let invalid = f.0.join("Invalid.app");
    rejected(
        f.cli(&[
            "bundle".as_ref(),
            package.as_os_str(),
            "--output".as_ref(),
            invalid.as_os_str(),
        ]),
        "package-relative",
    );
    assert!(!invalid.exists());
    fs::write(&path, r#"{"schema":"rinzu.macos-app-v1","identifier":"dev.rinzu.plain","name":"Plain App","icon":"icon.png"}"#).unwrap();
    fs::write(package.join("icon.png"), b"invalid").unwrap();
    rejected(
        f.cli(&[
            "bundle".as_ref(),
            package.as_os_str(),
            "--output".as_ref(),
            invalid.as_os_str(),
        ]),
        "1024x1024",
    );
    assert!(!invalid.exists());
    assert!(!fs::read_dir(&f.0).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".rinzu-app-")
    }));
}
