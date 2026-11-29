use rinzu_bindgen::source_package::sha256;
use rinzu_codegen::BaselineAotObject;
use rinzu_compiler::{AbiScalar, FallbackConstant, SourceAbiType, Type};
use std::collections::BTreeMap;
use std::path::Path;

mod descriptor;
pub(crate) use descriptor::static_app;

fn opaque_index(aot: &BaselineAotObject, identity: &str) -> Result<usize, String> {
    aot.data_type(&rinzu_compiler::Type::Native {
        name: identity.to_owned(),
        call_only: false,
    })
    .filter(|ty| ty.managed)
    .map(|ty| ty.index)
    .ok_or_else(|| format!("opaque nominal type is absent from the Owner catalog: {identity}"))
}

fn managed_index(aot: &BaselineAotObject, ty: &rinzu_compiler::Type) -> Result<usize, String> {
    aot.data_type(ty)
        .filter(|entry| entry.managed)
        .map(|entry| entry.index)
        .ok_or_else(|| format!("native managed result is absent from the Owner catalog: {ty}"))
}
fn record_index(aot: &BaselineAotObject, identity: &str) -> Result<u64, String> {
    aot.native_record_schemas
        .keys()
        .position(|name| name == identity)
        .map(|index| index as u64 + 1)
        .ok_or_else(|| format!("missing native record schema: {identity}"))
}

fn checked_record_layouts(
    aot: &BaselineAotObject,
    descriptors: &[rinzu_bindgen::source_package::SourceDescriptor],
) -> Result<Vec<rinzu_runtime::data::NativeRecordLayout>, String> {
    let mut layouts = Vec::new();
    for (identity, fields) in &aot.native_record_schemas {
        let actual = rinzu_bindgen::source_package::matching_record_layout(
            descriptors
                .iter()
                .flat_map(|descriptor| &descriptor.interface.types),
            identity,
        )?;
        if actual.canonical != *identity
            || actual.bytes_length.is_some()
            || actual.fields.len() != fields.len()
        {
            return Err(format!(
                "invalid native record identity/field count: {identity}"
            ));
        }
        let mut native_fields = Vec::new();
        for (actual, (name, scalar)) in actual.fields.iter().zip(fields) {
            if actual.name != *name || actual.c_type != scalar.c_type() {
                return Err(format!("native record field mismatch: {identity}.{name}"));
            }
            let offset = actual
                .offset
                .parse::<usize>()
                .map_err(|error| error.to_string())?;
            let kind = rinzu_runtime::scalar::ScalarKind::from_tag(*scalar as u32)
                .ok_or("invalid native scalar")?;
            native_fields.push(rinzu_runtime::data::NativeRecordField { kind, offset });
        }
        let ty = managed_index(aot, &rinzu_compiler::Type::Named(identity.clone()))?;
        let layout = rinzu_runtime::data::NativeRecordLayout::new(
            ty,
            actual
                .size
                .parse()
                .map_err(|error: std::num::ParseIntError| error.to_string())?,
            actual
                .alignment
                .parse()
                .map_err(|error: std::num::ParseIntError| error.to_string())?,
            native_fields,
        )
        .map_err(|error| format!("invalid target record layout: {error:?}"))?;
        layouts.push(layout);
    }
    Ok(layouts)
}

fn callback_type(ty: &SourceAbiType) -> Result<Type, String> {
    Ok(match ty {
        SourceAbiType::Unit => Type::Unit,
        SourceAbiType::Scalar(scalar) => Type::from_scalar(*scalar),
        SourceAbiType::String => Type::String,
        SourceAbiType::Bytes(length) => Type::FixedBytes(*length),
        SourceAbiType::Opaque(name) => Type::Native {
            name: name.clone(),
            call_only: false,
        },
        SourceAbiType::Record(name) | SourceAbiType::UserData(name) => Type::Named(name.clone()),
        _ => return Err("invalid managed callback ABI type".into()),
    })
}

fn fallback_bits(fallback: Option<&FallbackConstant>) -> Result<Option<u64>, String> {
    use rinzu_runtime::scalar::{ScalarKind, ScalarValue};
    let kind =
        |scalar: AbiScalar| ScalarKind::from_tag(scalar as u32).ok_or("invalid callback scalar");
    Ok(match fallback {
        None => None,
        Some(FallbackConstant::Unit) => Some(0),
        Some(FallbackConstant::Bool(value)) => Some(u64::from(*value)),
        Some(FallbackConstant::Integer { scalar, value }) => Some(
            ScalarValue::from_integer(kind(*scalar)?, *value)
                .map_err(|error| format!("invalid callback fallback: {error:?}"))?
                .bits(),
        ),
        Some(FallbackConstant::Float { scalar, bits }) => Some(
            ScalarValue::from_bits(kind(*scalar)?, *bits)
                .map_err(|error| format!("invalid callback fallback: {error:?}"))?
                .bits(),
        ),
        _ => return Err("callback buffer fallback requires the R3 process arena".into()),
    })
}

fn input(aot: &BaselineAotObject, ty: &SourceAbiType) -> Result<(u32, u32, u64), String> {
    Ok(match ty {
        SourceAbiType::Scalar(scalar) => (0, *scalar as u32, 0),
        SourceAbiType::String => (1, 0, 0),
        SourceAbiType::Bytes(length) => (2, 0, *length),
        SourceAbiType::ByteArray => (8, 0, 0),
        SourceAbiType::Opaque(identity) => (4, 0, opaque_index(aot, identity)? as u64),
        SourceAbiType::Record(identity) => (5, 0, record_index(aot, identity)?),
        SourceAbiType::UserData(identity) => (
            7,
            0,
            managed_index(aot, &Type::Named(identity.clone()))? as u64,
        ),
        _ => return Err("invalid native input type".into()),
    })
}

// Only the bundled Socket submit implementation is known to finish using the
// input before it returns. In particular, its pending path owns any remainder.
// This proof does not extend to a package that happens to use the same symbol.
fn borrow_socket_write(
    aot: &BaselineAotObject,
    plan: &rinzu_codegen::NativeCallPlan,
    descriptors: &[rinzu_bindgen::source_package::SourceDescriptor],
) -> Result<bool, String> {
    if aot.target != rinzu_abi::target::Target::Aarch64AppleDarwin {
        return Ok(false);
    }
    let signature = &plan.signature;
    let (symbol, canonical, caller) = match signature.name.as_str() {
        "rinzu.socket::rawWrite" => (
            "rinzu_socket_write_start",
            "native(rinzu.socket::TcpStream,ByteArray,CUInt64,Bool,Int)->Int",
            "rinzu.socket::send",
        ),
        "rinzu.socket::rawTryWrite" => (
            "rinzu_socket_try_write",
            "native(rinzu.socket::TcpStream,ByteArray,CUInt64)->Int",
            "rinzu.socket::tryWrite",
        ),
        _ => return Ok(false),
    };
    if signature.binding != rinzu_compiler::ast::NativeBinding::Symbol(symbol.into())
        || signature.canonical_type() != canonical
        || signature.is_async
        || signature.is_supplant
        || !plan.callbacks.is_empty()
        || !aot
            .functions
            .iter()
            .any(|function| function.index == plan.function && function.name == caller)
    {
        return Ok(false);
    }
    let Some(descriptor) = descriptors
        .iter()
        .find(|descriptor| descriptor.interface.package.package == "rinzu.socket")
    else {
        return Ok(false);
    };
    let inputs = &descriptor.interface.package.build_inputs;
    let expected = BTreeMap::from([
        ("rinzu.standard-package", "rinzu.socket".to_owned()),
        (
            "rinzu:src/socket.rinzu",
            sha256(include_bytes!("../../../sdk/socket/src/socket.rinzu")),
        ),
        (
            "sdk:native/src/socket.c",
            sha256(include_bytes!("../../../sdk/socket/native/src/socket.c")),
        ),
        (
            "sdk:native/include/rinzu_socket.h",
            sha256(include_bytes!(
                "../../../sdk/socket/native/include/rinzu_socket.h"
            )),
        ),
        (
            "sdk.source-options",
            "{\"native/src/socket.c\":[\"-std=c11\"]}".to_owned(),
        ),
        ("sdk.libraries", "[]".to_owned()),
        ("sdk.frameworks", "[]".to_owned()),
        ("cli.libraries", "[]".to_owned()),
        ("cli.search-paths", "[]".to_owned()),
    ]);
    if expected
        .iter()
        .any(|(key, value)| inputs.get(*key) != Some(value))
        || inputs.keys().any(|key| {
            (key.starts_with("sdk:") || key.starts_with("cli:"))
                && !expected.contains_key(key.as_str())
        })
    {
        return Ok(false);
    }
    let Some(resource_root) = inputs.get("rinzu.toolchain-resource-root").map(Path::new) else {
        return Ok(false);
    };
    let Some(clang_root) = inputs
        .get("clang.identity")
        .map(Path::new)
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return Ok(false);
    };
    let clang_resources = clang_root.join("lib/clang");
    let bytes_header = resource_root.join("include/rinzu/native_bytes.h");
    let completion_header = resource_root.join("include/rinzu/native_completion.h");
    let read_view_header = resource_root.join("include/rinzu/native_read_view.h");
    let bytes_digest = sha256(include_bytes!("../../../include/rinzu/native_bytes.h"));
    let completion_digest = sha256(include_bytes!("../../../include/rinzu/native_completion.h"));
    let read_view_digest = sha256(include_bytes!("../../../include/rinzu/native_read_view.h"));
    let readiness = "native/src/readiness_macos.h";
    let readiness_digest = sha256(include_bytes!(
        "../../../sdk/socket/native/src/readiness_macos.h"
    ));
    if inputs.get(&format!("include:sdk:{readiness}")) != Some(&readiness_digest) {
        return Ok(false);
    }
    // Compiler search paths can supply extra includes and static libraries.
    // Accept only the sealed SDK inputs, toolchain headers and compiler runtime.
    for (key, digest) in inputs {
        if let Some(relative) = key.strip_prefix("include:sdk:") {
            if expected.get(format!("sdk:{relative}").as_str()) != Some(digest)
                && !(relative == readiness && digest == &readiness_digest)
            {
                return Ok(false);
            }
        } else if let Some(path) = key.strip_prefix("include:external:").map(Path::new) {
            let known = (path == bytes_header && *digest == bytes_digest)
                || (path == completion_header && *digest == completion_digest)
                || (path == read_view_header && *digest == read_view_digest)
                || path.starts_with(&clang_resources);
            if !known {
                return Ok(false);
            }
        } else if let Some(path) = key.strip_prefix("link:external:").map(Path::new) {
            if !path.starts_with(&clang_resources)
                || !path.ends_with("lib/darwin/libclang_rt.osx.a")
            {
                return Ok(false);
            }
        } else if key.starts_with("link:sdk:") {
            return Ok(false);
        }
    }
    let Some(binding) = rinzu_bindgen::native_binding::NativeBindingPlan::decode(inputs)? else {
        return Ok(false);
    };
    binding.validate_functions(&descriptor.interface.functions)?;
    let Some(slot) = binding
        .slots
        .iter()
        .find(|slot| slot.declaration == signature.name)
    else {
        return Ok(false);
    };
    let image = &binding.images[slot.image];
    Ok(binding.images.len() == 1
        && image.bundled
        && slot.symbol == symbol
        && slot.signature == signature.canonical_type()
        && slot.owner_path == image.path
        && slot.owner_sha256.is_some()
        && slot.owner_sha256 == image.sha256
        && slot.owner_uuid == image.uuid)
}
