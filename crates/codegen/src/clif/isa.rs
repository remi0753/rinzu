use anyhow::{Context, Result, anyhow};
use cranelift_codegen::ir::{Function, GlobalValue, GlobalValueData};
use cranelift_codegen::isa::{self, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{DataId, Module};
use rinzu_abi::target::Target;
use target_lexicon::{Architecture, Triple};

fn flags(pic: bool) -> Result<settings::Flags> {
    let mut flags = settings::builder();
    flags
        .set("opt_level", "speed")
        .context("enable optimization for generated machine code")?;
    flags
        .set("is_pic", if pic { "true" } else { "false" })
        .context("configure position-independent code")?;
    flags
        .set("use_colocated_libcalls", "false")
        .context("allow external runtime symbols")?;
    Ok(settings::Flags::new(flags))
}

pub(crate) fn native_isa(pic: bool) -> Result<OwnedTargetIsa> {
    cranelift_native::builder()
        .map_err(|message| anyhow!(message))?
        .finish(flags(pic)?)
        .context("build native Cranelift ISA")
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
pub(crate) fn jit_isa() -> Result<OwnedTargetIsa> {
    // Cranelift's x86 JIT uses GOT entries and call veneers to reach symbols
    // outside the code mapping's PC-relative range.
    native_isa(cfg!(target_arch = "x86_64"))
}

/// The non-PIC AArch64 JIT maps code and constants independently. Even local
/// data can exceed Cranelift's signed 32-bit ADRP page delta. Use a full
/// address literal (Abs8), which the JIT binds at publication on every load.
pub(super) fn data_symbol(
    module: &impl Module,
    data: DataId,
    function: &mut Function,
) -> GlobalValue {
    let symbol = module.declare_data_in_func(data, function);
    let isa = module.isa();
    if matches!(isa.triple().architecture, Architecture::Aarch64(_))
        && !isa.flags().is_pic()
        && let GlobalValueData::Symbol { colocated, .. } = &mut function.global_values[symbol]
    {
        *colocated = false;
    }
    symbol
}

pub(super) fn aot_isa(target: Target) -> Result<OwnedTargetIsa> {
    if target == Target::Aarch64AppleDarwin && Target::host() == Some(target) {
        // Preserve the existing Apple Silicon ISA configuration, including PAC.
        return native_isa(true);
    }
    let triple = target
        .triple()
        .parse::<Triple>()
        .map_err(|error| anyhow!("invalid Cranelift target {}: {error}", target.triple()))?;
    isa::lookup(triple)
        .with_context(|| format!("Cranelift does not provide ISA for {}", target.triple()))?
        .finish(flags(true)?)
        .with_context(|| format!("configure the AOT ISA for {}", target.triple()))
}
