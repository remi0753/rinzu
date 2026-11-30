//! Check the types exposed by public signatures.
use std::collections::{HashMap, HashSet};

use crate::ast::{Declaration, Module, NativeMember, TypeRef, TypeRefKind};
use crate::{Diagnostic, DiagnosticCode, FileId};

pub(crate) fn validate_public_signatures(
    module: &Module,
    public_files: &HashSet<FileId>,
    external_files: &HashSet<FileId>,
) -> Result<(), Vec<Diagnostic>> {
    let public: HashSet<_> = module
        .exports
        .iter()
        .filter(|export| public_files.contains(&export.range.file_id))
        .map(|export| export.path.join("."))
        .collect();
    let mut types = HashSet::new();
    let parameters: HashMap<_, HashSet<_>> = module
        .declarations
        .iter()
        .map(|declaration| {
            let parameters = match declaration {
                Declaration::Interface(value) => &value.type_parameters,
                Declaration::Function(value) => &value.type_parameters,
                Declaration::Record(value) => &value.type_parameters,
                Declaration::Enum(value) => &value.type_parameters,
                Declaration::Error(value) => &value.type_parameters,
                Declaration::TypeAlias(value) => &value.type_parameters,
                Declaration::Constant(_) => return (declaration.name(), HashSet::new()),
            };
            (
                declaration.name(),
                parameters
                    .iter()
                    .map(|parameter| parameter.name.as_str())
                    .collect(),
            )
        })
        .collect();
    let mut signatures: Vec<(&str, Vec<&TypeRef>)> = Vec::new();
    for declaration in &module.declarations {
        if external_files.contains(&declaration.range().file_id) {
            continue;
        }
        let (parameters, interfaces) = match declaration {
            Declaration::Interface(v) => (v.type_parameters.as_slice(), &[][..]),
            Declaration::Function(v) => (v.type_parameters.as_slice(), &[][..]),
            Declaration::Record(v) => (v.type_parameters.as_slice(), v.interfaces.as_slice()),
            Declaration::Enum(v) => (v.type_parameters.as_slice(), v.interfaces.as_slice()),
            Declaration::Error(v) => (v.type_parameters.as_slice(), &[][..]),
            Declaration::TypeAlias(v) => (v.type_parameters.as_slice(), &[][..]),
            Declaration::Constant(_) => (&[][..], &[][..]),
        };
        signatures.push((
            declaration.name(),
            interfaces
                .iter()
                .chain(parameters.iter().flat_map(|p| &p.interfaces))
                .collect(),
        ));
        match declaration {
            Declaration::Interface(interface) => {
                types.insert(interface.name.clone());
                signatures.push((
                    &interface.name,
                    interface
                        .methods
                        .iter()
                        .flat_map(|method| {
                            method
                                .parameters
                                .iter()
                                .map(|p| &p.ty)
                                .chain(std::iter::once(&method.result))
                                .chain(method.error_contract.iter().flat_map(|c| &c.types))
                        })
                        .collect(),
                ));
            }
            Declaration::Function(function) => signatures.push((
                &function.name,
                function
                    .parameters
                    .iter()
                    .map(|parameter| &parameter.ty)
                    .chain(std::iter::once(&function.result))
                    .chain(function.error_contract.iter().flat_map(|c| &c.types))
                    .collect(),
            )),
            Declaration::Record(record) => {
                types.insert(record.name.clone());
                signatures.push((
                    &record.name,
                    record
                        .fields
                        .iter()
                        .filter(|field| !field.is_private)
                        .map(|field| &field.ty)
                        .collect(),
                ));
            }
            Declaration::Enum(enumeration) => {
                types.insert(enumeration.name.clone());
                signatures.push((
                    &enumeration.name,
                    enumeration
                        .variants
                        .iter()
                        .flat_map(|variant| &variant.fields)
                        .map(|field| &field.ty)
                        .collect(),
                ));
            }
            Declaration::Error(error) => {
                types.insert(error.name.clone());
                signatures.push((
                    &error.name,
                    error.payload.iter().map(|payload| &payload.ty).collect(),
                ));
            }
            Declaration::TypeAlias(alias) => {
                types.insert(alias.name.clone());
                signatures.push((&alias.name, vec![&alias.ty]));
            }
            Declaration::Constant(constant) => {
                if let Some(ty) = &constant.annotation {
                    signatures.push((&constant.name, vec![ty]));
                }
            }
        }
    }
    for member in module.native_blocks.iter().flat_map(|block| &block.members) {
        let range = match member {
            NativeMember::Opaque { range, .. } => *range,
            NativeMember::Record(record) => record.range,
            NativeMember::Function(function) => function.range,
        };
        if external_files.contains(&range.file_id) {
            continue;
        }
        match member {
            NativeMember::Opaque { name, .. } => {
                types.insert(name.clone());
            }
            NativeMember::Record(record) => {
                types.insert(record.name.clone());
                signatures.push((
                    &record.name,
                    record.fields.iter().map(|field| &field.ty).collect(),
                ));
            }
            NativeMember::Function(function) => signatures.push((
                &function.name,
                function
                    .parameters
                    .iter()
                    .map(|parameter| &parameter.ty)
                    .chain(std::iter::once(&function.result))
                    .collect(),
            )),
        }
    }
    fn inspect(
        ty: &TypeRef,
        types: &HashSet<String>,
        public: &HashSet<String>,
        parameters: &HashSet<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        match &ty.kind {
            TypeRefKind::Record(fields) => {
                for f in fields {
                    inspect(&f.ty, types, public, parameters, diagnostics);
                }
            }
            TypeRefKind::Generic { path, arguments } => {
                inspect(
                    &TypeRef {
                        kind: TypeRefKind::Named(path.clone()),
                        range: ty.range,
                    },
                    types,
                    public,
                    parameters,
                    diagnostics,
                );
                for argument in arguments {
                    inspect(argument, types, public, parameters, diagnostics);
                }
            }
            TypeRefKind::Named(path) => {
                let name = path.join(".");
                if types.contains(&name)
                    && !public.contains(&name)
                    && !parameters.contains(name.as_str())
                {
                    diagnostics.push(Diagnostic::error(
                        DiagnosticCode::InvalidModulePath,
                        ty.range,
                        format!("public signature contains private type `{name}`"),
                        "export the type from a public module",
                    ));
                }
            }
            TypeRefKind::List(value) | TypeRefKind::Future(value) => {
                inspect(value, types, public, parameters, diagnostics)
            }
            TypeRefKind::Map(key, value) => {
                inspect(key, types, public, parameters, diagnostics);
                inspect(value, types, public, parameters, diagnostics);
            }
            TypeRefKind::Function {
                parameters: arguments,
                result,
                error_contract,
                ..
            } => {
                for parameter in arguments {
                    inspect(parameter, types, public, parameters, diagnostics);
                }
                inspect(result, types, public, parameters, diagnostics);
                if let Some(contract) = error_contract {
                    for ty in &contract.types {
                        inspect(ty, types, public, parameters, diagnostics);
                    }
                }
            }
            TypeRefKind::Bytes(_) | TypeRefKind::ConcreteBytes(_) => {}
        }
    }
    let mut diagnostics = Vec::new();
    let empty = HashSet::new();
    for (name, signature) in signatures {
        if public.contains(name) {
            for ty in signature {
                inspect(
                    ty,
                    &types,
                    &public,
                    parameters.get(name).unwrap_or(&empty),
                    &mut diagnostics,
                );
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}
