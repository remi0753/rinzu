//! Private, version-locked JIT host. The embedding application owns a sealed
//! package and enforces its own source policy and OS sandbox. During execution
//! only the entry file is overlaid. No build tools or writable caches are used.
use super::{
    PreparedRuntime, RUNTIME_IMAGE, RunOptions, checked, managed_cache, run_image,
    runtime_symbol_names,
};
use crate::{aot_source_native, cli_diagnostics, native_package, source_package_bundle};
use rinzu_codegen::source_async_jit_plans;
use rinzu_compiler::{SourceCache, SourceSnapshot, standard_library};
use std::path::Path;

pub(crate) fn command(args: Vec<String>) -> Result<u8, String> {
    let (directory, input, check) = match args.as_slice() {
        [mode, root] if mode == "prepare" => (root, None, false),
        [mode, root, input] if mode == "run" || mode == "check" => {
            (root, Some(input), mode == "check")
        }
        _ => {
            return Err(
                "expected __script-host prepare <root> or {run|check} <root> <source>".into(),
            );
        }
    };
    let directory = checked(Path::new(directory).canonicalize())?;
    let package = directory.join("jit-entry.resources");
    let bundle = directory.join("source-packages");
    let library = directory.join("jit-runtime.dylib");
    let Some(input) = input else {
        let context = crate::input::check(&package, &Default::default(), &Default::default())?;
        let built = native_package::build_artifact(&context.metadata, &context.artifact)?;
        let _scratch = crate::verify_capture::TemporaryDirectory(built.directory.clone());
        source_package_bundle::save(&built.source_packages, &bundle)?;
        built.verify_inputs()?;
        standard_library::write_resources(&directory.join("stdlib"))?;
        checked(std::fs::write(library, RUNTIME_IMAGE))?;
        managed_cache::precompile(&directory, &context.artifact)?;
        return Ok(0);
    };
    if standard_library::installed_resource_root()?.as_deref() != Some(&directory.join("stdlib"))
        || checked(std::fs::read(&library))? != RUNTIME_IMAGE
    {
        return Err("incompatible prepared script runtime".into());
    }
    let entry = package.join("src/main.rinzu");
    let mut cache = SourceCache::default();
    let mut sources = SourceSnapshot::new(
        &mut cache,
        [(entry.clone(), checked(std::fs::read(input))?)].into(),
    );
    let (manifest, artifact) = rinzu_compiler::check_package_with_sources(&package, &mut sources)
        .map_err(|errors| {
        let renderer = cli_diagnostics::Renderer::at(package.clone());
        for error in errors {
            cli_diagnostics::write_block(
                &renderer.render(&error, |id| cli_diagnostics::snapshot_input(&sources, id)),
            );
        }
        "script failed to check".to_owned()
    })?;
    if manifest.root.join(&manifest.entry) != entry
        || artifact.source_interface.is_some()
        || !crate::aot::uses_compiled_async(&artifact)
    {
        return Err("expected an async src/main.rinzu without native declarations".into());
    }
    let plan = source_async_jit_plans(&artifact.ir, "main").map_err(|e| e.to_string())?;
    let native = aot_source_native::prepared_app(&plan, &bundle)?;
    if check {
        return Ok(0);
    }
    let symbols = runtime_symbol_names(&plan);
    let mut code = managed_cache::prepare_script(&directory, &artifact)?;
    code.describe_application(&artifact.ir, &plan, native.as_ref())
        .map_err(|e| e.to_string())?;
    let runtime = PreparedRuntime {
        directory,
        scratch: None,
        library,
        sdk_cache: Vec::new(),
        native,
    };
    let result = run_image(
        &package,
        plan,
        runtime,
        code,
        symbols,
        None,
        RunOptions::default(),
    )?;
    u8::try_from(result.exit_code).map_err(|_| "invalid script exit code".into())
}
