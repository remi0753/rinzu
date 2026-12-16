use crate::{AbiScalar, FunctionReferenceType, Type, ast::Module};
use std::collections::HashSet;

/// Public module members and their checked intrinsic identities.
pub(crate) const PUBLIC_MODULES: &[(&str, &[(&str, &str)])] = &[
    ("rinzu.core", &[("panic", "panic")]),
    (
        "rinzu.error",
        &[
            ("create", "error"),
            ("message", "errorMessage"),
            ("code", "$error::code"),
            ("context", "$error::context"),
            ("withContext", "$error::withContext"),
            ("withCause", "$error::withCause"),
            ("cause", "errorCause"),
            ("cleanup", "errorCleanup"),
            ("sourceFileId", "errorSourceFile"),
            ("sourceStartByte", "errorSourceStart"),
            ("sourceEndByte", "errorSourceEnd"),
            ("nativeStatus", "errorNativeStatus"),
        ],
    ),
    (
        "rinzu.string",
        &[
            ("utf16Length", "stringUtf16Length"),
            ("utf8OffsetAtUtf16", "stringUtf8OffsetAtUtf16"),
            ("compare", "stringCompare"),
            ("stripPrefix", "stringStripPrefix"),
            ("length", "stringLength"),
            ("get", "stringGet"),
            ("slice", "stringSlice"),
            ("find", "stringFind"),
            ("split", "stringSplit"),
            ("count", "stringCount"),
            ("afterLast", "stringAfterLast"),
            ("repeat", "stringRepeat"),
            ("isEmpty", "stringIsEmpty"),
            ("contains", "stringContains"),
            ("startsWith", "stringStartsWith"),
            ("endsWith", "stringEndsWith"),
            ("containsAny", "stringContainsAny"),
            ("allIn", "stringAllIn"),
            ("lowerAscii", "stringLowerAscii"),
            ("upperAscii", "stringUpperAscii"),
            ("trimAscii", "stringTrimAscii"),
            ("join", "stringJoin"),
            ("utf8ByteLength", "utf8ByteLength"),
            ("encodeUtf8", "utf8Encode"),
            ("decodeUtf8", "utf8Decode"),
        ],
    ),
    (
        "rinzu.bytes",
        &[
            ("from", "byteArray"),
            ("byteLength", "byteLength"),
            ("intAt", "bytesIntAt"),
            ("repeat", "bytesRepeat"),
            ("encodeBase64", "bytesEncodeBase64"),
            ("decodeBase64", "bytesDecodeBase64"),
            ("parseUInt", "bytesParseUInt"),
            ("packUInt32LE", "bytesPackUInt32LE"),
            ("readUIntLE", "bytesReadUIntLE"),
            ("packUInt32BE", "bytesPackUInt32BE"),
            ("readUIntBE", "bytesReadUIntBE"),
            ("length", "bytesLength"),
            ("get", "bytesGet"),
            ("readInt64LE", "bytesReadInt64LE"),
            ("slice", "bytesSlice"),
            ("concat", "bytesConcat"),
            ("concatAll", "bytesConcatAll"),
            ("concatAllWithLimit", "bytesConcatAllWithLimit"),
            ("packInt64LE", "bytesPackInt64LE"),
            ("copy", "bytesCopy"),
            ("xor", "bytesXor"),
            ("findAny", "bytesFindAny"),
            ("findNotAny", "bytesFindNotAny"),
            ("containsAny", "bytesContainsAny"),
            ("allIn", "bytesAllIn"),
            ("trim", "bytesTrim"),
            ("lowerAscii", "bytesLowerAscii"),
        ],
    ),
    (
        "rinzu.number",
        &[
            ("parseInt", "parseInt"),
            ("tryParseInt", "tryParseInt"),
            ("formatInt", "formatInt"),
            ("bitAnd", "bitAnd"),
            ("bitOr", "bitOr"),
            ("bitXor", "bitXor"),
            ("bitNot", "bitNot"),
            ("shiftLeft", "shiftLeft"),
            ("shiftRight", "shiftRight"),
            ("wrappingAdd", "wrappingAdd"),
            ("wrappingSub", "wrappingSub"),
            ("wrappingMul", "wrappingMul"),
            ("checkedAdd", "checkedAdd"),
            ("checkedSub", "checkedSub"),
            ("checkedMul", "checkedMul"),
            ("formatHex", "formatHex"),
            ("floor", "mathFloor"),
            ("ceil", "mathCeil"),
            ("round", "mathRound"),
            ("abs", "mathAbs"),
            ("sqrt", "mathSqrt"),
            ("isNaN", "floatIsNan"),
        ],
    ),
    (
        "rinzu.future",
        &[
            ("isReady", "futureReady"),
            ("cancel", "cancelFuture"),
            ("timeout", "timeoutFuture"),
        ],
    ),
    (
        "rinzu.native",
        &[
            ("completed", "nativeCompleted"),
            ("transferred", "nativeTransferred"),
            ("checkStatus", "nativeStatus"),
        ],
    ),
    ("rinzu.shutdown", &[("request", "requestShutdown")]),
];

const SPECIAL_FUNCTIONS: &[&str] = &[
    "utf8ByteLength",
    "byteLength",
    "readResourceSize",
    "nativeCompleted",
    "nativeTransferred",
    "futureReady",
    "cancelFuture",
    "timeoutFuture",
    "requestShutdown",
    "setProcessExitStatus",
];

pub(crate) fn function_name(path: &[String]) -> Option<&str> {
    let [name] = path else { return None };
    let name = name.strip_prefix("rinzu.core::").unwrap_or(name);
    (SPECIAL_FUNCTIONS.contains(&name) || name == "$process::setExitStatus").then_some(name)
}

pub(crate) fn data_operation(path: &[String]) -> Option<crate::DataOperation> {
    let [name] = path else { return None };
    let name = name.strip_prefix("rinzu.core::").unwrap_or(name);
    crate::DataOperation::ALL
        .into_iter()
        .find(|op| op.name() == name)
}

pub(crate) fn option_name(payload: &Type) -> String {
    format!("Option<{}>", payload.to_string().replace(", ", ","))
}

pub(crate) fn option_shadow_modules(module: &Module) -> HashSet<String> {
    module
        .declarations
        .iter()
        .filter_map(|d| {
            let name = d.name();
            let (module, local) = name.rsplit_once("::").unwrap_or(("", name));
            (local == "Option").then(|| module.to_owned())
        })
        .collect()
}

pub(crate) fn data_signature(op: crate::DataOperation, input: &Type) -> Option<(Vec<Type>, Type)> {
    use crate::DataOperation::*;
    let option = |ty: &Type| Type::Named(option_name(ty));
    Some(match (op, input) {
        (Panic, Type::String) => (vec![Type::String], Type::Unit),
        (ListSorted, Type::List(element)) if matches!(**element, Type::Int | Type::Float) => {
            (vec![input.clone()], input.clone())
        }
        (BytesIntAt, Type::Bytes) => (vec![Type::Bytes, Type::Int], Type::Int),
        (BytesRepeat, Type::Bytes) => (vec![Type::Bytes, Type::Int], Type::Bytes),
        (BytesEncodeBase64, Type::Bytes) => (vec![Type::Bytes], Type::Bytes),
        (BytesDecodeBase64, Type::Bytes) => (vec![Type::Bytes], option(&Type::Bytes)),
        (BytesParseUInt | BytesReadUIntLE | BytesReadUIntBE, Type::Bytes) => {
            (vec![Type::Bytes, Type::Int, Type::Int], option(&Type::Int))
        }
        (BytesPackUInt32LE | BytesPackUInt32BE, Type::List(element)) if **element == Type::Int => {
            (vec![input.clone()], option(&Type::Bytes))
        }
        (StringUtf16Length, Type::String) => (vec![Type::String], Type::Int),
        (StringUtf8OffsetAtUtf16, Type::String) => {
            (vec![Type::String, Type::Int], option(&Type::Int))
        }
        (StringCompare, Type::String) => (vec![Type::String, Type::String], Type::Int),
        (StringStripPrefix, Type::String) => {
            (vec![Type::String, Type::String], option(&Type::String))
        }
        (FormatHex, Type::Int) => (vec![Type::Int, Type::Int], Type::String),
        (ListLength, Type::List(_)) => (vec![input.clone()], Type::Int),
        (ListAt, Type::List(element)) => (vec![input.clone(), Type::Int], *element.clone()),
        (ListGet, Type::List(element)) => (vec![input.clone(), Type::Int], option(element)),
        (ListIndex | ListCount, Type::List(element)) => {
            (vec![input.clone(), *element.clone()], Type::Int)
        }
        (ListAppend | ListBufferAppend, Type::List(element)) => {
            (vec![input.clone(), *element.clone()], input.clone())
        }
        (ListSlice, Type::List(_)) => (vec![input.clone(), Type::Int, Type::Int], input.clone()),
        (ListBufferReserve, Type::List(_)) => (vec![input.clone(), Type::Int], input.clone()),
        (ListConcatAll, Type::List(part)) if matches!(part.as_ref(), Type::List(_)) => {
            (vec![input.clone()], *part.clone())
        }
        (CollectionFinish, Type::List(_) | Type::Map(_, _)) => (vec![input.clone()], input.clone()),
        (ListSet, Type::List(element)) => (
            vec![input.clone(), Type::Int, *element.clone()],
            option(input),
        ),
        (ListRemove, Type::List(_)) => (vec![input.clone(), Type::Int], option(input)),
        (MapLength, Type::Map(_, _)) => (vec![input.clone()], Type::Int),
        (MapGet, Type::Map(key, value)) => (vec![input.clone(), *key.clone()], option(value)),
        (MapContainsKey, Type::Map(key, _)) => (vec![input.clone(), *key.clone()], Type::Bool),
        (MapInsert | MapBufferInsert, Type::Map(key, value)) => (
            vec![input.clone(), *key.clone(), *value.clone()],
            input.clone(),
        ),
        (MapBufferIncrement, Type::Map(key, value)) if **value == Type::Int => {
            (vec![input.clone(), *key.clone()], input.clone())
        }
        (MapRemove, Type::Map(key, _)) => (vec![input.clone(), *key.clone()], input.clone()),
        (MapKeys, Type::Map(key, _)) => (vec![input.clone()], Type::List(key.clone())),
        (MapBufferIndex, Type::Map(key, _)) => (vec![input.clone(), *key.clone()], Type::Int),
        (MapEntries, Type::Map(key, value)) => {
            let identity = crate::records::identity(&crate::collections::entry_fields(key, value));
            (
                vec![input.clone()],
                Type::List(Box::new(Type::Named(identity))),
            )
        }
        (ByteArray, Type::FixedBytes(_)) => (vec![input.clone()], Type::Bytes),
        (ByteArray, Type::List(t)) if **t == Type::Scalar(AbiScalar::U8) => {
            (vec![input.clone()], Type::Bytes)
        }
        (BytesLength, Type::Bytes) => (vec![Type::Bytes], Type::Int),
        (BytesGet, Type::Bytes) => (
            vec![Type::Bytes, Type::Int],
            option(&Type::Scalar(AbiScalar::U8)),
        ),
        (BytesReadInt64LE, Type::Bytes) => (vec![Type::Bytes, Type::Int], option(&Type::Int)),
        (BytesSlice, Type::Bytes) => (
            vec![Type::Bytes, Type::Int, Type::Int],
            option(&Type::Bytes),
        ),
        (BytesConcat, Type::Bytes) => (vec![Type::Bytes, Type::Bytes], Type::Bytes),
        (BytesConcatAll, Type::List(element)) if **element == Type::Bytes => {
            (vec![input.clone()], Type::Bytes)
        }
        (BytesConcatAllWithLimit, Type::List(element)) if **element == Type::Bytes => {
            (vec![input.clone(), Type::Int], option(&Type::Bytes))
        }
        (BytesPackInt64LE, Type::List(element)) if **element == Type::Int => {
            (vec![input.clone()], Type::Bytes)
        }
        (BytesCopy, Type::Bytes) => (vec![Type::Bytes], Type::Bytes),
        (BytesXor, Type::Bytes) => (vec![Type::Bytes, Type::Scalar(AbiScalar::U8)], Type::Bytes),
        (BytesFindAny | BytesFindNotAny, Type::Bytes) => (
            vec![Type::Bytes, Type::Bytes, Type::Int],
            option(&Type::Int),
        ),
        (BytesContainsAny | BytesAllIn, Type::Bytes) => {
            (vec![Type::Bytes, Type::Bytes], Type::Bool)
        }
        (BytesTrim, Type::Bytes) => (vec![Type::Bytes, Type::Bytes], Type::Bytes),
        (BytesLowerAscii, Type::Bytes) => (vec![Type::Bytes], Type::Bytes),
        (ErrorCreate, Type::Int) => (vec![Type::Int, Type::String], Type::Error),
        (ErrorMessage, Type::Error) => (vec![Type::Error], Type::String),
        (ErrorCodeOption, Type::Error) => (vec![Type::Error], option(&Type::Int)),
        (ErrorContextOption, Type::Error) => (vec![Type::Error], option(&Type::String)),
        (ErrorWithContextOption, Type::Error) => {
            (vec![Type::Error, Type::String], option(&Type::Error))
        }
        (ErrorWithCauseOption, Type::Error) => {
            (vec![Type::Error, Type::Error], option(&Type::Error))
        }
        (ErrorCause, Type::Error) => (vec![Type::Error], option(&Type::Error)),
        (ErrorCleanup, Type::Error) => (vec![Type::Error], Type::List(Box::new(Type::Error))),
        (ErrorSourceFile, Type::Error) => {
            (vec![Type::Error], option(&Type::Scalar(AbiScalar::U64)))
        }
        (ErrorSourceStart | ErrorSourceEnd | ErrorNativeStatus, Type::Error) => {
            (vec![Type::Error], option(&Type::Int))
        }
        (NativeStatus, Type::Int) => (vec![Type::Int, Type::String], Type::Int),
        (StringLength, Type::String) => (vec![Type::String], Type::Int),
        (StringGet, Type::String) => (vec![Type::String, Type::Int], option(&Type::String)),
        (StringSlice, Type::String) => (
            vec![Type::String, Type::Int, Type::Int],
            option(&Type::String),
        ),
        (StringFind, Type::String) => (
            vec![Type::String, Type::String, Type::Int],
            option(&Type::Int),
        ),
        (StringCount, Type::String) => (vec![Type::String, Type::String], Type::Int),
        (StringAfterLast, Type::String) => (vec![Type::String, Type::String], Type::String),
        (StringRepeat, Type::String) => (vec![Type::String, Type::Int], Type::String),
        (StringSplit, Type::String) => (
            vec![Type::String, Type::String],
            Type::List(Box::new(Type::String)),
        ),
        (StringIsEmpty, Type::String) => (vec![Type::String], Type::Bool),
        (
            StringContains | StringStartsWith | StringEndsWith | StringContainsAny | StringAllIn,
            Type::String,
        ) => (vec![Type::String, Type::String], Type::Bool),
        (StringLowerAscii | StringUpperAscii | StringTrimAscii, Type::String) => {
            (vec![Type::String], Type::String)
        }
        (StringJoin, Type::List(element)) if **element == Type::String => {
            (vec![input.clone(), Type::String], Type::String)
        }
        (TryParseInt, Type::String) => (vec![Type::String], option(&Type::Int)),
        (ParseInt, Type::String) => (vec![Type::String], Type::Int),
        (FormatInt, Type::Int) => (vec![Type::Int], Type::String),
        (Utf8Encode, Type::String) => (vec![Type::String], Type::Bytes),
        (Utf8Decode, Type::Bytes) => (vec![Type::Bytes], Type::String),
        (BitAnd | BitOr | BitXor | WrappingAdd | WrappingSub | WrappingMul, _)
            if input.is_integer() =>
        {
            (vec![input.clone(), input.clone()], input.clone())
        }
        (BitNot, _) if input.is_integer() => (vec![input.clone()], input.clone()),
        (ShiftLeft | ShiftRight, _) if input.is_integer() => {
            (vec![input.clone(), Type::Int], input.clone())
        }
        (CheckedAdd | CheckedSub | CheckedMul, _) if input.is_integer() => {
            (vec![input.clone(), input.clone()], input.clone())
        }
        (MathAbs | MathSqrt | MathFloor | MathCeil | MathRound | FloatIsNan, _)
            if input
                .scalar()
                .is_some_and(|s| matches!(s, AbiScalar::F32 | AbiScalar::F64)) =>
        {
            (
                vec![input.clone()],
                if op == FloatIsNan {
                    Type::Bool
                } else {
                    input.clone()
                },
            )
        }
        _ => return None,
    })
}

pub(crate) fn type_ref(ty: &Type, range: crate::SourceRange) -> crate::ast::TypeRef {
    use crate::ast::{TypeRef, TypeRefKind};
    TypeRef {
        range,
        kind: match ty {
            Type::List(t) => TypeRefKind::List(Box::new(type_ref(t, range))),
            Type::Map(k, v) => {
                TypeRefKind::Map(Box::new(type_ref(k, range)), Box::new(type_ref(v, range)))
            }
            Type::Future(t) => TypeRefKind::Future(Box::new(type_ref(t, range))),
            Type::FixedBytes(n) => TypeRefKind::ConcreteBytes(*n),
            Type::FunctionReference(signature) => TypeRefKind::Function {
                supplant: signature.supplant,
                parameters: signature
                    .parameters
                    .iter()
                    .map(|p| type_ref(p, range))
                    .collect(),
                result: Box::new(type_ref(&signature.result, range)),
                error_contract: signature.contract(range),
            },
            _ => TypeRefKind::Named(vec![ty.to_string()]),
        },
    }
}

pub(crate) fn reference_signature(name: &str) -> Option<FunctionReferenceType> {
    let parameter = if name == "rinzu.core::utf8ByteLength" {
        Type::String
    } else {
        let spelling = name.strip_prefix("rinzu.core::byteLength:")?;
        if spelling == "dynamic" {
            Type::Bytes
        } else {
            let length = spelling.parse::<u64>().ok()?;
            if spelling != length.to_string() {
                return None;
            }
            Type::FixedBytes(length)
        }
    };
    Some(FunctionReferenceType {
        error_bound: None,
        parameters: vec![parameter],
        result: Box::new(Type::from_scalar(AbiScalar::U64)),
        supplant: false,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CoreLengthKind {
    Utf8,
    Bytes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum TaskControlKind {
    Ready,
    Cancel,
    Timeout,
    Shutdown,
    ExitStatus,
}
impl TaskControlKind {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "futureReady" => Self::Ready,
            "cancelFuture" => Self::Cancel,
            "timeoutFuture" => Self::Timeout,
            "requestShutdown" => Self::Shutdown,
            "setProcessExitStatus" | "$process::setExitStatus" => Self::ExitStatus,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DataOperation;

    #[test]
    fn each_public_core_operation_has_one_export() {
        let modules = crate::imports::builtin_symbols();
        let mut ids = HashSet::new();
        for members in modules.values() {
            for id in members.values() {
                assert!(ids.insert(id.as_str()), "duplicate public intrinsic {id}");
            }
        }
        for operation in DataOperation::ALL {
            let name = operation.name();
            let id = if name.starts_with("rinzu.") {
                name.to_owned()
            } else {
                format!("rinzu.core::{name}")
            };
            let public = !name.starts_with('$') || name.starts_with("$error::");
            assert_eq!(ids.contains(id.as_str()), public, "{operation:?}");
        }
        for name in SPECIAL_FUNCTIONS {
            let sdk_wrapper = matches!(*name, "readResourceSize" | "setProcessExitStatus");
            assert_eq!(
                ids.contains(format!("rinzu.core::{name}").as_str()),
                !sdk_wrapper,
                "{name}"
            );
        }
    }
}
