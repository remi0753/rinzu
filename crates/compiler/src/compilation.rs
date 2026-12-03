//! Explicit source-file or directory-package selection, without generated configuration.
use std::path::{Path, PathBuf};

use rinzu_abi::target::Target;

use crate::{
    CheckedModule, Diagnostic, DiagnosticCode, FileId, FrontendArtifact, Manifest, Module,
    NativeCliInputs, NativeManifest, PackageExports, PackageKind, ResolvedSourceModule,
    SourceCache, SourceRange, SourceSnapshot,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CompilationMode {
    File,
    Package,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilationOptions {
    pub language: Option<String>,
    /// Backend target selected by the embedding driver, never inferred from a nearby manifest.
    pub target: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CompilationContext {
    pub mode: CompilationMode,
    pub entry: PathBuf,
    /// Compatibility metadata for existing runtime APIs; file mode never loads/saves a manifest.
    pub metadata: Manifest,
    pub target: String,
    pub cwd: PathBuf,
    pub artifact: FrontendArtifact,
    pub inputs: Vec<CompilationInput>,
    pub options: CompilationOptions,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilationInput {
    pub path: PathBuf,
    pub kind: String,
    pub byte_length: usize,
    pub digest: u64,
}

impl CompilationContext {
    #[must_use]
    pub fn default_output(&self) -> PathBuf {
        let root = match self.mode {
            CompilationMode::File => &self.cwd,
            CompilationMode::Package => &self.metadata.root,
        };
        let mut directory = root.join("build");
        if Target::from_triple(&self.target) == Some(Target::X86_64UnknownLinuxGnu) {
            directory.push(&self.target);
        }
        directory.join(&self.metadata.name)
    }
}

pub fn check_input(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
) -> Result<CompilationContext, Vec<Diagnostic>> {
    let mut cache = SourceCache::default();
    let mut sources = SourceSnapshot::new(&mut cache, Default::default());
    check_input_with_sources(start, options, native, &mut sources)
}

pub fn check_input_with_sources(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
    sources: &mut SourceSnapshot<'_>,
) -> Result<CompilationContext, Vec<Diagnostic>> {
    check_input_with_sdk_observer(start, options, native, sources, &mut |_, _| {})
}

/// The checked source and import graph used for standalone editor inspection.
pub struct CheckedFileLibrary {
    pub syntax: Module,
    pub checked: CheckedModule,
    pub module_graph: Vec<ResolvedSourceModule>,
}

/// Resolve a standalone file's imports and check it without requiring an entry point.
pub fn check_file_library_with_sources(
    path: &Path,
    sources: &mut SourceSnapshot<'_>,
) -> Result<CheckedFileLibrary, Vec<Diagnostic>> {
    let path = sources
        .canonical_path(path)
        .map_err(|error| input_error(path, format!("cannot resolve input: {error}")))?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("rinzu") {
        return Err(input_error(&path, "expected a .rinzu source file"));
    }
    crate::package::check_file_library(
        &path,
        &standalone_manifest(&path),
        sources,
        crate::standard_library::host_target(),
    )
}

/// Observe fully checked SDK interfaces while the application is still being
/// checked. The observer cannot publish a result for the application.
pub fn check_input_with_sdk_observer<'a>(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
    sources: &mut SourceSnapshot<'_>,
    observe: &'a mut dyn FnMut(&Manifest, &[crate::ResolvedSdkPackage]),
) -> Result<CompilationContext, Vec<Diagnostic>> {
    check_input_with_sdk_progress(start, options, native, sources, &mut |manifest, event| {
        if let SdkCheckProgress::Ready(packages) = event {
            observe(manifest, packages);
        }
    })
}

pub enum SdkCheckProgress<'a> {
    Checked(&'a crate::ResolvedSdkPackage),
    Ready(&'a [crate::ResolvedSdkPackage]),
}

/// Report checked dependencies as they become available and the final SDK order
/// before checking the application body.
pub fn check_input_with_sdk_progress<'a>(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
    sources: &mut SourceSnapshot<'_>,
    observe: &'a mut dyn FnMut(&Manifest, SdkCheckProgress<'_>),
) -> Result<CompilationContext, Vec<Diagnostic>> {
    check_input_impl(start, options, native, sources, false, Some(observe))
}

/// Check an SDK using the same declaration identities its consumers resolve.
pub fn check_sdk_for_publication(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
    sources: &mut SourceSnapshot<'_>,
) -> Result<CompilationContext, Vec<Diagnostic>> {
    check_input_impl(start, options, native, sources, true, None)
}

fn check_input_impl<'a>(
    start: &Path,
    options: &CompilationOptions,
    native: &NativeCliInputs,
    sources: &mut SourceSnapshot<'_>,
    for_publication: bool,
    observe: Option<&'a mut crate::package::SdkPackageObserver<'a>>,
) -> Result<CompilationContext, Vec<Diagnostic>> {
    let cwd = std::env::current_dir().map_err(|error| input_error(start, error.to_string()))?;
    let absolute = if start.is_absolute() {
        start.to_owned()
    } else {
        cwd.join(start)
    };
    let (stat, canonical) = match std::fs::metadata(&absolute) {
        Ok(stat) => {
            let canonical = sources.canonical_path(&absolute).map_err(|error| {
                input_error(&absolute, format!("cannot resolve input: {error}"))
            })?;
            (Some(stat), canonical)
        }
        Err(error) => {
            let canonical = sources
                .canonical_path(&absolute)
                .ok()
                .filter(|path| sources.has_overlay(path));
            if error.kind() != std::io::ErrorKind::NotFound || canonical.is_none() {
                return Err(input_error(
                    &absolute,
                    format!("cannot inspect input: {error}"),
                ));
            }
            (None, canonical.unwrap())
        }
    };
    if stat
        .as_ref()
        .is_some_and(|stat| !stat.is_dir() && !stat.is_file())
    {
        return Err(input_error(
            &absolute,
            "input must be a regular source file or directory",
        ));
    }
    let requested_target = Target::from_triple(&options.target);
    let sdk_target = requested_target.unwrap_or_else(crate::standard_library::host_target);
    let (mode, metadata, mut artifact, entry) = if stat
        .as_ref()
        .is_some_and(std::fs::Metadata::is_dir)
    {
        if options.language.is_some() {
            return Err(input_error(
                &canonical,
                "--language cannot override package language; edit the manifest or specify a source file",
            ));
        }
        let (mut manifest, mut artifact) = crate::package::check_with_sources_for_target(
            &canonical,
            sources,
            sdk_target,
            for_publication,
            observe,
        )?;
        artifact.native_inputs = native.normalize(&manifest)?;
        manifest
            .native
            .headers
            .extend(artifact.native_inputs.headers.clone());
        let entry = sources
            .canonical_path(&manifest.root.join(&manifest.entry))
            .map_err(|error| {
                input_error(&canonical, format!("cannot resolve package entry: {error}"))
            })?;
        (CompilationMode::Package, manifest, artifact, entry)
    } else {
        if for_publication {
            return Err(input_error(
                &absolute,
                "SDK publication requires a package directory",
            ));
        }
        if absolute
            .file_name()
            .is_some_and(|name| name == "rinzu.toml")
            || canonical
                .file_name()
                .is_some_and(|name| name == "rinzu.toml")
        {
            return Err(input_error(
                &absolute,
                "rinzu.toml is configuration; pass its package directory",
            ));
        }
        if options
            .language
            .as_deref()
            .is_some_and(|version| version != "0.5")
        {
            return Err(input_error(
                &absolute,
                "file mode supports --language 0.5 only",
            ));
        }
        let mut metadata = standalone_manifest(&canonical);
        let mut artifact =
            crate::package::check_file_with_sources(&canonical, &metadata, sources, sdk_target)?;
        let mut cli_owner = metadata.clone();
        cli_owner.root = cwd.clone();
        artifact.native_inputs = native.normalize(&cli_owner)?;
        metadata
            .native
            .headers
            .extend(artifact.native_inputs.headers.clone());
        (CompilationMode::File, metadata, artifact, canonical)
    };
    if requested_target.is_none()
        && artifact.sdk_packages.iter().any(|p| {
            crate::standard_library::SOURCE_PACKAGES.contains(&p.manifest.name.as_str())
                || crate::official_sdk::registered(&p.manifest.name)
        })
    {
        return Err(input_error(
            &entry,
            format!(
                "standard library supports target {}; requested {}",
                crate::standard_library::TARGET,
                options.target
            ),
        ));
    }
    for header in &metadata.native.headers {
        let path = metadata.root.join(header);
        sources
            .read_native_header(&path)
            .map_err(|error| input_error(&path, format!("cannot read native header: {error}")))?;
    }
    artifact.checked_inputs = sources.input_bytes();
    Ok(CompilationContext {
        mode,
        entry,
        metadata,
        target: options.target.clone(),
        cwd,
        artifact,
        inputs: sources
            .input_receipts()
            .into_iter()
            .map(|(path, kind, byte_length, digest)| CompilationInput {
                path,
                kind: kind.into(),
                byte_length,
                digest,
            })
            .collect(),
        options: options.clone(),
    })
}

fn standalone_manifest(path: &Path) -> Manifest {
    Manifest {
        root: path
            .parent()
            .expect("canonical file has a parent")
            .to_owned(),
        name: path
            .file_stem()
            .filter(|name| !name.is_empty())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "program".into()),
        language: "0.5".into(),
        toolchain_version: None,
        minimum_toolchain: None,
        kind: PackageKind::Application,
        entry: PathBuf::from(path.file_name().expect("canonical file has a name")),
        dependencies: Vec::new(),
        exports: PackageExports::default(),
        native: NativeManifest::default(),
    }
}

fn input_error(path: &Path, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![
        Diagnostic::error(
            DiagnosticCode::PackageIo,
            SourceRange::empty(FileId::MANIFEST, 0),
            message,
            "pass a readable source file or package directory explicitly",
        )
        .with_path(path),
    ]
}
