//! Rinzu 0.5 frontend.

/// Grammar and semantics used by the current frontend.
pub const LANGUAGE_SEMANTICS_REVISION: &str = "rinzu-language-0.5-r86";

pub mod ast;
mod ast_walk;
mod closures;
mod collections;
#[cfg(feature = "host")]
pub mod compatibility;
#[cfg(feature = "host")]
mod compilation;
mod core;
mod json;
mod lambdas;
#[cfg(feature = "host")]
mod native_inputs;
mod records;
mod runtime_library;
#[cfg(feature = "host")]
pub mod standard_library;
mod stdio;
pub use core::{CoreLengthKind, TaskControlKind};
#[cfg(feature = "host")]
pub use native_inputs::NativeCliInputs;
pub use rinzu_abi::data_operation::DataOperation;
pub use runtime_library::RuntimeFunction;
mod constants;
mod diagnostic;
#[cfg(feature = "host")]
mod documentation;
#[cfg(feature = "host")]
mod editor_index;
mod error_effects;
mod fallback;
#[cfg(feature = "host")]
mod formatter;
mod frontend;
#[cfg(feature = "host")]
mod function_cache;
mod imports;
#[cfg(feature = "host")]
pub use function_cache::FunctionFrontendCache;
mod generics;
mod interfaces;
mod ir;
mod lexer;
#[cfg(feature = "host")]
mod manifest;
mod methods;
#[cfg(feature = "host")]
pub mod modules_lock;
mod native_interface;
#[cfg(feature = "native-wasm")]
pub mod native_wasm;
#[cfg(feature = "host")]
pub mod official_sdk;
#[cfg(feature = "host")]
mod package;
#[cfg(feature = "host")]
mod package_graph;
#[cfg(feature = "host")]
mod package_templates;
#[cfg(feature = "host")]
mod package_tests;
mod parser;
#[cfg(feature = "host")]
pub mod published_sdk;
mod scalar;
mod sema;
mod source;
mod source_locations;
#[cfg(feature = "host")]
mod source_provider;
#[cfg(feature = "host")]
pub mod timing;
#[cfg(not(feature = "host"))]
#[path = "timing/disabled.rs"]
mod timing;
mod value_constants;

pub use ast::{BinaryOperator, UnaryOperator};
pub use ast::{Module, TypeRef};
#[cfg(feature = "host")]
pub use compilation::{
    CheckedFileLibrary, CompilationContext, CompilationInput, CompilationMode, CompilationOptions,
    SdkCheckProgress, check_file_library_with_sources, check_input, check_input_with_sdk_observer,
    check_input_with_sdk_progress, check_input_with_sources, check_sdk_for_publication,
};
pub use constants::{IntegerConstant, evaluate_module_constants};
pub use diagnostic::{Applicability, Diagnostic, DiagnosticCode, Severity, Suggestion};
#[cfg(feature = "host")]
pub use documentation::{
    SourceDeclarationDocumentation, SourceMemberDocumentation, source_documentation,
};
#[cfg(feature = "host")]
pub use editor_index::{
    EditorHover, EditorHoverIndex, EditorIndex, EditorReference, EditorSymbol, build_editor_index,
    build_hover_index,
};
pub use fallback::FallbackConstant;
#[cfg(feature = "host")]
pub use formatter::format_source;
#[cfg(feature = "native-wasm")]
pub use frontend::compile_project_with_native;
pub use frontend::{compile_ir, compile_project, parse_source};
pub use ir::{
    BasicBlock, BlockId, CallbackArgumentPlan, ConstantValue, ErrorEdge, FrameProofs, IrFunction,
    IrModule, NativeCallId, NativeEntryDomain, Operation, OperationKind, PollReason, ReservationId,
    RootFrameReuse, ScopeInfo, StackMap, StackRoot, Terminator, TypedValue, UnwindPlan, ValueId,
    VirtualOptions, dead_local_roots, dead_temporary_roots, directly_constructed_option_return,
    frame_root_reuse, frame_root_reuse_across_calls, fresh_return_consuming_awaits, option_payload,
    option_switch_projections, proven_data_owner_operations, proven_frame_memberships,
    proven_frame_plans, proven_frame_roots, reusable_frame_roots, verify_module,
    virtual_bytes_options, virtual_native_options, virtual_options,
};
#[cfg(feature = "host")]
pub use manifest::{
    ArchiveDependency, Dependency, DependencySource, Manifest, ManifestError,
    NATIVE_ARTIFACT_DIRECTORY, NativeArtifacts, NativeManifest, PackageExports, PackageKind,
    canonicalize_native_inputs, find_manifest, load_manifest, load_manifest_text,
    set_archive_dependency, valid_archive_locator, valid_package_name,
};
#[cfg(feature = "host")]
pub use modules_lock::{ArchivePin, ArchiveReceipt, ModulesLock};
pub use native_interface::{
    SourceAbiType, SourceNativeSignature, source_native_signatures, validate_native_declarations,
};
#[cfg(feature = "host")]
pub use package::{
    ResolvedSdkPackage, ResolvedSourceImport, ResolvedSourceModule, SdkFrontendCache,
    SourceNativeInterface, SourceSdkInterface, load_manifest_with_sources, load_resolved_manifest,
    resolve_installed_graph,
};
#[cfg(feature = "host")]
pub use package_graph::{
    PackageId, PackageLocation, PackageProvider, PackageSource, ResolvedGraph, ResolvedPackage,
    resolve_package_graph,
};
#[cfg(feature = "host")]
pub use package_templates::SourceTemplateSchema;
#[cfg(feature = "host")]
pub use package_tests::{
    PackageTestCase, PackageTestOptions, check_package_test_file, check_package_tests,
    test_file_path, test_source_root,
};
pub use scalar::AbiScalar;
pub use sema::{
    CheckedFunction, CheckedModule, CompilerOptions, FunctionFacts, FunctionReferenceType,
    SourceTypeSchema, SupplantCall, Type, check_module, check_module_with_options,
};
pub use source::{FileId, SourceFile, SourceRange, Utf16Position};
pub use source_locations::SourceCoordinates;
#[cfg(feature = "host")]
pub use source_provider::{
    DiskSourceEvidence, FrontendProgress, SourceCache, SourceFreshness, SourceSnapshot,
};

#[cfg(feature = "host")]
/// Complete result of compiling one Rinzu source file through verified typed IR.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FrontendArtifact {
    /// File input has no package lock, even if one is present near its sources.
    pub is_file_input: bool,
    pub native_inputs: NativeCliInputs,
    pub syntax: Module,
    pub checked: CheckedModule,
    pub ir: IrModule,
    pub sdk_packages: Vec<ResolvedSdkPackage>,
    /// Root owner's checked interface; application presence does not make it an SDK.
    pub source_interface: Option<std::sync::Arc<package::SourceNativeInterface>>,
    pub module_graph: Vec<ResolvedSourceModule>,
    /// Disk execution must still match this frontend's source/configuration snapshot.
    pub checked_inputs: std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
}

/// Compile one source file. An artifact is never returned alongside an error.
#[cfg(feature = "host")]
pub fn compile_source(file: &SourceFile) -> Result<FrontendArtifact, Vec<Diagnostic>> {
    compile_source_with_options(file, &CompilerOptions::default())
}

/// Compile with generated-binding metadata. Application source cannot create these options.
#[cfg(feature = "host")]
pub fn compile_source_with_options(
    file: &SourceFile,
    options: &CompilerOptions,
) -> Result<FrontendArtifact, Vec<Diagnostic>> {
    let syntax = parse_source(file)?;
    let (checked, ir) = frontend::check_and_lower([file], &syntax, options)?;
    Ok(FrontendArtifact {
        is_file_input: true,
        native_inputs: NativeCliInputs::default(),
        syntax,
        checked,
        ir,
        sdk_packages: Vec::new(),
        source_interface: None,
        module_graph: Vec::new(),
        checked_inputs: std::collections::BTreeMap::new(),
    })
}

/// Load the package entry file and compile it through verified typed IR.
#[cfg(feature = "host")]
pub fn check_package(
    start: &std::path::Path,
) -> Result<(Manifest, FrontendArtifact), Vec<Diagnostic>> {
    package::check(start)
}

#[cfg(feature = "host")]
pub fn check_package_with_native_inputs(
    start: &std::path::Path,
    inputs: &NativeCliInputs,
) -> Result<(Manifest, FrontendArtifact), Vec<Diagnostic>> {
    let (mut manifest, mut artifact) = package::check(start)?;
    artifact.native_inputs = inputs.normalize(&manifest)?;
    manifest
        .native
        .headers
        .extend(artifact.native_inputs.headers.clone());
    Ok((manifest, artifact))
}

/// Check the existing package graph from a read-only source snapshot.
#[cfg(feature = "host")]
pub fn check_package_with_sources(
    start: &std::path::Path,
    sources: &mut SourceSnapshot<'_>,
) -> Result<(Manifest, FrontendArtifact), Vec<Diagnostic>> {
    package::check_with_sources(start, sources)
}

/// Hash source identities and input receipts using the FNV-1a 64-bit algorithm.
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}
