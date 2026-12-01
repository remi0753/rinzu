//! Shared Core Wasm provider validation for native and in-memory builds.

use crate::{AbiScalar, SourceAbiType, SourceNativeSignature};
use std::collections::BTreeMap;
use wasmparser::{
    ExternalKind, FuncType, MemorySectionReader, Parser, Payload, RefType, TableSectionReader,
    ValType, Validator, WasmFeatures,
};

pub const MAX_MODULE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MEMORY_PAGES: u64 = 256;
const MAX_TABLE_ENTRIES: u64 = 4096;

pub struct Module {
    exports: BTreeMap<String, Option<FuncType>>,
    /// Section replacements for an engine that needs explicit resource maxima.
    pub bounded_sections: Vec<SectionPatch>,
}

pub struct SectionPatch {
    pub start: u32,
    pub end: u32,
    pub bytes: Vec<u8>,
}

pub struct Signature {
    pub parameters: Vec<AbiScalar>,
    pub result: Option<AbiScalar>,
}

impl Module {
    pub fn validate(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_MODULE_BYTES {
            return Err(format!("module exceeds {MAX_MODULE_BYTES} bytes"));
        }
        if !Parser::is_core_wasm(bytes) {
            return Err("expected a core Wasm binary module".into());
        }
        let features = WasmFeatures::WASM2 - WasmFeatures::SIMD;
        let types = Validator::new_with_features(features)
            .validate_all(bytes)
            .map_err(|error| error.to_string())?;
        let types = types.as_ref();
        let mut exports = BTreeMap::new();
        let mut bounded_sections = Vec::new();
        let mut section_start = 8;
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.map_err(|error| error.to_string())?;
            let section = payload.as_section();
            let replacement = match payload {
                Payload::ImportSection(imports) if imports.count() > 0 => {
                    return Err("native Wasm modules must have zero imports".into());
                }
                Payload::StartSection { .. } => {
                    return Err("native Wasm modules cannot have a start section".into());
                }
                Payload::MemorySection(memories) => bounded_memory(memories)?,
                Payload::TableSection(tables) => bounded_tables(tables)?,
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
                    None
                }
                _ => None,
            };
            if let Some((id, range)) = section {
                if let Some(payload) = replacement {
                    let mut bytes = vec![id];
                    unsigned(&mut bytes, payload.len() as u64);
                    bytes.extend(payload);
                    bounded_sections.push(SectionPatch {
                        start: section_start as u32,
                        end: range.end as u32,
                        bytes,
                    });
                }
                section_start = range.end;
            }
        }
        Ok(Self {
            exports,
            bounded_sections,
        })
    }

    pub fn exports(&self, symbol: &str) -> bool {
        self.exports.contains_key(symbol)
    }

    pub fn signature(
        &self,
        symbol: &str,
        declaration: &SourceNativeSignature,
    ) -> Result<Signature, String> {
        let ty = self
            .exports
            .get(symbol)
            .ok_or_else(|| format!("unresolved native symbol `{symbol}`"))?
            .as_ref()
            .ok_or_else(|| "export is not a function".to_owned())?;
        if declaration.is_async || declaration.is_supplant {
            return Err("Wasm requires an ordinary synchronous native declaration".into());
        }
        let parameters = declaration
            .parameters
            .iter()
            .map(scalar)
            .collect::<Result<Vec<_>, _>>()?;
        let result = match &declaration.result {
            SourceAbiType::Unit => None,
            ty => Some(scalar(ty)?),
        };
        let expected_parameters = parameters
            .iter()
            .copied()
            .map(value_type)
            .collect::<Vec<_>>();
        let expected_results = result.map(value_type);
        if ty.params() != expected_parameters || ty.results() != expected_results.as_slice() {
            return Err(format!(
                "signature mismatch: declaration requires {:?} -> {:?}, export has {:?} -> {:?}",
                expected_parameters,
                expected_results.as_slice(),
                ty.params(),
                ty.results(),
            ));
        }
        Ok(Signature { parameters, result })
    }
}

fn bounded_memory(memories: MemorySectionReader<'_>) -> Result<Option<Vec<u8>>, String> {
    let Some(memory) = memories.into_iter().next() else {
        return Ok(None);
    };
    // The validated feature set permits one ordinary 32-bit memory.
    let memory = memory.map_err(|error| error.to_string())?;
    if memory.initial > MAX_MEMORY_PAGES {
        return Err(format!(
            "initial memory exceeds {MAX_MEMORY_PAGES} Wasm pages"
        ));
    }
    Ok(memory
        .maximum
        .is_none_or(|maximum| maximum > MAX_MEMORY_PAGES)
        .then(|| {
            let mut section = vec![1, 1];
            unsigned(&mut section, memory.initial);
            unsigned(&mut section, MAX_MEMORY_PAGES);
            section
        }))
}

fn bounded_tables(tables: TableSectionReader<'_>) -> Result<Option<Vec<u8>>, String> {
    let mut entries = 0;
    let mut needs_bound = false;
    let mut section = Vec::new();
    unsigned(&mut section, tables.count().into());
    for table in tables {
        let ty = table.map_err(|error| error.to_string())?.ty;
        // WAMR's default is at least 1024 entries or twice the initial size.
        let maximum = ty.maximum.unwrap_or_else(|| (2 * ty.initial).max(1024));
        entries += maximum;
        if entries > MAX_TABLE_ENTRIES {
            return Err(format!("table limits exceed {MAX_TABLE_ENTRIES} entries"));
        }
        needs_bound |= ty.maximum.is_none();
        // Core Wasm 2.0 tables contain nullable function or external references.
        section.push(match ty.element_type {
            RefType::FUNCREF => 0x70,
            RefType::EXTERNREF => 0x6f,
            _ => return Err("unsupported native Wasm table element type".into()),
        });
        section.push(1);
        unsigned(&mut section, ty.initial);
        unsigned(&mut section, maximum);
    }
    Ok(needs_bound.then_some(section))
}

fn unsigned(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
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
