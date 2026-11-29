#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[allow(dead_code)]
#[path = "support/scratch.rs"]
mod scratch;

use object::{Object, ObjectSection, ObjectSymbol};
use std::fs;
use std::process::{Command, Output};

const WORKER: &str = r#"
import rinzu.stdio;

class Packet { const text: String, const values: List<Int> }

fn work(packet: Packet, a: Int, b: Int, c: Int, d: Int, e: Int,
        f: Int, g: Int, h: Int, i: Int) -> Packet {
    var index = 0;
    while index < 40 {
        let temporary = f"{packet.text}:{index}";
        index = index + 1;
    }
    let sum = a + b + c + d + e + f + g + h + i;
    if packet.values != [0] { panic("wrong input"); }
    return Packet(text: packet.text, values: [sum]);
}

async fn produce(packet: Packet) -> Packet {
    return await spawn work(packet, 1, 2, 3, 4, 5, 6, 7, 8, 9);
}

async fn receive(pending: Future<Packet>) -> Packet {
    return await pending;
}

async fn main() {
    try {
        let pending = produce(Packet(text: "typed", values: [0]));
        let packet = await receive(pending);
        rinzu.stdio.writeLine(f"{packet.text}: {packet.values}");
    } catch errors {
        panic("unexpected worker error");
    } finally {
        try { rinzu.stdio.writeLine("cleanup"); }
        catch errors { panic("unexpected output error"); }
    }
}
"#;

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn has_symbol(file: &object::File<'_>, name: &str) -> bool {
    file.symbols().any(|symbol| {
        !symbol.is_undefined()
            && symbol
                .name()
                .is_ok_and(|value| value.trim_start_matches('_') == name)
    })
}

#[test]
fn executables_only_link_selected_runtime_features() {
    const TASK: &str = r#"
import rinzu.stdio;
async fn answer() -> Int { return 42; }
async fn main() {
    try { let value = await answer(); rinzu.stdio.writeLine(value); }
    catch errors { panic("unexpected task error"); }
}
"#;
    const JSON: &str = r#"
import rinzu.json;
import rinzu.stdio;
async fn main() {
    try {
        let value: { answer: Int } = rinzu.json.parseStringWithTy("{\"answer\":42}");
        rinzu.stdio.writeLine(value.answer);
    } catch errors { panic("unexpected JSON error"); }
}
"#;
    let sync = TASK
        .replace("async fn", "fn")
        .replace("await answer()", "answer()");
    let scratch = scratch::Scratch::new("rinzu-static-runtime-features");
    let root = scratch.path();
    for (name, contents, asynchronous, json) in [
        ("sync", sync.as_str(), false, false),
        ("task", TASK, true, false),
        ("json", JSON, true, true),
    ] {
        let source = root.join(format!("{name}.rinzu"));
        let binary = root.join(name);
        fs::write(&source, contents).unwrap();
        success(
            Command::new(frozen_cli::path())
                .env_remove("RINZU_TOOLCHAIN_ROOT")
                .env("RINZU_CACHE_DIR", root.join("cache"))
                .arg("build")
                .arg(&source)
                .arg("--output")
                .arg(&binary)
                .output()
                .unwrap(),
        );
        assert!(!binary.with_extension("runtime.c").exists());
        assert_eq!(
            success(
                Command::new(&binary)
                    .env("RINZU_GC_STRESS", "1")
                    .output()
                    .unwrap()
            )
            .stdout,
            b"42\n"
        );
        let bytes = fs::read(&binary).unwrap();
        let executable = object::File::parse(&*bytes).unwrap();
        assert_eq!(has_symbol(&executable, "rinzu_aot_run_sync"), !asynchronous);
        assert_eq!(has_symbol(&executable, "rinzu_aot_run_async"), asynchronous);
        assert_eq!(has_symbol(&executable, "rinzu_aot_async_api"), asynchronous);
        assert_eq!(has_symbol(&executable, "rinzu_aot_json_operation"), json);
        assert!(!has_symbol(&executable, "rinzu_baseline_async_spawn"));
    }
}

#[test]
fn worker_dispatch_and_cancellation_use_the_static_archive() {
    let scratch = scratch::Scratch::new("rinzu-static-async");
    let root = scratch.path();
    let source = root.join("worker.rinzu");
    let binary = root.join("worker");
    fs::write(&source, WORKER).unwrap();
    let cli = || {
        let mut command = Command::new(frozen_cli::path());
        command
            .env_remove("RINZU_TOOLCHAIN_ROOT")
            .env("RINZU_CACHE_DIR", root.join("cache"))
            .env("RINZU_GC_STRESS", "1");
        command
    };
    success(
        cli()
            .arg("build")
            .arg(&source)
            .arg("--output")
            .arg(&binary)
            .output()
            .unwrap(),
    );
    assert!(!binary.with_extension("runtime.c").exists());
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(binary.with_extension("metadata.json")).unwrap()).unwrap();
    let abi = rinzu_codegen::AOT_APP_ABI_VERSION;
    assert_eq!(metadata["aotRuntime"]["abi"], abi);
    assert_eq!(metadata["cLowering"]["functions"], serde_json::json!([]));

    let bytes = fs::read(&binary).unwrap();
    let executable = object::File::parse(&*bytes).unwrap();
    assert!(has_symbol(&executable, "rinzu_baseline_async_spawn"));
    assert!(!has_symbol(&executable, "rinzu_aot_json_operation"));

    let object = fs::read(binary.with_extension("o")).unwrap();
    let file = object::File::parse(&*object).unwrap();
    let name = format!("rinzu_app_v{abi}");
    let descriptor = file
        .symbols()
        .find(|symbol| {
            symbol
                .name()
                .is_ok_and(|value| value.trim_start_matches('_') == name)
        })
        .unwrap();
    let section = file
        .section_by_index(descriptor.section_index().unwrap())
        .unwrap();
    let offset = descriptor.address() - section.address();
    let (_, relocation) = section
        .relocations()
        .find(|(at, _)| *at == offset + 120)
        .unwrap();
    let object::RelocationTarget::Symbol(runtime) = relocation.target() else {
        panic!("missing async runtime symbol: {relocation:?}");
    };
    assert_eq!(
        file.symbol_by_index(runtime)
            .unwrap()
            .name()
            .unwrap()
            .trim_start_matches('_'),
        "rinzu_aot_async_api",
    );
    assert_eq!(
        success(
            Command::new(&binary)
                .env("RINZU_GC_STRESS", "1")
                .output()
                .unwrap()
        )
        .stdout,
        b"typed: [45]\ncleanup\n",
    );
    let cancelled = Command::new(&binary)
        .env("RINZU_GC_STRESS", "1")
        .env("RINZU_CANCEL_WORKER_AFTER_POLLS", "7")
        .env("RINZU_TRANSPORT_EVIDENCE", "1")
        .output()
        .unwrap();
    assert_eq!(cancelled.status.code(), Some(1), "{cancelled:?}");
    assert_eq!(cancelled.stdout, b"cleanup\n");
    let stderr = String::from_utf8_lossy(&cancelled.stderr);
    assert!(stderr.contains("RINZU_FAILURE=cancelled"), "{stderr}");
    assert!(stderr.contains("\"resources\":\"baseline\""), "{stderr}");

    for (args, outcome) in [
        (vec![], "outcome=success"),
        (
            vec!["--cancel-worker-after-polls", "7"],
            "outcome=cancelled",
        ),
        (vec!["--cancel-after-polls", "1"], "outcome=cancelled"),
    ] {
        let verified = success(
            cli()
                .arg("verify-aot")
                .arg(&source)
                .args(args)
                .output()
                .unwrap(),
        );
        let report = String::from_utf8_lossy(&verified.stdout);
        assert!(report.contains(outcome), "{report}");
        assert!(report.contains("resources=baseline"), "{report}");
    }
}
