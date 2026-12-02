//! Access checked facts and record cache dependencies in the host compiler.
#[cfg(feature = "host")]
use crate::function_cache::{Fingerprint, Read, fingerprint, read};
#[cfg(feature = "host")]
use serde::{Deserialize, Serialize};

use crate::ast::Declaration;
use crate::{CheckedFunction, CheckedModule, FileId, SourceRange, Type};

pub(crate) fn private_environments(checked: &CheckedModule) -> impl Iterator<Item = &str> {
    checked
        .syntax
        .declarations
        .iter()
        .filter_map(|declaration| match declaration {
            Declaration::Record(record)
                if Some(record.range.file_id) == checked.closure_source
                    && record.fields.len() == 1
                    && record.fields[0].name == "environment" =>
            {
                Some(record.name.as_str())
            }
            _ => None,
        })
}

pub(crate) fn private_environment(checked: &CheckedModule, ty: &str) -> bool {
    checked.closure_source.is_some() && private_environments(checked).any(|name| name == ty)
}

impl CheckedModule {
    pub(crate) fn memo_function(&self, name: &str) -> Option<&CheckedFunction> {
        #[cfg(feature = "host")]
        read(|| Read::Function(name.into()));
        self.functions.iter().find(|f| f.declaration.name == name)
    }

    pub(crate) fn memo_is_async(&self, name: &str) -> bool {
        #[cfg(feature = "host")]
        read(|| Read::FunctionAsync(name.into()));
        self.functions
            .iter()
            .any(|f| f.declaration.name == name && f.declaration.is_async)
    }

    pub(crate) fn memo_has_function(&self, name: &str) -> bool {
        #[cfg(feature = "host")]
        read(|| Read::FunctionExists(name.into()));
        self.functions.iter().any(|f| f.declaration.name == name)
    }

    pub(crate) fn memo_native(&self, name: &str) -> Option<&crate::SourceNativeSignature> {
        #[cfg(feature = "host")]
        read(|| Read::Native(name.into()));
        self.source_native_signatures
            .iter()
            .find(|s| s.name == name)
    }

    pub(crate) fn memo_schema(&self, name: &str) -> Option<&crate::SourceTypeSchema> {
        #[cfg(feature = "host")]
        read(|| Read::Schema(name.into()));
        self.source_types.get(name)
    }

    pub(crate) fn memo_private_environment(&self, ty: &str) -> bool {
        #[cfg(feature = "host")]
        read(|| Read::PrivateEnvironment(ty.into()));
        private_environment(self, ty)
    }

    pub(crate) fn memo_closure_source(&self) -> Option<FileId> {
        #[cfg(feature = "host")]
        read(|| Read::ClosureSource);
        self.closure_source
    }

    pub(crate) fn memo_display_native(&self, ty: &Type) -> bool {
        #[cfg(feature = "host")]
        read(|| Read::DisplayNative(ty.clone()));
        crate::sema::display_reads_native_record(&self.source_types, ty)
    }

    pub(crate) fn memo_has_rethrow(&self) -> bool {
        #[cfg(feature = "host")]
        read(|| Read::HasRethrow);
        !self.rethrows.is_empty()
    }
}

macro_rules! checked_ranges {
    ($( $kind:ident $method:ident $field:ident : $type:ty; )* ; $( $set:ident $has:ident $set_field:ident; )*) => {
        #[cfg(feature = "host")]
        #[derive(Clone, Copy, Eq, Hash, PartialEq, Serialize, Deserialize)]
        pub(crate) enum Field { $($kind,)* $($set,)* }

        impl CheckedModule {
            $(
                pub(crate) fn $method(&self, range: &SourceRange) -> Option<&$type> {
                    #[cfg(feature = "host")]
                    read(|| Read::Range(Field::$kind, *range));
                    self.$field.get(range)
                }
            )*
            $(
                pub(crate) fn $has(&self, range: &SourceRange) -> bool {
                    #[cfg(feature = "host")]
                    read(|| Read::Range(Field::$set, *range));
                    self.$set_field.contains(range)
                }
            )*
        }

        #[cfg(feature = "host")]
        impl Field {
            pub(crate) fn fingerprint(self, checked: &CheckedModule, range: &SourceRange) -> Option<Fingerprint> {
                match self {
                    $(Self::$kind => fingerprint(checked.$field.get(range)),)*
                    $(Self::$set => fingerprint(checked.$set_field.contains(range)),)*
                }
            }
        }
    };
}

checked_ranges! {
    Expression fact_expression expression_types: Type;
    Upcast fact_error_upcasts error_upcasts: Type;
    Pattern fact_error_patterns error_patterns: Type;
    Rethrow fact_rethrows rethrows: crate::sema::errors::Rethrow;
    Test fact_error_tests error_tests: Type;
    Narrowing fact_error_narrowings error_narrowings: Type;
    Binding fact_bindings bindings: crate::sema::BoundFunction;
    StaticReference fact_static_references static_references: String;
    TypeReference fact_type_references type_references: Type;
    IndirectMember fact_indirect_fields indirect_fields: String;
    NativeCapture fact_native_captures native_captures: Type;
    CoreLength fact_core_lengths core_lengths: crate::CoreLengthKind;
    TaskControl fact_task_controls task_controls: crate::TaskControlKind;
    DataOperation fact_data_operations data_operations: crate::DataOperation;
    Stdout fact_stdout_calls stdout_calls: bool;
    NativeCall fact_native_calls native_calls: crate::NativeCallClass;
    SourceNativeCall fact_source_native_calls source_native_calls: crate::SourceNativeSignature;
    ReferenceTargets fact_reference_targets reference_targets: Vec<String>;
    IndirectCall fact_indirect_calls indirect_calls: Vec<String>;
    IndirectSignature fact_indirect_signatures indirect_signatures: crate::sema::IndirectSignature;
    Conversion fact_error_conversions error_conversions: crate::error_effects::ErrorConversion;
    Supplant fact_supplant_calls supplant_calls: crate::sema::SupplantCall;
    Constant fact_constant_references constant_references: crate::IntegerConstant;
    Bytes fact_byte_coercions byte_coercions: (u64, u64);
    ;
    NativeRead fact_native_record_reads native_record_reads;
    InBoundsCollection fact_in_bounds_collection_updates in_bounds_collection_updates;
}
