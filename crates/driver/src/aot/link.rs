//! Plan the final native link from already compiled inputs.
use crate::native_clang::TargetClang;
use crate::source_receipt::InputSnapshot;
use rinzu_abi::target::Target;
use rinzu_codegen::NativePackageArtifact;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy)]
pub(super) enum Driver {
    Clang,
    Direct,
}

impl Driver {
    pub(super) fn configured() -> Result<Self, String> {
        match std::env::var("RINZU_AOT_LINKER") {
            Err(std::env::VarError::NotPresent) => Ok(Self::Clang),
            Ok(value) if value == "clang" => Ok(Self::Clang),
            Ok(value) if value == "direct" => Ok(Self::Direct),
            Ok(value) => Err(format!(
                "invalid RINZU_AOT_LINKER setting `{value}`; expected clang or direct"
            )),
            Err(error) => Err(format!("read RINZU_AOT_LINKER: {error}")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Clang => "clang",
            Self::Direct => "direct",
        }
    }
}

pub(super) struct Inputs<'a> {
    pub object: &'a Path,
    pub runtime: &'a Path,
    pub legacy: &'a [NativePackageArtifact],
    pub async_runtime: bool,
    pub supplant: bool,
    pub native_verification: bool,
}

pub(super) struct Plan {
    driver: Driver,
    command: Command,
    pub system_inputs: InputSnapshot,
}

impl Plan {
    pub(super) fn new(
        driver: Driver,
        toolchain: &TargetClang,
        inputs: Inputs<'_>,
        output: &Path,
    ) -> Result<Self, String> {
        let mut system_inputs = InputSnapshot::default();
        let command = match (driver, toolchain.target) {
            (Driver::Clang, _) => inputs.clang(toolchain, output),
            (Driver::Direct, Target::Aarch64AppleDarwin) => {
                inputs.macos(toolchain, output, &mut system_inputs)?
            }
            (Driver::Direct, Target::X86_64UnknownLinuxGnu) => {
                inputs.linux(toolchain, output, &mut system_inputs)?
            }
        };
        Ok(Self {
            driver,
            command,
            system_inputs,
        })
    }

    pub(super) fn execute(&mut self, output: &Path) -> Result<(), String> {
        let _timing = rinzu_compiler::timing::span("aot.link").detail(self.driver.name());
        let program = self.command.get_program();
        let linker = Path::new(program)
            .file_name()
            .unwrap_or(program)
            .to_string_lossy()
            .into_owned();
        crate::cli_diagnostics::tool_output(
            self.command.output(),
            Some(output),
            "AOT linking",
            &linker,
        )
        .map(|_| ())
    }

    pub(super) fn receipt(&self) -> Value {
        json!({
            "driver": self.driver.name(),
            "program": self.command.get_program().to_string_lossy(),
            "arguments": self.command.get_args().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>(),
        })
    }
}

impl Inputs<'_> {
    fn add_objects(&self, command: &mut Command) {
        command.arg(self.object).arg(self.runtime);
        // CLI native inputs already belong to the verified SDK provider.
        command.args(self.legacy.iter().map(|artifact| &artifact.library));
    }

    fn clang(&self, toolchain: &TargetClang, output: &Path) -> Command {
        let mut command = toolchain.executable_command();
        self.add_objects(&mut command);
        match toolchain.target {
            Target::Aarch64AppleDarwin => {
                command.arg("-Wl,-dead_strip");
                if self.async_runtime {
                    command.arg("-pthread");
                }
                if self.supplant {
                    command.args(["-framework", "CoreFoundation"]);
                }
                if !self.legacy.is_empty() {
                    command.arg("-Wl,-rpath,@executable_path");
                }
            }
            Target::X86_64UnknownLinuxGnu => {
                command.args(["-Wl,--gc-sections", "-lm"]);
                if self.native_verification {
                    command.args(["-lcrypto", "-ldl"]);
                }
                if !self.legacy.is_empty() {
                    command.arg("-Wl,-rpath,$ORIGIN");
                }
            }
        }
        command.arg("-o").arg(output);
        command
    }

    fn macos(
        &self,
        toolchain: &TargetClang,
        output: &Path,
        observed: &mut InputSnapshot,
    ) -> Result<Command, String> {
        let target = &toolchain.fingerprint["clang.target"];
        let minimum = target
            .strip_prefix("arm64-apple-macos")
            .ok_or_else(|| format!("invalid direct-link macOS target {target}"))?;
        let settings = toolchain.sysroot.join("SDKSettings.json");
        let sdk: Value = serde_json::from_slice(
            &std::fs::read(&settings)
                .map_err(|error| format!("read {}: {error}", settings.display()))?,
        )
        .map_err(|error| format!("read {}: {error}", settings.display()))?;
        let version = sdk["Version"]
            .as_str()
            .ok_or_else(|| format!("missing macOS SDK version in {}", settings.display()))?;
        let compiler_runtime = toolchain
            .command()
            .arg("--print-libgcc-file-name")
            .output()
            .map_err(|error| format!("locate macOS compiler runtime: {error}"))?;
        if !compiler_runtime.status.success() {
            return Err(format!(
                "locate macOS compiler runtime: {}",
                String::from_utf8_lossy(&compiler_runtime.stderr).trim()
            ));
        }
        let compiler_runtime =
            std::str::from_utf8(&compiler_runtime.stdout).map_err(|error| error.to_string())?;
        let builtins = Path::new(compiler_runtime.trim());
        if !builtins.is_absolute() || !builtins.is_file() {
            return Err(format!(
                "macOS compiler runtime is unavailable: {}",
                builtins.display()
            ));
        }
        observed.captured_digest(builtins)?;
        let mut command = Command::new(&toolchain.fingerprint["tool.identity:ld"]);
        command
            .args([
                "-dynamic",
                "-arch",
                "arm64",
                "-platform_version",
                "macos",
                minimum,
                version,
            ])
            .arg("-syslibroot")
            .arg(&toolchain.sysroot)
            .args(["-pie", "-dead_strip", "-adhoc_codesign"]);
        self.add_objects(&mut command);
        if self.supplant {
            command.args(["-framework", "CoreFoundation"]);
        }
        if !self.legacy.is_empty() {
            command.args(["-rpath", "@executable_path"]);
        }
        command.arg("-lSystem").arg(builtins).arg("-o").arg(output);
        Ok(command)
    }

    fn linux(
        &self,
        toolchain: &TargetClang,
        output: &Path,
        observed: &mut InputSnapshot,
    ) -> Result<Command, String> {
        const INTERPRETER: &str = "/lib64/ld-linux-x86-64.so.2";
        let loader_entry = toolchain.sysroot.join(&INTERPRETER[1..]);
        let loader = match std::fs::read_link(&loader_entry) {
            Ok(target) if target.is_absolute() => toolchain.sysroot.join(
                target
                    .strip_prefix("/")
                    .map_err(|error| error.to_string())?,
            ),
            _ => loader_entry,
        };
        if !loader.is_file() {
            return Err(format!(
                "GNU/Linux interpreter {INTERPRETER} is missing in sysroot {}",
                toolchain.sysroot.display()
            ));
        }
        observed.captured_digest(&loader)?;
        let file = |name| crate::platform::linux::aot_file(toolchain, name);
        let mut command = Command::new(&toolchain.fingerprint["clang.linker"]);
        command
            .arg(format!("--sysroot={}", toolchain.sysroot.display()))
            .args([
                "-m",
                "elf_x86_64",
                "-pie",
                "--eh-frame-hdr",
                "--hash-style=gnu",
                "-dynamic-linker",
                INTERPRETER,
                "-z",
                "noexecstack",
                "--gc-sections",
            ])
            .arg(file("Scrt1.o")?)
            .arg(file("crti.o")?)
            .arg(file("crtbeginS.o")?);
        let mut directories = Vec::new();
        for name in ["libgcc.a", "libc.so", "libm.so"] {
            let path = file(name)?;
            let directory = path
                .parent()
                .ok_or_else(|| format!("invalid link input {name}"))?;
            if !directories.contains(&directory) {
                command.arg("-L").arg(directory);
                directories.push(directory);
            }
        }
        self.add_objects(&mut command);
        if !self.legacy.is_empty() {
            command.args(["--enable-new-dtags", "-rpath", "$ORIGIN"]);
        }
        command.arg("-lm");
        if self.native_verification {
            command.args(["-lcrypto", "-ldl"]);
        }
        const GCC: [&str; 4] = ["-lgcc", "--as-needed", "-lgcc_s", "--no-as-needed"];
        command
            .args(GCC)
            .args(["-lpthread", "-lc"])
            .args(GCC)
            .arg(file("crtendS.o")?)
            .arg(file("crtn.o")?)
            .arg("-o")
            .arg(output);
        Ok(command)
    }
}
