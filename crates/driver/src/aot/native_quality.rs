//! Generate the same translation units used by AOT/JIT and the C model tests.
//! This builds native inputs but never executes native event loops or the test programs.
use std::path::Path;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub(crate) fn write_sources(directory: &Path) -> Result<(), String> {
    use super::*;

    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let toolchain = crate::native_clang::TargetClang::resolve()?;
    let command = toolchain.command();
    let arguments = command
        .get_args()
        .map(|arg| arg.to_str().ok_or("Clang argument is not UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    let metadata = json!({
        "target": toolchain.target.triple(),
        "compiler": command.get_program().to_str().ok_or("Clang path is not UTF-8")?,
        "arguments": arguments,
        "sdl2": crate::native_config::resolve("sdl2-config")?.flags,
    });
    fs::write(
        directory.join("toolchain.json"),
        serde_json::to_vec(&metadata).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let package = root.join(match toolchain.target {
        Target::Aarch64AppleDarwin => "tests/fixtures/programs/source-callback",
        Target::X86_64UnknownLinuxGnu => "sdk/sqlite/tests/rows",
    });
    let context = crate::input::check(
        &package,
        &crate::input::Options::default(),
        &rinzu_compiler::NativeCliInputs::default(),
    )?;
    if toolchain.target == Target::Aarch64AppleDarwin {
        build_checked_input(&context, Some(directory.join("source-platform")))?;
    }
    let artifact = &context.artifact;
    let imports = artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports);
    let bindings = imports
        .clone()
        .map(|import| (import.export_name.clone(), import.import_key))
        .collect();
    let imports = imports
        .filter(|import| import.runtime_service.is_none())
        .cloned()
        .collect::<Vec<_>>();
    let object = rinzu_codegen::emit_source_async_aot_plans(&artifact.ir, "main", &bindings)
        .map_err(|error| error.to_string())?;
    let plan = async_aot_plan(artifact, &object)?.ok_or("missing compiled async tooling plan")?;
    let native = crate::input::build_native(&context)?;
    let scratch = crate::verify_capture::TemporaryDirectory(native.directory.clone());
    let source = runtime_shim_with_source_packages(
        &object,
        &imports,
        Some(&plan),
        &native.source_packages,
        &scratch.0.join("source-packages"),
    )?;
    if toolchain.target == Target::X86_64UnknownLinuxGnu {
        fs::write(directory.join("source-platform.runtime.c"), &source)
            .map_err(|error| error.to_string())?;
    }
    let jit_source = crate::compiled_async::runtime_source(&object, &source, true);
    fs::write(directory.join("compiled-async.c"), &jit_source)
        .map_err(|error| error.to_string())?;
    // Match prepare_runtime's default resource-report configuration before
    // splitting: the environment adapter is local to the common/AOT runtime.
    let jit_source = jit_source.replace("RINZU_AOT_RESOURCE_STARTUP();", "");
    let split = crate::compiled_async::source::Sources::split(&object, jit_source, false)?;
    for (name, contents) in split.files {
        fs::write(directory.join(name), contents).map_err(|error| error.to_string())?;
    }
    // The tooling copy retains template locations through the same split and
    // linkage replacements; the plain copy remains the real compilation input.
    let mapped =
        crate::compiled_async::runtime_source_with_locations(&object, &source, true, Some(&root));
    let mapped = mapped.replace("RINZU_AOT_RESOURCE_STARTUP();", "");
    let mapped = crate::compiled_async::source::Sources::split_with_locations(
        &object,
        mapped,
        false,
        Some(&root),
    )?;
    for (name, contents) in mapped.files {
        fs::write(directory.join(format!("mapped-{name}")), contents)
            .map_err(|error| error.to_string())?;
    }

    let source = rinzu_compiler::SourceFile::new(
        rinzu_compiler::FileId(1),
        root.join("crates/driver/tests/fixtures/typed_worker_resources.rinzu"),
        include_str!("../../tests/fixtures/typed_worker_resources.rinzu"),
    );
    let artifact = rinzu_compiler::compile_source(&source).map_err(|errors| {
        crate::cli_diagnostics::emit_file(&errors, &source);
        "input failed to check".to_owned()
    })?;
    let object = emit_source_async_aot_object(&artifact.ir, "main", &HashMap::new())
        .map_err(|error| error.to_string())?;
    let plan = async_aot_plan(&artifact, &object)?.ok_or("missing async tooling plan")?;
    let runtime = runtime_shim(&object, &[], Some(&plan), &[])
        .replace("int main(", "int unused_source_main(");
    let mut wait = runtime.clone();
    wait.push_str(include_str!("../../tests/fixtures/async_wait_cycle.c"));
    fs::write(directory.join("async-wait.c"), wait).map_err(|error| error.to_string())?;
    let json = crate::input::check(
        &root.join("crates/driver/tests/fixtures/json_operations.rinzu"),
        &crate::input::Options::default(),
        &rinzu_compiler::NativeCliInputs::default(),
    )?;
    let json = rinzu_codegen::emit_baseline_aot_object(&json.artifact.ir, "main")
        .map_err(|error| error.to_string())?;
    fs::write(
        directory.join("json.runtime.c"),
        runtime_shim(&json, &[], None, &[]),
    )
    .map_err(|error| error.to_string())?;
    let worker = |name: &str| {
        let function = object
            .functions
            .iter()
            .find(|function| function.name == name)
            .ok_or_else(|| format!("missing tooling function {name}"))?;
        plan.dispatch
            .workers
            .get_key_value(&function.index)
            .ok_or_else(|| format!("missing tooling worker {name}"))
    };
    let echo = worker("echo")?;
    let prefix = "#include <assert.h>\n#include <stdatomic.h>\n#include <stdlib.h>\n\
        static _Atomic size_t model_native_live;\n\
        static void *model_calloc(size_t count,size_t size) {void *memory=calloc(count,size);if(memory)atomic_fetch_add(&model_native_live,1);return memory;}\n\
        static inline void *model_malloc(size_t size) {void *memory=malloc(size);if(memory)atomic_fetch_add(&model_native_live,1);return memory;}\n\
        static void model_free(void *memory) {if(memory){assert(atomic_fetch_sub(&model_native_live,1));free(memory);}}\n\
        #define calloc model_calloc\n#define malloc model_malloc\n#define free model_free\n";
    let macros = format!(
        "\n#define MODEL_ECHO {}\n#define MODEL_ECHO_RUN rinzu_worker_run_{}\n#define MODEL_EXPANDED {}\n#define MODEL_OBSERVED {}\n#define MODEL_PACKET_TYPE {}\n",
        echo.0,
        echo.0,
        worker("expanded")?.0,
        worker("observed")?.0,
        echo.1.parameters[0].ty
    );
    fs::write(
        directory.join("typed-worker.c"),
        format!(
            "{prefix}{runtime}{macros}{}",
            include_str!("../../tests/fixtures/typed_worker_resources.c")
        ),
    )
    .map_err(|error| error.to_string())?;
    write_fixture_sources(&root, directory)
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
fn write_fixture_sources(root: &Path, directory: &Path) -> Result<(), String> {
    use super::*;

    let fixtures = root.join("crates/driver/tests/fixtures");
    let prelude = |name: &str| format!("#include {:?}\n", fixtures.join(name));
    let renamed = |source: String| source.replace("int main(", "int unused_source_main(");
    let source = rinzu_compiler::SourceFile::new(
        rinzu_compiler::FileId(1),
        "<async-result-pin-identity>",
        "async fn main() {}",
    );
    let artifact = rinzu_compiler::compile_source(&source).map_err(|errors| {
        crate::cli_diagnostics::emit_file(&errors, &source);
        "input failed to check".to_owned()
    })?;
    let object = emit_source_async_aot_object(&artifact.ir, "main", &HashMap::new())
        .map_err(|error| error.to_string())?;
    let plan = async_aot_plan(&artifact, &object)?.ok_or("missing result pin tooling plan")?;
    let result_pin = renamed(runtime_shim(&object, &[], Some(&plan), &[]));

    let prefixes = [
        ("async_result_pin_identity.c", result_pin),
        (
            "virtual_bytes_option_guards.c",
            format!(
                "{}#define main c06_runtime_main\n#include {:?}\n#undef main\n",
                prelude("virtual_bytes_option_alloc.h"),
                root.join("crates/driver/src/aot/runtime.c"),
            ),
        ),
    ];
    let mut names = Vec::new();
    for (name, mut source) in prefixes {
        source
            .push_str(&fs::read_to_string(fixtures.join(name)).map_err(|error| error.to_string())?);
        fs::write(directory.join(name), source).map_err(|error| error.to_string())?;
        names.push(name);
    }
    let poll = "poll_state_matrix.c";
    fs::write(directory.join(poll), poll_fixture::source()).map_err(|error| error.to_string())?;
    names.push(poll);
    fs::write(
        directory.join("fixture-sources.json"),
        serde_json::to_vec(&names).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
)))]
pub(crate) fn write_sources(_directory: &Path) -> Result<(), String> {
    Err("native C lint contexts require a supported host target".into())
}
