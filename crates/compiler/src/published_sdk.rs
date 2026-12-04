//! The native artifact receipt and the identities of a published SDK's dependencies.
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rinzu_abi::target::Target;
use serde::{Deserialize, Serialize};

use crate::package::package_diagnostic;
use crate::standard_library::sha256;
use crate::{Diagnostic, Manifest, ResolvedSdkPackage, SourceSnapshot};

pub const ARTIFACT_RECEIPT: &str = "source-input-receipt.json";
const ARTIFACT_SCHEMA: &str = "rinzu.compilation-artifact-v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReceipt {
    schema: String,
    input_fingerprint: String,
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sdk_dependencies: Option<BTreeMap<String, String>>,
}

impl ArtifactReceipt {
    pub fn new(
        input_fingerprint: String,
        files: BTreeMap<String, String>,
        sdk_dependencies: Option<BTreeMap<String, String>>,
    ) -> Self {
        Self {
            schema: ARTIFACT_SCHEMA.into(),
            input_fingerprint,
            files,
            sdk_dependencies,
        }
    }

    pub fn parse(bytes: &[u8], expected_fingerprint: Option<&str>) -> Result<Self, String> {
        let receipt: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if receipt.schema != ARTIFACT_SCHEMA
            || expected_fingerprint.is_some_and(|expected| receipt.input_fingerprint != expected)
            || !receipt.files.contains_key("source-package-v2.json")
        {
            return Err("source artifact receipt mismatch".into());
        }
        for (name, digest) in &receipt.files {
            if Path::new(name).components().count() != 1
                || Path::new(name).file_name().and_then(|name| name.to_str()) != Some(name)
                || !crate::modules_lock::valid_sha256(digest)
            {
                return Err("source artifact receipt path or digest is invalid".into());
            }
        }
        Ok(receipt)
    }

    pub fn dependencies(&self) -> Result<&BTreeMap<String, String>, String> {
        self.sdk_dependencies
            .as_ref()
            .ok_or_else(|| "published SDK is missing dependency identities".into())
    }
}

pub fn payload_directory(root: &Path, relative: &Path, target: Target) -> Result<PathBuf, String> {
    let mut directory = root.to_owned();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err("published SDK path escapes its package root".into());
        };
        directory.push(part);
        if !std::fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(format!(
                "no published SDK payload for {} at {}",
                target.triple(),
                directory.display()
            ));
        }
    }
    Ok(directory)
}

pub fn dependency_identities(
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

pub fn verify_dependency_identities(
    expected: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, digest) in expected {
        if actual.get(name) != Some(digest) {
            return Err(format!(
                "published SDK dependency `{name}` does not match its published identity"
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_dependencies(
    manifest: &Manifest,
    target: Target,
    packages: &[ResolvedSdkPackage],
    sources: &mut SourceSnapshot<'_>,
) -> Result<(), Vec<Diagnostic>> {
    let Some(artifacts) = &manifest.native.artifacts else {
        return Ok(());
    };
    let _timing = crate::timing::span("frontend.published-sdk.dependencies").detail(&manifest.name);
    (|| {
        let relative = artifacts.directory.join(target.triple());
        let directory = payload_directory(&manifest.root, &relative, target)?;
        let path = directory.join(ARTIFACT_RECEIPT);
        if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            return Err(format!(
                "published SDK receipt is missing or is not a regular file: {}",
                path.display()
            ));
        }
        sources.record_regular_input(&path);
        // Archive and installed toolchain inventories authenticate the same bytes
        // that the checked frontend cache records as inputs.
        let bytes = sources
            .read_config(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let receipt = ArtifactReceipt::parse(&bytes, None)?;
        let expected = receipt.dependencies()?;
        if expected.is_empty() {
            return Ok(());
        }
        verify_dependency_identities(expected, &dependency_identities(packages)?)
    })()
    .map_err(|error: String| {
        vec![
            package_diagnostic(
                format!("{error} (SDK `{}`)", manifest.name),
                "use a Rinzu toolchain and dependencies compatible with this SDK",
            )
            .with_path(manifest.root.join("rinzu.toml")),
        ]
    })
}
