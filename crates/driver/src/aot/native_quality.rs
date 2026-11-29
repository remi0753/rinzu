//! Resolve native compilation settings and materialize the poll model witness.
use std::path::Path;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub(crate) fn write_sources(directory: &Path) -> Result<(), String> {
    use super::*;

    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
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
    let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/poll_state_matrix.c");
    fs::write(
        directory.join("poll_state_matrix.c"),
        format!("#line 1 {:?}\n{}", model, poll_fixture::source()),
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
