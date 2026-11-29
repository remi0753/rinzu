use super::{CodeAddress, DataAddress, Emitter, Record, Records, emit_adapter};
use crate::aot_native as input;
use crate::clif::{CompileEvidence, FunctionInfo};
use anyhow::{Context, Result, ensure};
use cranelift_codegen::ir::types;
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use std::collections::HashMap;
use std::mem::{align_of, offset_of, size_of};

// Layouts shared with the native AOT runtime. The loader and call ledger use
// the same row shapes as the generated runtime on the other execution paths.
c_records! {
    struct Native(104) {
        calls: DataAddress,
        call_count: u64,
        addresses: DataAddress,
        targets: DataAddress,
        target_count: u64,
        target_addresses: DataAddress,
        records: DataAddress,
        record_count: u64,
        deployment: DataAddress,
        imports: DataAddress,
        import_count: u64,
        file_read_keys: DataAddress,
        file_read_count: u64,
    }
    struct Call(64) {
        parameters: DataAddress,
        count: u64,
        result: u32,
        result_type: u64,
        result_length: u64,
        supplant: CodeAddress,
        symbol: DataAddress,
        consume_returns: u32,
    }
    struct Parameter(40) {
        kind: u32,
        scalar: u32,
        length: u64,
        targets: DataAddress,
        target_count: u64,
        callback: DataAddress,
    }
    struct Callback(48) {
        parameters: DataAddress,
        count: u64,
        result: u32,
        userdata: u32,
        result_length: u64,
        foreign_eligible: u32,
        captured: u32,
        capture_type: u64,
    }
    struct Target(80) {
        kind: u32,
        length: u64,
        body: CodeAddress,
        has_fallback: u32,
        fallback: u64,
        buffer: Buffer,
        symbol: DataAddress,
    }
    struct Buffer(32) {
        bytes: DataAddress,
        prefix: u64,
        length: u64,
        string: u32,
    }
    struct NativeRecord(48) {
        ty: u64,
        size: u64,
        alignment: u64,
        count: u64,
        fields: DataAddress,
        wide: u64,
    }
    struct NativeField(16) {
        kind: u32,
        offset: u64,
    }
    struct Deployment(56) {
        sidecar: DataAddress,
        files: DataAddress,
        file_count: u64,
        libraries: DataAddress,
        library_count: u64,
        calls: DataAddress,
        targets: DataAddress,
    }
    struct File(40) {
        path: DataAddress,
        digest: [u8; 32],
    }
    struct Library(88) {
        file: File,
        wire: DataAddress,
        wire_length: u64,
        imports: DataAddress,
        import_count: u64,
        identity: DataAddress,
        provider: DataAddress,
    }
    struct Import(40) {
        key: [u8; 32],
        symbol: DataAddress,
    }
    struct Provider(40) {
        digest: DataAddress,
        images: DataAddress,
        image_count: u64,
        slots: DataAddress,
        slot_count: u64,
    }
    struct Image(64) {
        path: DataAddress,
        bundled: u32,
        identity: DataAddress,
        check_digest: u32,
        digest: [u8; 32],
    }
    struct Slot(88) {
        image: u64,
        symbol: DataAddress,
        resolver: DataAddress,
        owner: DataAddress,
        owner_bundled: u32,
        identity: DataAddress,
        check_digest: u32,
        digest: [u8; 32],
    }
    struct Binding(16) {
        library: u64,
        import: u64,
    }
    struct StaticImport(16) {
        key: u64,
        address: CodeAddress,
    }
}

impl<M: Module> Emitter<'_, M> {
    pub(super) fn native(
        &mut self,
        input: &input::NativeAot,
        functions: &HashMap<String, FunctionInfo>,
        native_stubs: &std::collections::BTreeMap<String, FuncId>,
        compile: &mut CompileEvidence,
    ) -> Result<(DataAddress, DataAddress)> {
        let mut calls = Vec::with_capacity(input.calls.len());
        for call in &input.calls {
            let parameters = self.native_parameters(&call.parameters)?;
            calls.push(Call {
                parameters,
                count: call.parameters.len() as u64,
                result: call.result.kind,
                result_type: call.result.ty as u64,
                result_length: call.result.length,
                supplant: CodeAddress(
                    call.supplant
                        .as_ref()
                        .map(|name| {
                            native_stubs
                                .get(name)
                                .copied()
                                .context("missing supplant stub")
                        })
                        .transpose()?,
                ),
                symbol: self.string(&call.symbol)?,
                consume_returns: u32::from(call.consume_returns),
            });
        }
        let mut targets = Vec::with_capacity(input.targets.len());
        for target in &input.targets {
            targets.push(self.native_target(target, functions, compile)?);
        }
        let mut records = Vec::with_capacity(input.records.len());
        for record in &input.records {
            use rinzu_runtime::scalar::ScalarKind::{I64, U64};
            let fields: Vec<_> = record
                .fields()
                .iter()
                .map(|field| NativeField {
                    kind: field.kind as u32,
                    offset: field.offset as u64,
                })
                .collect();
            let wide = fields.len() > 1
                && record
                    .fields()
                    .iter()
                    .all(|field| matches!(field.kind, I64 | U64));
            records.push(NativeRecord {
                ty: record.ty as u64,
                size: record.size() as u64,
                alignment: record.alignment() as u64,
                count: fields.len() as u64,
                fields: self.table(&fields)?,
                wide: u64::from(wide),
            });
        }
        let pointer = self.module.isa().pointer_type();
        let mut imports = Vec::with_capacity(input.imports.len());
        for (key, symbol) in &input.imports {
            imports.push(StaticImport {
                key: *key,
                address: self.import_code(
                    symbol,
                    &[pointer, pointer, pointer, pointer],
                    types::I32,
                )?,
            });
        }
        let native = Native {
            calls: self.table(&calls)?,
            call_count: calls.len() as u64,
            addresses: self.zero_addresses(calls.len())?,
            targets: self.table(&targets)?,
            target_count: targets.len() as u64,
            target_addresses: self.zero_addresses(targets.len())?,
            records: self.table(&records)?,
            record_count: records.len() as u64,
            deployment: self.native_deployment(&input.deployment)?,
            imports: self.table(&imports)?,
            import_count: imports.len() as u64,
            file_read_keys: self.table(&input.file_read_keys)?,
            file_read_count: input.file_read_keys.len() as u64,
        };
        let api =
            self.module
                .declare_data("rinzu_aot_native_api", Linkage::Import, false, false)?;
        Ok((self.table(&[native])?, DataAddress(Some(api))))
    }

    fn zero_addresses(&mut self, count: usize) -> Result<DataAddress> {
        if count == 0 {
            return Ok(DataAddress::default());
        }
        ensure!(
            count <= u32::MAX as usize / 8,
            "native address table is too large"
        );
        let id = self.module.declare_anonymous_data(true, false)?;
        let mut data = DataDescription::new();
        data.set_align(8);
        data.define_zeroinit(count * 8);
        self.module.define_data(id, &data)?;
        Ok(DataAddress(Some(id)))
    }

    fn native_parameters(&mut self, parameters: &[input::Parameter]) -> Result<DataAddress> {
        let mut rows = Vec::with_capacity(parameters.len());
        for parameter in parameters {
            let callback = if let Some(callback) = &parameter.callback {
                let row = Callback {
                    parameters: self.native_parameters(&callback.parameters)?,
                    count: callback.parameters.len() as u64,
                    result: callback.result.kind,
                    userdata: u32::from(callback.userdata),
                    result_length: callback.result.length,
                    foreign_eligible: u32::from(callback.foreign_eligible),
                    captured: u32::from(callback.capture.is_some()),
                    capture_type: callback.capture.unwrap_or(0) as u64,
                };
                self.table(&[row])?
            } else {
                DataAddress::default()
            };
            rows.push(Parameter {
                kind: parameter.kind,
                scalar: parameter.scalar,
                length: parameter.length,
                targets: self.table(&parameter.targets)?,
                target_count: parameter.targets.len() as u64,
                callback,
            });
        }
        self.table(&rows)
    }

    fn native_target(
        &mut self,
        target: &input::CallbackTarget,
        functions: &HashMap<String, FunctionInfo>,
        compile: &mut CompileEvidence,
    ) -> Result<Target> {
        let mut row = Target::default();
        row.kind = match target {
            input::CallbackTarget::Unavailable => 0,
            input::CallbackTarget::BytesLength(length) => {
                row.length = *length;
                1
            }
            input::CallbackTarget::StringLength => 2,
            input::CallbackTarget::Managed { name, fallback } => {
                let function = functions
                    .get(name)
                    .context("missing managed callback function")?;
                row.body = CodeAddress(Some(emit_adapter(self.module, function, compile)?));
                row.symbol = self.string(name)?;
                row.has_fallback = u32::from(fallback.is_some());
                match fallback {
                    Some(input::Fallback::Scalar(bits)) => row.fallback = *bits,
                    Some(input::Fallback::Buffer {
                        bytes,
                        length,
                        string,
                    }) => {
                        row.buffer = Buffer {
                            bytes: self.bytes(if bytes.is_empty() {
                                vec![0]
                            } else {
                                bytes.clone()
                            })?,
                            prefix: bytes.len() as u64,
                            length: *length,
                            string: u32::from(*string),
                        };
                    }
                    None => {}
                }
                3
            }
            input::CallbackTarget::Native => 4,
        };
        Ok(row)
    }

    fn native_deployment(&mut self, input: &input::Deployment) -> Result<DataAddress> {
        if input.files.is_empty() && input.libraries.is_empty() {
            return Ok(DataAddress::default());
        }
        let files = input
            .files
            .iter()
            .map(|file| self.native_file(file))
            .collect::<Result<Vec<_>>>()?;
        let libraries = input
            .libraries
            .iter()
            .map(|library| self.native_library(library))
            .collect::<Result<Vec<_>>>()?;
        let binding = |binding: Option<input::Binding>| {
            binding.map_or(
                Binding {
                    library: u64::MAX,
                    import: 0,
                },
                |binding| Binding {
                    library: binding.library as u64,
                    import: binding.import as u64,
                },
            )
        };
        let calls: Vec<_> = input
            .calls
            .iter()
            .map(|slot| binding(Some(*slot)))
            .collect();
        let targets: Vec<_> = input.targets.iter().copied().map(binding).collect();
        let row = Deployment {
            sidecar: self.optional_string(input.sidecar.as_deref())?,
            files: self.table(&files)?,
            file_count: files.len() as u64,
            libraries: self.table(&libraries)?,
            library_count: libraries.len() as u64,
            calls: self.table(&calls)?,
            targets: self.table(&targets)?,
        };
        self.table(&[row])
    }

    fn optional_string(&mut self, value: Option<&str>) -> Result<DataAddress> {
        Ok(value
            .map(|value| self.string(value))
            .transpose()?
            .unwrap_or_default())
    }

    fn native_file(&mut self, file: &input::File) -> Result<File> {
        Ok(File {
            path: self.string(&file.path)?,
            digest: file.digest,
        })
    }

    fn native_library(&mut self, library: &input::Library) -> Result<Library> {
        let mut imports = Vec::with_capacity(library.imports.len());
        for import in &library.imports {
            imports.push(Import {
                key: import.key,
                symbol: self.string(&import.symbol)?,
            });
        }
        let provider = library
            .provider
            .as_ref()
            .map(|provider| self.native_provider(provider))
            .transpose()?
            .unwrap_or_default();
        Ok(Library {
            file: self.native_file(&library.file)?,
            wire: self.bytes(library.wire.clone())?,
            wire_length: library.wire.len() as u64,
            imports: self.table(&imports)?,
            import_count: imports.len() as u64,
            identity: self.optional_string(library.identity.as_deref())?,
            provider,
        })
    }

    fn native_provider(&mut self, provider: &input::Provider) -> Result<DataAddress> {
        let mut images = Vec::with_capacity(provider.images.len());
        for image in &provider.images {
            images.push(Image {
                path: self.string(&image.path)?,
                bundled: u32::from(image.bundled),
                identity: self.string(&image.identity)?,
                check_digest: u32::from(image.digest.is_some()),
                digest: image.digest.unwrap_or_default(),
            });
        }
        let mut slots = Vec::with_capacity(provider.slots.len());
        for slot in &provider.slots {
            slots.push(Slot {
                image: slot.image as u64,
                symbol: self.string(&slot.symbol)?,
                resolver: self.optional_string(slot.resolver.as_deref())?,
                owner: self.string(&slot.owner.path)?,
                owner_bundled: u32::from(slot.owner.bundled),
                identity: self.string(&slot.owner.identity)?,
                check_digest: u32::from(slot.owner.digest.is_some()),
                digest: slot.owner.digest.unwrap_or_default(),
            });
        }
        let row = Provider {
            digest: self.string(&provider.digest)?,
            images: self.table(&images)?,
            image_count: images.len() as u64,
            slots: self.table(&slots)?,
            slot_count: slots.len() as u64,
        };
        self.table(&[row])
    }
}
