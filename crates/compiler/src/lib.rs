//! Rinzu 0.5 frontend.

/// Grammar and meaning used by parse/check, independently of a legacy manifest version.
pub const LANGUAGE_SEMANTICS_REVISION: &str = "rinzu-language-0.5-r85";

pub mod ast;
mod ast_walk;
mod closures;
mod collections;
pub mod compatibility;
mod compilation;
mod core;
mod json;
mod lambdas;
mod native_inputs;
mod records;
mod runtime_library;
pub mod standard_library;
mod stdio;
pub use core::{CoreLengthKind, TaskControlKind};
pub use native_inputs::NativeCliInputs;
pub use rinzu_abi::data_operation::DataOperation;
pub use runtime_library::RuntimeFunction;
mod constants;
mod diagnostic;
mod documentation;
mod editor_index;
mod error_effects;
mod fallback;
mod formatter;
mod function_cache;
pub use function_cache::FunctionFrontendCache;
mod generics;
mod interfaces;
mod ir;
mod lexer;
mod manifest;
mod methods;
pub mod modules_lock;
mod native_interface;
pub mod official_sdk;
mod package;
mod package_graph;
mod package_metadata;
mod package_templates;
mod package_tests;
mod parser;
mod scalar;
mod sema;
mod source;
mod source_locations;
mod source_provider;
pub mod timing;
mod value_constants;

pub use ast::{BinaryOperator, UnaryOperator};
pub use ast::{Module, TypeRef};
pub use compilation::{
    CompilationContext, CompilationInput, CompilationMode, CompilationOptions, SdkCheckProgress,
    check_input, check_input_with_sdk_observer, check_input_with_sdk_progress,
    check_input_with_sources, check_sdk_for_publication,
};
pub use constants::{IntegerConstant, evaluate_module_constants};
pub use diagnostic::{Applicability, Diagnostic, DiagnosticCode, Severity, Suggestion};
pub use documentation::{
    SourceDeclarationDocumentation, SourceMemberDocumentation, source_documentation,
};
pub use editor_index::{
    EditorHover, EditorHoverIndex, EditorIndex, EditorReference, EditorSymbol, build_editor_index,
    build_hover_index,
};
pub use fallback::FallbackConstant;
pub use formatter::format_source;
pub use ir::{
    BasicBlock, BlockId, CallbackArgumentPlan, ConstantValue, ErrorEdge, FrameProofs, IrFunction,
    IrModule, NativeCallId, NativeEntryDomain, Operation, OperationKind, PollReason, ReservationId,
    ScopeInfo, StackMap, StackRoot, Terminator, TypedValue, UnwindPlan, ValueId, VirtualOptions,
    dead_local_roots, dead_temporary_roots, fresh_return_consuming_awaits,
    proven_data_owner_operations, proven_frame_memberships, proven_frame_plans, proven_frame_roots,
    verify_module, virtual_bytes_options, virtual_options,
};
pub use manifest::{
    ArchiveDependency, Dependency, DependencySource, Manifest, ManifestError,
    NATIVE_ARTIFACT_DIRECTORY, NativeArtifacts, NativeManifest, PackageExports, PackageKind,
    canonicalize_native_inputs, find_manifest, load_manifest, load_manifest_text,
    set_archive_dependency, valid_archive_locator, valid_package_name,
};
pub use modules_lock::{ArchivePin, ArchiveReceipt, ModulesLock};
pub use native_interface::{
    SourceAbiType, SourceNativeSignature, source_native_signatures, validate_native_declarations,
};
pub use package::{
    ResolvedSdkPackage, ResolvedSourceImport, ResolvedSourceModule, SdkFrontendCache,
    SourceNativeInterface, SourceSdkInterface, load_manifest_with_sources, load_resolved_manifest,
    refresh_modules_lock, resolve_installed_graph,
};
pub use package_graph::{
    PackageId, PackageLocation, PackageProvider, PackageSource, ResolvedGraph, ResolvedPackage,
    resolve_package_graph,
};
pub use package_metadata::{NativeImport, canonical_import_key, fnv1a64};
pub use package_templates::SourceTemplateSchema;
pub use package_tests::{
    PackageTestCase, PackageTestOptions, check_package_test_file, check_package_tests,
    test_file_path, test_source_root,
};
pub use scalar::AbiScalar;
pub use sema::{
    CheckedFunction, CheckedModule, CompilerOptions, ExternalType, FunctionFacts,
    FunctionReferenceType, NativeCallClass, NativeFunction, SourceTypeSchema, StaticHandlerType,
    SupplantCall, Type, check_module, check_module_with_options,
};
pub use source::{FileId, SourceFile, SourceRange, Utf16Position};
pub use source_locations::SourceCoordinates;
pub use source_provider::{
    DiskSourceEvidence, FrontendProgress, SourceCache, SourceFreshness, SourceSnapshot,
};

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

/// Parse syntax independently of semantic/backend support, retaining original byte spans.
pub fn parse_source(file: &SourceFile) -> Result<Module, Vec<Diagnostic>> {
    parser::parse(file.id(), &lexer::lex(file)?)
}

/// Compile one source file. An artifact is never returned alongside an error.
pub fn compile_source(file: &SourceFile) -> Result<FrontendArtifact, Vec<Diagnostic>> {
    compile_source_with_options(file, &CompilerOptions::default())
}

/// Compile with generated-binding metadata. Application source cannot create these options.
pub fn compile_source_with_options(
    file: &SourceFile,
    options: &CompilerOptions,
) -> Result<FrontendArtifact, Vec<Diagnostic>> {
    let tokens = lexer::lex(file)?;
    let syntax = parser::parse(file.id(), &tokens)?;
    let checked = check_module_with_options(&syntax, options)?;
    let mut ir = ir::lower(&checked);
    ir.source_files
        .insert(file.id().0, file.path().display().to_string());
    ir.embed_source_locations([file]);
    verify_module(&ir)?;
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
pub fn check_package(
    start: &std::path::Path,
) -> Result<(Manifest, FrontendArtifact), Vec<Diagnostic>> {
    package::check(start)
}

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
pub fn check_package_with_sources(
    start: &std::path::Path,
    sources: &mut SourceSnapshot<'_>,
) -> Result<(Manifest, FrontendArtifact), Vec<Diagnostic>> {
    package::check_with_sources(start, sources)
}
