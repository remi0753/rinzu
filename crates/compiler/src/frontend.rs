//! Compile source held entirely in memory.
mod project;

pub use project::compile_project;
#[cfg(feature = "native-wasm")]
pub use project::compile_project_with_native;

use crate::{
    CheckedModule, CompilerOptions, Diagnostic, IrModule, Module, SourceFile,
    check_module_with_options, ir, lexer, parser, verify_module,
};

/// Parse syntax independently of semantic/backend support, retaining original byte spans.
pub fn parse_source(file: &SourceFile) -> Result<Module, Vec<Diagnostic>> {
    parser::parse(file.id(), &lexer::lex(file)?)
}

/// Check and lower the result of parsing this source file to verified typed IR.
pub fn compile_ir(file: &SourceFile, syntax: &Module) -> Result<IrModule, Vec<Diagnostic>> {
    let (_, ir) = check_and_lower([file], syntax, &CompilerOptions::default())?;
    Ok(ir)
}

pub(crate) fn check_and_lower<'a>(
    files: impl IntoIterator<Item = &'a SourceFile>,
    syntax: &Module,
    options: &CompilerOptions,
) -> Result<(CheckedModule, IrModule), Vec<Diagnostic>> {
    let checked = check_module_with_options(syntax, options)?;
    let mut ir = ir::lower(&checked);
    let files: Vec<_> = files.into_iter().collect();
    ir.source_files.extend(
        files
            .iter()
            .map(|file| (file.id().0, file.path().display().to_string())),
    );
    ir.embed_source_locations(files);
    verify_module(&ir)?;
    Ok((checked, ir))
}
