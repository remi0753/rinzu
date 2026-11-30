use super::{Opcode, Packet};
use rinzu_compiler::{DataOperation as Intrinsic, IrModule, Operation, Type};

fn identity(ty: &Type) -> &str {
    match ty {
        Type::Named(name) => name,
        Type::Error => "",
        _ => unreachable!("verified Error type"),
    }
}

pub(super) fn encode(packet: &mut Packet, operation: &Operation, ir: &IrModule) -> bool {
    use rinzu_compiler::OperationKind::*;
    match &operation.kind {
        CatchErrors {
            observes_failure: true,
            ..
        } => {
            packet.result(Opcode::CatchErrors, operation);
        }
        DataOperation {
            kind: Intrinsic::ErrorCreate,
            arguments,
            ..
        } => {
            packet.result(Opcode::CreateError, operation);
            packet.word(arguments[0].0);
            packet.word(arguments[1].0);
        }
        DataOperation {
            kind: Intrinsic::ErrorCodeOption,
            arguments,
            ..
        } => {
            packet.result(Opcode::ErrorCode, operation);
            packet.word(arguments[0].0);
        }
        DataOperation {
            kind: Intrinsic::ErrorMessage,
            arguments,
            ..
        } => {
            packet.result(Opcode::Field, operation);
            packet.word(arguments[0].0);
            packet.word(1);
        }
        DataOperation {
            kind: Intrinsic::ErrorCause,
            arguments,
            ..
        } => {
            packet.result(Opcode::Field, operation);
            packet.word(arguments[0].0);
            packet.word(3);
        }
        ErrorCast { operand } => {
            packet.result(Opcode::Alias, operation);
            packet.word(operand.0);
        }
        ErrorField { error, field } => {
            packet.result(Opcode::Field, operation);
            packet.word(error.0);
            packet.word(*field);
        }
        ErrorMessage { error } => {
            packet.result(Opcode::Field, operation);
            packet.word(error.0);
            packet.word(1);
        }
        ErrorIs { operand, target } => {
            packet.result(Opcode::ErrorIs, operation);
            packet.word(operand.0);
            packet.text(identity(target));
        }
        ErrorMatch {
            errors,
            types,
            rest,
        } => {
            packet.result(Opcode::ErrorMatch, operation);
            packet.word(errors.0);
            packet.word(types.len() as u32);
            for ty in types {
                packet.text(identity(ty));
            }
            packet.byte(u8::from(*rest));
        }
        ErrorIndex { errors, index } => {
            packet.result(Opcode::ErrorIndex, operation);
            packet.word(errors.0);
            packet.word(*index);
        }
        ErrorRest { errors, start } => {
            packet.result(Opcode::ErrorRest, operation);
            packet.word(errors.0);
            packet.word(*start);
        }
        ThrowError { value, .. } => {
            packet.opcode(Opcode::Throw);
            packet.word(value.0);
            packet.location(ir, operation.range);
        }
        RethrowCaught {
            errors,
            elements,
            tail,
            ..
        } => {
            packet.opcode(Opcode::Rethrow);
            packet.word(errors.0);
            packet.word(elements.len() as u32);
            for element in elements {
                packet.word(*element);
            }
            packet.word(tail.unwrap_or(u32::MAX));
        }
        EnterErrorGroup { .. } => packet.opcode(Opcode::EnterErrorGroup),
        RecordTaskError { .. } => packet.opcode(Opcode::RecordError),
        FinishErrorGroup { handles, .. } => {
            packet.result(Opcode::FinishErrorGroup, operation);
            packet.byte(u8::from(*handles));
        }
        ErrorGroupOutcome { cleanup, .. } => {
            packet.opcode(Opcode::GroupOutcome);
            packet.word(cleanup.0);
        }
        _ => return false,
    }
    true
}
