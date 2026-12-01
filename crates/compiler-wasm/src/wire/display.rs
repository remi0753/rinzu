use super::Packet;
use rinzu_compiler::{AbiScalar, IrModule, Type};
use std::collections::HashMap;

#[repr(u8)]
#[derive(Clone, Copy)]
pub(super) enum Kind {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Unit,
    String,
    Bytes,
}

impl Kind {
    pub(super) fn of(ty: &Type) -> Option<Self> {
        Some(match ty {
            Type::Unit => Self::Unit,
            Type::String => Self::String,
            Type::FixedBytes(_) | Type::Bytes => Self::Bytes,
            _ => Self::scalar(ty.scalar()?),
        })
    }

    pub(super) fn scalar(ty: AbiScalar) -> Self {
        match ty {
            AbiScalar::I8 => Self::I8,
            AbiScalar::I16 => Self::I16,
            AbiScalar::I32 => Self::I32,
            AbiScalar::I64 => Self::I64,
            AbiScalar::U8 => Self::U8,
            AbiScalar::U16 => Self::U16,
            AbiScalar::U32 => Self::U32,
            AbiScalar::U64 => Self::U64,
            AbiScalar::F32 => Self::F32,
            AbiScalar::F64 => Self::F64,
            AbiScalar::Bool => Self::Bool,
        }
    }
}

// These tags follow the scalar display kinds in web/src/wire.mjs.
#[repr(u8)]
enum Layout {
    List = 14,
    Map,
    Record,
    Enum,
    Error,
    Marker,
}

#[derive(Default)]
pub(super) struct Catalog {
    ids: HashMap<Type, u32>,
    types: Vec<Type>,
}

impl Catalog {
    pub(super) fn include(&mut self, ty: &Type) -> u32 {
        if let Some(&id) = self.ids.get(ty) {
            return id;
        }
        let id = self.types.len() as u32;
        self.ids.insert(ty.clone(), id);
        self.types.push(ty.clone());
        id
    }

    pub(super) fn write(&mut self, packet: &mut Packet, ir: &IrModule) {
        let mut data = Packet(Vec::new());
        let mut index = 0;
        while let Some(ty) = self.types.get(index).cloned() {
            self.layout(&mut data, ir, &ty);
            index += 1;
        }
        packet.word(index as u32);
        packet.0.extend(data.0);
    }

    fn layout(&mut self, packet: &mut Packet, ir: &IrModule, ty: &Type) {
        if let Some(kind) = Kind::of(ty) {
            packet.byte(kind as u8);
            return;
        }
        match ty {
            Type::List(element) => {
                packet.byte(Layout::List as u8);
                packet.word(self.include(element));
            }
            Type::Map(key, value) => {
                packet.byte(Layout::Map as u8);
                packet.word(self.include(key));
                packet.word(self.include(value));
            }
            Type::Error => packet.byte(Layout::Error as u8),
            Type::Named(identity) => {
                let schema = &ir.source_types[identity];
                let name = display_name(identity);
                match schema.kind.as_str() {
                    "enum" => {
                        packet.byte(Layout::Enum as u8);
                        packet.text(name);
                        packet.word(schema.variants.len() as u32);
                        for (variant, fields) in &schema.variants {
                            packet.text(variant);
                            self.fields(packet, fields);
                        }
                    }
                    "record" | "native-record" => {
                        packet.byte(Layout::Record as u8);
                        packet.text(if name.starts_with("$rinzu_record_") {
                            ""
                        } else {
                            name
                        });
                        self.fields(packet, &schema.fields);
                    }
                    "error" => packet.byte(Layout::Error as u8),
                    _ if identity.starts_with("$rinzu_closure_") => marker(packet, "<function>"),
                    _ => marker(packet, &format!("<class {name}>")),
                }
            }
            Type::StaticHandler(_) | Type::FunctionReference(_) => marker(packet, "<function>"),
            _ => marker(packet, &format!("<{ty}>")),
        }
    }

    fn fields(&mut self, packet: &mut Packet, fields: &[(String, Type)]) {
        packet.word(fields.len() as u32);
        for (name, ty) in fields {
            packet.text(name);
            packet.word(self.include(ty));
        }
    }
}

fn display_name(identity: &str) -> &str {
    if identity.starts_with("__file_") {
        identity.split_once("::").map_or(identity, |(_, name)| name)
    } else {
        identity
    }
}

fn marker(packet: &mut Packet, text: &str) {
    packet.byte(Layout::Marker as u8);
    packet.text(text);
}
