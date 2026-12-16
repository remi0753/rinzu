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
fn signed_loop_guards_bound_steps_until_the_local_changes() {
    let fixtures = scratch::Scratch::new("rinzu-signed-loop-guards");
    let source = fixtures.path().join("signed-loop-guards.rinzu");
    let functions = r#"
fn up(start: Int, end: Int) -> Int {
    var index = start;
    while index < end {
        index = index + 1;
    }
    return index;
}

fn down(start: Int, end: Int) -> Int {
    var index = start;
    while end < index {
        index = index - 1;
    }
    return index;
}

fn changed(start: Int, end: Int, replace: Bool) -> Int {
    var index = start;
    if index >= end {
        return index;
    }
    if replace {
        index = 9223372036854775807;
    }
    return index + 1;
}

fn joined(index: Int, end: Int, checked: Bool) -> Int {
    if checked {
        if index >= end {
            return index;
        }
    }
    return index + 1;
}
"#;
    for (body, outcome) in [
        (
            r#"
    if up(9223372036854775806, 9223372036854775807) != 9223372036854775807 ||
       down(-9223372036854775807, -9223372036854775808) != -9223372036854775808 ||
       changed(9223372036854775806, 9223372036854775807, false) != 9223372036854775807 {
        panic("wrong signed loop boundary");
    }
"#,
            "outcome=success",
        ),
        ("let result = changed(0, 1, true);", "outcome=failure"),
        (
            "let result = joined(9223372036854775807, 0, false);",
            "outcome=failure",
        ),
    ] {
        std::fs::write(&source, format!("{functions}\nfn main() {{\n{body}\n}}")).unwrap();
        verify(source.to_str().unwrap(), &[], outcome);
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
fn native_integer_arithmetic_preserves_typed_results_and_failures() {
    let fixtures = scratch::Scratch::new("rinzu-native-integer");
    let source = fixtures.path().join("integer-operators.rinzu");
    let shared = r#"
fn signedDivision(left: CInt8, right: CInt8) -> CInt8 {
    return left / right;
}

fn signedRemainder(left: CInt8, right: CInt8) -> CInt8 {
    return left % right;
}

fn multiply(left: CUInt32, right: CUInt32) -> CUInt32 {
    return left * right;
}

fn checkUnsigned(left: CUInt64, right: CUInt64, quotient: CUInt64, one: CUInt64) {
    if left / right != quotient || left % right != one {
        panic("unsigned division");
    }
}
"#;
    for (body, expected) in [
        (
            r#"
    let x: CInt8 = -127;
    let y: CInt8 = 10;
    let q: CInt8 = -12;
    let r: CInt8 = -7;
    let upper: CUInt32 = 4294967295;
    let one: CUInt32 = 1;
    if signedDivision(x, y) != q || signedRemainder(x, y) != r || multiply(upper, one) != upper {
        panic("narrow arithmetic");
    }
    checkUnsigned(18446744073709551615, 2, 9223372036854775807, 1);
"#,
            "outcome=success",
        ),
        (
            "    let result = signedDivision(-128, -1);",
            "outcome=failure",
        ),
        (
            "    let result = signedRemainder(-128, -1);",
            "outcome=failure",
        ),
        (
            "    let result = multiply(4294967295, 4294967295);",
            "outcome=failure",
        ),
    ] {
        std::fs::write(&source, format!("{shared}\nfn main() {{\n{body}\n}}\n")).unwrap();
        verify(source.to_str().unwrap(), &[], expected);
    }
}

#[test]
fn floating_point_operators_preserve_precision_and_ieee_comparisons() {
    let fixtures = scratch::Scratch::new("rinzu-float-operators");
    let source = fixtures.path().join("float-operators.rinzu");
    std::fs::write(
        &source,
        r#"
import rinzu.number as number;

fn check32(large: CFloat, one: CFloat, zero: CFloat) {
    if large + one != large || (large - one) * one >= large {
        panic("binary32 arithmetic changed precision");
    }
    let nan = number.sqrt(-one);
    if !number.isNaN(nan) || number.isNaN(zero) || nan == nan || !(nan != nan) ||
        nan < one || nan <= one || nan > one || nan >= one {
        panic("binary32 NaN is unordered");
    }
    if !(one / number.sqrt(-zero) < zero) || !(one / number.abs(-zero) > zero) || -zero != zero {
        panic("binary32 math changed signed zero");
    }
}

fn check64(large: Float, one: Float, zero: Float) {
    if large + one != large || (large - one) * one >= large {
        panic("binary64 arithmetic changed precision");
    }
    let nan = number.sqrt(-one);
    if !number.isNaN(nan) || number.isNaN(zero) || nan == nan || !(nan != nan) ||
        nan < one || nan <= one || nan > one || nan >= one {
        panic("binary64 NaN is unordered");
    }
    if !(one / number.sqrt(-zero) < zero) || !(one / number.abs(-zero) > zero) || -zero != zero {
        panic("binary64 math changed signed zero");
    }
}

fn main() {
    let large32: CFloat = 16777216.0;
    let one32: CFloat = 1.0;
    let zero32: CFloat = 0.0;
    check32(large32, one32, zero32);
    check64(9007199254740992.0, 1.0, 0.0);
}
"#,
    )
    .unwrap();
    verify(source.to_str().unwrap(), &[], "outcome=success");
}

#[test]
fn exact_float_to_integer_conversion_rejects_fractions_and_saturation() {
    let fixtures = scratch::Scratch::new("rinzu-float-to-int");
    let source = fixtures.path().join("float-to-int.rinzu");
    std::fs::write(
        &source,
        r#"
fn signed(value: Float) -> Int {
    return Int(value);
}

fn unsigned(value: Float) -> CUInt64 {
    return CUInt64(value);
}

fn narrow(value: CFloat) -> CUInt32 {
    return CUInt32(value);
}

fn rejectsSigned(value: Float) -> Bool {
    try {
        let converted = signed(value);
    }
    catch error {
        return true;
    }
    return false;
}

fn rejectsUnsigned(value: Float) -> Bool {
    try {
        let converted = unsigned(value);
    }
    catch error {
        return true;
    }
    return false;
}

fn check(zero: Float) {
    let high: CUInt64 = 18446744073709549568;
    if signed(-9223372036854775808.0) != -9223372036854775808 ||
       signed(9223372036854774784.0) != 9223372036854774784 ||
       signed(-zero) != 0 ||
       unsigned(18446744073709549568.0) != high ||
       narrow(CFloat(4294967040.0)) != CUInt32(4294967040) {
        panic("exact float failed to convert");
    }
    if !rejectsSigned(1.5) || !rejectsSigned(-0.5) ||
       !rejectsSigned(9223372036854775808.0) || !rejectsSigned(zero / zero) ||
       !rejectsUnsigned(-1.0) || !rejectsUnsigned(18446744073709551616.0) ||
       !rejectsUnsigned(1.0 / zero) {
        panic("inexact float converted");
    }
}

fn main() {
    try {
        check(0.0);
    }
    catch error {
        panic("exact conversion threw an Error");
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
import rinzu.number as number;
import rinzu.string;

class Cell {
    signed: Int,
    const label: String,
    unsigned: CUInt64,
    value: Float
}

fn main() {
    let cell = Cell(signed: 0, label: "word", unsigned: 0, value: 0.0);
    let alias = cell;
    let high: CUInt64 = 18446744073709551615;
    cell.signed = -9223372036854775808;
    cell.unsigned = high;
    alias.value = -0.0;
    let bytes = rinzu.string.encodeUtf8(cell.label);
    if cell.signed != -9223372036854775808 || cell.unsigned != high || !(1.0 / cell.value < 0.0) {
        panic("wrong full-width field");
    }
    cell.value = number.sqrt(-1.0);
    if !number.isNaN(alias.value) {
        panic("floating-point field changed through an alias");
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
fn floating_point_result_is_shared_across_guarded_field_stores() {
    let fixtures = scratch::Scratch::new("rinzu-shared-field-math");
    let source = fixtures.path().join("gauge.rinzu");
    let executable = fixtures.path().join("gauge");
    std::fs::write(
        &source,
        r#"
import rinzu.number as number;

class Gauge {
    input: Float,
    level: Float,
    total: Float
}

fn updateGauge(gauge: Gauge, energy: Float) {
    let ratio = gauge.input / number.sqrt(energy);
    gauge.level = gauge.level + ratio;
    gauge.total = gauge.total + ratio;
}

fn main() {
    let gauge = Gauge(input: 12.0, level: 2.0, total: 3.0);
    updateGauge(gauge, 4.0);
    if gauge.level != 8.0 || gauge.total != 9.0 {
        panic("field update lost the shared value");
    }
}
"#,
    )
    .unwrap();
    let build = process::bounded_tool(
        Command::new(frozen_cli::path())
            .env("RINZU_CACHE_DIR", fixtures.path().join("cache"))
            .arg("build")
            .arg(&source)
            .arg("--output")
            .arg(&executable),
    );
    assert!(build.status.success(), "{build:?}");
    let (mut disassemble, opcodes) = if cfg!(target_os = "macos") {
        let mut command = Command::new("otool");
        command.arg("-tv");
        (command, ["fsqrt", "fdiv"])
    } else {
        let mut command = Command::new("objdump");
        command.args(["-d", "--no-show-raw-insn"]);
        (command, ["sqrtsd", "divsd"])
    };
    let assembly = process::bounded_tool(disassemble.arg(&executable));
    assert!(assembly.status.success(), "{assembly:?}");
    let assembly = std::str::from_utf8(&assembly.stdout).unwrap();
    let mut lines = assembly.lines();
    lines
        .find(|line| {
            line.starts_with("_rinzu_managed_") && line.ends_with("_updateGauge:")
                || line.contains(" <rinzu_managed_") && line.ends_with("_updateGauge>:")
        })
        .expect("missing updateGauge in the disassembly");
    let instructions = lines
        .take_while(|line| !line.ends_with(':'))
        .filter_map(|line| line.split_whitespace().nth(1))
        .collect::<Vec<_>>();
    for opcode in opcodes {
        assert_eq!(instructions.iter().filter(|&&op| op == opcode).count(), 1);
    }

    for cache in ["0", "1"] {
        let run = process::bounded_tool(
            Command::new(&executable)
                .env("RINZU_MANAGED_LOOKUP_CACHE", cache)
                .env("RINZU_GC_STRESS", "1"),
        );
        assert!(run.status.success(), "cache={cache}: {run:?}");
    }
}

#[test]
fn repeated_state_access_preserves_rebinding_and_relocating_gc() {
    let source = "tests/fixtures/state_slots.rinzu";
    verify(source, &[], "outcome=success");
    for cache in ["0", "1"] {
        verify_with_env(
            source,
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
fn list_accessor_preserves_bounds_errors_and_gc_roots() {
    let source = "tests/fixtures/list_accessor.rinzu";
    verify(source, &[], "outcome=success");
    for cache in ["0", "1"] {
        verify_with_env(
            source,
            &[],
            "outcome=success",
            &[
                ("RINZU_MANAGED_LOOKUP_CACHE", cache),
                ("RINZU_GC_STRESS", "1"),
                ("RINZU_ERROR_TRACE", "1"),
            ],
        );
    }
}

#[test]
fn loop_poll_rechecks_after_allocations_and_preserves_roots() {
    let source = "tests/fixtures/loop_poll_allocations.rinzu";
    verify(source, &[], "outcome=success");
    verify_with_env(source, &[], "outcome=success", &[("RINZU_GC_STRESS", "1")]);
}

#[test]
fn fixed_sync_aot_traces_published_frames_during_moving_gc() {
    let scratch = scratch::Scratch::new("rinzu-published-roots");
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/loop_poll_allocations.rinzu");
    let executable = scratch.path().join("rooted-loop");
    let build = process::bounded_tool(
        Command::new(frozen_cli::path())
            .current_dir(scratch.path())
            .env("RINZU_CACHE_DIR", scratch.path().join("cache"))
            .arg("build")
            .arg(source)
            .args(["--language", LANGUAGE, "--output"])
            .arg(&executable),
    );
    assert!(build.status.success(), "{build:?}");

    let metadata = std::fs::read(executable.with_extension("metadata.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&metadata).unwrap();
    assert_eq!(metadata["compile"]["stackMaps"].as_u64(), Some(0));
    assert_eq!(metadata["compile"]["stackMapEntries"].as_u64(), Some(0));

    let run = process::bounded_tool(
        Command::new(executable)
            .env("RINZU_GC_STRESS", "1")
            .env("RINZU_ERROR_TRACE", "1"),
    );
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn a_native_poll_group_preserves_each_control_deadline() {
    let source = "tests/fixtures/list_accessor.rinzu";
    // The caller poll and the two callee polls within one loop iteration.
    for deadline in ["30", "31", "32"] {
        verify(
            source,
            &["--cancel-after-polls", deadline],
            "outcome=cancelled",
        );
        verify(
            source,
            &["--shutdown-after-polls", deadline],
            "outcome=shutdown",
        );
    }
}

#[test]
fn native_poll_fallback_reports_the_original_source_span() {
    let scratch = scratch::Scratch::new("rinzu-poll-source");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/list_accessor.rinzu");
    let executable = scratch.path().join("list-accessor");
    let text = std::fs::read_to_string(&source).unwrap();
    let build = process::bounded_tool(
        Command::new(frozen_cli::path())
            .current_dir(scratch.path())
            .env("RINZU_CACHE_DIR", scratch.path().join("cache"))
            .arg("build")
            .arg(&source)
            .args(["--language", LANGUAGE, "--output"])
            .arg(&executable),
    );
    assert!(build.status.success(), "{build:?}");
    for (deadline, expression) in [
        ("29", "first < length - 1"),
        ("30", "readSlot(items, first)"),
        ("32", "list.get(items, slot)"),
    ] {
        let start = text.find(expression).unwrap();
        for trace in ["0", "1"] {
            let run = process::bounded_tool(
                Command::new(&executable)
                    .env("RINZU_CANCEL_AFTER_POLLS", deadline)
                    .env("RINZU_ERROR_TRACE", trace),
            );
            assert_eq!(run.status.code(), Some(1), "{run:?}");
            let report = std::str::from_utf8(&run.stderr).unwrap();
            let diagnostic = report
                .lines()
                .find_map(|line| line.strip_prefix("RINZU_DIAGNOSTICS=2@"))
                .unwrap_or_else(|| panic!("missing cancellation diagnostic: {report}"));
            let (_, span) = diagnostic.split_once(':').unwrap();
            assert_eq!(span, format!("{start}:{}", start + expression.len()));
        }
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

#[test]
fn string_queries_and_transforms_match_under_moving_gc() {
    verify_with_env(
        "../codegen/tests/fixtures/text_helpers.rinzu",
        &[],
        "outcome=success",
        &[("RINZU_GC_STRESS", "1")],
    );
}

#[test]
fn collection_queries_match_under_moving_gc() {
    verify_with_env(
        "../codegen/tests/fixtures/collection_queries.rinzu",
        &[],
        "outcome=success",
        &[("RINZU_GC_STRESS", "1")],
    );
}
