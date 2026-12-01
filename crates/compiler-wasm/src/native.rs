//! Resolve the workspace's checked declarations against its uploaded providers.

use crate::input::FileFields;
use rinzu_compiler::ast::{NativeBinding, NativeMember};
use rinzu_compiler::native_wasm::{Module as WasmModule, Signature};
use rinzu_compiler::{Diagnostic, DiagnosticCode, FileId, IrModule, Module, SourceRange};
use std::collections::HashMap;

pub(crate) struct Bindings<'a> {
    pub modules: Vec<WasmModule>,
    pub functions: Vec<Binding<'a>>,
    pub ids: HashMap<&'a str, u32>,
}

pub(crate) struct Binding<'a> {
    pub module: u32,
    pub symbol: &'a str,
    pub signature: Signature,
}

pub(crate) fn link<'a>(
    inputs: &[FileFields<'_>],
    syntax: &'a Module,
    ir: &IrModule,
) -> Result<Bindings<'a>, Vec<Diagnostic>> {
    let modules = inputs
        .iter()
        .map(|(name, bytes)| {
            WasmModule::validate(bytes).map_err(|error| {
                vec![diagnostic(SourceRange::empty(FileId::MANIFEST, 0), error).with_path(*name)]
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let signatures: HashMap<_, _> = ir
        .source_native_signatures
        .iter()
        .map(|signature| (signature.name.as_str(), signature))
        .collect();
    let mut functions = Vec::new();
    let mut ids = HashMap::new();
    for member in syntax.native_blocks.iter().flat_map(|block| &block.members) {
        let declaration = match member {
            NativeMember::Function(function) => function,
            NativeMember::Opaque { range, .. }
            | NativeMember::Record(rinzu_compiler::ast::RecordDecl { range, .. }) => {
                return Err(vec![diagnostic(
                    *range,
                    "native Wasm declarations use scalar arguments and scalar or Unit results",
                )]);
            }
        };
        let NativeBinding::Symbol(symbol) = &declaration.binding else {
            continue;
        };
        let at_binding = |message: String| vec![diagnostic(declaration.binding_range, message)];
        let mut candidates = modules
            .iter()
            .enumerate()
            .filter(|(_, module)| module.exports(symbol));
        let (index, module) = candidates.next().ok_or_else(|| {
            at_binding(format!(
                "unresolved native symbol `{symbol}` in the uploaded Wasm files"
            ))
        })?;
        if let Some((other, _)) = candidates.next() {
            return Err(at_binding(format!(
                "duplicate definitions of Wasm export `{symbol}` in {} and {}",
                inputs[index].0, inputs[other].0,
            )));
        }
        let signature = module
            .signature(symbol, signatures[declaration.name.as_str()])
            .map_err(|error| {
                at_binding(format!(
                    "Wasm export `{symbol}` in {}: {error}",
                    inputs[index].0
                ))
            })?;
        ids.insert(declaration.name.as_str(), functions.len() as u32);
        functions.push(Binding {
            module: index as u32,
            symbol,
            signature,
        });
    }
    Ok(Bindings {
        modules,
        functions,
        ids,
    })
}

fn diagnostic(range: SourceRange, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::UnsupportedSafeFfi,
        range,
        message,
        "supply a linked Core Wasm module with a matching export",
    )
}
