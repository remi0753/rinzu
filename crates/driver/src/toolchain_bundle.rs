//! A relocatable toolchain snapshot. Release signing/installation remains a separate gate.
use rinzu_abi::target::Target;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub fn doctor(arguments: impl Iterator<Item = String>) -> Result<(), String> {
    let arguments: Vec<_> = arguments.collect();
    let sdk = match arguments.as_slice() {
        [] => None,
        [flag, name] if flag == "--sdk" => Some(rinzu_compiler::official_sdk::sdk(name)?),
        _ => return Err("usage: rinzu doctor [--sdk <official SDK name>]".into()),
    };
    let target = rinzu_runtime::current_target();
    let aot = if rinzu_abi::target::Target::host().is_some() {
        "supported"
    } else {
        "unavailable"
    };
    let support =
        if rinzu_abi::target::Target::host().is_some_and(rinzu_abi::target::Target::supports_jit) {
            "supported"
        } else if rinzu_abi::target::Target::host().is_some() {
            "aot-only"
        } else {
            "portability-check-only"
        };
    println!("Rinzu {}", rinzu_compiler::compatibility::RELEASE);
    println!("target: {target}");
    println!("v1 runtime: {support}");
    println!("AOT: {aot}");
    println!(
        "JIT: {}",
        if support == "supported" {
            "supported"
        } else {
            "unavailable"
        }
    );
    let root = rinzu_compiler::official_sdk::inspect_installation()?;
    if let Some(root) = &root {
        if let Some(target) = rinzu_abi::target::Target::host() {
            crate::aot::runtime_archive::installed(root, target)?;
        }
        println!("toolchain resources: {}", root.display());
        println!("official SDK catalog: verified");
    } else {
        println!("toolchain resources: embedded standard library");
    }
    if let Some(sdk) = sdk {
        let root = root.ok_or("official SDKs require a matching installed toolchain bundle")?;
        if !rinzu_compiler::official_sdk::published_sdk_receipts(&root)?.contains_key(sdk.name) {
            if sdk.files.keys().any(|path| path.starts_with("native")) {
                crate::native_clang::TargetClang::resolve()?;
            }
            for tool in &sdk.config_tools {
                crate::native_config::resolve(tool)
                    .map_err(|error| format!("{}: {error}", sdk.name))?;
            }
        }
        println!("SDK {}: {}", sdk.name, root.join(&sdk.root).display());
    }
    Ok(())
}

pub fn build_inputs() -> Result<std::collections::BTreeMap<String, String>, String> {
    let fingerprint = rinzu_compiler::standard_library::fingerprint();
    if fingerprint["sourcePackageAbi"]
        != format!(
            "{}.{}",
            rinzu_abi::SOURCE_PACKAGE_MAJOR,
            rinzu_abi::SOURCE_PACKAGE_MINOR
        )
        || !rinzu_codegen::BASELINE_RUNTIME_ABI_REVISION
            .ends_with(&format!("-r{}", fingerprint["runtimeCodegenRevision"]))
    {
        return Err("standard resource target/ABI revision does not match this driver".into());
    }
    let root = rinzu_compiler::standard_library::resource_root()?;
    Ok(std::collections::BTreeMap::from([
        (
            "rinzu.toolchain-resource-root".into(),
            root.display().to_string(),
        ),
        (
            "rinzu.toolchain-resource-receipt".into(),
            fingerprint.to_string(),
        ),
    ]))
}

pub fn run(mut arguments: impl Iterator<Item = String>) -> Result<(), String> {
    let mut output = None;
    let mut precompiled = BTreeSet::new();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--output" if output.is_none() => {
                output = Some(PathBuf::from(
                    arguments.next().ok_or("--output requires a directory")?,
                ));
            }
            "--precompile-sdk" => {
                let name = arguments
                    .next()
                    .ok_or("--precompile-sdk requires a standard or official SDK name")?;
                if !precompiled.insert(name.clone()) {
                    return Err(format!("duplicate --precompile-sdk `{name}`"));
                }
            }
            _ => {
                return Err(
                    "usage: toolchain-bundle --output directory [--precompile-sdk name]...".into(),
                );
            }
        }
    }
    let output =
        output.ok_or("usage: toolchain-bundle --output directory [--precompile-sdk name]...")?;
    export(&output, &precompiled)?;
    println!("toolchain bundle: {}", output.display());
    Ok(())
}

fn export(output: &Path, precompiled: &BTreeSet<String>) -> Result<(), String> {
    if std::fs::symlink_metadata(output).is_ok() {
        return Err("toolchain bundle output already exists; choose a new directory".into());
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err("toolchain bundle parent directory must exist".into());
    }
    let target = rinzu_abi::target::Target::host()
        .ok_or("toolchain bundles require a supported host target")?;
    std::fs::create_dir(output).map_err(|e| e.to_string())?;
    let result = (|| {
        let bin = output.join("bin");
        std::fs::create_dir(&bin).map_err(|e| e.to_string())?;
        let source = std::env::current_exe().map_err(|e| e.to_string())?;
        std::fs::copy(&source, bin.join("rinzu")).map_err(|e| e.to_string())?;
        let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
        if std::fs::read(bin.join("rinzu")).map_err(|e| e.to_string())? != bytes {
            return Err("toolchain binary changed while copying".into());
        }
        let resources = output.join("share/rinzu");
        rinzu_compiler::standard_library::write_resources(&resources)?;
        rinzu_compiler::official_sdk::write_resources(&resources)?;
        crate::aot::runtime_archive::export(&resources, target)?;
        std::fs::write(
            resources.join(crate::native_wasm::LICENSE_NAME),
            crate::native_wasm::LICENSE,
        )
        .map_err(|error| error.to_string())?;
        let (catalog, catalog_digest) = rinzu_compiler::official_sdk::catalog_metadata()?;
        let mut metadata = serde_json::json!({
            "schema": rinzu_compiler::official_sdk::BUNDLE_SCHEMA,
            "toolchainVersion": env!("CARGO_PKG_VERSION"),
            "sourceCommit": option_env!("RINZU_SOURCE_COMMIT"),
            "host": rinzu_runtime::current_target(),
            "target": target.triple(),
            "compatibility": rinzu_compiler::standard_library::fingerprint(),
            "binary": "bin/rinzu", "binarySha256": rinzu_compiler::standard_library::sha256(&bytes),
            "resources": "share/rinzu", "registrySha256": rinzu_compiler::standard_library::sha256(&rinzu_compiler::standard_library::registry_bytes()),
            "officialSdkCatalog": catalog, "officialSdkCatalogSha256": catalog_digest,
            "aotRuntime": crate::aot::runtime_archive::receipt(target),
            "licenseInventory": "share/rinzu/license-inventory.json",
            "signedInstaller": false,
        });
        let write_metadata = |metadata: &serde_json::Value| {
            std::fs::write(
                output.join("bundle.json"),
                serde_json::to_vec_pretty(metadata).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        };
        write_metadata(&metadata)?;
        if !precompiled.is_empty() {
            let receipts = precompile_sdks(&bin.join("rinzu"), &resources, target, precompiled)?;
            metadata["publishedSdkReceipts"] =
                serde_json::to_value(receipts).map_err(|error| error.to_string())?;
            write_metadata(&metadata)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(output);
    }
    result
}

fn precompile_sdks(
    cli: &Path,
    resources: &Path,
    target: Target,
    names: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, String> {
    let target_path = crate::published_sdk::payload_path(target);
    let packages = names
        .iter()
        .map(|name| {
            let root = if rinzu_compiler::standard_library::SOURCE_PACKAGES.contains(&name.as_str())
            {
                resources
                    .join("packages")
                    .join(name.strip_prefix("rinzu.").unwrap())
            } else {
                resources.join(&rinzu_compiler::official_sdk::sdk(name)?.root)
            };
            Ok::<_, String>((name, root))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut receipts = BTreeMap::new();
    for (name, root) in &packages {
        let destination = root.join(&target_path);
        let output = std::process::Command::new(cli)
            .arg("__export-sdk-payload")
            .arg(root)
            .arg(&destination)
            .env("RINZU_TOOLCHAIN_ROOT", resources)
            .output();
        crate::cli_diagnostics::tool_output(
            output,
            Some(root),
            &format!("publish SDK {name}"),
            "rinzu",
        )?;
        let receipt =
            std::fs::read(destination.join(rinzu_compiler::published_sdk::ARTIFACT_RECEIPT))
                .map_err(|error| error.to_string())?;
        receipts.insert(
            (*name).clone(),
            rinzu_compiler::standard_library::sha256(&receipt),
        );
    }
    for (_, root) in packages {
        let native = root.join("native");
        if native.is_dir() {
            std::fs::remove_dir_all(native).map_err(|error| error.to_string())?;
        }
    }
    Ok(receipts)
}

pub(crate) fn export_sdk_payload(
    mut arguments: impl Iterator<Item = String>,
) -> Result<(), String> {
    let package = arguments.next().ok_or("missing SDK directory")?;
    let destination = arguments.next().ok_or("missing SDK payload directory")?;
    if arguments.next().is_some() || std::fs::symlink_metadata(&destination).is_ok() {
        return Err("SDK export requires a new payload directory".into());
    }
    let context = crate::input::check_for_publication(
        Path::new(&package),
        &Default::default(),
        &Default::default(),
    )?;
    crate::published_sdk::export_payload(&context, Path::new(&destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_refuses_existing_directories_and_invalid_arguments() {
        assert!(
            export(&std::env::temp_dir(), &BTreeSet::new())
                .unwrap_err()
                .contains("already exists")
        );
        assert!(
            run(["--wrong".to_owned()].into_iter())
                .unwrap_err()
                .contains("usage")
        );
        assert!(
            run(["--output".to_owned()].into_iter())
                .unwrap_err()
                .contains("requires")
        );
    }
}
