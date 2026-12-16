//! Encode the supported instructions of verified IR for the JavaScript interpreter.
mod control;
mod display;
mod errors;
mod instructions;

use crate::native::Bindings;
use rinzu_compiler::{
    BlockId, Diagnostic, IrFunction, IrModule, Operation, OperationKind, SourceFile, SourceRange,
    Terminator, ValueId,
};
use std::collections::HashMap;

pub(crate) const VERSION: u8 = 7;

// Keep the wire tags in sync with web/src/wire.mjs.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Opcode {
    String,
    Unit,
    Bool,
    Integer,
    Float,
    Bytes,
    BytesPad,
    LoadLocal,
    StoreLocal,
    Parameter,
    Call,
    Negate,
    Not,
    Arithmetic,
    Compare,
    Convert,
    Format,
    Stdout,
    CatchErrors,
    Panic,
    Construct,
    Field,
    StoreField,
    UpdateField,
    List,
    ListElement,
    Length,
    Goto,
    Branch,
    Switch,
    Return,
    Fail,
    Unreachable,
    NamedError,
    CreateError,
    ErrorCode,
    Alias,
    ErrorIs,
    ErrorMatch,
    ErrorIndex,
    ErrorRest,
    Throw,
    Rethrow,
    Map,
    Collection,
    Routes,
    BeginCleanup,
    EnterErrorGroup,
    RecordError,
    FinishErrorGroup,
    GroupOutcome,
    DeclareLocal,
    CheckLocal,
    Poll,
    Await,
    Timer,
    TaskControl,
    Spawn,
    NativeWasmCall,
    Text,
}

struct Packet(Vec<u8>);

impl Packet {
    fn byte(&mut self, value: u8) {
        self.0.push(value);
    }

    fn word(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u32);
        self.0.extend_from_slice(bytes);
    }

    fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }

    fn values(&mut self, values: &[ValueId]) {
        self.word(values.len() as u32);
        for value in values {
            self.word(value.0);
        }
    }

    fn blocks(&mut self, blocks: &[BlockId]) {
        self.word(blocks.len() as u32);
        for block in blocks {
            self.word(block.0);
        }
    }

    fn opcode(&mut self, opcode: Opcode) {
        self.byte(opcode as u8);
    }

    fn result(&mut self, opcode: Opcode, operation: &Operation) {
        self.opcode(opcode);
        self.word(operation.result.as_ref().expect("verified result").id.0);
    }

    fn location(&mut self, ir: &IrModule, range: SourceRange) {
        let file = ir.source_files.get(&range.file_id.0);
        let position = ir
            .source_locations
            .get(&range.file_id.0)
            .and_then(|positions| positions.get(&range.start_byte));
        if let Some((file, position)) = file.zip(position) {
            self.text(file);
            self.word(position.line);
            self.word(position.column);
        } else {
            self.text("");
        }
    }
}

pub(crate) fn diagnostics(entry: &str, files: &[SourceFile], errors: &[Diagnostic]) -> Vec<u8> {
    let mut packet = Packet(vec![VERSION, 1]);
    packet.word(errors.len() as u32);
    for error in errors {
        let file = files.iter().find(|file| file.id() == error.primary.file_id);
        let path = file
            .map(SourceFile::path)
            .or_else(|| error.primary_path())
            .and_then(std::path::Path::to_str)
            .unwrap_or(entry);
        packet.text(path);
        let (line, column) = file.map_or((1, 1), |file| {
            file.line_column(error.primary.start_byte as usize)
        });
        packet.word(line as u32);
        packet.word(column as u32);
        packet.text(error.code.as_str());
        packet.text(&error.message);
        let span = file.and_then(|file| {
            let display = file.diagnostic_display_range(error.primary);
            let start = file.utf16_position(display.start_byte as usize).ok()?;
            let end = file.utf16_position(display.end_byte as usize).ok()?;
            Some([start.line, start.character, end.line, end.character])
        });
        packet.byte(u8::from(span.is_some()));
        if let Some(span) = span {
            for coordinate in span {
                packet.word(coordinate);
            }
        }
    }
    packet.0
}

struct Reachable<'a> {
    by_name: HashMap<&'a str, &'a IrFunction>,
    ids: HashMap<&'a str, u32>,
    functions: Vec<&'a IrFunction>,
    display: display::Catalog,
    native_ids: &'a HashMap<&'a str, u32>,
}

impl Reachable<'_> {
    fn include(&mut self, name: &str) -> Option<u32> {
        let function = *self.by_name.get(name)?;
        let next = self.functions.len() as u32;
        Some(*self.ids.entry(&function.name).or_insert_with(|| {
            self.functions.push(function);
            next
        }))
    }
}

pub(crate) fn program(ir: &IrModule, native: &Bindings<'_>) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let mut reachable = Reachable {
        by_name: ir.functions.iter().map(|f| (f.name.as_str(), f)).collect(),
        ids: HashMap::new(),
        functions: Vec::new(),
        display: display::Catalog::default(),
        native_ids: &native.ids,
    };
    let entry = reachable
        .include("main")
        .expect("the compiler checked for main");
    let mut bodies = Packet(Vec::new());
    let mut index = 0;
    while let Some(&function) = reachable.functions.get(index) {
        encode_function(&mut bodies, function, &mut reachable, ir).map_err(|error| vec![error])?;
        index += 1;
    }
    let mut packet = Packet(vec![VERSION, 0]);
    packet.word(entry);
    reachable.display.write(&mut packet, ir);
    write_native(&mut packet, native);
    packet.word(index as u32);
    packet.0.extend(bodies.0);
    Ok(packet.0)
}

fn write_native(packet: &mut Packet, native: &Bindings<'_>) {
    use display::Kind;

    packet.word(native.modules.len() as u32);
    for module in &native.modules {
        packet.word(module.bounded_sections.len() as u32);
        for patch in &module.bounded_sections {
            packet.word(patch.start);
            packet.word(patch.end);
            packet.bytes(&patch.bytes);
        }
    }
    packet.word(native.functions.len() as u32);
    for binding in &native.functions {
        packet.word(binding.module);
        packet.text(binding.symbol);
        packet.word(binding.signature.parameters.len() as u32);
        for &parameter in &binding.signature.parameters {
            packet.byte(Kind::scalar(parameter) as u8);
        }
        packet.byte(binding.signature.result.map_or(Kind::Unit, Kind::scalar) as u8);
    }
}

fn encode_function(
    packet: &mut Packet,
    function: &IrFunction,
    reachable: &mut Reachable<'_>,
    ir: &IrModule,
) -> Result<(), Diagnostic> {
    packet.word(function.entry.0);
    packet.byte(u8::from(function.is_async));
    packet.word(function.failure.0);
    packet.word(function.blocks.len() as u32);
    let control = control::Layout::new(function);
    let native_results = function
        .blocks
        .iter()
        .flat_map(|block| &block.operations)
        .filter_map(|operation| match operation.kind {
            OperationKind::ReadNativeResult { call, .. } => {
                Some((call, operation.result.as_ref().expect("verified result").id))
            }
            _ => None,
        })
        .collect();
    let mut instruction = Packet(Vec::new());
    for block in &function.blocks {
        let mut body = Packet(Vec::new());
        for operation in &block.operations {
            if !instructions::encode(&mut instruction, operation, reachable, ir, &native_results) {
                return Err(super::unsupported(
                    operation.range,
                    "this operation is not supported by the playground",
                ));
            }
            if !instruction.0.is_empty() {
                control.routes(&mut body, operation);
                body.0.extend_from_slice(&instruction.0);
                instruction.0.clear();
            }
        }
        let terminator = body.0.len() as u32;
        encode_terminator(
            &mut body,
            &block.terminator,
            block.range,
            control.exit(block),
        )?;
        packet.word(block.id.0);
        packet.byte(u8::from(control.catch_in_cleanup(block)));
        packet.word(terminator);
        packet.bytes(&body.0);
    }
    Ok(())
}

fn encode_terminator(
    packet: &mut Packet,
    terminator: &Terminator,
    range: SourceRange,
    cleanup_exit: Option<BlockId>,
) -> Result<(), Diagnostic> {
    match terminator {
        Terminator::Goto {
            target,
            cleanup_chain,
            ..
        } => {
            packet.opcode(Opcode::Goto);
            packet.word(target.0);
            packet.blocks(cleanup_chain);
            packet.word(cleanup_exit.map_or(u32::MAX, |block| block.0));
        }
        Terminator::Branch {
            condition,
            then_target,
            else_target,
        } => {
            packet.opcode(Opcode::Branch);
            packet.word(condition.0);
            packet.word(then_target.0);
            packet.word(else_target.0);
        }
        Terminator::Switch { value, cases, .. } => {
            packet.opcode(Opcode::Switch);
            packet.word(value.0);
            packet.word(cases.len() as u32);
            for (tag, target) in cases {
                packet.word(*tag);
                packet.word(target.0);
            }
        }
        Terminator::Return {
            value,
            cleanup_chain,
            ..
        } => {
            packet.opcode(Opcode::Return);
            packet.word(value.map_or(u32::MAX, |value| value.0));
            packet.blocks(cleanup_chain);
        }
        Terminator::Fail => packet.opcode(Opcode::Fail),
        Terminator::Unreachable => packet.opcode(Opcode::Unreachable),
        _ => {
            return Err(super::unsupported(
                range,
                "this control flow is not supported by the playground",
            ));
        }
    }
    Ok(())
}
