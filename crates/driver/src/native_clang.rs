use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use rinzu_abi::target::Target;

use crate::source_receipt::InputSnapshot;

pub fn target() -> Result<String, String> {
    if Target::host() == Some(Target::X86_64UnknownLinuxGnu) {
        return Ok(Target::X86_64UnknownLinuxGnu.triple().into());
    }
    super::platform::macos::clang_target()
}

#[derive(Clone, Debug)]
pub struct TargetClang {
    pub executable: PathBuf,
    pub sysroot: PathBuf,
    pub fingerprint: BTreeMap<String, String>,
    pub(crate) target: Target,
    pub(crate) inputs: InputSnapshot,
    pub(crate) linux_link_files: BTreeMap<String, PathBuf>,
}

#[derive(Clone)]
pub(crate) struct ClangSelection {
    pub executable: PathBuf,
    pub sysroot: PathBuf,
    pub target: Target,
    pub settings: BTreeMap<String, String>,
    pub files: BTreeMap<String, PathBuf>,
    pub linux_link_files: BTreeMap<String, PathBuf>,
}

fn select() -> Result<ClangSelection, String> {
    match Target::host() {
        Some(Target::Aarch64AppleDarwin) => super::platform::macos::select_clang(),
        Some(Target::X86_64UnknownLinuxGnu) => super::platform::linux::select_clang(),
        None => Err(format!(
            "no native toolchain for {}",
            rinzu_runtime::current_target()
        )),
    }
}

/// The expected toolchain is shared by the SDK workers and final link of one build.
#[derive(Default)]
pub(crate) struct BuildToolchain(Mutex<Option<Arc<TargetClang>>>);

impl BuildToolchain {
    pub(crate) fn resolve(&self) -> Result<Arc<TargetClang>, String> {
        let mut captured = self.0.lock().unwrap();
        if let Some(toolchain) = captured.as_ref() {
            return Ok(toolchain.clone());
        }
        let toolchain = Arc::new(TargetClang::resolve()?);
        *captured = Some(toolchain.clone());
        Ok(toolchain)
    }
}

impl TargetClang {
    pub fn resolve() -> Result<Self, String> {
        let _timing = rinzu_compiler::timing::span("native.toolchain");
        Self::capture(select()?)
    }

    fn capture(selection: ClangSelection) -> Result<Self, String> {
        let mut inputs = InputSnapshot::default();
        let mut fingerprint = selection.settings;
        for (key, path) in selection.files {
            fingerprint.insert(key, inputs.captured_digest(&path)?);
        }
        Ok(Self {
            executable: selection.executable,
            sysroot: selection.sysroot,
            target: selection.target,
            fingerprint,
            inputs,
            linux_link_files: selection.linux_link_files,
        })
    }

    pub(crate) fn verify_with_inputs(&self, inputs: &InputSnapshot) -> Result<(), String> {
        self.verify_selection()?;
        InputSnapshot::verify_all([&self.inputs, inputs])
    }

    /// Repeat the platform's path and settings queries. The caller must also
    /// verify the captured inputs, together with any other inputs at this boundary.
    pub(crate) fn verify_selection(&self) -> Result<(), String> {
        let _timing = rinzu_compiler::timing::span("native.toolchain.verify_selection");
        self.check_selection(select()?)
    }

    fn check_selection(&self, selection: ClangSelection) -> Result<(), String> {
        let changed = || "native toolchain/target/SDK changed before publication; check again";
        if selection.executable != self.executable
            || selection.sysroot != self.sysroot
            || selection.target != self.target
            || selection.linux_link_files != self.linux_link_files
        {
            return Err(changed().into());
        }
        let mut fingerprint = selection.settings;
        for (key, path) in selection.files {
            let expected = self.inputs.digest(&path).ok_or_else(changed)?;
            fingerprint.insert(key, expected.to_owned());
        }
        if fingerprint != self.fingerprint {
            return Err(changed().into());
        }
        Ok(())
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .arg("-target")
            .arg(&self.fingerprint["clang.target"]);
        match self.target {
            Target::Aarch64AppleDarwin => {
                super::platform::macos::configure_clang(self, &mut command);
            }
            Target::X86_64UnknownLinuxGnu => {
                super::platform::linux::configure_clang(self, &mut command);
            }
        }
        command
    }

    pub fn executable_command(&self) -> Command {
        let mut command = self.command();
        if self.target == Target::X86_64UnknownLinuxGnu {
            super::platform::linux::configure_executable(self, &mut command);
        }
        command
    }

    pub fn shared_command(&self, name: &str) -> Command {
        let mut command = self.command();
        match self.target {
            Target::Aarch64AppleDarwin => {
                command
                    .args(["-dynamiclib", "-install_name"])
                    .arg(format!("@rpath/{name}"));
            }
            Target::X86_64UnknownLinuxGnu => {
                super::platform::linux::configure_shared(self, &mut command, name);
            }
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_selection_still_checks_tool_bytes_at_publication() {
        let scratch = crate::verify_capture::TemporaryDirectory::new("clang-input").unwrap();
        let executable = scratch.0.join("clang");
        std::fs::write(&executable, b"original binary").unwrap();
        let selection = ClangSelection {
            executable: executable.clone(),
            sysroot: scratch.0.clone(),
            target: Target::Aarch64AppleDarwin,
            settings: BTreeMap::from([("clang.target".into(), "arm64-apple-macos11".into())]),
            files: BTreeMap::from([("clang.binary".into(), executable.clone())]),
            linux_link_files: BTreeMap::new(),
        };
        let toolchain = TargetClang::capture(selection.clone()).unwrap();
        let mut build_inputs = InputSnapshot::default();
        build_inputs.merge(&toolchain.inputs).unwrap();
        InputSnapshot::verify_all([&toolchain.inputs, &build_inputs]).unwrap();
        toolchain.check_selection(selection.clone()).unwrap();

        let mut changed_selection = selection.clone();
        changed_selection
            .settings
            .insert("clang.target".into(), "arm64-apple-macos12".into());
        assert!(toolchain.check_selection(changed_selection).is_err());

        std::fs::write(executable, b"replaced binary").unwrap();
        toolchain.check_selection(selection).unwrap();
        let error = InputSnapshot::verify_all([&toolchain.inputs, &build_inputs]).unwrap_err();
        assert!(error.contains("input changed before publication"));
    }
}
