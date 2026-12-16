use super::{Opcode, Packet, Reachable, display::Kind};
use rinzu_compiler::{
    AbiScalar, BinaryOperator, ConstantValue, CoreLengthKind, DataOperation as Intrinsic, IrModule,
    NativeCallId, Operation, RuntimeFunction, Type, TypedValue, UnaryOperator, ValueId,
    ast::NativeBinding,
};
use std::collections::HashMap;

pub(super) fn encode(
    packet: &mut Packet,
    operation: &Operation,
    reachable: &mut Reachable<'_>,
    ir: &IrModule,
    native_results: &HashMap<NativeCallId, ValueId>,
) -> bool {
    use rinzu_compiler::OperationKind::*;
    let result = || operation.result.as_ref().expect("verified result");
    match &operation.kind {
        // JS retains live values in each frame and owns its heap. The checker enforces scope.
        EnterScope { .. }
        | ExitScope { .. }
        | GcSafepoint { .. }
        | EnterTry { .. }
        | AsyncStart => (),
        CancellationPoll { .. } => packet.opcode(Opcode::Poll),
        LeaveTry { cleanup } => {
            packet.opcode(Opcode::BeginCleanup);
            packet.word(cleanup.0);
        }
        DeclareLocal { name } => {
            packet.opcode(Opcode::DeclareLocal);
            packet.text(name);
        }
        CheckLocal { name, .. } => {
            packet.opcode(Opcode::CheckLocal);
            packet.text(name);
            packet.location(ir, operation.range);
        }
        Constant(ConstantValue::String(text)) => {
            packet.result(Opcode::String, operation);
            packet.text(text);
        }
        Constant(ConstantValue::Unit) => packet.result(Opcode::Unit, operation),
        Constant(ConstantValue::Bool(value)) => {
            packet.result(Opcode::Bool, operation);
            packet.byte(u8::from(*value));
        }
        Constant(ConstantValue::Int(bits)) => {
            packet.result(Opcode::Integer, operation);
            packet.byte(u8::from(matches!(
                result().ty.scalar(),
                Some(AbiScalar::U8 | AbiScalar::U16 | AbiScalar::U32 | AbiScalar::U64)
            )));
            packet.0.extend_from_slice(&bits.to_le_bytes());
        }
        Constant(ConstantValue::Float(value)) => {
            packet.result(Opcode::Float, operation);
            packet.0.extend_from_slice(&value.to_le_bytes());
        }
        Constant(ConstantValue::Bytes(bytes)) => {
            packet.result(Opcode::Bytes, operation);
            packet.bytes(bytes);
        }
        BytesPad { operand, to, .. } => {
            let Ok(length) = u32::try_from(*to) else {
                return false;
            };
            packet.result(Opcode::BytesPad, operation);
            packet.word(operand.0);
            packet.word(length);
        }
        LoadLocal { name } => {
            packet.result(Opcode::LoadLocal, operation);
            packet.text(name);
        }
        StoreLocal { name, value } => {
            packet.opcode(Opcode::StoreLocal);
            packet.text(name);
            packet.word(value.0);
        }
        Parameter { index } => {
            packet.result(Opcode::Parameter, operation);
            packet.word(*index);
        }
        ManagedCall {
            target, arguments, ..
        }
        | Spawn {
            target, arguments, ..
        } => {
            let Some(function) = reachable.include(target) else {
                return false;
            };
            let opcode = if matches!(operation.kind, Spawn { .. }) {
                Opcode::Spawn
            } else {
                Opcode::Call
            };
            packet.result(opcode, operation);
            packet.word(function);
            packet.values(arguments);
        }
        Await { future, .. } => {
            packet.result(Opcode::Await, operation);
            packet.word(future.0);
        }
        // A linked scalar Wasm call completes synchronously with no host resources to release.
        PrepareNativeCall { .. }
        | CloseNativeCall { .. }
        | SettleNativeAdmissions { .. }
        | ReadNativeResult { .. }
        | ReleaseNativeCall { .. } => (),
        SourceNativeCall {
            call: Some(call),
            signature,
            arguments,
            ..
        } => {
            let Some(&binding) = reachable.native_ids.get(signature.name.as_str()) else {
                return false;
            };
            packet.opcode(Opcode::NativeWasmCall);
            packet.word(native_results[call].0);
            packet.word(binding);
            packet.values(arguments);
            packet.location(ir, operation.range);
        }
        SourceNativeCall {
            call: None,
            signature,
            arguments,
            ..
        } if matches!(
            signature.binding,
            NativeBinding::Runtime(RuntimeFunction::Sleep)
        ) =>
        {
            packet.result(Opcode::Timer, operation);
            packet.word(arguments[0].0);
            packet.location(ir, operation.range);
        }
        TaskControl { kind, future } => {
            packet.result(Opcode::TaskControl, operation);
            packet.byte(*kind as u8);
            packet.word(future.map_or(u32::MAX, |value| value.0));
        }
        Unary {
            operator, operand, ..
        } => match operator {
            UnaryOperator::Not => {
                packet.result(Opcode::Not, operation);
                packet.word(operand.0);
            }
            UnaryOperator::Negate => {
                packet.result(Opcode::Negate, operation);
                packet.word(operand.0);
                packet.byte(Kind::of(&result().ty).expect("verified numeric operand") as u8);
            }
        },
        Binary {
            operator,
            left,
            right,
            ..
        } => {
            return binary(packet, result(), *operator, *left, *right);
        }
        NumericConvert { operand, .. } => {
            packet.result(Opcode::Convert, operation);
            packet.word(operand.0);
            packet.byte(Kind::of(&result().ty).expect("verified conversion type") as u8);
            packet.location(ir, operation.range);
        }
        FormatString {
            parts, error: None, ..
        } => {
            packet.result(Opcode::Format, operation);
            packet.word(parts.len() as u32);
            for (value, ty) in parts {
                packet.word(value.0);
                packet.word(reachable.display.include(ty));
            }
        }
        Stdout {
            operand,
            ty,
            newline,
            ..
        } => {
            packet.result(Opcode::Stdout, operation);
            packet.word(operand.0);
            packet.word(reachable.display.include(ty));
            packet.byte(u8::from(*newline));
            packet.location(ir, operation.range);
        }
        DataOperation {
            kind: Intrinsic::Panic,
            arguments,
            ..
        } => {
            packet.opcode(Opcode::Panic);
            packet.word(arguments[0].0);
        }
        DataOperation {
            kind: kind @ (Intrinsic::ListLength | Intrinsic::StringLength | Intrinsic::BytesLength),
            arguments,
            ..
        } => {
            packet.result(Opcode::Length, operation);
            packet.word(arguments[0].0);
            packet.byte(if *kind == Intrinsic::StringLength {
                2
            } else {
                0
            });
        }
        CoreLength { operand, kind } => {
            packet.result(Opcode::Length, operation);
            packet.word(operand.0);
            packet.byte(u8::from(*kind == CoreLengthKind::Utf8));
        }
        DataOperation {
            kind:
                kind @ (Intrinsic::StringIsEmpty
                | Intrinsic::StringContains
                | Intrinsic::StringStartsWith
                | Intrinsic::StringEndsWith
                | Intrinsic::StringContainsAny
                | Intrinsic::StringAllIn
                | Intrinsic::StringLowerAscii
                | Intrinsic::StringUpperAscii
                | Intrinsic::StringTrimAscii
                | Intrinsic::StringJoin
                | Intrinsic::StringCount
                | Intrinsic::StringAfterLast
                | Intrinsic::StringUtf16Length
                | Intrinsic::StringUtf8OffsetAtUtf16
                | Intrinsic::StringCompare
                | Intrinsic::StringStripPrefix
                | Intrinsic::FormatHex
                | Intrinsic::StringRepeat
                | Intrinsic::TryParseInt),
            arguments,
            ..
        } => {
            packet.result(Opcode::Text, operation);
            packet.byte(*kind as u8);
            packet.values(arguments);
        }
        DataOperation {
            kind:
                kind @ (Intrinsic::MapLength
                | Intrinsic::MapGet
                | Intrinsic::MapInsert
                | Intrinsic::MapRemove
                | Intrinsic::MapKeys
                | Intrinsic::MapEntries
                | Intrinsic::MapBufferInsert
                | Intrinsic::MapBufferIncrement
                | Intrinsic::ListIndex
                | Intrinsic::ListCount
                | Intrinsic::ListAt
                | Intrinsic::ListSorted
                | Intrinsic::ListSlice
                | Intrinsic::MapContainsKey
                | Intrinsic::MapBufferIndex
                | Intrinsic::ListGet
                | Intrinsic::ListAppend
                | Intrinsic::ListSet
                | Intrinsic::ListRemove
                | Intrinsic::ListConcatAll
                | Intrinsic::ListBufferReserve
                | Intrinsic::ListBufferAppend
                | Intrinsic::CollectionFinish),
            arguments,
            ..
        } => {
            packet.result(Opcode::Collection, operation);
            packet.byte(*kind as u8);
            packet.values(arguments);
        }
        Construct {
            target,
            variant,
            arguments,
            ..
        } => {
            match &result().ty {
                Type::List(_) => packet.result(Opcode::List, operation),
                Type::Map(..) => packet.result(Opcode::Map, operation),
                _ => match ir
                    .source_types
                    .get(target)
                    .map(|schema| schema.kind.as_str())
                {
                    Some("record" | "state" | "enum") => {
                        packet.result(Opcode::Construct, operation);
                        packet.word(variant.unwrap_or(u32::MAX));
                    }
                    Some("error") => {
                        packet.result(Opcode::NamedError, operation);
                        packet.text(target);
                    }
                    _ => return false,
                },
            }
            packet.values(arguments);
        }
        Field {
            operand,
            field,
            error: None,
            ..
        }
        | EnumPayload { operand, field, .. } => {
            packet.result(Opcode::Field, operation);
            packet.word(operand.0);
            packet.word(*field);
        }
        StoreField {
            operand,
            field,
            value,
            ..
        } => {
            packet.opcode(Opcode::StoreField);
            packet.word(operand.0);
            packet.word(*field);
            packet.word(value.0);
        }
        UpdateRecordField {
            operand,
            field,
            value,
            ..
        } => {
            packet.result(Opcode::UpdateField, operation);
            packet.word(operand.0);
            packet.word(*field);
            packet.word(value.0);
        }
        ListElement { operand, index } => {
            packet.result(Opcode::ListElement, operation);
            packet.word(operand.0);
            packet.word(index.0);
        }
        _ => return super::errors::encode(packet, operation, ir),
    }
    true
}

fn binary(
    packet: &mut Packet,
    result: &TypedValue,
    operator: BinaryOperator,
    left: ValueId,
    right: ValueId,
) -> bool {
    use BinaryOperator::*;
    let (opcode, operator) = match operator {
        Add => (Opcode::Arithmetic, 0),
        Subtract => (Opcode::Arithmetic, 1),
        Multiply => (Opcode::Arithmetic, 2),
        Divide => (Opcode::Arithmetic, 3),
        Remainder => (Opcode::Arithmetic, 4),
        Equal => (Opcode::Compare, 0),
        NotEqual => (Opcode::Compare, 1),
        Less => (Opcode::Compare, 2),
        LessEqual => (Opcode::Compare, 3),
        Greater => (Opcode::Compare, 4),
        GreaterEqual => (Opcode::Compare, 5),
        Or | And => return false, // Lowering emits branches for short-circuit operators.
    };
    packet.opcode(opcode);
    packet.word(result.id.0);
    packet.byte(operator);
    packet.word(left.0);
    packet.word(right.0);
    if matches!(opcode, Opcode::Arithmetic) {
        packet.byte(Kind::of(&result.ty).expect("verified numeric result") as u8);
    }
    true
}
