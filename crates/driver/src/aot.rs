use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rinzu_abi::target::Target;
use rinzu_codegen::{
    AotFunctionMetadata, BaselineAotObject, emit_baseline_aot_object_for_target,
    emit_source_async_aot_object_for_target, emit_static_async_aot_object_for_target,
    emit_sync_aot_object_for_target,
};
use serde_json::json;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use rinzu_codegen::emit_source_async_aot_object;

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

pub(crate) struct AsyncAotPlan {
    dispatch: rinzu_codegen::AsyncDispatch,
    file_read_keys: Vec<u64>,
    source_file_read: bool,
    source_timer: bool,
}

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
    let uses_async_runtime = rinzu_codegen::uses_async_runtime(&artifact.ir, target);
    let uses_source_async = manifest.language != "0.1" && uses_async_runtime;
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
    let static_runtime = (!uses_async_runtime || uses_source_async)
        && artifact.ir.source_native_signatures.is_empty()
        && native_bindings.is_empty()
        && artifact.native_inputs.is_empty()
        && native_build.artifacts.is_empty()
        && native_build
            .source_packages
            .iter()
            .all(|package| package.artifact.library.is_none());
    let archive = static_runtime
        .then(|| runtime_archive::resolve(target))
        .transpose()?;
    let codegen = rinzu_compiler::timing::span("aot.codegen");
    let aot = if static_runtime && uses_source_async {
        emit_static_async_aot_object_for_target(target, &artifact.ir, "main")
    } else if static_runtime {
        emit_sync_aot_object_for_target(target, &artifact.ir, "main")
    } else if uses_source_async {
        emit_source_async_aot_object_for_target(target, &artifact.ir, "main", &native_bindings)
    } else {
        emit_baseline_aot_object_for_target(target, &artifact.ir, "main", &native_bindings)
    }
    .map_err(|error| {
        crate::cli_diagnostics::stage_failure(
            Some(&context.entry),
            "AOT code generation",
            None,
            &format!("{error:#}"),
        )
    })?;
    let async_plan = if uses_source_async && !static_runtime {
        async_aot_plan(artifact, &aot)?
    } else {
        None
    };
    drop(codegen);
    let executable = std::path::absolute(output.unwrap_or_else(|| context.default_output()))
        .map_err(|error| error.to_string())?;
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
    if let Some(archive) = &archive {
        for output in &outputs {
            if crate::diagnostics::same_file(output, archive)? {
                return Err(format!(
                    "output collides with AOT runtime {}",
                    archive.display()
                ));
            }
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
    if !static_runtime {
        fs::write(
            &shim,
            runtime_shim_with_layout(
                &aot,
                &native_imports,
                async_plan.as_ref(),
                &native_build.source_packages,
                &with_suffix(&executable, ".source-packages"),
                layout,
            )?,
        )
        .map_err(|error| format!("write AOT runtime shim {}: {error}", shim.display()))?;
    }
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
        let bundle = crate::source_package_bundle::save(
            &native_build.source_packages,
            &with_suffix(&executable, ".source-packages"),
        )?;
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
    let runtime_resources = if let Some(archive) = &archive {
        linker.arg(archive).arg(match target {
            Target::Aarch64AppleDarwin => "-Wl,-dead_strip",
            Target::X86_64UnknownLinuxGnu => "-Wl,--gc-sections",
        });
        None
    } else {
        let runtime_resources = rinzu_compiler::standard_library::resource_root()?;
        let runtime = compile_runtime_shim(
            &link_toolchain,
            &runtime_resources,
            &native_build.directory,
            &shim,
            async_plan.is_some(),
        )?;
        linker
            .args(["-std=c11", "-O2", "-I"])
            .arg(runtime_resources.join("include"))
            .arg(runtime);
        if !aot.native_call_plans.is_empty() {
            linker
                .arg(runtime_resources.join("runtime/callback_entry.c"))
                .arg(runtime_resources.join("runtime/callback_template.S"));
        }
        if aot
            .native_call_plans
            .iter()
            .any(|plan| plan.signature.is_supplant)
        {
            linker
                .arg(runtime_resources.join("runtime/owner_dispatcher.c"))
                .args(["-framework", "CoreFoundation"]);
        }
        Some(runtime_resources)
    };
    for artifact in &native_build.artifacts {
        linker.arg(&artifact.library);
    }
    // CLI native inputs have already been linked into their verified provider.
    // Linking them into the executable again lets dyld coalesce a weak symbol
    // to a second copy outside the binding plan's selected image.
    if uses_source_async {
        linker.arg("-pthread");
        if target == Target::X86_64UnknownLinuxGnu
            && let Some(runtime_resources) = &runtime_resources
        {
            linker.arg(runtime_resources.join("runtime/continuation.S"));
        }
    }
    if async_plan
        .as_ref()
        .is_some_and(|plan| plan.source_file_read || !plan.file_read_keys.is_empty())
    {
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
        if !aot.native_call_plans.is_empty() {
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
    if let Some(archive) = &archive {
        runtime_archive::verify(archive)?;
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
    }
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    saved["aotToolchain"] = json!(link_toolchain.fingerprint);
    if static_runtime {
        saved["aotRuntime"] = runtime_archive::receipt(target);
    }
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

fn compile_runtime_shim(
    toolchain: &crate::native_clang::TargetClang,
    resources: &Path,
    scratch: &Path,
    shim: &Path,
    asynchronous: bool,
) -> Result<PathBuf, String> {
    let directory = scratch.join("aot-runtime");
    fs::create_dir(&directory).map_err(|error| format!("stage AOT runtime: {error}"))?;
    let source = directory.join("runtime.c");
    let object = directory.join("runtime.o");
    fs::copy(shim, &source).map_err(|error| format!("stage AOT runtime source: {error}"))?;
    let mut compiler = toolchain.command();
    compiler
        .args(["-std=c11", "-O2", "-c", "-I"])
        .arg(resources.join("include"));
    if toolchain.target == Target::X86_64UnknownLinuxGnu {
        compiler.args(["-fPIE", "-pthread"]);
    } else if asynchronous {
        compiler.arg("-pthread");
    }
    compiler.arg(&source).arg("-o").arg(&object);
    crate::compile_cache::compile(
        toolchain,
        compiler,
        &directory,
        &object,
        &source,
        "AOT runtime shim",
    )?;
    Ok(object)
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

pub(crate) fn async_aot_plan(
    artifact: &rinzu_compiler::FrontendArtifact,
    aot: &BaselineAotObject,
) -> Result<Option<AsyncAotPlan>, String> {
    if !rinzu_codegen::uses_async_runtime(&artifact.ir, aot.target) {
        return Ok(None);
    }
    let dispatch =
        rinzu_codegen::async_dispatch(&artifact.ir, aot).map_err(|error| format!("{error:#}"))?;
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
                    "async AOT runtime service `{service}` is not implemented"
                ));
            }
            None => {}
        }
    }
    file_read_keys.sort_unstable();
    let source_file_read = artifact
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
        });
    let source_timer = artifact
        .ir
        .source_native_signatures
        .iter()
        .any(|signature| {
            matches!(
                &signature.binding,
                rinzu_compiler::ast::NativeBinding::Runtime(rinzu_compiler::RuntimeFunction::Sleep)
            )
        });
    Ok(Some(AsyncAotPlan {
        dispatch,
        file_read_keys,
        source_file_read,
        source_timer,
    }))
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
            "functions": aot.c_functions,
            "fallbacks": aot.c_fallbacks,
            "sourceBytes": aot.c_function_source.len(),
            "codeBytesScope": "compile.codeBytes counts Cranelift managed code only; C functions are in the runtime translation unit",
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

pub(crate) fn runtime_shim_with_source_packages(
    aot: &BaselineAotObject,
    imports: &[rinzu_compiler::NativeImport],
    async_plan: Option<&AsyncAotPlan>,
    packages: &[crate::source_native_package::BuiltSourcePackage],
    bundle: &Path,
) -> Result<String, String> {
    runtime_shim_with_layout(
        aot,
        imports,
        async_plan,
        packages,
        bundle,
        crate::app_layout::Layout::Sidecars,
    )
}

fn runtime_shim_with_layout(
    aot: &BaselineAotObject,
    imports: &[rinzu_compiler::NativeImport],
    async_plan: Option<&AsyncAotPlan>,
    packages: &[crate::source_native_package::BuiltSourcePackage],
    bundle: &Path,
    layout: crate::app_layout::Layout,
) -> Result<String, String> {
    crate::aot_source_native::plans(aot, packages)?;
    let record_layouts = crate::aot_source_native::record_layouts(aot, packages)?;
    let source = runtime_shim(aot, imports, async_plan, packages);
    let source = source.replace("/* SOURCE_NATIVE_RECORD_LAYOUTS */", &record_layouts);
    if aot.native_call_plans.is_empty() {
        return Ok(source);
    }
    let bundle = Path::new(bundle.file_name().ok_or("source bundle has no filename")?);
    let startup = crate::aot_source_native::startup(aot, packages, bundle, layout)?;
    Ok(source
        .replace("/* SOURCE_NATIVE_STARTUP */", &startup)
        .replace("/* SOURCE_NATIVE_RECORD_LAYOUTS */", &record_layouts))
}

fn runtime_shim(
    aot: &BaselineAotObject,
    native_imports: &[rinzu_compiler::NativeImport],
    async_plan: Option<&AsyncAotPlan>,
    packages: &[crate::source_native_package::BuiltSourcePackage],
) -> String {
    let synchronous_exit_status =
        aot.target == Target::X86_64UnknownLinuxGnu && async_plan.is_none();
    let mut source = String::from(
        "#ifndef RINZU_PROGRAM_API\n#define RINZU_PROGRAM_API static\n#endif\n#include <stdint.h>\n#include <stdio.h>\n#ifndef printf\nstatic int rinzu_report_printf(const char *,...);\n#define printf rinzu_report_printf\n#define RINZU_AOT_BUFFERED_REPORT 1\n#endif\n#include <limits.h>\n#include <stdlib.h>\n#include <string.h>\n#include <pthread.h>\n#include \"rinzu/standalone_interrupt.h\"\n#include \"rinzu/runtime.h\"\n#include \"rinzu/failure.h\"\n#include \"rinzu/error_groups.h\"\n#include \"rinzu/managed_composite.h\"\n#include \"rinzu/native_record.h\"\n#include \"rinzu/native_userdata.h\"\n#include \"rinzu/owner_transition.h\"\n",
    );
    if synchronous_exit_status {
        source.push_str("#define RINZU_AOT_SYNC_EXIT_STATUS 1\n");
    }
    source.push_str("/* RINZU_JIT_PROGRAM_BEGIN */\n");
    source.push_str(&aot.data_schema_c);
    source.push_str(&aot.source_locations_c);
    source.push_str("/* RINZU_JIT_PROGRAM_END */\n");
    source.push_str(include_str!("aot_error_trace.c"));
    source.push_str("/* RINZU_JIT_PROGRAM_BEGIN */\nRINZU_PROGRAM_API const char *rinzu_error_trace_function_name(int64_t function) { switch(function) {\n");
    for function in &aot.functions {
        source.push_str(&format!(
            "case {}: return {};\n",
            function.index,
            crate::resource_report::c_string(&function.name)
        ));
    }
    source
        .push_str("default: rinzu_failure_fatal(); return NULL;} }\n/* RINZU_JIT_PROGRAM_END */\n");
    source.push_str(
        "static rinzu_value_schema_t rinzu_program_schema;\n\
         static pthread_once_t rinzu_program_schema_once = PTHREAD_ONCE_INIT;\n\
         static void rinzu_init_program_schema(void) { if (rinzu_value_schema_init(&rinzu_program_schema, rinzu_program_types, sizeof rinzu_program_types / sizeof *rinzu_program_types)) rinzu_failure_fatal(); }\n\
         /* RINZU_JIT_SHARED_BEGIN */\n\
",
    );
    source.push_str(include_str!("aot_context.h"));
    source.push_str("/* RINZU_JIT_SHARED_END */\n\
         RINZU_PROGRAM_API __attribute__((noinline, cold)) void rinzu_context_configure_data(rinzu_managed_data_t *data) { if (pthread_once(&rinzu_program_schema_once, rinzu_init_program_schema) || rinzu_managed_configure_values(data, &rinzu_program_schema)) rinzu_failure_fatal(); rinzu_configure_program_sources(data); }\n\
         /* RINZU_JIT_SHARED_BEGIN */\nRINZU_PROGRAM_API void rinzu_context_configure_data(rinzu_managed_data_t *);\nstatic inline rinzu_managed_data_t *rinzu_context_data(RinzuContext *context) { rinzu_managed_data_t *data = context->shared_data ? context->shared_data : &context->data; if (!data->schema) rinzu_context_configure_data(data); return data; }\n/* RINZU_JIT_SHARED_END */\n",
    );
    source.push_str(rinzu_runtime::stdio::C_SOURCE);
    source.push_str(include_str!("aot_report.c"));
    source.push_str(rinzu_runtime::data::display::C_SOURCE);
    source.push_str(include_str!("aot_transition.c"));
    source.push_str(include_str!("aot_return.c"));
    source.push_str(include_str!("aot_userdata.c"));
    if aot
        .native_call_plans
        .iter()
        .any(|plan| plan.signature.is_supplant)
    {
        source.push_str("#define RINZU_AOT_HAS_SUPPLANT 1\n#include \"rinzu/supplant.h\"\n#include \"rinzu/owner_dispatcher.h\"\n#include <sched.h>\n");
    }
    let records = include_str!("aot_native_record.c");
    if aot.native_record_schemas.is_empty() {
        source.push_str(&records.replace("/* SOURCE_NATIVE_RECORD_LAYOUTS */", "/* RINZU_JIT_PROGRAM_BEGIN */\nstatic const rinzu_native_record_layout_t rinzu_native_record_layouts[] = {{0,0,0,0,NULL}};\nstatic const size_t rinzu_native_record_layout_count = 0;\n/* RINZU_JIT_PROGRAM_END */\n"));
    } else {
        source.push_str(records);
    }
    source.push_str("/* RINZU_JIT_PROGRAM_BEGIN */\n#ifndef RINZU_JIT_FUNCTION_COUNT\n");
    for function in &aot.functions {
        let mut parameters = vec!["void *context".to_owned()];
        parameters
            .extend((0..function.parameter_count).map(|index| format!("int64_t argument_{index}")));
        source.push_str(&format!(
            "extern int64_t {}({});\n",
            function.symbol,
            parameters.join(", ")
        ));
    }
    source.push_str("#endif\n/* RINZU_JIT_PROGRAM_END */\n");
    if aot.native_call_plans.is_empty() {
        source.push_str("RINZU_PROGRAM_API void rinzu_aot_source_native_startup(void) {}\nRINZU_PROGRAM_API int rinzu_aot_source_native_baseline(void) { return 1; }\nRINZU_PROGRAM_API void rinzu_aot_source_native_evidence(void) {}\n");
    } else {
        source.push_str("#include \"rinzu/native_input.h\"\n");
        source.push_str("#define RINZU_AOT_HAS_SOURCE_NATIVE 1\nstatic void *rinzu_aot_callback_parent_scope(RinzuContext *);\nstatic void *rinzu_aot_callback_enter_scope(RinzuContext *,void *);\nstatic void rinzu_aot_callback_leave_scope(RinzuContext *,void *);\n");
        if async_plan.is_none() {
            source.push_str("static void *rinzu_aot_callback_parent_scope(RinzuContext *context) {(void)context;return NULL;}\nstatic void *rinzu_aot_callback_enter_scope(RinzuContext *context,void *scope) {(void)context;if(scope)_Exit(86);return NULL;}\nstatic void rinzu_aot_callback_leave_scope(RinzuContext *context,void *scope) {(void)context;if(scope)_Exit(86);}\n");
        }
        source.push_str(&include_str!("aot_source_native.c").replace(
            "/* SOURCE_NATIVE_PLANS */",
            &crate::aot_source_native::plans(aot, packages).expect("validated source native plans"),
        ));
    }
    for import in native_imports {
        source.push_str(&format!(
            "extern rinzu_status_t {}(const rinzu_native_invocation_context_v1_t *, const int64_t *, size_t, int64_t *);\n",
            import.symbol
        ));
    }
    if let Some(plan) = async_plan {
        if plan.source_file_read || !plan.file_read_keys.is_empty() {
            source.push_str("#define RINZU_AOT_HAS_FILE_READ 1\n");
        }
        if plan.source_timer {
            source.push_str("#define RINZU_AOT_HAS_TIMER 1\n");
        }
        source.push_str(include_str!("aot_source_async.c"));
        source.push_str(&format!(
            "_Static_assert(RINZU_ASYNC_HANDLE_BASE == UINT64_C({}), \"private Future handle base\");\n",
            rinzu_codegen::C_ASYNC_HANDLE_BASE
        ));
        if aot
            .native_call_plans
            .iter()
            .any(|plan| plan.signature.is_supplant)
        {
            source.push_str(include_str!("aot_supplant.c"));
        }
    } else {
        source.push_str("#define ASYNC_EVENT(raw, kind, future) ((void)0)\n#define rinzu_aot_async_observe(context, failure) ((void)0)\n#define rinzu_aot_async_cancelled(context) ((context)->cancel_requested)\n#define rinzu_aot_async_root_shutdown(context) 0\n");
        if synchronous_exit_status {
            source.push_str(&format!(
                "int64_t rinzu_baseline_task_control(void *raw, int64_t kind, int64_t status) {{\n  if (kind != {}) rinzu_failure_fatal();\n  if (status < 0 || status > 255) return 0;\n  ((RinzuContext *)raw)->exit_status = (int)status;\n  return 1;\n}}\n",
                rinzu_compiler::TaskControlKind::ExitStatus as u8
            ));
        } else {
            source.push_str("int64_t rinzu_baseline_task_control(void *raw,int64_t kind,int64_t future) {(void)raw;(void)kind;(void)future;rinzu_failure_fatal();return 0;}\n");
        }
    }
    if aot.uses_direct_c_context() {
        source.push_str(&format!(
            "_Static_assert(offsetof(RinzuContext, pending) + offsetof(rinzu_failure_state_t, current) + offsetof(rinzu_failure_t, primary) == {}, \"private pending primary offset\");\n\
             _Static_assert(sizeof(((RinzuContext *)0)->pending.current.primary) == 8, \"private pending primary width\");\n\
             _Static_assert(_Alignof(RinzuContext) >= 8, \"private Context alignment\");\n",
            rinzu_codegen::C_CONTEXT_PENDING_PRIMARY_OFFSET
        ));
        source.push_str(&format!(
            "_Static_assert(offsetof(RinzuContext, failure_origin) == {}, \"private failure origin offset\");\n\
             _Static_assert(sizeof(((RinzuContext *)0)->failure_origin) == 8, \"private failure origin width\");\n",
            rinzu_codegen::C_CONTEXT_FAILURE_ORIGIN_OFFSET
        ));
    }
    source.push_str(include_str!("aot_safepoint.c"));
    source.push_str(include_str!("aot_control.c"));
    source.push_str(
        "int64_t rinzu_baseline_resolve_dispatch(void *raw, int64_t function) {\n\
           (void)raw;\n\
         #ifdef RINZU_JIT_FUNCTION_COUNT\n\
           if ((uint64_t)function >= RINZU_JIT_FUNCTION_COUNT) return 0;\n\
           return (int64_t)rinzu_jit_functions[function];\n\
         #else\n\
           switch (function) {\n",
    );
    append_dispatch_cases(&mut source, &aot.functions);
    source.push_str("    default: return 0;\n  }\n#endif\n}\n\n");
    source.push_str(include_str!("aot_collections.c"));
    source.push_str(include_str!("aot_arguments.c"));
    if aot.uses_json {
        source.push_str(include_str!("aot_json.c"));
    }
    source.push_str(include_str!("aot_data.c"));
    source.push_str(include_str!("aot_stdio.c"));
    source.push_str(include_str!("aot_errors.c"));
    source.push_str(&format!(
        "#define RINZU_RESOURCE_SOURCES {}\n#include \"rinzu/resource_report.h\"\n",
        crate::resource_report::c_string(&serde_json::to_string(&aot.source_files).unwrap())
    ));
    source.push_str(include_str!("aot_value_ops.c"));

    if !native_imports.is_empty() {
        source.push_str(
            "static int64_t rinzu_aot_invoke_handler(void *raw, uint64_t handler) {\n\
           ((RinzuContext *)raw)->callback_dispatches += 1; ASYNC_EVENT(raw, RINZU_EVENT_CALLBACK_ENTER, 0);\n\
           int64_t address = rinzu_baseline_resolve_dispatch(raw, (int64_t)handler);\n\
           if (address == 0) return 0;\n\
           int64_t (*callable)(void *) = (int64_t (*)(void *))(intptr_t)address;\n\
           int64_t result = callable(raw); rinzu_baseline_leave_dispatch(raw); ASYNC_EVENT(raw, RINZU_EVENT_CALLBACK_LEAVE, 0); return result;\n\
         }\n",
        );
    }
    source.push_str(
        "/* RINZU_JIT_PROGRAM_BEGIN */\nint64_t rinzu_baseline_native_invoke(void *raw, int64_t key, int64_t count, int64_t a0, int64_t a1, int64_t a2, int64_t a3, int64_t a4, int64_t a5, int64_t a6, int64_t a7) {\n\
           RinzuContext *context = raw;\n\
           if (count < 0 || count > 8) { rinzu_failure_fail(&context->pending, 3, context->source); return 0; }\n\
           int64_t arguments[8] = {a0, a1, a2, a3, a4, a5, a6, a7}; (void)arguments;\n",
    );
    if !native_imports.is_empty() {
        source.push_str("rinzu_native_invocation_context_v1_t invocation = {sizeof(invocation), RINZU_ABI_VERSION, raw, rinzu_aot_invoke_handler};\n");
    }
    source.push_str(
        "int64_t result = 0; rinzu_status_t status = RINZU_STATUS_UNSUPPORTED;\n\
           switch ((uint64_t)key) {\n",
    );
    for import in native_imports {
        source.push_str(&format!(
            "    case UINT64_C(0x{:016x}): ASYNC_EVENT(raw, RINZU_EVENT_NATIVE_ENTER, 0); status = {}(&invocation, arguments, (size_t)count, &result); ASYNC_EVENT(raw, RINZU_EVENT_NATIVE_LEAVE, 0); break;\n",
            import.import_key, import.symbol
        ));
    }
    if let Some(plan) = async_plan {
        for key in &plan.file_read_keys {
            source.push_str(&format!("    case UINT64_C(0x{key:016x}): if (count != 1) rinzu_failure_fatal(); return rinzu_baseline_async_file(raw, a0);\n"));
        }
    }
    source.push_str(
        "    default: break;\n  }\n  if (status != RINZU_STATUS_OK) { rinzu_failure_fail(&context->pending, 3, context->source); return 0; }\n  return result;\n}\n\n",
    );
    source.push_str("/* RINZU_JIT_PROGRAM_END */\n");
    if let Some(plan) = async_plan {
        append_async_main(&mut source, aot, plan);
    } else {
        source.push_str(include_str!("aot_sync_main.c"));
        let entry = &aot.functions[aot.entry_index];
        source.push_str(&format!(
            "int main(int argc, char **argv) {{\n  return rinzu_aot_sync_run(argc, argv, {}, {}, UINT64_C({}), {}, {});\n}}\n",
            aot.entry_symbol,
            crate::resource_report::c_string(&entry.name),
            entry.source.file,
            entry.source.start_byte,
            entry.source.end_byte,
        ));
    }
    source.push_str(&aot.c_function_source);
    source
}

fn append_dispatch_cases(source: &mut String, functions: &[AotFunctionMetadata]) {
    source.push_str("/* RINZU_JIT_AOT_ONLY_BEGIN */\n");
    for function in functions {
        source.push_str(&format!(
            "    case {}: return (int64_t)(intptr_t)&{};\n",
            function.index, function.symbol
        ));
    }
    source.push_str("/* RINZU_JIT_AOT_ONLY_END */\n");
}

fn append_async_main(source: &mut String, aot: &BaselineAotObject, plan: &AsyncAotPlan) {
    if !plan.dispatch.workers.is_empty() {
        source.push_str("#define RINZU_AOT_HAS_CPU_WORKERS 1\n");
    }
    source.push_str(include_str!("aot_typed_worker.c"));
    source.push_str(
        "/* RINZU_JIT_PROGRAM_BEGIN */\nRINZU_PROGRAM_API void rinzu_aot_async_prepare(RinzuAsyncTask *task) {\n  switch (task->index) {\n",
    );
    for (&index, callee) in &plan.dispatch.callees {
        let function = &aot.functions[index];
        let validation = callee.parameters.iter().enumerate().map(|(index, parameter)| format!("if (rinzu_managed_slot_valid(rinzu_context_data(&task->context), {ty}, (rinzu_managed_slot_t){{task->arguments[{index}], {reference}}})) rinzu_failure_fatal();", ty = parameter.ty, reference = u8::from(parameter.managed))).collect::<Vec<_>>().join(" ");
        let roots = callee
            .parameters
            .iter()
            .enumerate()
            .filter(|(_, parameter)| parameter.rooted)
            .map(|(index, _)| format!("task->arguments[{index}]"))
            .collect::<Vec<_>>();
        let publish = if roots.is_empty() {
            "rinzu_managed_publish(&task->context.roots, NULL, 0);".to_owned()
        } else {
            format!(
                "uint64_t roots[] = {{{}}}; rinzu_managed_publish(&task->context.roots, roots, {});",
                roots.join(", "),
                roots.len()
            )
        };
        source.push_str(&format!(
            "    case {index}: {{ if (task->count != {count} || task->future->result_kind != {result}) rinzu_failure_fatal(); task->result_type = {result_type}; task->function_source = (rinzu_source_position_t){{UINT64_C({file}), {start}, {end}, 1}}; task->function_label = {label}; task->context.source = task->function_source; {validation} {publish} return; }}\n",
            count = callee.parameters.len(), result = callee.result_kind,
            result_type = callee.result_type,
            file = function.source.file, start = function.source.start_byte, end = function.source.end_byte,
            label = crate::resource_report::c_string(&function.name),
        ));
    }
    source.push_str("    default: rinzu_failure_fatal();\n  }\n}\nRINZU_PROGRAM_API int64_t rinzu_aot_async_entry(RinzuAsyncTask *task) {\n  switch (task->index) {\n");
    for (&index, callee) in &plan.dispatch.callees {
        let arguments = (0..callee.parameters.len())
            .map(|index| format!(", (int64_t)task->arguments[{index}]"))
            .collect::<String>();
        source.push_str(&format!(
            "    case {index}: return {symbol}(&task->context{arguments});\n",
            symbol = aot.functions[index].symbol
        ));
    }
    source.push_str("    default: rinzu_failure_fatal(); return 0;\n  }\n}\n");
    for (&index, worker) in &plan.dispatch.workers {
        if !worker.parameters.is_empty() {
            let kinds = worker
                .parameters
                .iter()
                .map(|parameter| parameter.ty.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            source.push_str(&format!(
                "static const size_t rinzu_worker_types_{}[] = {{{kinds}}};\n",
                index
            ));
        }
        let arguments = (0..worker.parameters.len())
            .map(|index| format!(", (int64_t)future->arguments[{index}]"))
            .collect::<String>();
        source.push_str(&format!(r#"
static void rinzu_worker_run_{index}(rinzu_async_future_t *future) {{
  RinzuContext context = {{0}}; context.source = future->source; context.worker = future;
  const char *cancel = getenv("RINZU_CANCEL_WORKER_AFTER_POLLS"); if (cancel) context.cancel_after = strtoull(cancel, NULL, 10);
  const char *shutdown = getenv("RINZU_SHUTDOWN_WORKER_AFTER_POLLS"); if (shutdown) context.shutdown_after = strtoull(shutdown, NULL, 10);
  if (rinzu_aot_typed_prepare_worker(&context, future)) {{
    future->worker_body_entered = 1;
    rinzu_activity_t *activity=rinzu_owner_activity_prepare(rinzu_context_transitions(&context),RINZU_ACTIVITY_MANAGED,{label},future->source.file,future->source.start_byte,future->source.end_byte,context.roots.depth);
    rinzu_async_attach_native_board(future,activity->board);
    rinzu_activity_start(activity);
    future->result_slot = (uint64_t){symbol}(&context{arguments});
    rinzu_activity_end(activity);
    future->failure = context.pending.current; context.pending.current = (rinzu_failure_t){{0}};
    future->observed = context.pending.observed; context.pending.observed = NULL; context.pending.observed_count = 0;
    if (!future->failure.primary) rinzu_aot_typed_encode_result(&context, future);
    rinzu_baseline_leave_dispatch(&context);
  }}
  rinzu_aot_typed_finish_worker(&context, future);
}}
"#, symbol = aot.functions[index].symbol, label = crate::resource_report::c_string(&aot.functions[index].name)));
    }
    source.push_str("RINZU_PROGRAM_API rinzu_async_future_t *rinzu_aot_worker_request(RinzuContext *context, int64_t index, const uint64_t *arguments, int64_t count) {\n  (void)context; (void)arguments; (void)count;\n  switch (index) {\n");
    for (&index, worker) in &plan.dispatch.workers {
        let kinds = if worker.parameters.is_empty() {
            "NULL".into()
        } else {
            format!("rinzu_worker_types_{}", index)
        };
        source.push_str(&format!("    case {index}: if (count != {count}) rinzu_failure_fatal(); return rinzu_aot_typed_worker(context, {kinds}, arguments, {count}, {result}, {result_type}, rinzu_worker_run_{index}, {label});\n", count = worker.parameters.len(), result = worker.result_kind, result_type = worker.result_type, label = crate::resource_report::c_string(&aot.functions[index].name)));
    }
    source.push_str("    default: rinzu_failure_fatal(); return NULL;\n  }\n}\n");
    source.push_str(include_str!("aot_async_main.c"));
    let entry = &aot.functions[aot.entry_index];
    source.push_str(&format!(
        "int main(int argc, char **argv) {{\n  return rinzu_aot_async_run(argc, argv, &{}, {}, UINT64_C({}), {}, {});\n}}\n",
        aot.entry_symbol,
        crate::resource_report::c_string(&entry.name),
        entry.source.file,
        entry.source.start_byte,
        entry.source.end_byte,
    ));
    source.push_str("/* RINZU_JIT_PROGRAM_END */\n");
}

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
