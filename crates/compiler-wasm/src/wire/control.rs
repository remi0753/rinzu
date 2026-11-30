use super::{Opcode, Packet};
use rinzu_compiler::{BasicBlock, BlockId, IrFunction, Operation, OperationKind, SourceRange};
use std::collections::HashMap;

pub(super) struct Layout {
    cleanups: HashMap<SourceRange, BlockId>,
}

impl Layout {
    pub(super) fn new(function: &IrFunction) -> Self {
        let cleanups = function
            .blocks
            .iter()
            .filter(|block| {
                block
                    .operations
                    .iter()
                    .any(|op| matches!(op.kind, OperationKind::LeaveTry { .. }))
            })
            .map(|block| (block.range, block.id))
            .collect();
        Self { cleanups }
    }

    pub(super) fn exit(&self, block: &BasicBlock) -> Option<BlockId> {
        block
            .operations
            .iter()
            .rev()
            .find_map(|operation| match operation.kind {
                OperationKind::ExitScope { scope, .. } => self.cleanups.get(&scope).copied(),
                _ => None,
            })
    }

    pub(super) fn catch_in_cleanup(&self, block: &BasicBlock) -> bool {
        block
            .entry_scopes
            .iter()
            .any(|scope| self.cleanups.contains_key(scope))
            && block.operations.iter().any(|operation| {
                matches!(
                    operation.kind,
                    OperationKind::CatchErrors { .. } | OperationKind::RecordTaskError { .. }
                )
            })
    }

    pub(super) fn routes(&self, packet: &mut Packet, operation: &Operation) {
        let error = operation.error_edge();
        if error.is_none() && operation.unwind.is_none() {
            return;
        }
        packet.opcode(Opcode::Routes);
        packet.blocks(operation.unwind.as_ref().map_or(&[], |plan| &plan.finally));
        packet.word(error.map_or(u32::MAX, |edge| edge.target.0));
        if let Some(error) = error {
            packet.blocks(&error.cleanup_chain);
            let releases: Vec<_> = error
                .release_scopes
                .iter()
                .filter_map(|scope| self.cleanups.get(scope).copied())
                .collect();
            packet.blocks(&releases);
        }
    }
}
