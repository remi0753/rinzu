//! Portable SDK sources with a sealed, target-specific native payload.
use crate::source_native_package::{BuiltSourcePackage, DESCRIPTOR};
use crate::source_receipt::{ARTIFACT_RECEIPT, ArtifactReceipt, InputSnapshot, write_seal};
use crate::verify_capture::TemporaryDirectory;
use rinzu_abi::target::Target;
use rinzu_bindgen::native_binding::NativeBindingPlan;
use rinzu_bindgen::source_package::{
    FunctionKind, SourceDescriptor, sha256, validate_source_descriptor,
};
use rinzu_codegen::source_package::SourcePackageArtifact;
use rinzu_compiler::ast::NativeBinding;
use rinzu_compiler::{
    CompilationContext, DependencySource, NATIVE_ARTIFACT_DIRECTORY, NativeArtifacts, PackageKind,
    ResolvedSdkPackage, SourceSdkInterface,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(crate) fn payload_path(target: Target) -> PathBuf {
    Path::new(NATIVE_ARTIFACT_DIRECTORY).join(target.triple())
}

fn regular(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        Ok(())
    } else {
        Err(format!(
            "published SDK file is missing or is not a regular file: {}",
            path.display()
        ))
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    regular(path)?;
    fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))
}

struct PayloadFiles {
    facade: Option<String>,
    digests: BTreeMap<String, Option<String>>,
}

fn payload_files(descriptor: &SourceDescriptor, target: Target) -> Result<PayloadFiles, String> {
    let name = &descriptor.interface.package.package;
    let mut files = BTreeMap::from([(DESCRIPTOR.into(), None)]);
    let plan = NativeBindingPlan::decode(&descriptor.interface.package.build_inputs)?;
    let has_native = descriptor
        .interface
        .functions
        .iter()
        .any(|function| function.symbol.is_some());
    let facade = has_native.then(|| crate::source_native_package::facade_name(target, name));
    if let Some(facade) = &facade {
        files.insert(facade.clone(), None);
    }
    if let Some(plan) = plan {
        let required_version = match target {
            Target::Aarch64AppleDarwin => 2,
            Target::X86_64UnknownLinuxGnu => 3,
        };
        if !has_native || plan.version != required_version {
            return Err("published SDK has an undeployed native provider plan".into());
        }
        for image in plan.images.iter().filter(|image| image.bundled) {
            if files
                .insert(image.path.clone(), image.sha256.clone())
                .is_some()
            {
                return Err(format!("duplicate published SDK file `{}`", image.path));
            }
        }
    } else if has_native {
        return Err("published native SDK is missing its provider plan".into());
    }
    if descriptor
        .interface
        .package
        .build_inputs
        .contains_key(crate::native_wasm::RUNTIME_KEY)
    {
        files.insert(
            crate::native_wasm::LICENSE_NAME.into(),
            Some(sha256(crate::native_wasm::LICENSE)),
        );
    }
    Ok(PayloadFiles {
        facade,
        digests: files,
    })
}

pub(crate) fn load(
    package: &ResolvedSdkPackage,
    artifacts: &NativeArtifacts,
) -> Result<BuiltSourcePackage, String> {
    let _timing =
        rinzu_compiler::timing::span("native.package.published").detail(&package.manifest.name);
    (|| {
        let target = Target::host().ok_or("published SDK requires a supported target")?;
        let manifest = &package.manifest;
        let source = package
            .source
            .as_ref()
            .ok_or("checked SDK declarations are missing")?;
        let relative = artifacts.directory.join(target.triple());
        let mut directory = manifest.root.clone();
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return Err("published SDK path escapes its package root".into());
            };
            directory.push(part);
            if !fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.is_dir()) {
                return Err(format!(
                    "no published SDK payload for {} at {}",
                    target.triple(),
                    directory.display()
                ));
            }
        }
        let mut snapshot = InputSnapshot::default();
        let archive = source
            .archive_pin
            .as_ref()
            .map(|pin| {
                let receipt = manifest
                    .root
                    .with_file_name(rinzu_compiler::modules_lock::RECEIPT);
                let bytes = read(&receipt)?;
                let inventory = rinzu_compiler::ArchiveReceipt::parse(&bytes, pin)?;
                snapshot.add(&receipt, Some(&pin.tree_sha256))?;
                Ok::<_, String>(inventory)
            })
            .transpose()?;
        let receipt_path = directory.join(ARTIFACT_RECEIPT);
        let receipt = read(&receipt_path)?;
        let receipt_digest = sha256(&receipt);
        if let Some(expected) = &artifacts.receipt_sha256
            && *expected != receipt_digest
        {
            return Err("published SDK receipt SHA-256 mismatch".into());
        }
        let check_inventory = |name: &str, sha: &str| -> Result<(), String> {
            if let Some(archive) = &archive
                && archive.files.get(&relative.join(name)).map(String::as_str) != Some(sha)
            {
                return Err(format!(
                    "published SDK file `{name}` disagrees with the locked archive inventory"
                ));
            }
            Ok(())
        };
        check_inventory(ARTIFACT_RECEIPT, &receipt_digest)?;
        snapshot.add(&receipt_path, Some(&receipt_digest))?;
        let descriptor_path = directory.join(DESCRIPTOR);
        let wire = read(&descriptor_path)?;
        let descriptor = validate_source_descriptor(&wire)?;
        if descriptor.interface.package.target != target.triple() {
            return Err(format!(
                "published SDK targets {}; expected {}",
                descriptor.interface.package.target,
                target.triple()
            ));
        }
        verify_interface(package, source, &descriptor)?;
        let PayloadFiles {
            facade,
            digests: files,
        } = payload_files(&descriptor, target)?;
        let inputs = &descriptor.interface.package.build_inputs;
        let receipt = ArtifactReceipt::parse(
            &receipt,
            inputs
                .get(rinzu_bindgen::compilation::DIGEST_KEY)
                .ok_or("published SDK is missing its compilation fingerprint")?,
        )?;
        if !files.keys().eq(receipt.files.keys()) {
            return Err("published SDK receipt disagrees with the native payload".into());
        }
        let dependencies = receipt
            .sdk_dependencies
            .ok_or("published SDK is missing dependency identities")?;
        for (name, expected) in files {
            let digest = &receipt.files[&name];
            if expected.is_some_and(|expected| expected != *digest)
                || name == DESCRIPTOR && *digest != sha256(&wire)
            {
                return Err(format!("published SDK file `{name}` SHA-256 mismatch"));
            }
            check_inventory(&name, digest)?;
            let path = directory.join(name);
            regular(&path)?;
            snapshot.add(&path, Some(digest)).map_err(|error| {
                format!(
                    "verify file `{}` against published SHA-256: {error}",
                    path.display()
                )
            })?;
        }
        let library = facade.as_ref().map(|name| directory.join(name));
        let facade_digest = facade.map(|name| receipt.files[&name].clone());
        Ok(BuiltSourcePackage {
            artifact: SourcePackageArtifact {
                library,
                expected_wire: wire,
                facade_digest,
            },
            descriptor: descriptor_path,
            contract: directory.join("source-package.h"),
            table: directory.join("source-table.c"),
            input_snapshot: Some(snapshot),
            toolchain: None,
            reference_check: None,
            owner_manifest: Some(manifest.clone()),
            pending_early_cache: None,
            published_dependencies: Some(dependencies),
        })
    })()
    .map_err(|error: String| format!("published SDK `{}`: {error}", package.manifest.name))
}

fn verify_interface(
    package: &ResolvedSdkPackage,
    source: &SourceSdkInterface,
    descriptor: &SourceDescriptor,
) -> Result<(), String> {
    let interface = &descriptor.interface;
    let manifest = &package.manifest;
    if interface.package.package != manifest.name
        || interface.package.language != format!("rinzu-{}", manifest.language)
    {
        return Err("published SDK descriptor names a different package or language".into());
    }
    let inputs = &interface.package.build_inputs;
    let source_hashes: BTreeMap<_, _> = source
        .source_inputs
        .iter()
        .map(|(path, bytes)| (path.as_str(), sha256(bytes)))
        .collect();
    if !inputs
        .iter()
        .filter_map(|(key, digest)| key.strip_prefix("rinzu:").map(|path| (path, digest)))
        .eq(source_hashes.iter().map(|(path, digest)| (*path, digest)))
    {
        return Err("published SDK Rinzu sources do not match the descriptor".into());
    }
    crate::native_binding::validate_signatures(source)?;
    let plan = NativeBindingPlan::decode(inputs)?;
    let functions: BTreeMap<_, _> = interface
        .functions
        .iter()
        .filter(|function| function.symbol.is_some() || function.service.is_some())
        .map(|function| (function.identity.as_str(), function))
        .collect();
    if functions.len() != source.signatures.len() {
        return Err("published SDK native declarations disagree with its ABI".into());
    }
    for signature in &source.signatures {
        let kind = if signature.is_async {
            FunctionKind::Async
        } else if signature.is_supplant {
            FunctionKind::Supplant
        } else {
            FunctionKind::Native
        };
        if !functions
            .get(signature.name.as_str())
            .is_some_and(|function| {
                function.kind == kind
                    && function.source_type == signature.canonical_type()
                    && match &signature.binding {
                        NativeBinding::Runtime(service) => {
                            function.service.as_deref() == Some(service.service_id())
                        }
                        NativeBinding::Symbol(symbol) => {
                            function.symbol.is_some()
                                && plan.as_ref().is_some_and(|plan| {
                                    plan.slots.iter().any(|slot| {
                                        slot.declaration == signature.name && slot.symbol == *symbol
                                    })
                                })
                        }
                    }
            })
        {
            return Err(format!(
                "published SDK ABI disagrees with declaration `{}`",
                signature.name
            ));
        }
    }
    for ty in &interface.types {
        if let Some(fields) = source.native_records.get(&ty.identity)
            && !ty
                .fields
                .iter()
                .map(|field| (field.name.as_str(), field.c_type.as_str()))
                .eq(fields
                    .iter()
                    .map(|(name, scalar)| (name.as_str(), scalar.c_type())))
        {
            return Err(format!(
                "published SDK record ABI disagrees with `{}`",
                ty.identity
            ));
        }
    }
    Ok(())
}

fn dependency_identities(
    packages: &[ResolvedSdkPackage],
) -> Result<BTreeMap<String, String>, String> {
    packages
        .iter()
        .map(|package| {
            let source = package
                .source
                .as_ref()
                .ok_or("checked SDK declarations are missing")?;
            let files: BTreeMap<_, _> = source
                .source_inputs
                .iter()
                .map(|(path, bytes)| (path, sha256(bytes)))
                .collect();
            let bytes = serde_json::to_vec(&(
                &package.manifest.language,
                &package.manifest.entry,
                &package.manifest.exports.modules,
                files,
                source.archive_pin.as_ref().map(|pin| &pin.sha256),
            ))
            .map_err(|error| error.to_string())?;
            Ok((package.manifest.name.clone(), sha256(&bytes)))
        })
        .collect()
}

pub(crate) fn verify_dependencies(
    built: &[BuiltSourcePackage],
    checked: &[ResolvedSdkPackage],
) -> Result<(), String> {
    if !built
        .iter()
        .any(|package| package.published_dependencies.is_some())
    {
        return Ok(());
    }
    let actual = dependency_identities(checked)?;
    for published in built
        .iter()
        .filter_map(|package| package.published_dependencies.as_ref())
    {
        for (name, digest) in published {
            if actual.get(name) != Some(digest) {
                return Err(format!(
                    "published SDK dependency `{name}` does not match its published identity"
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_provider_conflicts(packages: &[BuiltSourcePackage]) -> Result<(), String> {
    if !packages
        .iter()
        .any(|package| package.published_dependencies.is_some())
    {
        return Ok(());
    }
    let mut names = BTreeMap::new();
    for package in packages {
        let descriptor = validate_source_descriptor(&package.artifact.expected_wire)?;
        let owner = descriptor.interface.package.package;
        if let Some(plan) = NativeBindingPlan::decode(&descriptor.interface.package.build_inputs)? {
            for image in plan.images {
                if let Some(name) = image
                    .soname
                    .as_ref()
                    .or_else(|| image.bundled.then_some(&image.path))
                {
                    let identity = (image.identity().to_owned(), image.sha256.clone());
                    if let Some((previous, previous_owner)) =
                        names.insert(name.clone(), (identity.clone(), owner.clone()))
                        && previous != identity
                    {
                        return Err(format!(
                            "native dependency `{name}` has conflicting providers in `{previous_owner}` and `{owner}`"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn export_sdk(context: &CompilationContext, output: &Path) -> Result<(), String> {
    let manifest = &context.metadata;
    if manifest.kind != PackageKind::Sdk {
        return Err("`build --public` requires an SDK package".into());
    }
    for dependency in &manifest.dependencies {
        rinzu_compiler::modules_lock::validate_published_dependency(&dependency.source)?;
    }
    let output = std::path::absolute(output).map_err(|error| error.to_string())?;
    let stage = TemporaryDirectory::in_directory(
        output
            .parent()
            .ok_or("SDK archive needs a parent directory")?,
        "sdk-publish",
    )?;
    let source = context
        .artifact
        .source_interface
        .as_ref()
        .ok_or("SDK source interface is missing")?;
    let target = Target::host().ok_or("published SDK requires a supported target")?;
    let payload = payload_path(target);
    let has_native = source
        .signatures
        .iter()
        .any(|signature| matches!(signature.binding, NativeBinding::Symbol(_)));
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        fs::File::create(stage.0.join("sdk.tar.gz")).map_err(|error| error.to_string())?,
        flate2::Compression::default(),
    ));
    let mut append = |path: &Path, bytes: &[u8]| -> Result<(), String> {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, path, bytes)
            .map_err(|error| error.to_string())
    };
    append(
        Path::new("rinzu.toml"),
        archive_manifest(manifest, has_native).as_bytes(),
    )?;
    for (path, bytes) in &source.source_inputs {
        append(Path::new(path), bytes)?;
    }
    for name in [
        "README.md",
        "LICENSE",
        "LICENSE.md",
        "LICENSE.txt",
        "NOTICE",
        "NOTICE.md",
    ] {
        let path = manifest.root.join(name);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            append(Path::new(name), &read(&path)?)?;
        }
    }
    if has_native {
        let directory = stage.0.join("payload");
        export_payload(context, &directory)?;
        let mut files = fs::read_dir(&directory)
            .map_err(|error| error.to_string())?
            .map(|entry| {
                entry
                    .map(|entry| entry.file_name())
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        files.sort();
        for name in files {
            append(&payload.join(&name), &read(&directory.join(&name))?)?;
        }
    }
    tar.into_inner()
        .and_then(|encoder| encoder.finish())
        .map_err(|error| error.to_string())?;
    fs::hard_link(stage.0.join("sdk.tar.gz"), &output)
        .map_err(|error| format!("publish SDK archive {}: {error}", output.display()))
}

fn archive_manifest(manifest: &rinzu_compiler::Manifest, has_native: bool) -> String {
    let mut result = format!(
        "[package]\nname = {:?}\nlanguage = {:?}\nkind = \"sdk\"\nentry = {}\n",
        manifest.name,
        manifest.language,
        serde_json::to_string(&manifest.entry).expect("checked entry path is UTF-8")
    );
    if let Some(version) = &manifest.toolchain_version {
        result.push_str(&format!("\n[toolchain]\nversion = {version:?}\n"));
    }
    if let Some(version) = &manifest.minimum_toolchain {
        result.push_str(&format!("\n[requires]\ntoolchain = {version:?}\n"));
    }
    if !manifest.exports.modules.is_empty() {
        result.push_str(&format!(
            "\n[exports]\nmodules = {:?}\n",
            manifest.exports.modules
        ));
    }
    if !manifest.dependencies.is_empty() {
        result.push_str("\n[dependencies]\n");
        for dependency in &manifest.dependencies {
            let DependencySource::Archive(archive) = &dependency.source else {
                unreachable!("validated publication dependency")
            };
            result.push_str(&format!(
                "{:?} = {{ archive = {:?}, integrity = \"sha256:{}\" }}\n",
                dependency.name,
                archive.archive,
                archive
                    .sha256
                    .as_ref()
                    .expect("validated publication digest")
            ));
        }
    }
    if has_native {
        result.push_str(&format!(
            "\n[native-artifacts]\ndirectory = {NATIVE_ARTIFACT_DIRECTORY:?}\n"
        ));
    }
    result
}

pub(crate) fn export_payload(context: &CompilationContext, directory: &Path) -> Result<(), String> {
    let manifest = &context.metadata;
    if manifest.kind != PackageKind::Sdk {
        return Err("native SDK payload requires an SDK package".into());
    }
    // The development lock uses the SDK's local declaration identities. Check
    // it in that mode before compiling the same sources for public imports.
    if crate::package_commands::has_lock(&manifest.root)? {
        let local = crate::input::check(
            &manifest.root,
            &Default::default(),
            &context.artifact.native_inputs,
        )?;
        let built = crate::native_package::build_artifact(&local.metadata, &local.artifact)?;
        let _scratch = TemporaryDirectory(built.directory.clone());
        built.verify_inputs()?;
    }
    let built = crate::native_package::build_sdk_publication(manifest, &context.artifact)?;
    let scratch = TemporaryDirectory(built.directory.clone());
    // A successful load pins the providers for the lifetime of the process.
    // Verify the build inputs now and load the SDK after deployment has finalized it.
    built.verify_inputs()?;
    let (own, dependencies) = built
        .source_packages
        .split_last()
        .ok_or("no SDK descriptor to publish")?;
    let deployed = crate::native_deployment::prepare(
        std::slice::from_ref(own),
        &scratch.0.join("deployed"),
        &built.toolchain,
    )?;
    let package = &deployed[0];
    let descriptor = validate_source_descriptor(&package.artifact.expected_wire)?;
    let target = Target::host().ok_or("published SDK requires a supported target")?;
    let PayloadFiles {
        facade,
        digests: files,
    } = payload_files(&descriptor, target)?;
    let source = package
        .descriptor
        .parent()
        .ok_or("missing SDK build directory")?;
    let mut payload = BTreeMap::new();
    for (name, expected) in files {
        let bytes = if name == crate::native_wasm::LICENSE_NAME {
            crate::native_wasm::LICENSE.to_vec()
        } else {
            read(&source.join(&name))?
        };
        let expected = if facade.as_ref() == Some(&name) {
            package.artifact.facade_digest.as_deref()
        } else {
            expected.as_deref()
        };
        if expected.is_some_and(|expected| sha256(&bytes) != expected)
            || name == DESCRIPTOR && bytes != package.artifact.expected_wire
        {
            return Err(format!(
                "SDK build output `{name}` changed before publication"
            ));
        }
        payload.insert(name, bytes);
    }
    let artifacts = dependencies
        .iter()
        .chain(&deployed)
        .map(|package| package.artifact.clone())
        .collect::<Vec<_>>();
    rinzu_codegen::source_package::LoadedSourcePackages::load(&artifacts)
        .map_err(|error| format!("validate deployed SDK before publication: {error:#}"))?;
    package.verify_inputs()?;
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    for (name, bytes) in &payload {
        fs::write(directory.join(name), bytes).map_err(|error| error.to_string())?;
    }
    write_seal(
        directory,
        &descriptor.interface.package.build_inputs,
        &payload,
        Some(dependency_identities(&context.artifact.sdk_packages)?),
    )
}
