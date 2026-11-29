//! Compiled Main continuations share the C runtime used by AOT, while managed
//! bodies and physical ABI stubs are finalized Cranelift JIT code.
use rinzu_abi::target::Target;
#[cfg(any(
    test,
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
use rinzu_codegen::BaselineOptions;
use rinzu_codegen::{
    BaselineAotObject, CompiledRuntimeLibrary, PreparedAsyncJit, source_async_jit_plans,
};
use rinzu_compiler::{FrontendArtifact, Manifest};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, OsString, c_char};
use std::path::{Path, PathBuf};

mod managed_cache;

pub struct CompiledAsyncRun {
    pub output: String,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    pub source_files: BTreeMap<u64, String>,
    pub exit_code: i32,
    pub compile: rinzu_codegen::CompileEvidence,
    pub executable_mappings: usize,
    pub icache_flushes: usize,
    pub rx_transitions: usize,
    pub rwx_mappings: usize,
    pub retired: bool,
}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
thread_local! {static PREPARATION_PROBE: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn enable_preparation_probe() {
    PREPARATION_PROBE.with(|probe| probe.set(true));
}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
thread_local! {static FOREIGN_RETURN_PROBE: std::cell::Cell<Option<usize>> = const {std::cell::Cell::new(None)};}
#[cfg(test)]
thread_local! {static ERROR_TRACE_PROBE: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn configure_error_trace_probe() {
    ERROR_TRACE_PROBE.with(|probe| probe.set(true));
}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn configure_foreign_return_probe(count: usize) {
    FOREIGN_RETURN_PROBE.with(|probe| probe.set(Some(count)));
}
fn checked<T>(value: std::io::Result<T>) -> Result<T, String> {
    rinzu_runtime::allocation::checked_io(value).map_err(|error| error.to_string())
}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub fn run(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    cancel_after: Option<usize>,
    shutdown_after: Option<usize>,
    record_evidence: bool,
) -> Result<CompiledAsyncRun, String> {
    run_configured(
        manifest,
        artifact,
        RunOptions {
            cancel_after,
            shutdown_after,
            record_evidence,
            ..Default::default()
        },
    )
}
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub fn run_with_resource_report(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    resource_config: Option<&rinzu_runtime::resource_report::Config>,
) -> Result<CompiledAsyncRun, String> {
    run_with_observation(
        manifest,
        artifact,
        resource_config,
        false,
        &[],
        Default::default(),
    )
}
pub(crate) fn run_with_observation(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    resource_config: Option<&rinzu_runtime::resource_report::Config>,
    show_trace: bool,
    arguments: &[OsString],
    preparation: crate::RunPreparation<'_>,
) -> Result<CompiledAsyncRun, String> {
    run_configured(
        manifest,
        artifact,
        RunOptions {
            dependencies: preparation.dependencies,
            frontend_generation: preparation.frontend_generation,
            on_ready: preparation.on_ready,
            record_evidence: show_trace,
            resource_config,
            arguments,
            ..Default::default()
        },
    )
}

#[cfg(any(
    test,
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub(crate) fn run_for_equivalence(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    options: BaselineOptions,
    cancel_worker_after: Option<usize>,
    arguments: &[OsString],
) -> Result<CompiledAsyncRun, String> {
    run_configured(
        manifest,
        artifact,
        RunOptions {
            cancel_after: options.cancel_after_polls,
            cancel_worker_after,
            shutdown_after: options.shutdown_after_polls,
            record_evidence: true,
            capture_error_trace: options.capture_error_trace,
            arguments,
            ..Default::default()
        },
    )
}

#[derive(Default)]
struct RunOptions<'a, 'ready> {
    dependencies: Option<crate::native_package::PreparedDependencies>,
    frontend_generation: Option<&'a str>,
    on_ready: Option<&'ready mut dyn FnMut()>,
    cancel_after: Option<usize>,
    cancel_worker_after: Option<usize>,
    shutdown_after: Option<usize>,
    record_evidence: bool,
    capture_error_trace: bool,
    resource_config: Option<&'a rinzu_runtime::resource_report::Config>,
    arguments: &'a [OsString],
}

fn run_configured(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    mut options: RunOptions<'_, '_>,
) -> Result<CompiledAsyncRun, String> {
    let dependencies = options.dependencies.take();
    #[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
    let foreign_return_probe = FOREIGN_RETURN_PROBE
        .with(std::cell::Cell::take)
        .unwrap_or(0);
    #[cfg(not(all(test, target_os = "macos", target_arch = "aarch64")))]
    let foreign_return_probe = 0;
    #[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
    let runtime_image =
        if PREPARATION_PROBE.with(std::cell::Cell::take) || foreign_return_probe != 0 {
            include_bytes!(concat!(env!("OUT_DIR"), "/rinzu_jit_probe")).as_slice()
        } else {
            RUNTIME_IMAGE
        };
    #[cfg(not(all(test, target_os = "macos", target_arch = "aarch64")))]
    let runtime_image = RUNTIME_IMAGE;
    let _timing = rinzu_compiler::timing::span("jit.total");
    crate::jit_progress::phase("Compiling JIT code");
    let native_bindings = artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports)
        .map(|import| (import.export_name.clone(), import.import_key))
        .collect::<HashMap<_, _>>();
    let plans_timing = rinzu_compiler::timing::span("jit.plans");
    let aot = source_async_jit_plans(&artifact.ir, "main").map_err(|error| {
        crate::cli_diagnostics::stage_failure(
            Some(&manifest.root.join(&manifest.entry)),
            "async runtime code generation",
            None,
            &format!("{error:#}"),
        )
    })?;
    drop(plans_timing);
    // Lowering does not resolve symbols or publish executable memory. Native
    // preparation stays on the caller's thread, as do linking and execution.
    let symbols = runtime_symbol_names(&aot);
    let (runtime, (mut code, pending)) = std::thread::scope(|scope| {
        let prepare_managed = || {
            let _timing = rinzu_compiler::timing::span("jit.managed");
            managed_cache::prepare(
                manifest,
                artifact,
                &aot,
                &native_bindings,
                &symbols,
                options.frontend_generation,
            )
            .map_err(|error| {
                crate::cli_diagnostics::stage_failure(
                    None,
                    "async JIT code generation",
                    None,
                    &format!("{error:#}"),
                )
            })
        };
        let worker = if std::thread::available_parallelism().is_ok_and(|count| count.get() > 1) {
            std::thread::Builder::new()
                .name("rinzu-jit".into())
                .stack_size(8 * 1024 * 1024)
                .spawn_scoped(scope, prepare_managed)
                .ok()
        } else {
            None
        };
        let runtime = prepare_runtime(manifest, artifact, &aot, dependencies, runtime_image);
        let managed = match worker {
            Some(worker) => worker
                .join()
                .map_err(|_| "async JIT preparation panicked".to_owned())?,
            None => prepare_managed(),
        };
        Ok::<_, String>((runtime?, managed?))
    })?;
    let descriptor_timing = rinzu_compiler::timing::span("jit.descriptor");
    code.describe_application(&artifact.ir, &aot, runtime.native.as_ref())
        .map_err(|error| format!("emit async JIT descriptor: {error:#}"))?;
    drop(descriptor_timing);
    run_image(
        &manifest.root,
        aot,
        runtime,
        code,
        symbols,
        pending,
        options,
        foreign_return_probe as u64,
    )
}

struct PreparedRuntime {
    directory: crate::verify_capture::TemporaryDirectory,
    library: PathBuf,
    sdk_cache: Vec<crate::source_native_package::PendingEarlySdkCache>,
    native: Option<rinzu_codegen::aot_native::NativeAot>,
    legacy_imports: Vec<rinzu_codegen::NativePackageArtifact>,
}

const RUNTIME_IMAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/rinzu_jit_runtime"));

/// C calls this transaction once, after its native startup has validated all
/// descriptors/providers and before managed Main can run or terminate us.
struct Publication<'runtime, 'ready> {
    managed: Option<managed_cache::Pending>,
    runtime: &'runtime mut PreparedRuntime,
    on_ready: Option<&'ready mut dyn FnMut()>,
}

extern "C" fn publish_caches(raw: *mut std::ffi::c_void) {
    // SAFETY: run_image retains this exclusive stack value throughout the
    // synchronous rinzu_jit_run call; the private C API calls it only once.
    let publication = unsafe { &mut *raw.cast::<Publication<'_, '_>>() };
    if let Some(cache) = publication.managed.take() {
        cache.store();
    }
    for cache in publication.runtime.sdk_cache.drain(..) {
        cache.store();
    }
    if let Some(publish) = publication.on_ready.take() {
        publish();
    }
}

fn prepare_runtime(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    aot: &BaselineAotObject,
    dependencies: Option<crate::native_package::PreparedDependencies>,
    image: &[u8],
) -> Result<PreparedRuntime, String> {
    crate::jit_progress::phase("Preparing native dependencies");
    let mut built =
        crate::native_package::build_artifact_with_dependencies(manifest, artifact, dependencies)?;
    let directory = crate::verify_capture::TemporaryDirectory(built.directory.clone());
    let sdk_cache = built
        .source_packages
        .iter_mut()
        .filter_map(|package| package.pending_early_cache.take())
        .collect();
    let imports = artifact
        .sdk_packages
        .iter()
        .flat_map(|package| &package.native_imports)
        .filter(|import| import.runtime_service.is_none())
        .cloned()
        .collect::<Vec<_>>();
    let bundle = built.directory.join("source-packages");
    let publication = crate::input::publication_directory(manifest, artifact, &built.directory);
    crate::source_package_bundle::save_to(&built.source_packages, &[&bundle, &publication])?;
    let native = crate::aot_source_native::static_app(
        aot,
        &built.source_packages,
        &imports,
        &crate::aot::file_read_imports(artifact)?,
        &bundle,
        crate::app_layout::Layout::Sidecars,
    )?;
    built.verify_inputs()?;
    crate::jit_progress::phase("Preparing JIT runtime");
    let library = directory
        .0
        .join(aot.target.shared_library_name("rinzu-jit-runtime"));
    let _timing = rinzu_compiler::timing::span("jit.runtime.install");
    checked(std::fs::write(&library, image))?;
    Ok(PreparedRuntime {
        directory,
        library,
        sdk_cache,
        native,
        legacy_imports: built.artifacts,
    })
}

fn runtime_symbol_names(aot: &BaselineAotObject) -> Vec<String> {
    let mut symbols = Vec::new();
    for symbol in [
        "poll",
        "set_source",
        "set_source_packed",
        "observe_source",
        "has_failure",
        "function_entry",
        "publish_roots",
        "prepare_roots",
        "commit_roots",
        "publish_roots_poll",
        "commit_roots_poll",
        "commit_proven_roots_poll",
        "commit_proven_roots_poll_owner_proven",
        "commit_partial_roots_poll",
        "commit_partial_roots_poll_owner_proven",
        "commit_roots_poll_owner_proven",
        "publish_roots_poll_owner_proven",
        "project_owner_proven",
        "construct_owner_proven",
        "data_operation_owner_proven",
        "bytes_slice_payload_owner_proven",
        "indexed_option_owner_proven",
        "bytes_read_int64_le_owner_proven",
        "bytes_int_length_owner_proven",
        "string_scalar_length_owner_proven",
        "collection_length_owner_proven",
        "construct",
        "update_record_field",
        "data_operation",
        "bytes_slice_payload",
        "indexed_option",
        "bytes_read_int64_le",
        "bytes_int_length",
        "string_scalar_length",
        "collection_length",
        "project",
        "store_field",
        "bytes",
        "bytes_pad",
        "bytes_length",
        "enum_variant",
        "value_compare",
        "checked_arithmetic",
        "scalar_arithmetic",
        "scalar_compare",
        "scalar_convert",
        "has_error",
        "catch_error",
        "string",
        "error_message",
        "error_data",
        "stdout",
        "format_string",
        "utf8_length",
        "task_control",
        "string_compare",
        "begin_cleanup",
        "end_cleanup",
        "resolve_dispatch",
        "leave_dispatch",
        "retain_return",
        "native_invoke",
        "async_spawn",
        "async_await",
        "async_call",
        "async_service",
        "task_scope",
        "task_error_origin",
        "check_local",
        "record_task_error",
        "take_task_errors",
    ] {
        symbols.push(format!("rinzu_baseline_{symbol}"));
    }
    if !aot.native_call_plans.is_empty() {
        for helper in [
            "prepare", "address", "words", "returned", "close", "settle", "read", "release",
        ] {
            symbols.push(format!("rinzu_baseline_source_native_{helper}"));
        }
    }
    if aot
        .native_call_plans
        .iter()
        .any(|plan| plan.signature.is_supplant)
    {
        for helper in ["reserve", "start", "settle"] {
            symbols.push(format!("rinzu_baseline_supplant_{helper}"));
        }
    }
    symbols
}

fn run_image(
    package_root: &Path,
    aot: BaselineAotObject,
    mut runtime: PreparedRuntime,
    managed: PreparedAsyncJit,
    symbol_names: Vec<String>,
    pending: Option<managed_cache::Pending>,
    options: RunOptions<'_, '_>,
    foreign_return_probe: u64,
) -> Result<CompiledAsyncRun, String> {
    let RunOptions {
        arguments,
        on_ready,
        capture_error_trace,
        ..
    } = options;
    #[cfg(test)]
    let capture_error_trace = ERROR_TRACE_PROBE.with(std::cell::Cell::take) || capture_error_trace;
    let linux = aot.target == Target::X86_64UnknownLinuxGnu;
    crate::jit_progress::phase("Loading and validating JIT code");
    // The startup transaction validates the saved descriptors and native
    // images before executing the program. Open only the runtime image here.
    let mut library = {
        let _timing = rinzu_compiler::timing::span("jit.runtime.dlopen");
        CompiledRuntimeLibrary::open(&runtime.library)
            .map_err(|error| format!("load async runtime: {error:#}"))?
    };
    let mut names = symbol_names;
    names.extend([
        "rinzu_aot_run_async".into(),
        "rinzu_aot_async_api".into(),
        "rinzu_baseline_async_file".into(),
        "rinzu_baseline_async_timer".into(),
    ]);
    if aot.uses_json {
        names.push("rinzu_aot_json_operation".into());
    }
    if let Some(native) = &runtime.native {
        names.push("rinzu_aot_native_api".into());
        if native.calls.iter().any(|call| call.supplant.is_some()) {
            names.push("rinzu_aot_supplant_api".into());
        }
    }
    let mut symbols: BTreeMap<_, _> = names
        .into_iter()
        .map(|symbol| {
            let address = library.symbol(&symbol).map_err(|error| error.to_string())?;
            Ok((symbol, address))
        })
        .collect::<Result<_, String>>()?;
    let mut imports = Vec::new();
    for artifact in &runtime.legacy_imports {
        let image = CompiledRuntimeLibrary::open(&artifact.library).map_err(|error| {
            format!(
                "load legacy native SDK {}: {error:#}",
                artifact.package_name
            )
        })?;
        for import in artifact
            .imports
            .iter()
            .filter(|import| import.runtime_service.is_none())
        {
            let address = image
                .symbol(&import.symbol)
                .map_err(|error| error.to_string())?;
            if symbols
                .insert(import.symbol.clone(), address)
                .is_some_and(|previous| previous != address)
            {
                return Err(format!("duplicate native JIT symbol {}", import.symbol));
            }
        }
        imports.push(image);
    }
    let code = managed.publish(symbols).map_err(|error| {
        crate::cli_diagnostics::stage_failure(
            None,
            "async JIT code publication",
            None,
            &format!("{error:#}"),
        )
    })?;
    let application = code.application.ok_or("missing async JIT descriptor")?;
    let mut result = CompiledAsyncRun {
        output: String::new(),
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        source_files: aot.source_files,
        exit_code: 0,
        compile: code.compile.clone(),
        executable_mappings: code.executable_mappings,
        icache_flushes: code.icache_flushes,
        rx_transitions: code.rx_transitions,
        rwx_mappings: code.rwx_mappings,
        retired: false,
    };
    if result.rwx_mappings != 0
        || result.executable_mappings == 0
        || result.rx_transitions != result.executable_mappings
        || result.icache_flushes
            != result.executable_mappings * usize::from(aot.target.jit_flushes_instruction_cache())
        || result.compile.code_size == 0
    {
        return Err("compiled async code publication failed".into());
    }
    let anchor = runtime.directory.0.join("jit-entry");
    // Symlink targets are resolved relative to the generated runtime directory,
    // while CLI package paths can be relative to the caller's working directory.
    let package_root = checked(package_root.canonicalize())?;
    checked(std::os::unix::fs::symlink(
        &package_root,
        anchor.with_file_name("jit-entry.resources"),
    ))?;
    let anchor = CString::new(anchor.to_str().ok_or("runtime anchor is not UTF-8")?)
        .map_err(|error| error.to_string())?;
    let argc = arguments
        .len()
        .checked_add(1)
        .and_then(|count| std::ffi::c_int::try_from(count).ok())
        .ok_or("too many program arguments for the C runtime")?;
    let strings = arguments
        .iter()
        .map(|argument| CString::new(argument.as_encoded_bytes()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "program argument contains a NUL byte")?;
    let mut argv: Vec<_> = std::iter::once(&anchor)
        .chain(&strings)
        .map(|value| value.as_ptr().cast_mut())
        .chain(std::iter::once(std::ptr::null_mut()))
        .collect();
    let canonical_directory = checked(runtime.directory.0.canonicalize())?;
    let directory = CString::new(
        canonical_directory
            .to_str()
            .ok_or("runtime directory is not UTF-8")?,
    )
    .map_err(|error| error.to_string())?;
    #[derive(Default)]
    #[repr(C)]
    struct RuntimeTimings {
        native_startup: u64,
        native_dlopen: u64,
        native_images: u64,
        main: u64,
    }
    let mut runtime_timings = RuntimeTimings::default();
    #[repr(C)]
    struct RuntimeOptions {
        directory: *const c_char,
        resource_path: *const c_char,
        resource_interval: u64,
        cancel_after: u64,
        shutdown_after: u64,
        cancel_worker_after: u64,
        context_identity: extern "C" fn() -> u64,
        timing: *mut RuntimeTimings,
        ready: extern "C" fn(*mut std::ffi::c_void),
        ready_context: *mut std::ffi::c_void,
        record_evidence: libc::c_int,
        capture_error_trace: libc::c_int,
        foreign_return_probe: u64,
    }
    type Run = unsafe extern "C" fn(
        *const std::ffi::c_void,
        libc::c_int,
        *mut *mut c_char,
        *const RuntimeOptions,
        *mut *mut c_char,
        *mut usize,
    ) -> i32;
    type Free = unsafe extern "C" fn(*mut c_char);
    // SAFETY: these exports have the closed private runtime API prototypes.
    let run: Run = unsafe {
        std::mem::transmute(
            library
                .symbol("rinzu_jit_run")
                .map_err(|error| error.to_string())?,
        )
    };
    // SAFETY: the image exports its matching report-buffer release function.
    let free: Free = unsafe {
        std::mem::transmute(
            library
                .symbol("rinzu_jit_report_free")
                .map_err(|error| error.to_string())?,
        )
    };
    if !linux
        || aot
            .native_call_plans
            .iter()
            .any(|plan| !plan.callbacks.is_empty())
    {
        // Closed physical callback entries can still reach their tombstone.
        library.retain_process_image();
    }
    let mut report = std::ptr::null_mut();
    let mut length = 0;
    let mut publication = Publication {
        managed: pending,
        runtime: &mut runtime,
        on_ready,
    };
    let execute_timing = rinzu_compiler::timing::span("jit.execute");
    let resource_path = options
        .resource_config
        .map(|config| CString::new(config.path.as_os_str().as_encoded_bytes()))
        .transpose()
        .map_err(|_| "resource report path contains a NUL byte")?;
    let config = RuntimeOptions {
        directory: directory.as_ptr(),
        resource_path: resource_path
            .as_ref()
            .map_or(std::ptr::null(), |path| path.as_ptr()),
        resource_interval: options
            .resource_config
            .map_or(0, |config| config.interval_ms),
        cancel_after: options.cancel_after.unwrap_or(0) as u64,
        shutdown_after: options.shutdown_after.unwrap_or(0) as u64,
        cancel_worker_after: options.cancel_worker_after.unwrap_or(0) as u64,
        context_identity: rinzu_runtime::data::native_context_identity,
        timing: if execute_timing.is_active() {
            &mut runtime_timings
        } else {
            std::ptr::null_mut()
        },
        ready: publish_caches,
        ready_context: (&mut publication as *mut Publication<'_, '_>).cast(),
        record_evidence: i32::from(options.record_evidence),
        capture_error_trace: i32::from(capture_error_trace),
        foreign_return_probe,
    };
    // SAFETY: the descriptor points at finalized code and data retained until
    // settlement. Configuration, strings and report slots outlive the call.
    let exit_code = unsafe {
        run(
            application as *const _,
            argc,
            argv.as_mut_ptr(),
            &config,
            &mut report,
            &mut length,
        )
    };
    if execute_timing.is_active() {
        let mut images = rinzu_compiler::timing::span("jit.execute.native_dlopen");
        images.set_counter("images", runtime_timings.native_images);
        images.finish_with_duration(std::time::Duration::from_nanos(
            runtime_timings.native_dlopen,
        ));
        rinzu_compiler::timing::span("jit.execute.native_startup").finish_with_duration(
            std::time::Duration::from_nanos(runtime_timings.native_startup),
        );
        rinzu_compiler::timing::span("jit.execute.runtime_and_program").finish_with_duration(
            std::time::Duration::from_nanos(
                runtime_timings
                    .main
                    .saturating_sub(runtime_timings.native_startup),
            ),
        );
    }
    drop(execute_timing);
    if report.is_null() {
        // SAFETY: an early startup/report error returned before managed entry;
        // no callbacks, tasks or roots were published by the C image.
        unsafe { code.retire() }.map_err(|error| error.to_string())?;
        return Err("compiled async runtime returned no report".into());
    }
    // SAFETY: run returns its owned readable report buffer and exact byte count.
    let output = unsafe { std::slice::from_raw_parts(report.cast::<u8>(), length) }.to_vec();
    // SAFETY: report belongs to this image and has been copied exactly once.
    unsafe { free(report) };
    result.output = String::from_utf8(output).map_err(|error| error.to_string())?;
    result.exit_code = exit_code;
    if !result.output.contains("\"resources\":\"baseline\"") {
        return Err(format!(
            "compiled async runtime leaked resources:\n{}",
            result.output
        ));
    }
    // SAFETY: the shared runtime requires all tasks, Workers, callback gates,
    // roots and continuations to settle before returning its baseline report.
    unsafe { code.retire() }.map_err(|error| error.to_string())?;
    result.retired = true;
    Ok(result)
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod identity_tests {
    use super::*;
    #[test]
    fn embedded_runtime_images_share_context_identities_with_the_host() {
        let root =
            std::env::temp_dir().join(format!("rinzu-context-issuers-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("identity.c");
        std::fs::write(
            &source,
            r#"
#include <stdint.h>
static uint64_t (*issuer)(void);
#define RINZU_CONTEXT_IDENTITY() issuer()
#include "rinzu/native_userdata.h"
uint64_t next_context_identity(uint64_t (*next)(void)) {
  issuer=next;return rinzu_userdata_identity();
}
"#,
        )
        .unwrap();
        let mut identities = vec![rinzu_runtime::data::native_context_identity()];
        for index in 0..2 {
            let path = root.join(format!("identity-{index}.dylib"));
            let output = std::process::Command::new("clang")
                .args(["-std=c11", "-O2", "-dynamiclib"])
                .arg(&source)
                .arg("-I")
                .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include"))
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let library = CompiledRuntimeLibrary::open(&path).unwrap();
            type Next = unsafe extern "C" fn(extern "C" fn() -> u64) -> u64;
            // SAFETY: this fixture export has the exact Next prototype above;
            // the permanent host issuer needs no managed context or code pin.
            let next: Next =
                unsafe { std::mem::transmute(library.symbol("next_context_identity").unwrap()) };
            // SAFETY: both functions and this library remain live during entry.
            identities.push(unsafe { next(rinzu_runtime::data::native_context_identity) });
            identities.push(rinzu_runtime::data::native_context_identity());
        }
        assert!(
            identities.windows(2).all(|pair| pair[0] < pair[1]),
            "{identities:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
