use std::fs;
use std::path::Path;

use rinzu_compiler::{
    FileId, OperationKind, PollReason, SourceFile, StackRoot, check_package, compile_source,
    verify_module,
};

#[test]
fn compiles_core_language_to_verified_ir() {
    let path = Path::new("tests/fixtures/valid/core.rinzu");
    let source = SourceFile::new(
        FileId(1),
        path,
        fs::read_to_string(path).expect("fixture must be readable"),
    );
    let artifact = compile_source(&source).expect("valid fixture must compile");
    assert_eq!(artifact.checked.functions.len(), 5);
    assert!(
        artifact
            .ir
            .functions
            .iter()
            .all(|function| !function.blocks.is_empty())
    );
}

#[test]
fn emits_typed_stack_maps_and_required_poll_sites() {
    let path = Path::new("tests/fixtures/valid/core.rinzu");
    let source = SourceFile::new(
        FileId(1),
        path,
        fs::read_to_string(path).expect("fixture must be readable"),
    );
    let artifact = compile_source(&source).expect("valid fixture must compile");
    let main = artifact
        .ir
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let safepoints = main
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match &operation.kind {
            OperationKind::GcSafepoint { reason, stack_map } => Some((*reason, stack_map)),
            _ => None,
        })
        .collect::<Vec<_>>();
    for required in [
        PollReason::FunctionEntry,
        PollReason::LoopBackedge,
        PollReason::ManagedCall,
        PollReason::Allocation,
        PollReason::Await,
        PollReason::Spawn,
    ] {
        assert!(
            safepoints.iter().any(|(reason, _)| *reason == required),
            "missing {required:?} poll"
        );
    }
    assert!(safepoints.iter().all(|(_, stack_map)| {
        stack_map.roots.iter().all(|root| match root {
            StackRoot::Value { ty, .. } | StackRoot::Local { ty, .. } => ty.is_managed_reference(),
        })
    }));
    assert!(safepoints.iter().any(|(reason, stack_map)| {
        *reason == PollReason::ManagedCall
            && stack_map
                .roots
                .iter()
                .any(|root| matches!(root, StackRoot::Local { .. }))
    }));
}

#[test]
fn float_math_preserves_the_loop_poll_without_allocation_polls() {
    let source = SourceFile::new(
        FileId(1),
        "float-math.rinzu",
        r#"
import rinzu.number as number;

fn floatMath(value: Float) -> Bool {
    var current = value;
    while current > 1.0 {
        current = number.sqrt(number.abs(current));
    }
    return number.isNaN(current);
}

fn main() {
    if floatMath(4.0) {
        panic("unexpected NaN");
    }
}
"#,
    );
    let artifact = compile_source(&source).expect("float math must compile");
    let function = artifact
        .ir
        .functions
        .iter()
        .find(|function| function.name == "floatMath")
        .unwrap();
    let mut math_operations = 0;
    let mut loop_poll = false;
    for operation in function.blocks.iter().flat_map(|block| &block.operations) {
        match operation.kind {
            OperationKind::DataOperation { kind, .. } if kind.is_float_math() => {
                math_operations += 1;
                assert!(operation.error_edge().is_none() && operation.unwind.is_none());
            }
            OperationKind::GcSafepoint { reason, .. } => {
                assert_ne!(reason, PollReason::Allocation);
                loop_poll |= reason == PollReason::LoopBackedge;
            }
            _ => {}
        }
    }
    assert_eq!(math_operations, 3);
    assert!(loop_poll);
}

#[test]
fn verifier_rejects_an_incomplete_stack_map() {
    let path = Path::new("tests/fixtures/valid/core.rinzu");
    let source = SourceFile::new(
        FileId(1),
        path,
        fs::read_to_string(path).expect("fixture must be readable"),
    );
    let mut artifact = compile_source(&source).expect("valid fixture must compile");
    let stack_map = artifact
        .ir
        .functions
        .iter_mut()
        .flat_map(|function| &mut function.blocks)
        .flat_map(|block| &mut block.operations)
        .find_map(|operation| match &mut operation.kind {
            OperationKind::GcSafepoint { stack_map, .. }
                if stack_map
                    .roots
                    .iter()
                    .any(|root| matches!(root, StackRoot::Value { .. })) =>
            {
                Some(stack_map)
            }
            _ => None,
        })
        .expect("fixture must have a safepoint with a value root");
    stack_map.roots.clear();
    let diagnostics = verify_module(&artifact.ir).expect_err("incomplete map must be rejected");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("missing from the stack map"))
    );
}

#[test]
fn compile_fail_fixtures_match_golden_diagnostics() {
    let directory = Path::new("tests/fixtures/invalid");
    let mut sources: Vec<_> = fs::read_dir(directory)
        .expect("fixture directory must be readable")
        .map(|entry| entry.expect("fixture entry must be readable").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "rinzu")
        })
        .collect();
    sources.sort();
    assert!(!sources.is_empty());
    for (index, path) in sources.iter().enumerate() {
        let source = SourceFile::new(
            FileId(index as u32 + 1),
            path,
            fs::read_to_string(path).expect("fixture must be readable"),
        );
        let diagnostics = compile_source(&source).expect_err("invalid fixture must fail");
        let actual = diagnostics
            .iter()
            .map(|diagnostic| format!("{}|{}", diagnostic.code.as_str(), diagnostic.message))
            .collect::<Vec<_>>()
            .join("\n");
        let expected_path = path.with_extension("golden");
        let expected = fs::read_to_string(&expected_path)
            .expect("golden file must be readable")
            .trim()
            .to_owned();
        assert_eq!(actual, expected, "fixture {}", path.display());
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.suggestions.is_empty())
        );
    }
}

#[test]
fn loads_and_links_path_derived_package_modules() {
    let (manifest, artifact) = check_package(Path::new("tests/fixtures/package"))
        .expect("multi-module package must check");
    assert_eq!(manifest.name, "package_fixture");
    assert_eq!(artifact.checked.functions.len(), 2);
    assert!(
        artifact
            .checked
            .functions
            .iter()
            .any(|function| function.declaration.name == "math::add")
    );
}

#[test]
fn package_check_rejects_an_undeclared_sdk_import() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rinzu-undeclared-sdk-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("rinzu.toml"),
        "[package]\nname = \"undeclared_sdk\"\nlanguage = \"0.5\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.rinzu"),
        "import rinzu.unregistered;\n\nfn main() {\n}\n",
    )
    .unwrap();
    let diagnostics = check_package(&root).expect_err("undeclared SDK import must fail");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("not a declared dependency")),
        "{diagnostics:?}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn builtin_modules_share_call_reference_and_constant_resolution() {
    let source = |text: &str| SourceFile::new(FileId(1), "intrinsics.rinzu", text.to_owned());
    let artifact = compile_source(&source(
        r#"
import rinzu.bytes as bytes;
import rinzu.error as diagnostic;
import rinzu.error;
import rinzu.number as number;
import rinzu.string;

let CAPACITY: Int = number.bitOr(2, 4);
error Broken<T> { payload: T }
fn errorMessage(problem: Error) nothrow -> String { return "local"; }

fn main() {
    let broken = Broken<Int>(message: "", payload: 1);
    let text = rinzu.error.message(broken);
    let diagnosticText = diagnostic.message(broken);
    let localText = errorMessage(broken);
    let stringLength: fn (String) -> CSize = rinzu.string.utf8ByteLength;
    let byteLength: fn (Bytes(CAPACITY)) -> CSize = bytes.byteLength;
    let value = stringLength(text);
}
"#,
    ))
    .unwrap();
    let operations: Vec<_> = artifact
        .ir
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.operations)
        .collect();
    assert_eq!(
        operations
            .iter()
            .filter(|op| matches!(op.kind, OperationKind::ErrorMessage { .. }))
            .count(),
        2
    );
    assert!(operations.iter().any(|op| matches!(&op.kind, OperationKind::ManagedCall { target, .. } if target == "errorMessage")));

    let diagnostics = compile_source(&source(
        r#"
fn main() { let text = rinzu.error.message(error(7, "")); }
"#,
    ))
    .unwrap_err();
    assert_eq!(diagnostics[0].code.as_str(), "RZ0202");
}
