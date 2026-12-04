#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
#[allow(dead_code)]
#[path = "../../../tests/support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/scratch.rs"]
mod scratch;

use rinzu_compiler::compatibility::LANGUAGE;
use std::path::Path;
use std::process::Command;

fn verify(input: &str, controls: &[&str], expected: &str) {
    verify_with_env(input, controls, expected, &[]);
}

fn verify_with_env(input: &str, controls: &[&str], expected: &str, env: &[(&str, &str)]) {
    let scratch = scratch::Scratch::new("rinzu-jit-aot-differential");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(input);
    let mut command = Command::new(frozen_cli::path());
    command
        .current_dir(scratch.path())
        .env("RINZU_CACHE_DIR", scratch.path().join("cache"))
        .envs(env.iter().copied())
        .arg("verify-aot")
        .arg(&source);
    if source.is_dir() {
        let manifest = rinzu_compiler::load_manifest(&source.join("rinzu.toml")).unwrap();
        assert_eq!(manifest.language, LANGUAGE, "{input}");
    } else {
        command.args(["--language", LANGUAGE]);
    }
    let output = process::bounded_tool(command.args(controls));
    assert!(output.status.success(), "{input}: {output:?}");
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    for evidence in [
        expected,
        "resume-domain=main",
        "resources=baseline",
        "shutdown=complete",
    ] {
        assert!(stdout.contains(evidence), "{input}: {stdout}");
    }
}

#[test]
fn synchronous_package_returns_successfully() {
    verify("../compiler/tests/fixtures/package", &[], "outcome=success");
}

#[test]
fn async_future_observation_returns_successfully() {
    verify(
        "../codegen/tests/fixtures/future-timeout-observation.rinzu",
        &[],
        "outcome=success",
    );
}

#[test]
fn arithmetic_trap_reports_failure() {
    verify("tests/fixtures/aot_failure", &[], "outcome=failure");
}

#[test]
fn signed_overflow_uses_the_same_aot_failure_and_finally_paths() {
    let fixtures = scratch::Scratch::new("rinzu-signed-overflow");
    for (index, (left, right, expression)) in [
        ("9223372036854775807", "1", "intermediate + right"),
        ("-9223372036854775808", "1", "intermediate - right"),
        ("9223372036854775807", "2", "intermediate * right"),
        ("-9223372036854775808", "0", "-intermediate"),
        ("-9223372036854775808", "0", "intermediate / -1"),
        ("-9223372036854775808", "0", "intermediate % -1"),
        ("1", "0", "intermediate / 0"),
    ]
    .into_iter()
    .enumerate()
    {
        let source = fixtures.path().join(format!("overflow-{index}.rinzu"));
        let text = format!(
            r#"
import rinzu.stdio;

fn calculate(left: Int, right: Int) -> Int {{
    let intermediate = left + 0;
    let value = {expression};
    return value + 0;
}}

fn main() {{
    try {{
        let invalid = calculate({left}, {right});
    }}
    finally {{
        try {{
            rinzu.stdio.writeLine("finally");
        }}
        catch outputFailure {{}}
    }}
}}
"#,
        );
        std::fs::write(&source, &text).unwrap();
        verify(source.to_str().unwrap(), &[], "outcome=failure");

        if index == 0 || index == 3 {
            let executable = fixtures.path().join("overflow-diagnostic");
            let build = process::bounded_tool(
                Command::new(frozen_cli::path())
                    .arg("build")
                    .arg(&source)
                    .args(["--language", LANGUAGE, "--output"])
                    .arg(&executable),
            );
            assert!(build.status.success(), "{build:?}");
            let run = process::bounded_tool(
                Command::new(executable)
                    .env("RINZU_ERROR_TRACE", "1")
                    .env("RINZU_GC_STRESS", "1"),
            );
            assert_eq!(run.status.code(), Some(1), "{run:?}");
            let report = std::str::from_utf8(&run.stderr).unwrap();
            let diagnostic = report
                .lines()
                .find_map(|line| line.strip_prefix("RINZU_DIAGNOSTICS=1@"))
                .unwrap_or_else(|| panic!("missing arithmetic diagnostic: {report}"));
            let (_, span) = diagnostic.split_once(':').unwrap();
            let start = text.find(expression).unwrap();
            assert_eq!(span, format!("{start}:{}", start + expression.len()));
        }
    }
}

#[test]
fn bounded_int_arithmetic_handles_signed_endpoints() {
    let fixtures = scratch::Scratch::new("rinzu-bounded-int");
    let source = fixtures.path().join("bounded-int.rinzu");
    std::fs::write(
        &source,
        r#"
fn extract(word: Int, lowOnly: Bool) -> Int {
    let low = word % 256;
    let high = word / 72057594037927936;
    if lowOnly {
        return low;
    }
    return (low - 48) * 10 + (high - 48);
}

fn main() {
    if extract(0, false) != -528 || extract(-1, false) != -538 {
        panic("small signed input");
    }
    if extract(9223372036854775807, false) != 2149 {
        panic("maximum signed input");
    }
    if extract(-9223372036854775808, false) != -656 {
        panic("minimum signed input");
    }
    if extract(-1, true) != -1 {
        panic("negative remainder");
    }
}
"#,
    )
    .unwrap();
    verify(source.to_str().unwrap(), &[], "outcome=success");
}

#[test]
fn state_word_fields_survive_gc_with_and_without_the_lookup_cache() {
    let fixtures = scratch::Scratch::new("rinzu-state-word-fields");
    let source = fixtures.path().join("words.rinzu");
    std::fs::write(
        &source,
        r#"
import rinzu.bytes;
import rinzu.string;

class Cell {
    signed: Int,
    const label: String,
    unsigned: CUInt64
}

fn main() {
    let cell = Cell(signed: 0, label: "word", unsigned: 0);
    let high: CUInt64 = 18446744073709551615;
    cell.signed = -9223372036854775808;
    cell.unsigned = high;
    let bytes = rinzu.string.encodeUtf8(cell.label);
    if cell.signed != -9223372036854775808 || cell.unsigned != high {
        panic("wrong full-width field");
    }
    if rinzu.bytes.length(bytes) != 4 || cell.label != "word" {
        panic("wrong managed field");
    }
}
"#,
    )
    .unwrap();
    for cache in ["0", "1"] {
        verify_with_env(
            source.to_str().unwrap(),
            &[],
            "outcome=success",
            &[
                ("RINZU_MANAGED_LOOKUP_CACHE", cache),
                ("RINZU_GC_STRESS", "1"),
            ],
        );
    }
}

#[test]
fn cpu_poll_reports_cancellation() {
    verify(
        "tests/fixtures/aot_cancel",
        &["--cancel-after-polls", "6"],
        "outcome=cancelled",
    );
}

#[test]
fn allocation_limit_reports_overload() {
    verify(
        "tests/fixtures/aot_overload",
        &["--max-allocations", "1"],
        "outcome=overloaded",
    );
}

#[test]
fn cpu_poll_reports_shutdown() {
    verify(
        "tests/fixtures/aot_cancel",
        &["--shutdown-after-polls", "6"],
        "outcome=shutdown",
    );
}
