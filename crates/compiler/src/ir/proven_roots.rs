//! C-runtime membership facts; actual publication, marking and polls are unchanged.
use super::{
    BlockId, ConstantValue, IrFunction, IrModule, Operation, OperationKind as O, StackRoot,
    Terminator, ValueId, dead_local_roots, dead_temporary_roots,
};
use crate::Type;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Value(ValueId),
    Local(String),
}

// Presence proves the word is currently accepted by the managed validator.
// True additionally proves retention in the current *physical* caller frame.
// The flag follows exact copies, never merely a matching type.
type State = HashMap<Slot, bool>;
type FramePlan = HashSet<(BlockId, usize)>;
type MembershipMasks = HashMap<(BlockId, usize), u64>;

struct Function<'a> {
    ir: &'a IrFunction,
    roots: HashMap<(BlockId, usize), Vec<Slot>>,
    types: HashMap<ValueId, &'a Type>,
    reachable: Vec<BlockId>,
    predecessors: HashMap<BlockId, Vec<BlockId>>,
    forced: HashSet<BlockId>,
    edge_preserves: HashMap<BlockId, bool>,
    closed_scopes: bool,
}

impl<'a> Function<'a> {
    fn new(ir: &'a IrFunction) -> Option<Self> {
        if !ir.has_closed_synchronous_flow() {
            return None;
        }
        Self::build(ir, HashSet::from([ir.entry]), false, true)
    }

    fn wide(ir: &'a IrFunction, closed_scopes: bool) -> Option<Self> {
        let mut forced = HashSet::from([ir.entry, ir.failure]);
        for scope in &ir.scopes {
            forced.extend(&scope.deferred_finally);
        }
        for block in &ir.blocks {
            for op in &block.operations {
                super::proven_owner::exceptional(op, &mut forced);
            }
            if let Terminator::Goto { cleanup_chain, .. }
            | Terminator::Return { cleanup_chain, .. } = &block.terminator
            {
                forced.extend(cleanup_chain);
            }
        }
        Self::build(ir, forced, true, closed_scopes)
    }

    fn build(
        ir: &'a IrFunction,
        forced: HashSet<BlockId>,
        wide: bool,
        closed_scopes: bool,
    ) -> Option<Self> {
        if forced
            .iter()
            .any(|id| !ir.blocks.iter().any(|b| b.id == *id))
        {
            return None;
        }
        let dead_values = dead_temporary_roots(ir);
        let dead_locals = dead_local_roots(ir);
        let mut roots = HashMap::new();
        let mut types = HashMap::new();
        for block in &ir.blocks {
            for (index, op) in block.operations.iter().enumerate() {
                if let Some(result) = &op.result {
                    types.insert(result.id, &result.ty);
                }
                if let O::GcSafepoint { stack_map, .. } = &op.kind {
                    let current = stack_map
                        .roots
                        .iter()
                        .filter_map(|r| match r {
                            StackRoot::Value { value, .. }
                                if !dead_values.contains(&(block.id, index, *value)) =>
                            {
                                Some(Slot::Value(*value))
                            }
                            StackRoot::Local { name, .. }
                                if !dead_locals.contains(&(block.id, index, name.clone())) =>
                            {
                                Some(Slot::Local(name.clone()))
                            }
                            _ => None,
                        })
                        .collect();
                    roots.insert((block.id, index), current);
                }
            }
        }
        let mut reachable = forced.clone();
        loop {
            let mut next = reachable.clone();
            for id in &reachable {
                let block = ir.blocks.iter().find(|b| b.id == *id)?;
                next.extend(successors(&block.terminator));
            }
            if next == reachable {
                break;
            }
            reachable = next;
        }
        if !wide && reachable.contains(&ir.failure) {
            return None;
        }
        let mut reachable: Vec<_> = reachable.into_iter().collect();
        reachable.sort_by_key(|b| b.0);
        let predecessors = reachable
            .iter()
            .map(|id| {
                (
                    *id,
                    reachable
                        .iter()
                        .copied()
                        .filter(|p| {
                            successors(&ir.blocks.iter().find(|b| b.id == *p).unwrap().terminator)
                                .contains(id)
                        })
                        .collect(),
                )
            })
            .collect();
        let edge_preserves = ir
            .blocks
            .iter()
            .map(|b| {
                let preserves = match &b.terminator {
                    Terminator::Goto {
                        cleanup_chain,
                        release_scopes,
                        ..
                    } => cleanup_chain.is_empty() && (release_scopes.is_empty() || closed_scopes),
                    _ => true,
                };
                (b.id, preserves)
            })
            .collect();
        Some(Self {
            ir,
            roots,
            types,
            reachable,
            predecessors,
            forced,
            edge_preserves,
            closed_scopes,
        })
    }

    fn transfer(
        &self,
        op: &Operation,
        current: Option<&[Slot]>,
        state: &mut State,
        returns: &HashSet<String>,
    ) -> bool {
        let mut produced = None;
        match &op.kind {
            O::GcSafepoint { .. } => {
                let current = current.expect("each safepoint has its filtered vector");
                let eligible = !current.is_empty() && current.iter().all(|s| state.contains_key(s));
                // Collection can retire every value absent from the new
                // vector. A previous vector is no longer a retention witness.
                *state = current.iter().cloned().map(|s| (s, true)).collect();
                return eligible;
            }
            O::DeclareLocal { name } => {
                state.insert(Slot::Local(name.clone()), false);
            }
            O::StoreLocal { name, value } => {
                let value = state.get(&Slot::Value(*value)).copied();
                let local = Slot::Local(name.clone());
                state.remove(&local);
                if let Some(rooted) = value {
                    state.insert(local, rooted);
                }
            }
            O::LoadLocal { name } => {
                produced = state.get(&Slot::Local(name.clone())).copied();
            }
            O::Constant(
                ConstantValue::Unit
                | ConstantValue::Int(0)
                | ConstantValue::Bool(false)
                | ConstantValue::String(_)
                | ConstantValue::Bytes(_),
            ) => {
                produced = Some(false);
            }
            O::Constant(_) => {}
            // These exact C helpers create or validate same-Data reference
            // results without collecting, retiring old IDs, yielding or
            // reentering. Scalar bits do not acquire a membership fact.
            O::Construct { .. }
            | O::UpdateRecordField { .. }
            | O::Field { .. }
            | O::ListElement { .. }
            | O::EnumPayload { .. }
            | O::DataOperation { .. }
            | O::BytesPad { .. }
            | O::ReadNativeResult { .. } => {
                if op
                    .result
                    .as_ref()
                    .is_some_and(|v| v.ty.is_managed_reference())
                {
                    produced = Some(false);
                }
            }
            O::ManagedCall { target, .. } => {
                // A callee can collect/reenter. Only the unchanged caller
                // frame (or an exact copy of one of its words) keeps a fact.
                state.retain(|_, rooted| *rooted);
                if returns.contains(target) {
                    produced = Some(false);
                }
            }
            O::PrepareNativeCall { .. }
            | O::SourceNativeCall { .. }
            | O::CloseNativeCall { .. }
            | O::SettleNativeAdmissions { .. } => {
                // This also covers nested callbacks. A callback-free local
                // signature is never used as a no-reentry proof.
                state.retain(|_, rooted| *rooted);
            }
            O::Unary { operand, .. } | O::NumericConvert { operand, .. } => {
                if !self
                    .types
                    .get(operand)
                    .is_some_and(|t| t.scalar().is_some())
                {
                    state.retain(|_, rooted| *rooted);
                }
            }
            O::Binary { left, right, .. } => {
                if ![left, right]
                    .iter()
                    .all(|v| self.types.get(v).is_some_and(|t| t.scalar().is_some()))
                {
                    state.retain(|_, rooted| *rooted);
                }
            }
            // Source-native read validated/created and retained the received
            // result. Release only closes callbacks and frees native buffers;
            // lexical storage release does not collect managed identities.
            O::ReleaseNativeCall { .. }
            | O::EnterScope { .. }
            | O::ExitScope { .. }
            | O::Parameter { .. }
            | O::CheckLocal { .. }
            | O::CancellationPoll { .. }
            | O::StoreField { .. }
            | O::CoreLength { .. }
            | O::FunctionReference { .. } => {}
            _ => state.clear(),
        }
        if let Some(result) = &op.result {
            // A loop's re-executed definition must kill its previous word.
            let slot = Slot::Value(result.id);
            state.remove(&slot);
            if let Some(rooted) = produced {
                state.insert(slot, rooted);
            }
        }
        false
    }

    fn analyze(&self, returns: &HashSet<String>) -> Option<(FramePlan, bool)> {
        let mut outgoing = HashMap::<BlockId, State>::new();
        let mut entries = HashMap::<BlockId, State>::new();
        // Entry is unknown even if a backedge targets it. Unvisited loop
        // predecessors are incorporated as soon as they become reachable.
        // The final equations below must include every predecessor.
        let mut converged = false;
        for _ in 0..1000 {
            let mut changed = false;
            for id in &self.reachable {
                let mut states = Vec::new();
                let unknown = State::new();
                if *id == self.ir.entry {
                    states.push(&unknown);
                }
                states.extend(self.predecessors[id].iter().filter_map(|p| outgoing.get(p)));
                let Some(mut state) = meet(&states) else {
                    continue;
                };
                entries.insert(*id, state.clone());
                let block = self.ir.blocks.iter().find(|b| b.id == *id)?;
                for (index, op) in block.operations.iter().enumerate() {
                    self.transfer(
                        op,
                        self.roots.get(&(*id, index)).map(Vec::as_slice),
                        &mut state,
                        returns,
                    );
                }
                if outgoing.get(id) != Some(&state) {
                    outgoing.insert(*id, state);
                    changed = true;
                }
            }
            if !changed {
                converged = true;
                break;
            }
        }
        if !converged || outgoing.len() != self.reachable.len() {
            return None;
        }
        for id in &self.reachable {
            let unknown = State::new();
            let mut states = Vec::new();
            if *id == self.ir.entry {
                states.push(&unknown);
            }
            states.extend(self.predecessors[id].iter().map(|p| &outgoing[p]));
            if entries.get(id) != meet(&states).as_ref() {
                return None;
            }
        }
        let mut plan = FramePlan::new();
        let mut has_return = false;
        let mut valid_returns = true;
        for id in &self.reachable {
            let mut state = entries[id].clone();
            let block = self.ir.blocks.iter().find(|b| b.id == *id)?;
            for (index, op) in block.operations.iter().enumerate() {
                if self.transfer(
                    op,
                    self.roots.get(&(*id, index)).map(Vec::as_slice),
                    &mut state,
                    returns,
                ) {
                    plan.insert((*id, index));
                }
            }
            if let Terminator::Return { value, .. } = &block.terminator {
                has_return = true;
                valid_returns &= value.is_none_or(|v| state.contains_key(&Slot::Value(v)));
            }
        }
        Some((plan, has_return && valid_returns))
    }

    fn wide_block(
        &self,
        id: BlockId,
        mut state: State,
        returns: &HashSet<String>,
    ) -> Option<(State, MembershipMasks)> {
        let block = self.ir.blocks.iter().find(|b| b.id == id)?;
        let mut masks = HashMap::new();
        for (index, op) in block.operations.iter().enumerate() {
            if !self.closed_scopes && matches!(op.kind, O::ExitScope { .. }) {
                state.retain(|_, rooted| *rooted);
            }
            let current = self.roots.get(&(id, index)).map(Vec::as_slice);
            if let Some(current) = current.filter(|roots| roots.len() <= 64) {
                let known = current.iter().enumerate().fold(0_u64, |mask, (i, slot)| {
                    mask | (u64::from(state.contains_key(slot)) << i)
                });
                if known != 0 {
                    masks.insert((id, index), known);
                }
            }
            self.transfer(op, current, &mut state, returns);
        }
        if self.edge_preserves[&id] {
            // Do not import an unpublished producer over any CFG edge.
            state.retain(|_, rooted| *rooted);
        } else {
            state.clear();
        }
        Some((state, masks))
    }

    fn memberships(&self, returns: &HashSet<String>) -> Option<MembershipMasks> {
        let mut outgoing = HashMap::<BlockId, State>::new();
        let mut entries = HashMap::<BlockId, State>::new();
        let mut converged = false;
        for _ in 0..1000 {
            let mut changed = false;
            for id in &self.reachable {
                let unknown = State::new();
                let mut states = Vec::new();
                if self.forced.contains(id) {
                    states.push(&unknown);
                }
                states.extend(self.predecessors[id].iter().filter_map(|p| outgoing.get(p)));
                let Some(state) = meet(&states) else { continue };
                entries.insert(*id, state.clone());
                let (state, _) = self.wide_block(*id, state, returns)?;
                if outgoing.get(id) != Some(&state) {
                    outgoing.insert(*id, state);
                    changed = true;
                }
            }
            if !changed {
                converged = true;
                break;
            }
        }
        if !converged || outgoing.len() != self.reachable.len() {
            return None;
        }
        let mut masks = HashMap::new();
        for id in &self.reachable {
            let unknown = State::new();
            let mut states = Vec::new();
            if self.forced.contains(id) {
                states.push(&unknown);
            }
            states.extend(self.predecessors[id].iter().map(|p| &outgoing[p]));
            if entries.get(id) != meet(&states).as_ref() {
                return None;
            }
            masks.extend(self.wide_block(*id, entries[id].clone(), returns)?.1);
        }
        Some(masks)
    }
}

fn meet(states: &[&State]) -> Option<State> {
    let mut result = (*states.first()?).clone();
    for other in &states[1..] {
        result.retain(|slot, rooted| {
            if let Some(other) = other.get(slot) {
                *rooted &= *other;
                true
            } else {
                false
            }
        });
    }
    Some(result)
}

fn successors(terminator: &Terminator) -> Vec<BlockId> {
    match terminator {
        Terminator::Goto { target, .. } => vec![*target],
        Terminator::Branch {
            then_target,
            else_target,
            ..
        } => vec![*then_target, *else_target],
        Terminator::Switch { cases, .. } => cases.iter().map(|(_, b)| *b).collect(),
        _ => Vec::new(),
    }
}

/// Complete nonempty C-runtime vectors with redundant membership validation.
/// This is a private backend effect proof, not a general language optimization.
/// Parameters start unknown; a type alone never proves a root. Every normal
/// CFG predecessor participates, including loops. Closed synchronous return
/// summaries start empty and grow only from independently established facts.
/// Async, catch/finally, indirect and supplant activations keep full checking.
#[must_use]
pub fn proven_frame_roots(module: &IrModule) -> HashMap<String, FramePlan> {
    narrow_proofs(module).map_or_else(HashMap::new, |(_, roots)| roots)
}

fn narrow_proofs(module: &IrModule) -> Option<(HashSet<String>, HashMap<String, FramePlan>)> {
    let functions: Vec<_> = module.functions.iter().filter_map(Function::new).collect();
    let mut returns = HashSet::new();
    for _ in 0..=functions.len() {
        let mut next = returns.clone();
        let mut evaluated = Vec::new();
        for function in &functions {
            if let Some((plan, valid_return)) = function.analyze(&returns) {
                if valid_return {
                    next.insert(function.ir.name.clone());
                }
                evaluated.push((&function.ir.name, plan));
            }
        }
        if next == returns {
            let plans = evaluated
                .into_iter()
                .map(|(name, plan)| (name.clone(), plan))
                .collect();
            return Some((returns, plans));
        }
        returns = next;
    }
    None
}

/// C-only immutable selectors for membership words, including mixed vectors.
/// No proof is stored in a frame/Domain or carried through an unknown entry.
/// All physical publication, collection, Owner/borrow/writing and polls remain.
#[must_use]
pub fn proven_frame_memberships(module: &IrModule) -> HashMap<String, MembershipMasks> {
    narrow_proofs(module).map_or_else(HashMap::new, |(returns, _)| {
        let closed = super::proven_owner::closed_functions(module);
        wide_proofs(module, &returns, &closed)
    })
}

#[derive(Default)]
pub struct FrameProofs {
    pub roots: HashMap<String, FramePlan>,
    pub memberships: HashMap<String, MembershipMasks>,
    pub frame_preserving_calls: HashSet<String>,
}

/// Compute both C-runtime proofs from one fixpoint of return summaries.
#[must_use]
pub fn proven_frame_plans(module: &IrModule) -> FrameProofs {
    let Some((returns, roots)) = narrow_proofs(module) else {
        return FrameProofs::default();
    };
    let closed = super::proven_owner::closed_functions(module);
    FrameProofs {
        roots,
        memberships: wide_proofs(module, &returns, &closed),
        frame_preserving_calls: closed,
    }
}

fn wide_proofs(
    module: &IrModule,
    returns: &HashSet<String>,
    closed: &HashSet<String>,
) -> HashMap<String, MembershipMasks> {
    module
        .functions
        .iter()
        .filter_map(|ir| {
            Function::wide(ir, closed.contains(&ir.name))?
                .memberships(returns)
                .map(|plan| (ir.name.clone(), plan))
        })
        .collect()
}

/// An ordered vector of local words whose equal temporary roots can be omitted.
/// Reuse means the same physical frame already contains this whole vector.
struct RootPublication {
    locals: Vec<String>,
    reuse: RootFrameReuse,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RootFrameReuse {
    Rewrite,
    Reuse,
    ReuseIfCountMatches,
}

/// Private native lowering proof for the existing root frame. Every poll still
/// checks GC pressure and cancellation. A returned site can publish the same
/// live handles using local words alone. A true entry also proves the exact
/// ordered words are already in the current frame on every incoming path.
#[must_use]
pub fn reusable_frame_roots(
    ir: &IrFunction,
    known: &FramePlan,
    masks: &MembershipMasks,
    options: &super::VirtualOptions,
) -> HashMap<(BlockId, usize), bool> {
    frame_root_reuse(ir, known, masks, options)
        .into_iter()
        .map(|(site, reuse)| (site, reuse == RootFrameReuse::Reuse))
        .collect()
}

/// A loop can also reuse its frame when a known alternate predecessor
/// published a different count. Only treat a match as proof when every
/// predecessor with that count certifies the same ordered local words.
#[must_use]
pub fn frame_root_reuse(
    ir: &IrFunction,
    known: &FramePlan,
    masks: &MembershipMasks,
    options: &super::VirtualOptions,
) -> HashMap<(BlockId, usize), RootFrameReuse> {
    frame_root_reuse_across_calls(ir, known, masks, options, &HashSet::new())
}

/// With fixed dispatch, a closed synchronous callee pushes and releases its
/// own frame. Collection can trace the caller's words but cannot change them.
#[must_use]
pub fn frame_root_reuse_across_calls(
    ir: &IrFunction,
    known: &FramePlan,
    masks: &MembershipMasks,
    options: &super::VirtualOptions,
    preserving_calls: &HashSet<String>,
) -> HashMap<(BlockId, usize), RootFrameReuse> {
    if known.is_empty() && masks.is_empty() {
        return HashMap::new();
    }
    let Some(function) = Function::new(ir) else {
        return HashMap::new();
    };
    let mut publications = HashMap::new();
    for block in &ir.blocks {
        // A load refers to the current local only until that local is written.
        // Across blocks or across a write, keep the original temporary root.
        let mut loads = HashMap::new();
        for (index, op) in block.operations.iter().enumerate() {
            match &op.kind {
                O::LoadLocal { name } => {
                    loads.insert(op.result.as_ref().unwrap().id, name);
                }
                O::DeclareLocal { name } | O::StoreLocal { name, .. } => {
                    loads.retain(|_, local| *local != name);
                }
                O::GcSafepoint {
                    reason:
                        super::PollReason::Allocation
                        | super::PollReason::LoopBackedge
                        | super::PollReason::ManagedCall,
                    ..
                } => {
                    let site = (block.id, index);
                    let words = &function.roots[&site];
                    let all_known = known.contains(&site)
                        || (!words.is_empty()
                            && words.len() <= 64
                            && masks.get(&site).copied() == Some(u64::MAX >> (64 - words.len())));
                    if !all_known {
                        continue;
                    }
                    let locals: Vec<_> = words
                        .iter()
                        .filter_map(|slot| match slot {
                            Slot::Local(name) => Some(name),
                            Slot::Value(_) => None,
                        })
                        .collect();
                    if !locals.is_empty()
                        && words.iter().all(|slot| match slot {
                            Slot::Local(_) => true,
                            Slot::Value(id) => loads.get(id).is_some_and(|name| {
                                locals.contains(name)
                                    && options.scalar_values.contains(id)
                                        == options.scalar_locals.contains(*name)
                            }),
                        })
                    {
                        publications.insert(
                            site,
                            RootPublication {
                                locals: locals.into_iter().cloned().collect(),
                                reuse: RootFrameReuse::Rewrite,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
    }
    if publications.is_empty() {
        return HashMap::new();
    }

    // Function::new rules out exceptional edges that rejoin the normal CFG.
    // An unvisited predecessor contributes no fact yet. Once visited, an
    // unknown or conflicting predecessor forces a rewrite at the next poll.
    let mut entries = HashMap::from([(ir.entry, None)]);
    let mut exits = HashMap::new();
    let mut queue = std::collections::VecDeque::from([ir.entry]);
    let blocks: HashMap<_, _> = ir.blocks.iter().map(|block| (block.id, block)).collect();
    while let Some(id) = queue.pop_front() {
        let block = blocks[&id];
        let mut frame = entries[&id];
        for (index, op) in block.operations.iter().enumerate() {
            let site = (id, index);
            let previous = frame.map(|previous| &publications[&previous].locals);
            if let Some(current) = publications.get(&site) {
                let reuse = if previous == Some(&current.locals) {
                    RootFrameReuse::Reuse
                } else {
                    RootFrameReuse::Rewrite
                };
                publications.get_mut(&site).unwrap().reuse = reuse;
                frame = Some(site);
            } else if !keeps_root_frame(op, previous.map(Vec::as_slice), preserving_calls) {
                frame = None;
            }
        }
        exits.insert(id, frame);
        for target in successors(&block.terminator) {
            match entries.entry(target) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(frame);
                    queue.push_back(target);
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    if let Some(saved) = *entry.get()
                        && frame.is_none_or(|current| {
                            publications[&saved].locals != publications[&current].locals
                        })
                    {
                        entry.insert(None);
                        queue.push_back(target);
                    }
                }
            }
        }
    }
    for block in &ir.blocks {
        if block.id == ir.entry {
            continue;
        }
        let Some((index, safepoint)) = block
            .operations
            .iter()
            .enumerate()
            .find(|(index, _)| publications.contains_key(&(block.id, *index)))
        else {
            continue;
        };
        let site = (block.id, index);
        if publications[&site].reuse != RootFrameReuse::Rewrite
            || !matches!(
                safepoint.kind,
                O::GcSafepoint {
                    reason: super::PollReason::LoopBackedge | super::PollReason::ManagedCall,
                    ..
                }
            )
        {
            continue;
        }
        let Some(predecessors) = function.predecessors.get(&block.id) else {
            continue;
        };
        let wanted = publications[&site].locals.as_slice();
        let mut matching = false;
        let safe = predecessors.iter().all(|predecessor| {
            let Some(previous) = exits.get(predecessor).copied().flatten() else {
                return false;
            };
            let words = publications[&previous].locals.as_slice();
            if !block.operations[..index]
                .iter()
                .all(|op| keeps_root_frame(op, Some(words), preserving_calls))
            {
                return false;
            }
            if words == wanted {
                matching = true;
            }
            words == wanted || words.len() != wanted.len()
        });
        if safe && matching {
            publications.get_mut(&site).unwrap().reuse = RootFrameReuse::ReuseIfCountMatches;
        }
    }
    publications
        .into_iter()
        .map(|(site, publication)| (site, publication.reuse))
        .collect()
}

// These operations leave the previous frame's publication invariants intact.
// They neither prepare writes into that frame nor open a managed Data borrow.
fn keeps_root_frame(
    op: &Operation,
    previous: Option<&[String]>,
    preserving_calls: &HashSet<String>,
) -> bool {
    use crate::DataOperation;
    match &op.kind {
        O::DeclareLocal { name } | O::StoreLocal { name, .. } => {
            previous.is_some_and(|locals| !locals.contains(name))
        }
        O::ManagedCall { target, .. } => preserving_calls.contains(target),
        O::DataOperation { kind, .. } => {
            kind.is_infallible_numeric()
                || matches!(
                    kind,
                    DataOperation::BytesFindAny
                        | DataOperation::BytesFindNotAny
                        | DataOperation::BytesGet
                        | DataOperation::BytesReadInt64LE
                        | DataOperation::BytesLength
                        | DataOperation::BytesSlice
                        | DataOperation::ListGet
                        | DataOperation::ListLength
                        | DataOperation::MapGet
                )
        }
        O::CancellationPoll { .. }
        | O::Parameter { .. }
        | O::CheckLocal { .. }
        | O::LoadLocal { .. }
        | O::Constant(
            ConstantValue::Unit
            | ConstantValue::Bool(_)
            | ConstantValue::Int(_)
            | ConstantValue::Float(_),
        )
        | O::EnterScope { .. }
        | O::ExitScope { .. }
        | O::Binary { .. }
        | O::Unary { .. }
        | O::EnumPayload { .. }
        | O::Field { .. }
        | O::ListElement { .. }
        | O::StoreField { .. } => true,
        _ => false,
    }
}
