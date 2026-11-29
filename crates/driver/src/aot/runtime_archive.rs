//! Resolve the runtime built with this driver and verify the bytes used by ld.
use rinzu_abi::target::Target;
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const NAME: &str = "librinzu_aot.a";

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
const ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/librinzu_aot.a"));
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
)))]
const ARCHIVE: &[u8] = &[];
const DIGEST: Option<&str> = option_env!("RINZU_AOT_ARCHIVE_SHA256");

fn resource_path(target: Target) -> PathBuf {
    Path::new("runtime").join(target.triple()).join(NAME)
}

pub(crate) fn receipt(target: Target) -> Value {
    json!({
        "target": target.triple(),
        "abi": rinzu_codegen::AOT_APP_ABI_VERSION,
        "path": Path::new("share/rinzu").join(resource_path(target)),
        "sha256": DIGEST,
    })
}

pub(crate) fn export(resources: &Path, target: Target) -> Result<(), String> {
    let path = resources.join(resource_path(target));
    fs::create_dir_all(path.parent().unwrap()).map_err(|error| error.to_string())?;
    fs::write(&path, ARCHIVE).map_err(|error| format!("write {}: {error}", path.display()))?;
    verify(&path)
}

pub(crate) fn resolve(target: Target) -> Result<PathBuf, String> {
    let _timing = rinzu_compiler::timing::span("aot.runtime_archive");
    if let Some(root) = rinzu_compiler::standard_library::installed_resource_root()? {
        return installed(&root, target);
    }
    let digest = DIGEST.ok_or("static AOT runtime is unavailable for this toolchain")?;
    let mut directory = rinzu_compiler::standard_library::cache_root()?;
    for component in ["aot-runtime", target.triple(), digest] {
        directory.push(component);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("create {}: {error}", directory.display())),
        }
        verify_directory(&directory)?;
    }
    let path = directory.join(NAME);
    if verify(&path).is_err() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = directory.join(format!(
            "{NAME}.tmp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| format!("create {}: {error}", temporary.display()))?;
        let result = file.write_all(ARCHIVE);
        drop(file);
        if let Err(error) = result.and_then(|()| fs::rename(&temporary, &path)) {
            let _ = fs::remove_file(&temporary);
            return Err(format!("restore AOT runtime {}: {error}", path.display()));
        }
    }
    Ok(path)
}

pub(crate) fn installed(root: &Path, target: Target) -> Result<PathBuf, String> {
    let layout = root
        .parent()
        .and_then(Path::parent)
        .filter(|_| root.ends_with("share/rinzu"))
        .ok_or("installed AOT runtime requires the toolchain's share/rinzu directory")?;
    let manifest = layout.join("bundle.json");
    let metadata = fs::symlink_metadata(&manifest)
        .map_err(|error| format!("read toolchain bundle {}: {error}", manifest.display()))?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(format!("invalid toolchain bundle {}", manifest.display()));
    }
    let bytes =
        fs::read(&manifest).map_err(|error| format!("read {}: {error}", manifest.display()))?;
    let bundle: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("read {}: {error}", manifest.display()))?;
    if bundle["schema"] != rinzu_compiler::official_sdk::BUNDLE_SCHEMA
        || bundle["toolchainVersion"] != rinzu_compiler::compatibility::RELEASE
        || bundle["target"] != target.triple()
        || bundle["aotRuntime"] != receipt(target)
    {
        return Err(format!(
            "installed AOT runtime receipt does not match this Rinzu toolchain: {}",
            manifest.display()
        ));
    }
    let runtime = root.join("runtime");
    verify_directory(&runtime)?;
    verify_directory(&runtime.join(target.triple()))?;
    let path = root.join(resource_path(target));
    verify(&path)?;
    Ok(path)
}

fn verify_directory(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        Ok(())
    } else {
        Err(format!("invalid AOT runtime directory {}", path.display()))
    }
}

pub(crate) fn verify(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("read AOT runtime {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() != ARCHIVE.len() as u64 {
        return Err(format!(
            "AOT runtime archive does not match this Rinzu toolchain: {}",
            path.display()
        ));
    }
    let bytes =
        fs::read(path).map_err(|error| format!("read AOT runtime {}: {error}", path.display()))?;
    if bytes != ARCHIVE {
        return Err(format!(
            "AOT runtime archive does not match this Rinzu toolchain: {}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rinzu_abi::data_operation::DataOperation;

    #[test]
    fn data_operation_numbers_match_the_c_runtime() {
        let definitions: std::collections::BTreeMap<_, _> = include_str!("data_ops.h")
            .lines()
            .filter_map(|line| {
                let (name, value) = line.trim().trim_end_matches(',').split_once(" = ")?;
                Some((name, value.parse::<u32>().unwrap()))
            })
            .collect();
        let expected: std::collections::BTreeMap<_, _> = DataOperation::ALL
            .into_iter()
            .map(|operation| (operation.c_name(), operation as u32))
            .collect();
        assert_eq!(definitions, expected);
    }
}
