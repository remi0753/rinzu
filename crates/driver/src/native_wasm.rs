//! Validate package-owned Wasm and produce host ABI adapters for its exports.

use crate::native_contract::{CFunction, CType, NativeContract};
use crate::source_receipt::InputSnapshot;
use rinzu_bindgen::source_package::sha256;
use rinzu_compiler::ast::NativeBinding;
use rinzu_compiler::{
    AbiScalar, Manifest, SourceAbiType, SourceNativeInterface, SourceNativeSignature,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use wasmparser::{ExternalKind, FuncType, Parser, Payload, ValType, Validator, WasmFeatures};

const MAX_MODULE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MEMORY_PAGES: u64 = 256;
const MAX_TABLE_ENTRIES: u64 = 4096;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]
const RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/rinzu-wasm-runtime.o"));
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
)))]
const RUNTIME: &[u8] = &[];

pub(crate) const LICENSE: &[u8] = include_bytes!("../vendor/wamr/LICENSE");
pub(crate) const LICENSE_NAME: &str = "LICENSE-WAMR.txt";
pub(crate) const RUNTIME_KEY: &str = "native.wasm-runtime";

#[derive(Default)]
pub(crate) struct WasmBindings {
    modules: Vec<Module>,
    bindings: BTreeMap<String, Binding>,
}

struct Module {
    path: PathBuf,
    bytes: Vec<u8>,
    digest: String,
    exports: BTreeMap<String, Option<FuncType>>,
}

struct Binding {
    module: usize,
    symbol: String,
    implementation: String,
    parameters: Vec<AbiScalar>,
    result: Option<AbiScalar>,
}

impl WasmBindings {
    pub(crate) fn read(
        manifest: &Manifest,
        cli_modules: &[PathBuf],
        source: Option<&SourceNativeInterface>,
    ) -> Result<Self, String> {
        let mut seen = BTreeSet::new();
        let modules = manifest
            .native
            .wasm_sources()
            .chain(cli_modules)
            .filter(|path| seen.insert(manifest.root.join(path)))
            .map(|path| {
                Module::read(&manifest.root, path).map_err(|error| {
                    format!(
                        "package `{}`, Wasm input {}: {error}",
                        manifest.name,
                        path.display()
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut bindings = BTreeMap::new();
        let Some(source) = source.filter(|_| !modules.is_empty()) else {
            return Ok(Self { modules, bindings });
        };
        for signature in &source.signatures {
            let NativeBinding::Symbol(symbol) = &signature.binding else {
                continue;
            };
            let mut candidates = modules.iter().enumerate().filter_map(|(index, module)| {
                module.exports.get(symbol).map(|ty| (index, module, ty))
            });
            let Some((index, module, ty)) = candidates.next() else {
                continue;
            };
            let location = || crate::native_binding::declaration_position(source, &signature.name);
            if let Some((_, other, _)) = candidates.next() {
                return Err(format!(
                    "{}: duplicate definitions of Wasm export `{symbol}` in {} and {}",
                    location(),
                    module.path.display(),
                    other.path.display(),
                ));
            }
            let binding = ty
                .as_ref()
                .ok_or_else(|| "export is not a function".to_owned())
                .and_then(|ty| Binding::check(signature, symbol, index, ty))
                .map_err(|error| {
                    format!(
                        "{}: Wasm export `{symbol}` in {} for `{}`: {error}",
                        location(),
                        module.path.display(),
                        signature.name
                    )
                })?;
            bindings.insert(signature.name.clone(), binding);
        }
        Ok(Self { modules, bindings })
    }

    pub(crate) fn verify_inputs(
        &self,
        manifest: &Manifest,
        snapshot: &InputSnapshot,
    ) -> Result<(), String> {
        for module in &self.modules {
            if snapshot.digest(&manifest.root.join(&module.path)) != Some(module.digest.as_str()) {
                return Err(format!(
                    "Wasm input changed while checking: {}",
                    module.path.display()
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub(crate) fn implementation(&self, declaration: &str) -> Option<&str> {
        self.bindings
            .get(declaration)
            .map(|binding| binding.implementation.as_str())
    }

    pub(crate) fn definitions(&self) -> impl Iterator<Item = (&str, String)> {
        self.bindings.values().map(|binding| {
            let module = &self.modules[binding.module];
            (
                binding.symbol.as_str(),
                format!(
                    "wasm:{}:{}:{}",
                    module.path.display(),
                    module.digest,
                    binding.symbol,
                ),
            )
        })
    }

    pub(crate) fn add_contract(&self, contract: &mut NativeContract) {
        for (name, binding) in &self.bindings {
            let function = binding.host_function();
            contract
                .prototypes
                .insert(name.clone(), function.declaration(&binding.implementation));
            contract.functions.insert(name.clone(), function);
        }
        if !self.is_empty() {
            contract
                .fingerprint
                .insert(RUNTIME_KEY.into(), sha256(RUNTIME));
        }
    }

    pub(crate) fn adapters(&self, output: &mut String) {
        if self.is_empty() {
            return;
        }
        output.push_str("#include <string.h>\n");
        output.push_str(include_str!("native_wasm.h"));
        let mut modules = BTreeSet::new();
        let mut adapters = BTreeSet::new();
        for binding in self.bindings.values() {
            if !adapters.insert(&binding.implementation) {
                continue;
            }
            let module = &self.modules[binding.module];
            if modules.insert(binding.module) {
                writeln!(
                    output,
                    "static const uint8_t rinzu_wasm_module_{}[] = {{",
                    binding.module
                )
                .unwrap();
                for chunk in module.bytes.chunks(24) {
                    for byte in chunk {
                        write!(output, "{byte},").unwrap();
                    }
                    output.push('\n');
                }
                output.push_str("};\n");
            }
            binding.write_adapter(&module.path, output);
        }
    }

    pub(crate) fn link(&self, command: &mut Command, directory: &Path) -> Result<(), String> {
        if !self.is_empty() {
            if RUNTIME.is_empty() {
                return Err("Wasm native providers require macOS arm64 or Linux x86_64".into());
            }
            let object = directory.join("rinzu-wasm-runtime.o");
            std::fs::write(&object, RUNTIME).map_err(|error| error.to_string())?;
            command.arg(object);
            if cfg!(target_os = "linux") {
                command.args(["-lm", "-pthread"]);
            }
        }
        Ok(())
    }
}

impl Module {
    fn read(root: &Path, path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        std::fs::File::open(root.join(path))
            .and_then(|file| file.take(MAX_MODULE_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_MODULE_BYTES {
            return Err(format!("module exceeds {MAX_MODULE_BYTES} bytes"));
        }
        if !Parser::is_core_wasm(&bytes) {
            return Err("expected a core Wasm binary module".into());
        }
        let features = WasmFeatures::WASM2 - WasmFeatures::SIMD;
        let types = Validator::new_with_features(features)
            .validate_all(&bytes)
            .map_err(|error| error.to_string())?;
        let types = types.as_ref();
        let mut exports = BTreeMap::new();
        for payload in Parser::new(0).parse_all(&bytes) {
            let payload = payload.map_err(|error| error.to_string())?;
            match payload {
                Payload::ImportSection(imports) if imports.count() > 0 => {
                    return Err("native Wasm modules must have zero imports".into());
                }
                Payload::StartSection { .. } => {
                    return Err("native Wasm modules cannot have a start section".into());
                }
                Payload::MemorySection(memories) => {
                    for memory in memories {
                        if memory.map_err(|error| error.to_string())?.initial > MAX_MEMORY_PAGES {
                            return Err(format!(
                                "initial memory exceeds {MAX_MEMORY_PAGES} Wasm pages"
                            ));
                        }
                    }
                }
                Payload::TableSection(tables) => {
                    let mut entries = 0;
                    for table in tables {
                        let ty = table.map_err(|error| error.to_string())?.ty;
                        // WAMR's default is at least 1024 entries or twice the initial size.
                        let maximum = ty.maximum.unwrap_or_else(|| (2 * ty.initial).max(1024));
                        entries += maximum;
                        if entries > MAX_TABLE_ENTRIES {
                            return Err(format!("table limits exceed {MAX_TABLE_ENTRIES} entries"));
                        }
                    }
                }
                Payload::CustomSection(custom) if custom.name() == "linking" => {
                    return Err(
                        "use a linked Wasm module instead of a relocatable Wasm object".into(),
                    );
                }
                Payload::ExportSection(section) => {
                    for export in section {
                        let export = export.map_err(|error| error.to_string())?;
                        let ty = (export.kind == ExternalKind::Func).then(|| {
                            types[types.core_function_at(export.index)]
                                .unwrap_func()
                                .clone()
                        });
                        exports.insert(export.name.to_owned(), ty);
                    }
                }
                _ => {}
            }
        }
        Ok(Self {
            path: path.into(),
            digest: sha256(&bytes),
            bytes,
            exports,
        })
    }
}

impl Binding {
    fn check(
        signature: &SourceNativeSignature,
        symbol: &str,
        module: usize,
        ty: &FuncType,
    ) -> Result<Self, String> {
        if signature.is_async || signature.is_supplant {
            return Err("Wasm requires an ordinary synchronous native declaration".into());
        }
        let parameters = signature
            .parameters
            .iter()
            .map(scalar)
            .collect::<Result<Vec<_>, _>>()?;
        let result = match &signature.result {
            SourceAbiType::Unit => None,
            ty => Some(scalar(ty)?),
        };
        let actual_parameters = parameters
            .iter()
            .copied()
            .map(value_type)
            .collect::<Vec<_>>();
        let actual_results = result.map(value_type);
        if ty.params() != actual_parameters || ty.results() != actual_results.as_slice() {
            return Err(format!(
                "signature mismatch: declaration requires {:?} -> {:?}, export has {:?} -> {:?}",
                actual_parameters,
                actual_results.as_slice(),
                ty.params(),
                ty.results(),
            ));
        }
        Ok(Self {
            module,
            symbol: symbol.into(),
            implementation: format!("__rinzu_wasm_{module}_{}", &sha256(symbol.as_bytes())[..24]),
            parameters,
            result,
        })
    }

    fn host_function(&self) -> CFunction {
        CFunction {
            result: CType::Value(self.result.map_or("void", AbiScalar::c_type).into()),
            parameters: self
                .parameters
                .iter()
                .map(|ty| CType::Value(ty.c_type().into()))
                .collect(),
        }
    }

    fn write_adapter(&self, path: &Path, output: &mut String) {
        writeln!(
            output,
            "static {} {{",
            self.host_function().declaration(&self.implementation)
        )
        .unwrap();
        let argument_cells: usize = self.parameters.iter().copied().map(cells).sum();
        writeln!(output, "uint32_t words[{}] = {{0}};", argument_cells.max(2)).unwrap();
        let mut position = 0;
        for (index, ty) in self.parameters.iter().copied().enumerate() {
            if value_type(ty) == ValType::I32 {
                writeln!(output, "words[{position}] = (uint32_t)a{index};").unwrap();
            } else {
                writeln!(
                    output,
                    "memcpy(&words[{position}], &a{index}, sizeof(a{index}));"
                )
                .unwrap();
            }
            position += cells(ty);
        }
        let path = c_string(&path.to_string_lossy());
        let symbol = c_string(&self.symbol);
        let module = self.module;
        writeln!(
            output,
            "rinzu_wasm_invoke(rinzu_wasm_module_{module}, sizeof(rinzu_wasm_module_{module}), {path}, {symbol}, {argument_cells}, words);"
        ).unwrap();
        if let Some(ty) = self.result {
            let (storage, range) = match ty {
                AbiScalar::I8 => ("int32_t", "result < INT8_MIN || result > INT8_MAX"),
                AbiScalar::I16 => ("int32_t", "result < INT16_MIN || result > INT16_MAX"),
                AbiScalar::U8 => ("uint32_t", "result > UINT8_MAX"),
                AbiScalar::U16 => ("uint32_t", "result > UINT16_MAX"),
                AbiScalar::Bool => ("uint32_t", "result > 1"),
                _ => (ty.c_type(), ""),
            };
            writeln!(
                output,
                "{storage} result; memcpy(&result, words, sizeof(result));"
            )
            .unwrap();
            if !range.is_empty() {
                writeln!(output, "if ({range}) rinzu_wasm_trap({path}, {symbol}, \"result is out of range for {}\");", ty.name()).unwrap();
            }
            writeln!(output, "return ({})result;", ty.c_type()).unwrap();
        }
        output.push_str("}\n");
    }
}

fn scalar(ty: &SourceAbiType) -> Result<AbiScalar, String> {
    match ty {
        SourceAbiType::Scalar(scalar) => Ok(*scalar),
        _ => Err(format!(
            "native Wasm expects scalar arguments and a scalar or Unit result, found {}",
            ty.canonical_name()
        )),
    }
}

fn value_type(scalar: AbiScalar) -> ValType {
    match scalar {
        AbiScalar::I64 | AbiScalar::U64 => ValType::I64,
        AbiScalar::F32 => ValType::F32,
        AbiScalar::F64 => ValType::F64,
        _ => ValType::I32,
    }
}

fn cells(scalar: AbiScalar) -> usize {
    match value_type(scalar) {
        ValType::I64 | ValType::F64 => 2,
        _ => 1,
    }
}

fn c_string(text: &str) -> String {
    let mut escaped = String::from("\"");
    for byte in text.bytes() {
        write!(escaped, "\\{byte:03o}").unwrap();
    }
    escaped.push('"');
    escaped
}
