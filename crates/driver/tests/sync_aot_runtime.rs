#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[path = "../../../tests/support/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "support/scratch.rs"]
mod scratch;

use object::{Object, ObjectSection, ObjectSymbol};
use rinzu_abi::target::Target;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const PRINT: &str = r#"
import rinzu.stdio;
fn main() {
    try { rinzu.stdio.writeLine("first"); }
    catch errors { panic("stdio failure"); }
}
"#;
const MANAGED: &str = r#"
import rinzu.stdio;
import rinzu.list;
class Label { const text: String, const values: List<Int> }
fn render(value: Label) -> String { return f"{value}"; }
fn printer() -> fn(Label)->String {
    return fn(value: Label) -> String { return render(value); };
}
fn main() {
    try {
        let call = printer();
        let label = Label(text: "second", values: rinzu.list.append([1, 2], 3));
        rinzu.stdio.writeLine(call(label));
    }
    catch errors { panic("managed failure"); }
}
"#;

fn cli(program: &Path, cache: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_remove("RINZU_TOOLCHAIN_ROOT")
        .env("RINZU_CACHE_DIR", cache);
    command
}

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn build(program: &Path, cache: &Path, source: &Path, output: &Path) -> Output {
    cli(program, cache)
        .arg("build")
        .arg(source)
        .arg("--output")
        .arg(output)
        .output()
        .unwrap()
}

#[test]
fn clang_and_direct_link_the_same_object_and_runtime() {
    let scratch = scratch::Scratch::new("rinzu-link-plan");
    let root = scratch.path();
    let entry = root.join("main.rinzu");
    let cache = root.join("cache");
    let binary = root.join("app");
    fs::write(&entry, MANAGED).unwrap();
    let mut reference = None;
    for driver in ["clang", "direct"] {
        success(
            cli(frozen_cli::path(), &cache)
                .env("RINZU_AOT_LINKER", driver)
                .arg("build")
                .arg(&entry)
                .arg("--output")
                .arg(&binary)
                .output()
                .unwrap(),
        );
        let object = fs::read(binary.with_extension("o")).unwrap();
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(binary.with_extension("metadata.json")).unwrap())
                .unwrap();
        let plan = &metadata["aotLinkPlan"];
        assert_eq!(plan["driver"], driver);
        assert!(plan["arguments"].as_array().unwrap().iter().any(|arg| {
            arg.as_str()
                .is_some_and(|arg| arg.ends_with("/librinzu_aot.a"))
        }));
        let relocated = root.join(format!("{driver}-relocated"));
        fs::rename(&binary, &relocated).unwrap();
        let run = success(
            Command::new(relocated)
                .env("RINZU_GC_STRESS", "1")
                .output()
                .unwrap(),
        );
        assert_eq!(run.stdout, b"Label(text: \"second\", values: [1, 2, 3])\n");
        let input = (object, metadata["aotRuntime"].clone());
        if let Some(reference) = &reference {
            assert_eq!(&input, reference);
        } else {
            reference = Some(input);
        }
    }
}

#[test]
fn two_apps_use_the_same_verified_runtime_from_a_toolchain_bundle() {
    let scratch = scratch::Scratch::new("rinzu-static-runtime");
    let root = scratch.path();
    let bundle = root.join("toolchain");
    success(
        cli(frozen_cli::path(), &root.join("export-cache"))
            .args(["toolchain-bundle", "--output"])
            .arg(&bundle)
            .output()
            .unwrap(),
    );
    assert_eq!(
        fs::read(bundle.join("share/rinzu/LICENSE-WAMR.txt")).unwrap(),
        include_bytes!("../vendor/wamr/LICENSE").as_slice()
    );
    let manifest = bundle.join("bundle.json");
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let runtime = &receipt["aotRuntime"];
    assert_eq!(runtime["abi"], rinzu_codegen::AOT_APP_ABI_VERSION);
    let archive = bundle.join(runtime["path"].as_str().unwrap());
    let original = fs::read(&archive).unwrap();
    assert_eq!(
        runtime["sha256"],
        rinzu_compiler::standard_library::sha256(&original)
    );

    let installed = bundle.join("bin/rinzu");
    let apps = [
        ("print", PRINT, b"first\n".as_slice()),
        (
            "managed",
            MANAGED,
            b"Label(text: \"second\", values: [1, 2, 3])\n".as_slice(),
        ),
    ];
    for (name, source, expected) in apps {
        let entry = root.join(format!("{name}.rinzu"));
        let binary = root.join(name);
        let cache = root.join(format!("{name}-cache"));
        fs::write(&entry, source).unwrap();
        success(build(&installed, &cache, &entry, &binary));
        assert!(!binary.with_extension("runtime.c").exists());
        assert!(!cache.join("aot-runtime").exists());
        let app: serde_json::Value =
            serde_json::from_slice(&fs::read(binary.with_extension("metadata.json")).unwrap())
                .unwrap();
        assert_eq!(&app["aotRuntime"], runtime);
        assert_eq!(
            success(
                Command::new(&binary)
                    .env("RINZU_GC_STRESS", "1")
                    .output()
                    .unwrap()
            )
            .stdout,
            expected
        );
    }
    assert_eq!(fs::read(&archive).unwrap(), original);

    let mut corrupt = original.clone();
    corrupt[0] ^= 1;
    fs::write(&archive, corrupt).unwrap();
    let rejected = build(
        &installed,
        &root.join("reject-cache"),
        &root.join("print.rinzu"),
        &root.join("rejected"),
    );
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("runtime archive does not match"));
    fs::write(&archive, original).unwrap();
    receipt["aotRuntime"]["abi"] = serde_json::json!(0);
    fs::write(&manifest, serde_json::to_vec(&receipt).unwrap()).unwrap();
    let rejected = build(
        &installed,
        &root.join("reject-cache"),
        &root.join("print.rinzu"),
        &root.join("rejected"),
    );
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("runtime receipt does not match"));
}

#[test]
fn embedded_runtime_recovers_a_damaged_archive_and_rejects_an_incompatible_app() {
    let scratch = scratch::Scratch::new("rinzu-static-descriptor");
    let root = scratch.path();
    let cache = root.join("cache");
    let source = root.join("print.rinzu");
    let app = root.join("print");
    let compiler = frozen_cli::path();
    fs::write(&source, PRINT).unwrap();
    success(build(compiler, &cache, &source, &app));
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(app.with_extension("metadata.json")).unwrap()).unwrap();
    let target = Target::host().unwrap();
    let archive = cache
        .join("aot-runtime")
        .join(target.triple())
        .join(metadata["aotRuntime"]["sha256"].as_str().unwrap())
        .join("librinzu_aot.a");
    let original = fs::read(&archive).unwrap();
    let collision = build(compiler, &cache, &source, &archive);
    assert!(!collision.status.success(), "{collision:?}");
    assert!(
        String::from_utf8_lossy(&collision.stderr).contains("output collides with AOT runtime")
    );
    assert_eq!(fs::read(&archive).unwrap(), original);
    fs::write(&archive, vec![0; original.len()]).unwrap();
    // Rebuilding into the same path also retires a shim from an older build.
    fs::write(app.with_extension("runtime.c"), "old runtime").unwrap();
    success(build(compiler, &cache, &source, &app));
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert!(!app.with_extension("runtime.c").exists());

    let mut object = fs::read(app.with_extension("o")).unwrap();
    let file = object::File::parse(&*object).unwrap();
    let version = rinzu_codegen::AOT_APP_ABI_VERSION;
    let symbol = format!("rinzu_app_v{version}");
    let descriptor = file
        .symbols()
        .find(|entry| {
            entry
                .name()
                .is_ok_and(|name| name.trim_start_matches('_') == symbol)
        })
        .unwrap();
    let section = file
        .section_by_index(descriptor.section_index().unwrap())
        .unwrap();
    let relative = descriptor.address() - section.address();
    let offsets: Vec<_> = section.relocations().map(|(offset, _)| offset).collect();
    for field in [8, 32, 40, 48, 80] {
        assert!(
            offsets.contains(&(relative + field)),
            "descriptor relocation at {field}: {offsets:?}"
        );
    }
    let (file_offset, _) = section.file_range().unwrap();
    let abi = usize::try_from(file_offset + relative).unwrap() + 4;
    assert_eq!(&object[abi..abi + 4], &version.to_le_bytes());
    object[abi..abi + 4].copy_from_slice(&(version + 1).to_le_bytes());
    let tampered = root.join("tampered.o");
    fs::write(&tampered, object).unwrap();
    let rejected = root.join("rejected");
    let mut linker = native::clang();
    linker.arg(tampered).arg(archive).arg("-pthread");
    if target == Target::X86_64UnknownLinuxGnu {
        linker.args(["-lm", "-lcrypto", "-ldl"]);
    }
    success(linker.arg("-o").arg(&rejected).output().unwrap());
    let output = Command::new(rejected).output().unwrap();
    assert_eq!(output.status.code(), Some(86), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("application descriptor ABI mismatch")
    );
}
