use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rinzu_abi::target::Target;
use rinzu_codegen::{
    BaselineAotObject, emit_static_async_native_aot_object_for_target,
    emit_static_sync_aot_object_for_target,
};
use serde_json::json;

mod equivalence;
pub(crate) mod native_quality;
pub(crate) mod runtime_archive;

pub(crate) use equivalence::{
    EquivalenceReport, verify_checked_input, verify_equivalence, verify_worker_cancel_checked,
};
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) use equivalence::{
    compare_async_task_traces, compare_source_async_failures,
    compare_source_async_values_and_transport, verify_equivalence_with_options,
};
#[cfg(any(
    all(test, unix),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
mod poll_fixture;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct AotBuild {
    pub executable: PathBuf,
    pub object: PathBuf,
    pub metadata: PathBuf,
}

pub fn build_package(package: &Path, output: Option<PathBuf>) -> Result<AotBuild, String> {
    build_package_with_native_inputs(package, output, &rinzu_compiler::NativeCliInputs::default())
}

pub fn build_package_with_native_inputs(
    package: &Path,
    output: Option<PathBuf>,
    inputs: &rinzu_compiler::NativeCliInputs,
) -> Result<AotBuild, String> {
    let context = crate::input::check(package, &crate::input::Options::default(), inputs)?;
    build_checked_input(&context, output)
}

pub(crate) fn build_checked_input(
    context: &rinzu_compiler::CompilationContext,
    output: Option<PathBuf>,
) -> Result<AotBuild, String> {
    build_checked_layout(context, output, crate::app_layout::Layout::Sidecars)
}

pub(crate) fn build_checked_app(
    context: &rinzu_compiler::CompilationContext,
    output: PathBuf,
) -> Result<AotBuild, String> {
    build_checked_layout(context, Some(output), crate::app_layout::Layout::MacosApp)
}

fn build_checked_layout(
    context: &rinzu_compiler::CompilationContext,
    output: Option<PathBuf>,
    layout: crate::app_layout::Layout,
) -> Result<AotBuild, String> {
    let manifest = &context.metadata;
    let artifact = &context.artifact;
    let target = Target::from_triple(&context.target)
        .filter(|target| Target::host() == Some(*target))
        .ok_or_else(|| {
            format!(
                "Rinzu AOT requires a supported host target; requested {}",
                context.target
            )
        })?;
    let uses_source_async = rinzu_codegen::uses_async_runtime(&artifact.ir, target);
    if !target.supports_supplant()
        && artifact
            .ir
            .source_native_signatures
            .iter()
            .any(|signature| signature.is_supplant)
    {
        return Err(format!(
            "native supplant is unavailable for {}",
            target.triple()
        ));
    }
    let native_bindings = artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports)
        .map(|import| (import.export_name.clone(), import.import_key))
        .collect::<HashMap<_, _>>();
    let native_imports = artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports)
        .filter(|import| import.runtime_service.is_none())
        .cloned()
        .collect::<Vec<_>>();
    let mut native_build = crate::input::build_native(context)?;
    let _native_scratch = crate::verify_capture::TemporaryDirectory(native_build.directory.clone());
    native_build.validate_source_packages()?;
    native_build.source_packages = crate::native_deployment::prepare(
        &native_build.source_packages,
        &native_build.directory.join("deployment"),
        &native_build.toolchain,
    )?;
    let supplant = artifact
        .ir
        .source_native_signatures
        .iter()
        .any(|signature| signature.is_supplant);
    let file_read_keys = if uses_source_async {
        file_read_imports(artifact)?
    } else {
        Vec::new()
    };
    let executable = std::path::absolute(output.unwrap_or_else(|| context.default_output()))
        .map_err(|error| error.to_string())?;
    let source_bundle = with_suffix(&executable, ".source-packages");
    let archive = runtime_archive::resolve(target)?;
    let codegen = rinzu_compiler::timing::span("aot.codegen");
    let plan_native = |program: &BaselineAotObject| {
        crate::aot_source_native::static_app(
            program,
            &native_build.source_packages,
            &native_imports,
            &file_read_keys,
            &source_bundle,
            layout,
        )
    };
    let aot = if uses_source_async {
        emit_static_async_native_aot_object_for_target(
            target,
            &artifact.ir,
            "main",
            &native_bindings,
            plan_native,
        )
    } else {
        emit_static_sync_aot_object_for_target(
            target,
            &artifact.ir,
            "main",
            &native_bindings,
            plan_native,
        )
    }
    .map_err(|error| {
        crate::cli_diagnostics::stage_failure(
            Some(&context.entry),
            "AOT code generation",
            None,
            &format!("{error:#}"),
        )
    })?;
    drop(codegen);
    let outputs = std::iter::once(executable.clone())
        .chain(
            [
                ".o",
                ".runtime.c",
                ".metadata.json",
                ".source-packages",
                ".resources",
            ]
            .into_iter()
            .map(|suffix| with_suffix(&executable, suffix)),
        )
        .collect::<Vec<_>>();
    crate::input::protect_outputs(context, &outputs)?;
    for output in &outputs {
        if crate::diagnostics::same_file(output, &archive)? {
            return Err(format!(
                "output collides with AOT runtime {}",
                archive.display()
            ));
        }
    }
    let parent = executable
        .parent()
        .ok_or_else(|| "AOT output has no parent directory".to_owned())?;
    crate::input::protect_outputs(
        context,
        &native_build
            .artifacts
            .iter()
            .map(|artifact| {
                artifact
                    .library
                    .file_name()
                    .map(|name| parent.join(name))
                    .ok_or_else(|| "native artifact has no filename".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?,
    )?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("create AOT output directory {}: {error}", parent.display()))?;
    let object = with_suffix(&executable, ".o");
    let shim = with_suffix(&executable, ".runtime.c");
    let metadata = with_suffix(&executable, ".metadata.json");
    fs::write(&object, &aot.object)
        .map_err(|error| format!("write AOT object {}: {error}", object.display()))?;
    write_metadata_with_native_inputs(
        &metadata,
        &manifest.name,
        &aot,
        &artifact.native_inputs,
        uses_source_async,
    )?;
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    saved["compilation"] = json!({"mode":context.mode,"entry":context.entry,"language":manifest.language,"target":context.target,"semantics":rinzu_compiler::LANGUAGE_SEMANTICS_REVISION,"inputs":context.inputs});
    saved["compilation"]["inputFingerprint"] = json!(
        native_build
            .context_inputs
            .get(rinzu_bindgen::compilation::DIGEST_KEY)
    );
    saved["compilation"]["inputRecord"] = serde_json::from_str(
        native_build
            .context_inputs
            .get(rinzu_bindgen::compilation::KEY)
            .ok_or("compilation receipt missing")?,
    )
    .map_err(|error| error.to_string())?;
    fs::write(
        &metadata,
        serde_json::to_vec_pretty(&saved).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    if !native_build.source_packages.is_empty() {
        let bundle =
            crate::source_package_bundle::save(&native_build.source_packages, &source_bundle)?;
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&metadata).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
        saved["sourcePackages"] = json!({ "version": 2, "manifest": bundle.strip_prefix(parent).map_err(|error| error.to_string())? });
        fs::write(
            &metadata,
            serde_json::to_vec_pretty(&saved).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    }

    let link_toolchain = native_build.toolchain.resolve()?;
    let mut linker = link_toolchain.executable_command();
    linker.arg(&object);
    linker.arg(&archive).arg(match target {
        Target::Aarch64AppleDarwin => "-Wl,-dead_strip",
        Target::X86_64UnknownLinuxGnu => "-Wl,--gc-sections",
    });
    for artifact in &native_build.artifacts {
        linker.arg(&artifact.library);
    }
    // CLI native inputs have already been linked into their verified provider.
    // Linking them into the executable again lets dyld coalesce a weak symbol
    // to a second copy outside the binding plan's selected image.
    if uses_source_async {
        linker.arg("-pthread");
    }
    if supplant {
        linker.args(["-framework", "CoreFoundation"]);
    }
    if uses_source_async && (source_file_read(artifact) || !file_read_keys.is_empty()) {
        let data = manifest.root.join("data");
        let destination = with_suffix(&executable, ".resources").join("data");
        if data.exists() {
            copy_data_directory(&data, &destination)?;
        } else {
            // Absence is a service Error when read, rather than a build failure.
            fs::create_dir_all(&destination)
                .map_err(|error| format!("create AOT resource directory: {error}"))?;
        }
    }
    if !native_build.artifacts.is_empty() {
        linker.arg("-Wl,-rpath,@executable_path");
    }
    if target == Target::X86_64UnknownLinuxGnu {
        crate::platform::linux::link_runtime_libraries(&mut linker);
        if !aot.native_call_plans.is_empty()
            || !native_imports.is_empty()
            || !file_read_keys.is_empty()
        {
            linker.args(["-lcrypto", "-ldl"]);
        }
    }
    {
        let _timing = rinzu_compiler::timing::span("aot.link");
        crate::cli_diagnostics::tool_output(
            linker.arg("-o").arg(&executable).output(),
            Some(&executable),
            "AOT linking",
            "clang",
        )?;
    }
    native_build.verify_after_link(&link_toolchain)?;
    runtime_archive::verify(&archive)?;
    match fs::remove_file(&shim) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "remove previous AOT runtime shim {}: {error}",
                shim.display()
            ));
        }
    }
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    saved["aotToolchain"] = json!(link_toolchain.fingerprint);
    saved["aotRuntime"] = runtime_archive::receipt(target);
    saved["nativeDeployments"] = json!(native_build.source_packages.iter().map(|package| {
        let descriptor = rinzu_bindgen::source_package::validate_source_descriptor(&package.artifact.expected_wire)?;
        Ok(json!({"package": descriptor.interface.package.package, "inputFingerprint": descriptor.interface.package.build_inputs.get(rinzu_bindgen::compilation::DIGEST_KEY), "descriptorSha256": rinzu_bindgen::source_package::sha256(&package.artifact.expected_wire)}))
    }).collect::<Result<Vec<_>, String>>()?);
    fs::write(
        &metadata,
        serde_json::to_vec_pretty(&saved).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    for artifact in &native_build.artifacts {
        let destination = parent.join(
            artifact
                .library
                .file_name()
                .ok_or_else(|| "native package artifact has no file name".to_owned())?,
        );
        fs::copy(&artifact.library, &destination).map_err(|error| {
            format!(
                "copy native package {} to {}: {error}",
                artifact.library.display(),
                destination.display()
            )
        })?;
    }
    let _ = fs::remove_dir_all(native_build.directory);
    Ok(AotBuild {
        executable,
        object,
        metadata,
    })
}

pub(super) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(suffix);
    PathBuf::from(value)
}

pub(crate) fn main_uses_source_async(artifact: &rinzu_compiler::FrontendArtifact) -> bool {
    let target = Target::host().unwrap_or(Target::Aarch64AppleDarwin);
    rinzu_codegen::uses_async_runtime(&artifact.ir, target)
}

pub(crate) fn uses_compiled_async(artifact: &rinzu_compiler::FrontendArtifact) -> bool {
    main_uses_source_async(artifact)
        && (Target::host() == Some(Target::X86_64UnknownLinuxGnu)
            || !artifact.ir.source_native_signatures.is_empty())
}

pub(crate) fn file_read_imports(
    artifact: &rinzu_compiler::FrontendArtifact,
) -> Result<Vec<u64>, String> {
    let mut file_read_keys = Vec::new();
    for import in artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports)
    {
        match import.runtime_service.as_deref() {
            Some("reactor.file-read-size") => file_read_keys.push(import.import_key),
            Some(service) => {
                return Err(format!(
                    "async runtime service `{service}` is not implemented"
                ));
            }
            None => {}
        }
    }
    file_read_keys.sort_unstable();
    Ok(file_read_keys)
}

pub(crate) fn source_file_read(artifact: &rinzu_compiler::FrontendArtifact) -> bool {
    artifact
        .ir
        .source_native_signatures
        .iter()
        .any(|signature| {
            matches!(
                &signature.binding,
                rinzu_compiler::ast::NativeBinding::Runtime(
                    rinzu_compiler::RuntimeFunction::ReadResourceSize
                )
            )
        })
}

fn copy_data_directory(source: &Path, destination: &Path) -> Result<(), String> {
    if !source.is_dir() {
        return Err(format!(
            "async AOT package data directory is missing: {}",
            source.display()
        ));
    }
    fs::create_dir_all(destination).map_err(|error| {
        format!(
            "create AOT resource directory {}: {error}",
            destination.display()
        )
    })?;
    for entry in fs::read_dir(source)
        .map_err(|error| format!("read package data directory {}: {error}", source.display()))?
    {
        let entry = entry.map_err(|error| format!("read package data entry: {error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("read package data file type: {error}"))?;
        let target = destination.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(format!(
                "AOT package data cannot contain symbolic links: {}",
                entry.path().display()
            ));
        }
        if file_type.is_dir() {
            copy_data_directory(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target).map_err(|error| {
                format!(
                    "copy AOT resource {} to {}: {error}",
                    entry.path().display(),
                    target.display()
                )
            })?;
        } else {
            return Err(format!(
                "unsupported AOT package data entry: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn write_metadata_with_native_inputs(
    path: &Path,
    package: &str,
    aot: &BaselineAotObject,
    inputs: &rinzu_compiler::NativeCliInputs,
    source_async: bool,
) -> Result<(), String> {
    let functions = aot
        .functions
        .iter()
        .map(|function| {
            json!({
                "index": function.index,
                "name": function.name,
                "symbol": function.symbol,
                "parameterCount": function.parameter_count,
            })
        })
        .collect::<Vec<_>>();
    let mut metadata = json!({
        "schema": "rinzu.aot-runtime-metadata",
        "version": 1,
        "package": package,
        "nativeInputs": { "searchPaths": inputs.search_paths, "libraries": inputs.libraries, "objects": inputs.objects },
        "target": aot.target.triple(),
        "entryIndex": aot.entry_index,
        "entrySymbol": aot.entry_symbol,
        "functions": functions,
        "cLowering": {
            "functions": [],
            "fallbacks": {},
            "sourceBytes": 0,
            "codeBytesScope": "compile.codeBytes counts Cranelift managed functions and dispatch adapters",
        },
        "functionReferences": aot.reference_targets.iter().enumerate().map(|(index,target)| json!({"handle": index + 1, "target": target})).collect::<Vec<_>>(),
        "nativeCallPlans": aot.native_call_plans.iter().enumerate().map(|(index,plan)| json!({"identity": index, "function": plan.function, "call": plan.call.0, "declaration": plan.signature.name, "signature": plan.signature.canonical_type(), "callbacks": plan.callbacks.iter().map(|site| json!({"parameter": site.index, "targets": site.targets})).collect::<Vec<_>>() })).collect::<Vec<_>>(),
        "sourceFiles": aot.source_files,
        "compile": {
            "codeBytes": aot.compile.code_size,
            "stackMaps": aot.compile.stack_map_count,
            "stackMapEntries": aot.compile.stack_map_entry_count,
        },
        "runtimeSymbols": [
            "rinzu_baseline_poll",
            "rinzu_baseline_set_source",
            "rinzu_baseline_set_source_packed",
            "rinzu_baseline_observe_source",
            "rinzu_baseline_has_failure",
            "rinzu_baseline_function_entry",
            "rinzu_baseline_publish_roots",
            "rinzu_baseline_prepare_roots",
            "rinzu_baseline_commit_roots",
            "rinzu_baseline_publish_roots_poll",
            "rinzu_baseline_commit_roots_poll",
            "rinzu_baseline_commit_proven_roots_poll",
            "rinzu_baseline_commit_proven_roots_poll_owner_proven",
            "rinzu_baseline_commit_partial_roots_poll",
            "rinzu_baseline_commit_partial_roots_poll_owner_proven",
            "rinzu_baseline_commit_roots_poll_owner_proven",
            "rinzu_baseline_publish_roots_poll_owner_proven",
            "rinzu_baseline_project_owner_proven",
            "rinzu_baseline_construct_owner_proven",
            "rinzu_baseline_data_operation_owner_proven",
            "rinzu_baseline_bytes_slice_payload_owner_proven",
            "rinzu_baseline_indexed_option_owner_proven",
            "rinzu_baseline_bytes_read_int64_le_owner_proven",
            "rinzu_baseline_bytes_int_length_owner_proven",
            "rinzu_baseline_string_scalar_length_owner_proven",
            "rinzu_baseline_collection_length_owner_proven",
            "rinzu_baseline_construct",
            "rinzu_baseline_update_record_field",
            "rinzu_baseline_data_operation",
            "rinzu_baseline_bytes_slice_payload",
            "rinzu_baseline_indexed_option",
            "rinzu_baseline_bytes_read_int64_le",
            "rinzu_baseline_bytes_int_length",
            "rinzu_baseline_string_scalar_length",
            "rinzu_baseline_collection_length",
            "rinzu_baseline_project",
            "rinzu_baseline_store_field",
            "rinzu_baseline_bytes",
            "rinzu_baseline_bytes_pad",
            "rinzu_baseline_bytes_length",
            "rinzu_baseline_enum_variant",
            "rinzu_baseline_value_compare",
            "rinzu_baseline_checked_arithmetic",
            "rinzu_baseline_scalar_arithmetic",
            "rinzu_baseline_scalar_compare",
            "rinzu_baseline_scalar_convert",
            "rinzu_baseline_has_error",
            "rinzu_baseline_catch_error",
            "rinzu_baseline_string",
            "rinzu_baseline_error_message",
            "rinzu_baseline_error_data",
            "rinzu_baseline_stdout",
            "rinzu_baseline_format_string",
            "rinzu_baseline_utf8_length",
            "rinzu_baseline_string_compare",
            "rinzu_baseline_begin_cleanup",
            "rinzu_baseline_end_cleanup",
            "rinzu_baseline_resolve_dispatch",
            "rinzu_baseline_leave_dispatch",
            "rinzu_baseline_retain_return",
            "rinzu_baseline_native_invoke"
        ]
    });
    if source_async {
        metadata["sourceAsync"] =
            json!({"continuation": "main-thread-native-stack", "transport": "typed-scalar-v1"});
        metadata["runtimeSymbols"].as_array_mut().unwrap().extend(
            [
                "rinzu_baseline_async_spawn",
                "rinzu_baseline_async_await",
                "rinzu_baseline_async_call",
                "rinzu_baseline_async_service",
                "rinzu_baseline_supplant_reserve",
                "rinzu_baseline_supplant_start",
                "rinzu_baseline_supplant_settle",
            ]
            .into_iter()
            .map(|symbol| json!(symbol)),
        );
    }
    let bytes = serde_json::to_vec_pretty(&metadata)
        .map_err(|error| format!("serialize AOT metadata: {error}"))?;
    fs::write(path, bytes)
        .map_err(|error| format!("write AOT metadata {}: {error}", path.display()))
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
#[path = "../tests/support/source_platform.rs"]
#[allow(dead_code)]
pub(crate) mod test_platform;

#[cfg(test)]
mod userdata_tests;

#[cfg(test)]
mod callback_tests;

#[cfg(test)]
mod error_tests;

#[cfg(test)]
mod native_record_tests;

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod poll_tests;
