use super::{
    borrow_socket_write, callback_type, checked_record_layouts, fallback_bits, input,
    managed_index, opaque_index, record_index,
};
use crate::app_layout::Layout;
use crate::source_native_package::BuiltSourcePackage;
use rinzu_bindgen::source_package::{
    FunctionKind, SourceDescriptor, decode_key, sha256, validate_source_descriptor,
};
use rinzu_codegen::source_package::SourcePackageArtifact;
use rinzu_codegen::{BaselineAotObject, aot_native::*};
use rinzu_compiler::{AbiScalar, FallbackConstant, SourceAbiType, Type};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct DeploymentPackage<'a> {
    artifact: &'a SourcePackageArtifact,
    directory: PathBuf,
    files: &'a [&'a str],
}

pub(crate) fn static_app(
    aot: &BaselineAotObject,
    packages: &[BuiltSourcePackage],
    bundle: &Path,
    layout: Layout,
) -> Result<Option<NativeAot>, String> {
    if aot.native_call_plans.is_empty() {
        return Ok(None);
    }
    let packages = packages
        .iter()
        .map(|package| {
            Ok::<_, String>(DeploymentPackage {
                artifact: &package.artifact,
                directory: package
                    .descriptor
                    .parent()
                    .ok_or("source artifact has no directory")?
                    .into(),
                files: package.descriptor_files(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    describe(aot, &packages, bundle, layout)
}

/// The bundle loader has checked all saved files and their input receipts.
/// Bind only to its validated descriptors and the corresponding providers.
pub(crate) fn prepared_app(
    aot: &BaselineAotObject,
    bundle: &Path,
) -> Result<Option<NativeAot>, String> {
    let artifacts = crate::source_package_bundle::artifacts(&bundle.join("manifest.json"))?;
    let packages = artifacts
        .iter()
        .map(|artifact| {
            let descriptor = validate_source_descriptor(&artifact.expected_wire)?;
            Ok::<_, String>(DeploymentPackage {
                artifact,
                directory: bundle.join(crate::source_package_bundle::package_directory(
                    &descriptor.interface.package.package,
                )),
                files: &[crate::source_native_package::DESCRIPTOR],
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    describe(aot, &packages, bundle, Layout::Sidecars)
}

fn describe(
    aot: &BaselineAotObject,
    packages: &[DeploymentPackage<'_>],
    bundle: &Path,
    layout: Layout,
) -> Result<Option<NativeAot>, String> {
    let descriptors = packages
        .iter()
        .map(|package| validate_source_descriptor(&package.artifact.expected_wire))
        .collect::<Result<Vec<_>, _>>()?;
    let bundle = bundle
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("source bundle path is not UTF-8")?;
    let (calls, targets) = calls_and_targets(aot, &descriptors)?;
    Ok(Some(NativeAot {
        calls,
        targets,
        records: checked_record_layouts(aot, &descriptors)?,
        deployment: deployment(aot, packages, &descriptors, bundle, layout)?,
    }))
}

pub(super) fn calls_and_targets(
    aot: &BaselineAotObject,
    descriptors: &[SourceDescriptor],
) -> Result<(Vec<Call>, Vec<CallbackTarget>), String> {
    let consumers =
        rinzu_codegen::source_package::return_consumers(descriptors, &aot.native_signatures)
            .map_err(|error| error.to_string())?;
    let mut calls = Vec::with_capacity(aot.native_call_plans.len());
    for plan in &aot.native_call_plans {
        let borrow_write = borrow_socket_write(aot, plan, descriptors)?;
        let mut parameters = Vec::with_capacity(plan.signature.parameters.len());
        for (index, ty) in plan.signature.parameters.iter().enumerate() {
            let parameter = if let SourceAbiType::Callback { parameters, result } = ty {
                let site = plan
                    .callbacks
                    .iter()
                    .find(|site| site.index == index)
                    .ok_or("missing callback site")?;
                let targets = validate_targets(aot, site, parameters, result)?;
                let inputs = parameters
                    .iter()
                    .map(|ty| {
                        callback_type(ty)?;
                        parameter(aot, ty)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                let result = match **result {
                    SourceAbiType::Unit => (0, 0),
                    SourceAbiType::Scalar(scalar) => (scalar as u32 + 1, 0),
                    SourceAbiType::String => (13, 0),
                    SourceAbiType::Bytes(length) => (14, length),
                    _ => return Err("invalid native callback result type".into()),
                };
                Parameter {
                    kind: 3,
                    scalar: 0,
                    length: 0,
                    targets,
                    callback: Some(Callback {
                        parameters: inputs,
                        result: ResultSlot {
                            kind: result.0,
                            ty: 0,
                            length: result.1,
                        },
                        userdata: parameters
                            .iter()
                            .any(|ty| matches!(ty, SourceAbiType::UserData(_))),
                        foreign_eligible: ty.foreign_callback_eligible(),
                        capture: site
                            .capture
                            .as_ref()
                            .map(|ty| managed_index(aot, ty))
                            .transpose()?,
                    }),
                }
            } else {
                let mut parameter = parameter(aot, ty)?;
                if borrow_write && index == 1 {
                    parameter.kind = 9;
                }
                parameter
            };
            parameters.push(parameter);
        }
        let result = match &plan.signature.result {
            SourceAbiType::Unit => (0, 0, 0),
            SourceAbiType::Scalar(scalar) => (*scalar as u32 + 1, 0, 0),
            SourceAbiType::Opaque(identity) => (12, opaque_index(aot, identity)?, 0),
            SourceAbiType::String => (13, managed_index(aot, &Type::String)?, 0),
            SourceAbiType::Bytes(length) => {
                (14, managed_index(aot, &Type::FixedBytes(*length))?, *length)
            }
            SourceAbiType::Record(identity) => (
                15,
                managed_index(aot, &Type::Named(identity.clone()))?,
                record_index(aot, identity)?,
            ),
            SourceAbiType::ByteArrayResult => (16, managed_index(aot, &Type::Bytes)?, 0),
            SourceAbiType::UserData(identity) => {
                (17, managed_index(aot, &Type::Named(identity.clone()))?, 0)
            }
            _ => return Err("native result requires the remaining R3 receiver backend".into()),
        };
        let symbol = match &plan.signature.binding {
            rinzu_compiler::ast::NativeBinding::Symbol(symbol) => symbol,
            _ => &plan.signature.name,
        };
        calls.push(Call {
            parameters,
            result: ResultSlot {
                kind: result.0,
                ty: result.1,
                length: result.2,
            },
            symbol: symbol.clone(),
            consume_returns: consumers.contains(&plan.signature.name),
            supplant: plan
                .signature
                .is_supplant
                .then(|| plan.signature.name.clone()),
        });
    }
    let targets = aot
        .reference_targets
        .iter()
        .map(|target| callback_target(aot, target))
        .collect::<Result<_, _>>()?;
    Ok((calls, targets))
}

fn parameter(aot: &BaselineAotObject, ty: &SourceAbiType) -> Result<Parameter, String> {
    let (kind, scalar, length) = input(aot, ty)?;
    Ok(Parameter {
        kind,
        scalar,
        length,
        targets: Vec::new(),
        callback: None,
    })
}

fn validate_targets(
    aot: &BaselineAotObject,
    site: &rinzu_compiler::CallbackArgumentPlan,
    parameters: &[SourceAbiType],
    result: &SourceAbiType,
) -> Result<Vec<u64>, String> {
    let mut managed = parameters
        .iter()
        .map(callback_type)
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(capture) = &site.capture {
        managed.insert(0, capture.clone());
    }
    let mut indices = Vec::with_capacity(site.targets.len());
    for target in &site.targets {
        let index = aot
            .reference_targets
            .iter()
            .position(|name| name == target)
            .ok_or("unknown callback plan target")?;
        if let Some(function) = aot
            .functions
            .iter()
            .find(|function| function.name == *target)
        {
            if function.is_async
                || function.parameter_types != managed
                || function.result_type != callback_type(result)?
            {
                return Err("managed callback target disagrees with its physical signature".into());
            }
        } else if let Some(signature) = aot
            .native_signatures
            .iter()
            .find(|signature| signature.name == *target)
        {
            if signature.is_async
                || signature.is_supplant
                || signature.parameters != parameters
                || signature.result != *result
            {
                return Err("raw native callback signature mismatch".into());
            }
        } else {
            let expected = if target == "rinzu.core::utf8ByteLength" {
                Some(SourceAbiType::String)
            } else {
                target
                    .strip_prefix("rinzu.core::byteLength:")
                    .and_then(|n| n.parse().ok())
                    .map(SourceAbiType::Bytes)
            };
            if !expected.is_some_and(|expected| parameters == [expected])
                || *result != SourceAbiType::Scalar(AbiScalar::U64)
            {
                return Err("unknown or incompatible core callback target".into());
            }
        }
        indices.push(index as u64 + 1);
    }
    Ok(indices)
}

fn callback_target(aot: &BaselineAotObject, target: &str) -> Result<CallbackTarget, String> {
    Ok(if target == "rinzu.core::utf8ByteLength" {
        CallbackTarget::StringLength
    } else if let Some(length) = target
        .strip_prefix("rinzu.core::byteLength:")
        .and_then(|n| n.parse().ok())
    {
        CallbackTarget::BytesLength(length)
    } else if let Some(function) = aot
        .functions
        .iter()
        .find(|function| function.name == target)
    {
        let fallback = match function.callback_fallback.as_ref() {
            Some(FallbackConstant::String(text)) => Some(Fallback::Buffer {
                bytes: text.as_bytes().to_vec(),
                length: text.len() as u64,
                string: true,
            }),
            Some(FallbackConstant::Bytes { prefix, length }) => Some(Fallback::Buffer {
                bytes: prefix.clone(),
                length: *length,
                string: false,
            }),
            scalar => fallback_bits(scalar)?.map(Fallback::Scalar),
        };
        CallbackTarget::Managed {
            name: function.name.clone(),
            fallback,
        }
    } else if aot
        .native_signatures
        .iter()
        .any(|signature| signature.name == target)
    {
        CallbackTarget::Native
    } else {
        CallbackTarget::Unavailable
    })
}

fn deployment(
    aot: &BaselineAotObject,
    packages: &[DeploymentPackage<'_>],
    descriptors: &[SourceDescriptor],
    bundle: &str,
    layout: Layout,
) -> Result<Deployment, String> {
    let mut result = Deployment {
        sidecar: (layout == Layout::Sidecars).then(|| bundle.to_owned()),
        ..Deployment::default()
    };
    let mut bindings = BTreeMap::new();
    let mut identities = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for (package, descriptor) in packages.iter().zip(descriptors) {
        let identity = &descriptor.interface.package.package;
        if !identities.insert(identity) {
            return Err("duplicate source package identity".into());
        }
        let subdirectory = crate::source_package_bundle::package_directory(identity);
        let relative = |name: &str| layout.file(&format!("{subdirectory}/{name}"));
        let generated = &package.directory;
        for &name in package.files {
            let bytes = std::fs::read(generated.join(name)).map_err(|error| error.to_string())?;
            result.files.push(File {
                path: relative(name)?,
                digest: decode_key(&sha256(&bytes))?,
            });
        }
        let Some(library) = &package.artifact.library else {
            continue;
        };
        let filename = library
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("facade filename is not UTF-8")?;
        let digest = decode_key(
            package
                .artifact
                .facade_digest
                .as_deref()
                .ok_or("missing facade digest")?,
        )?;
        let mut imports = Vec::new();
        for (function, key) in descriptor
            .interface
            .functions
            .iter()
            .zip(&descriptor.import_keys)
        {
            if let Some(symbol) = &function.symbol {
                let binding = Binding {
                    library: result.libraries.len(),
                    import: imports.len(),
                };
                if !keys.insert(key)
                    || bindings
                        .insert(&function.identity, (binding, function))
                        .is_some()
                {
                    return Err("duplicate source native import identity".into());
                }
                imports.push(Import {
                    key: decode_key(key)?,
                    symbol: symbol.clone(),
                });
            }
        }
        let identity = if aot.target == rinzu_abi::target::Target::X86_64UnknownLinuxGnu {
            Some(
                crate::native_image::image_info(library)?
                    .identity()
                    .to_owned(),
            )
        } else {
            None
        };
        result.libraries.push(Library {
            file: File {
                path: relative(filename)?,
                digest,
            },
            wire: package.artifact.expected_wire.clone(),
            imports,
            identity,
            provider: provider(descriptor, &relative)?,
        });
    }
    for plan in &aot.native_call_plans {
        let (binding, function) = bindings
            .get(&plan.signature.name)
            .ok_or_else(|| format!("missing AOT source binding {}", plan.signature.name))?;
        let kind = if plan.signature.is_supplant {
            FunctionKind::Supplant
        } else {
            FunctionKind::Native
        };
        if function.kind != kind
            || function.source_type != plan.signature.canonical_type()
            || function.parameter_requirements
                != plan
                    .signature
                    .parameters
                    .iter()
                    .map(SourceAbiType::canonical_name)
                    .collect::<Vec<_>>()
        {
            return Err("AOT native signature disagrees with validated artifact".into());
        }
        result.calls.push(*binding);
    }
    for target in &aot.reference_targets {
        let binding = if let Some(signature) = aot
            .native_signatures
            .iter()
            .find(|signature| signature.name == *target)
        {
            let (binding, function) = bindings
                .get(target)
                .ok_or("missing raw native callback binding")?;
            if function.source_type != signature.canonical_type() {
                return Err("raw native callback disagrees with validated artifact".into());
            }
            Some(*binding)
        } else {
            None
        };
        result.targets.push(binding);
    }
    Ok(result)
}

fn provider(
    descriptor: &SourceDescriptor,
    relative: &impl Fn(&str) -> Result<String, String>,
) -> Result<Option<Provider>, String> {
    use rinzu_bindgen::native_binding::{DIGEST_KEY, NativeBindingPlan};
    let inputs = &descriptor.interface.package.build_inputs;
    let Some(plan) = NativeBindingPlan::decode(inputs)? else {
        return Ok(None);
    };
    plan.validate_functions(&descriptor.interface.functions)?;
    let image = |path: &str, bundled, identity: &str, digest: Option<&str>| {
        Ok::<_, String>(Image {
            path: if bundled {
                relative(path)?
            } else {
                path.to_owned()
            },
            bundled,
            identity: identity.to_owned(),
            digest: digest.map(decode_key).transpose()?,
        })
    };
    let images = plan
        .images
        .iter()
        .map(|record| {
            image(
                &record.path,
                record.bundled,
                record.identity(),
                record.sha256.as_deref(),
            )
        })
        .collect::<Result<_, _>>()?;
    let slots = plan
        .slots
        .iter()
        .map(|slot| {
            Ok::<_, String>(Slot {
                image: slot.image,
                symbol: slot.symbol.clone(),
                resolver: slot.resolver.clone(),
                owner: image(
                    &slot.owner_path,
                    plan.owner_bundled(slot),
                    slot.owner_build_id.as_deref().unwrap_or(&slot.owner_uuid),
                    slot.owner_sha256.as_deref(),
                )?,
            })
        })
        .collect::<Result<_, _>>()?;
    let digest = inputs
        .get(DIGEST_KEY)
        .ok_or("native binding plan digest is absent")?
        .clone();
    Ok(Some(Provider {
        digest,
        images,
        slots,
    }))
}
