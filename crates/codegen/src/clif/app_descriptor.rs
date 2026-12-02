//! Relocatable, read-only data for the private AOT ABI in aot/app.h.
use super::{CompileEvidence, FunctionInfo, Module};
use crate::baseline::BaselineAotObject;
use crate::data_schema::DataSchema;
use anyhow::{Context, Result, ensure};
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, UserFuncName, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage};
use rinzu_compiler::{DataOperation, IrModule};
use rinzu_runtime::data::display::DisplayType;
use rinzu_runtime::value::ValueType;
use std::collections::HashMap;
use std::mem::{align_of, offset_of, size_of, size_of_val};

#[derive(Clone, Copy, Default)]
#[repr(C, align(8))]
struct DataAddress(Option<DataId>);

#[derive(Clone, Copy, Default)]
#[repr(C, align(8))]
struct CodeAddress(Option<FuncId>);

enum Relocation {
    Data(DataId),
    Code(FuncId),
}

struct Records {
    bytes: Vec<u8>,
    relocations: Vec<(usize, Relocation)>,
}

trait Record {
    fn write(&self, output: &mut Records, offset: usize);
}

impl Record for u32 {
    fn write(&self, output: &mut Records, offset: usize) {
        output.bytes[offset..offset + 4].copy_from_slice(&self.to_le_bytes());
    }
}

impl Record for u64 {
    fn write(&self, output: &mut Records, offset: usize) {
        output.bytes[offset..offset + 8].copy_from_slice(&self.to_le_bytes());
    }
}

impl<const N: usize> Record for [u8; N] {
    fn write(&self, output: &mut Records, offset: usize) {
        output.bytes[offset..offset + N].copy_from_slice(self);
    }
}

impl Record for DataAddress {
    fn write(&self, output: &mut Records, offset: usize) {
        if let Some(id) = self.0 {
            output.relocations.push((offset, Relocation::Data(id)));
        }
    }
}

impl Record for CodeAddress {
    fn write(&self, output: &mut Records, offset: usize) {
        if let Some(id) = self.0 {
            output.relocations.push((offset, Relocation::Code(id)));
        }
    }
}

// Serialize fields without reading Rust padding or placing host pointers in
// the object. Addresses are always linker relocations on both supported ABIs.
macro_rules! c_records {
    ($(struct $name:ident($size:literal) { $($field:ident: $ty:ty),* $(,)? })*) => {$(
        #[derive(Default)]
        #[repr(C)]
        struct $name { $($field: $ty),* }

        const _: () = {
            assert!(size_of::<$name>() == $size);
            assert!(align_of::<$name>() == 8);
        };

        impl Record for $name {
            fn write(&self, output: &mut Records, offset: usize) {
                $(self.$field.write(output, offset + offset_of!(Self, $field));)*
            }
        }
    )*};
}

mod native;

c_records! {
    struct App(176) {
        size: u32,
        abi: u32,
        functions: DataAddress,
        function_count: u64,
        entry: u64,
        types: DataAddress,
        display: DataAddress,
        slot_references: DataAddress,
        type_count: u64,
        sources: DataAddress,
        source_count: u64,
        source_files_json: DataAddress,
        list_length_overflow: u64,
        map_length_overflow: u64,
        json: DataAddress,
        async_calls: DataAddress,
        async_runtime: DataAddress,
        start: CodeAddress,
        native: DataAddress,
        native_api: DataAddress,
        supplant: DataAddress,
        file_read: CodeAddress,
        timer: CodeAddress,
    }
    struct Function(32) {
        address: CodeAddress,
        name: DataAddress,
        file: u64,
        start: u32,
        end: u32,
    }
    struct AsyncCall(48) {
        parameters: DataAddress,
        count: u64,
        result_type: u64,
        result_kind: u32,
        kind: u32,
        invoke: CodeAddress,
        label: DataAddress,
    }
    struct Source(40) {
        file: u64,
        byte: u32,
        line: u32,
        column: u32,
        name: DataAddress,
        name_length: u64,
    }
    struct Value(80) {
        kind: u32,
        scalar_kind: u32,
        identity: DataAddress,
        bytes_length: u64,
        field_count: u64,
        fields: DataAddress,
        variant_count: u64,
        variants: DataAddress,
        element: u64,
        key: u64,
        value: u64,
    }
    struct Variant(16) {
        count: u64,
        types: DataAddress,
    }
    struct Text(16) {
        bytes: DataAddress,
        length: u64,
    }
    struct DisplayField(24) {
        name: Text,
        ty: u64,
    }
    struct DisplayVariant(32) {
        name: Text,
        fields: DataAddress,
        count: u64,
    }
    struct Display(72) {
        kind: u32,
        scalar: u32,
        name: Text,
        fields: DataAddress,
        count: u64,
        variants: DataAddress,
        element: u64,
        key: u64,
        value: u64,
    }
    struct Json(64) {
        errors: DataAddress,
        types: DataAddress,
        fields: DataAddress,
        names: DataAddress,
        type_count: u64,
        field_count: u64,
        name_count: u64,
        operation: CodeAddress,
    }
}

// Discriminants in rinzu/value.h and rinzu/display.h.
#[repr(u32)]
enum ValueKind {
    Scalar,
    Unit,
    String,
    Bytes,
    Record,
    Enum,
    List,
    Map,
    Other,
    DynamicBytes,
    Error,
    State,
    ErrorRecord,
}

#[repr(u32)]
enum DisplayKind {
    Scalar,
    Unit,
    String,
    Bytes,
    Record,
    Enum,
    List,
    Map,
    Marker,
    Error,
}

struct Emitter<'a, M> {
    module: &'a mut M,
    strings: HashMap<String, DataAddress>,
}

impl<M: Module> Emitter<'_, M> {
    fn import_code(
        &mut self,
        name: &str,
        parameters: &[types::Type],
        result: types::Type,
    ) -> Result<CodeAddress> {
        let mut signature = self.module.make_signature();
        signature
            .params
            .extend(parameters.iter().copied().map(AbiParam::new));
        signature.returns.push(AbiParam::new(result));
        let id = self
            .module
            .declare_function(name, Linkage::Import, &signature)?;
        Ok(CodeAddress(Some(id)))
    }

    fn define<T: Record>(&mut self, id: DataId, rows: &[T]) -> Result<()> {
        let size = size_of_val(rows);
        ensure!(
            u32::try_from(size).is_ok(),
            "AOT descriptor table is too large"
        );
        let mut output = Records {
            bytes: vec![0; size],
            relocations: Vec::new(),
        };
        for (index, row) in rows.iter().enumerate() {
            row.write(&mut output, index * size_of::<T>());
        }
        let mut data = DataDescription::new();
        data.set_align(align_of::<T>() as u64);
        data.define(output.bytes.into_boxed_slice());
        for (offset, relocation) in output.relocations {
            match relocation {
                Relocation::Data(target) => {
                    let global = self.module.declare_data_in_data(target, &mut data);
                    data.write_data_addr(offset as u32, global, 0);
                }
                Relocation::Code(target) => {
                    let function = self.module.declare_func_in_data(target, &mut data);
                    data.write_function_addr(offset as u32, function);
                }
            }
        }
        self.module.define_data(id, &data)?;
        Ok(())
    }

    fn table<T: Record>(&mut self, rows: &[T]) -> Result<DataAddress> {
        if rows.is_empty() {
            return Ok(DataAddress::default());
        }
        let id = self.module.declare_anonymous_data(false, false)?;
        self.define(id, rows)?;
        Ok(DataAddress(Some(id)))
    }

    fn bytes(&mut self, bytes: Vec<u8>) -> Result<DataAddress> {
        let id = self.module.declare_anonymous_data(false, false)?;
        let mut data = DataDescription::new();
        data.set_align(1);
        data.define(bytes.into_boxed_slice());
        self.module.define_data(id, &data)?;
        Ok(DataAddress(Some(id)))
    }

    fn string(&mut self, text: &str) -> Result<DataAddress> {
        if let Some(&address) = self.strings.get(text) {
            return Ok(address);
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        let address = self.bytes(bytes)?;
        self.strings.insert(text.to_owned(), address);
        Ok(address)
    }

    fn text(&mut self, text: &str) -> Result<Text> {
        Ok(Text {
            bytes: self.string(text)?,
            length: text.len() as u64,
        })
    }

    fn value(&mut self, ty: &ValueType, future: bool) -> Result<Value> {
        let mut row = Value::default();
        row.kind = match ty {
            ValueType::Scalar(kind) => {
                row.scalar_kind = *kind as u32;
                ValueKind::Scalar
            }
            ValueType::Unit => ValueKind::Unit,
            ValueType::String => ValueKind::String,
            ValueType::Error => ValueKind::Error,
            ValueType::DynamicBytes => ValueKind::DynamicBytes,
            ValueType::Bytes(length) => {
                row.bytes_length = *length;
                ValueKind::Bytes
            }
            ValueType::Record { identity, fields }
            | ValueType::State { identity, fields }
            | ValueType::ErrorRecord { identity, fields } => {
                row.identity = self.string(identity)?;
                row.field_count = fields.len() as u64;
                row.fields = self.type_indices(fields)?;
                match ty {
                    ValueType::State { .. } => ValueKind::State,
                    ValueType::ErrorRecord { .. } => ValueKind::ErrorRecord,
                    _ => ValueKind::Record,
                }
            }
            ValueType::Enum { identity, variants } => {
                row.identity = self.string(identity)?;
                row.variant_count = variants.len() as u64;
                let mut layouts = Vec::with_capacity(variants.len());
                for fields in variants {
                    layouts.push(Variant {
                        count: fields.len() as u64,
                        types: self.type_indices(fields)?,
                    });
                }
                row.variants = self.table(&layouts)?;
                ValueKind::Enum
            }
            ValueType::List(element) => {
                row.element = *element as u64;
                ValueKind::List
            }
            ValueType::Map { key, value } => {
                row.key = *key as u64;
                row.value = *value as u64;
                ValueKind::Map
            }
            ValueType::Other => {
                row.scalar_kind = u32::from(future); // RINZU_VALUE_OTHER_FUTURE
                ValueKind::Other
            }
        } as u32;
        Ok(row)
    }

    fn type_indices(&mut self, fields: &[usize]) -> Result<DataAddress> {
        self.table(&fields.iter().map(|&index| index as u64).collect::<Vec<_>>())
    }

    fn display(&mut self, ty: &DisplayType) -> Result<Display> {
        let mut row = Display::default();
        row.kind = match ty {
            DisplayType::Scalar(kind) => {
                row.scalar = *kind as u32;
                DisplayKind::Scalar
            }
            DisplayType::Unit => DisplayKind::Unit,
            DisplayType::String => DisplayKind::String,
            DisplayType::Bytes => DisplayKind::Bytes,
            DisplayType::Record { name, fields } => {
                row.name = self.text(name)?;
                row.fields = self.display_fields(fields)?;
                row.count = fields.len() as u64;
                DisplayKind::Record
            }
            DisplayType::Enum { name, variants } => {
                row.name = self.text(name)?;
                row.count = variants.len() as u64;
                let mut layouts = Vec::with_capacity(variants.len());
                for (name, fields) in variants {
                    layouts.push(DisplayVariant {
                        name: self.text(name)?,
                        fields: self.display_fields(fields)?,
                        count: fields.len() as u64,
                    });
                }
                row.variants = self.table(&layouts)?;
                DisplayKind::Enum
            }
            DisplayType::List(element) => {
                row.element = *element as u64;
                DisplayKind::List
            }
            DisplayType::Map { key, value } => {
                row.key = *key as u64;
                row.value = *value as u64;
                DisplayKind::Map
            }
            DisplayType::Marker(text) => {
                row.name = self.text(text)?;
                DisplayKind::Marker
            }
            DisplayType::Error => DisplayKind::Error,
        } as u32;
        Ok(row)
    }

    fn display_fields(&mut self, fields: &[(String, usize)]) -> Result<DataAddress> {
        let mut rows = Vec::with_capacity(fields.len());
        for (name, ty) in fields {
            rows.push(DisplayField {
                name: self.text(name)?,
                ty: *ty as u64,
            });
        }
        self.table(&rows)
    }

    #[cfg(unix)]
    fn json(&mut self, schema: &rinzu_runtime::json::Schema) -> Result<DataAddress> {
        // The JSON catalog uses the same packed uint32_t rows as the JIT.
        let types = schema
            .types
            .iter()
            .flat_map(|ty| [ty.kind, ty.child, ty.first, ty.count])
            .collect::<Vec<_>>();
        let fields = schema
            .fields
            .iter()
            .flat_map(|field| [field.name, field.length, field.ty])
            .collect::<Vec<_>>();
        let mut names = schema.names.clone();
        names.push(0);
        let pointer = self.module.isa().pointer_type();
        let row = Json {
            errors: self.table(&schema.errors)?,
            types: self.table(&types)?,
            fields: self.table(&fields)?,
            names: self.bytes(names)?,
            type_count: schema.types.len() as u64,
            field_count: schema.fields.len() as u64,
            name_count: schema.names.len() as u64,
            operation: self.import_code(
                "rinzu_aot_json_operation",
                &[
                    pointer,
                    pointer,
                    types::I64,
                    pointer,
                    pointer,
                    pointer,
                    pointer,
                ],
                types::I64,
            )?,
        };
        self.table(&[row])
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit<M: Module>(
    module: &mut M,
    ir: &IrModule,
    schema: &DataSchema,
    code: &HashMap<String, FunctionInfo>,
    metadata: &BaselineAotObject,
    source_async: bool,
    native: Option<&crate::aot_native::NativeAot>,
    native_stubs: &std::collections::BTreeMap<String, FuncId>,
    compile: &mut CompileEvidence,
) -> Result<DataId> {
    let mut emitter = Emitter {
        module,
        strings: HashMap::new(),
    };
    let uses_file_read = native.is_some_and(|native| !native.file_read_keys.is_empty())
        || uses_async_service(ir, rinzu_compiler::RuntimeFunction::ReadResourceSize);
    let uses_timer = uses_async_service(ir, rinzu_compiler::RuntimeFunction::Sleep);
    let supplant =
        if native.is_some_and(|native| native.calls.iter().any(|call| call.supplant.is_some())) {
            ensure!(source_async, "supplant requires the async runtime");
            DataAddress(Some(emitter.module.declare_data(
                "rinzu_aot_supplant_api",
                Linkage::Import,
                false,
                false,
            )?))
        } else {
            DataAddress::default()
        };
    let (native, native_api) = native
        .map(|native| emitter.native(native, code, native_stubs, compile))
        .transpose()?
        .unwrap_or_default();
    let catalog = crate::error_sources::catalog(ir);
    let mut sources = Vec::new();
    for (file, positions) in &catalog.positions {
        if positions.is_empty() {
            continue;
        }
        let name = &catalog.files[file];
        let address = emitter.string(name)?;
        for (&byte, &(line, column)) in positions {
            sources.push(Source {
                file: *file,
                byte,
                line,
                column,
                name: address,
                name_length: name.len() as u64,
            });
        }
    }
    let mut functions = Vec::with_capacity(metadata.functions.len());
    for function in &metadata.functions {
        functions.push(Function {
            address: CodeAddress(Some(code[&function.name].id)),
            name: emitter.string(&function.name)?,
            file: function.source.file,
            start: function.source.start_byte,
            end: function.source.end_byte,
        });
    }
    let futures = schema.future_types();
    let mut types = Vec::with_capacity(metadata.data_types.len());
    let mut display = Vec::with_capacity(metadata.data_types.len());
    let mut references = Vec::with_capacity(metadata.data_types.len());
    for ty in &metadata.data_types {
        types.push(emitter.value(
            schema.value.ty(ty.index).expect("closed type index"),
            futures.contains(&ty.index),
        )?);
        display.push(emitter.display(&schema.display.0[ty.index])?);
        references.push(u8::from(ty.managed));
    }
    let overflow = |operation| {
        schema
            .length_overflow(operation)
            .map_or(u64::MAX, |index| index as u64)
    };
    #[cfg(unix)]
    let json = match &schema.json {
        Some(json) => emitter.json(json)?,
        None => DataAddress::default(),
    };
    #[cfg(not(unix))]
    let json = DataAddress::default();
    let (async_calls, async_runtime) = if source_async {
        let dispatch = crate::async_dispatch(ir, metadata)?;
        let mut calls = Vec::with_capacity(functions.len());
        for (index, function) in metadata.functions.iter().enumerate() {
            let (call, kind) = if let Some(call) = dispatch.workers.get(&index) {
                (call, 1)
            } else if let Some(call) = dispatch.callees.get(&index) {
                (call, 2)
            } else {
                calls.push(AsyncCall::default());
                continue;
            };
            let parameters: Vec<_> = call
                .parameters
                .iter()
                .map(|parameter| parameter.ty as u64)
                .collect();
            let id = emit_adapter(emitter.module, &code[&function.name], compile)?;
            calls.push(AsyncCall {
                parameters: emitter.table(&parameters)?,
                count: parameters.len() as u64,
                result_type: call.result_type as u64,
                result_kind: call.result_kind,
                kind,
                invoke: CodeAddress(Some(id)),
                label: functions[index].name,
            });
        }
        let runtime =
            emitter
                .module
                .declare_data("rinzu_aot_async_api", Linkage::Import, false, false)?;
        (emitter.table(&calls)?, DataAddress(Some(runtime)))
    } else {
        (DataAddress::default(), DataAddress::default())
    };
    let pointer = emitter.module.isa().pointer_type();
    let start = emitter.import_code(
        if source_async {
            "rinzu_aot_run_async"
        } else {
            "rinzu_aot_run_sync"
        },
        &[types::I32, pointer, pointer],
        types::I32,
    )?;
    let mut service = |used, name| {
        if source_async && used {
            emitter.import_code(name, &[pointer, types::I64], types::I64)
        } else {
            Ok(CodeAddress::default())
        }
    };
    let file_read = service(uses_file_read, "rinzu_baseline_async_file")?;
    let timer = service(uses_timer, "rinzu_baseline_async_timer")?;
    let app = App {
        size: size_of::<App>() as u32,
        abi: crate::AOT_APP_ABI_VERSION,
        functions: emitter.table(&functions)?,
        function_count: functions.len() as u64,
        entry: metadata.entry_index as u64,
        types: emitter.table(&types)?,
        display: emitter.table(&display)?,
        slot_references: emitter.bytes(references)?,
        type_count: types.len() as u64,
        sources: emitter.table(&sources)?,
        source_count: sources.len() as u64,
        source_files_json: emitter.string(&serde_json::to_string(&metadata.source_files)?)?,
        list_length_overflow: overflow(DataOperation::ListAppend),
        map_length_overflow: overflow(DataOperation::MapInsert),
        json,
        async_calls,
        async_runtime,
        start,
        native,
        native_api,
        supplant,
        file_read,
        timer,
    };
    let symbol = format!("rinzu_app_v{}", crate::AOT_APP_ABI_VERSION);
    let id = emitter
        .module
        .declare_data(&symbol, Linkage::Export, false, false)?;
    emitter.define(id, &[app])?;
    Ok(id)
}

fn uses_async_service(ir: &IrModule, service: rinzu_compiler::RuntimeFunction) -> bool {
    ir.functions
        .iter()
        .flat_map(|function| &function.blocks)
        .any(|block| {
            block.operations.iter().any(|operation| {
                matches!(
                    &operation.kind,
                    rinzu_compiler::OperationKind::SourceNativeCall { signature, .. }
                        if signature.binding == rinzu_compiler::ast::NativeBinding::Runtime(service)
                )
            })
        })
}

fn emit_adapter<M: Module>(
    module: &mut M,
    callee: &FunctionInfo,
    evidence: &mut CompileEvidence,
) -> Result<FuncId> {
    let pointer = module.isa().pointer_type();
    let mut context = module.make_context();
    context
        .func
        .signature
        .params
        .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    context
        .func
        .signature
        .returns
        .push(AbiParam::new(types::I64));
    let id = module.declare_anonymous_function(&context.func.signature)?;
    context.func.name = UserFuncName::user(0, id.as_u32());
    let callee_ref = module.declare_func_in_func(callee.id, &mut context.func);
    let mut builder_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let raw = builder.block_params(entry)[0];
    let words = builder.block_params(entry)[1];
    let mut arguments = Vec::with_capacity(callee.parameter_count + 1);
    arguments.push(raw);
    // The runtime has already published the argument roots. The adapter uses
    // their words to call the ordinary managed signature on the same stack.
    for index in 0..callee.parameter_count {
        let offset = i32::try_from(index * size_of::<u64>())?;
        arguments.push(
            builder
                .ins()
                .load(types::I64, MemFlagsData::new(), words, offset),
        );
    }
    let call = builder.ins().call(callee_ref, &arguments);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);
    builder.finalize(module.target_config());
    module
        .define_function(id, &mut context)
        .with_context(|| format!("compile AOT adapter for {}", callee.symbol))?;
    evidence.code_size += context
        .compiled_code()
        .context("missing AOT adapter code")?
        .code_buffer()
        .len();
    Ok(id)
}
