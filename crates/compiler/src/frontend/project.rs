use super::{check_and_lower, parse_source};
use crate::imports::{bind_import, builtin_symbols, linkage, validate_import_aliases};
use crate::{
    CompilerOptions, Diagnostic, DiagnosticCode, FileId, IrModule, Module, SourceFile, SourceRange,
};
use std::collections::{BTreeMap, HashMap, HashSet};

struct Loaded<'a> {
    file: &'a SourceFile,
    name: String,
    qualifiers: BTreeMap<String, String>,
    syntax: Module,
}

enum Visit<'a> {
    Enter(&'a SourceFile, SourceRange),
    Leave(FileId),
}

/// Compile a project in a virtual directory. Source paths are unique relative POSIX paths.
/// The directory contains only the supplied source files and the selected builtin modules.
pub fn compile_project(
    entry: &str,
    files: &[SourceFile],
    builtins: &[&str],
) -> Result<IrModule, Vec<Diagnostic>> {
    compile(entry, files, builtins, false).map(|(_, ir)| ir)
}

/// Compile a virtual project for an embedder that links its checked native declarations.
#[cfg(feature = "native-wasm")]
pub fn compile_project_with_native(
    entry: &str,
    files: &[SourceFile],
    builtins: &[&str],
) -> Result<(Module, IrModule), Vec<Diagnostic>> {
    compile(entry, files, builtins, true)
}

fn compile(
    entry: &str,
    files: &[SourceFile],
    builtins: &[&str],
    allow_native: bool,
) -> Result<(Module, IrModule), Vec<Diagnostic>> {
    let mut sources = HashMap::new();
    let mut ids = HashSet::new();
    for file in files {
        let path = file.path().to_str().filter(|path| valid_path(path));
        let range = SourceRange::empty(file.id(), 0);
        let Some(path) = path else {
            return Err(path_error(
                range,
                "expected a relative path ending in .rinzu",
            ));
        };
        if !ids.insert(file.id()) || sources.insert(path, file).is_some() {
            return Err(path_error(range, format!("duplicate source file `{path}`")));
        }
    }
    let entry_file = sources.get(entry).copied().ok_or_else(|| {
        path_error(
            SourceRange::empty(FileId::MANIFEST, 0),
            format!("entry file `{entry}` was not supplied"),
        )
    })?;
    let external: HashMap<_, _> = builtin_symbols()
        .into_iter()
        .filter(|(name, _)| builtins.contains(&name.as_str()))
        .collect();
    let loaded = load(entry_file, entry, &sources, &external, allow_native)?;
    let entry = module_name(entry_file);
    let references: Vec<_> = loaded
        .iter()
        .map(|module| linkage::ModuleRef {
            name: &module.name,
            qualifiers: &module.qualifiers,
            syntax: &module.syntax,
        })
        .collect();
    let links = linkage::resolve_exports(&entry, &references, "", &external)?;
    let sources: Vec<_> = loaded.iter().map(|module| module.file).collect();
    let syntax = linkage::merge(
        &entry,
        loaded
            .into_iter()
            .map(|module| (module.name, module.qualifiers, module.syntax)),
        "",
        links,
        #[cfg(feature = "host")]
        None,
    )?;
    let (_, ir) = check_and_lower(sources, &syntax, &CompilerOptions::default())?;
    Ok((syntax, ir))
}

fn load<'a>(
    entry: &'a SourceFile,
    entry_path: &str,
    sources: &HashMap<&str, &'a SourceFile>,
    external: &HashMap<String, HashMap<String, String>>,
    allow_native: bool,
) -> Result<Vec<Loaded<'a>>, Vec<Diagnostic>> {
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut loaded = Vec::new();
    let mut pending = vec![Visit::Enter(entry, SourceRange::empty(entry.id(), 0))];
    while let Some(visit) = pending.pop() {
        let (file, range) = match visit {
            Visit::Leave(id) => {
                active.remove(&id);
                done.insert(id);
                continue;
            }
            Visit::Enter(file, range) if !done.contains(&file.id()) => (file, range),
            Visit::Enter(..) => continue,
        };
        let path = file.path().to_str().expect("validated source path");
        if !active.insert(file.id()) {
            return Err(vec![Diagnostic::error(
                DiagnosticCode::ImportCycle,
                range,
                format!("import cycle through `{path}`"),
                "remove a circular import",
            )]);
        }
        let syntax = parse_source(file)?;
        validate_import_aliases(&syntax)?;
        if !allow_native && let Some(native) = syntax.native_blocks.first() {
            return Err(vec![unsupported(
                native.range,
                "native declarations require a native target",
            )]);
        }
        let mut qualifiers = BTreeMap::new();
        let mut imports = Vec::new();
        for (index, import) in syntax.imports.iter().enumerate() {
            let name = import.path.join(".");
            let target = if let Some(literal) = &import.file {
                let resolved = relative_import(parent(path), &literal.path).ok_or_else(|| {
                    path_error(
                        literal.path_range,
                        "file import must stay inside the workspace",
                    )
                })?;
                let dependency = find_source(sources, &resolved, literal.path_range)?;
                imports.push(Visit::Enter(dependency, literal.path_range));
                module_name(dependency)
            } else if external.contains_key(&name) {
                name
            } else if import
                .path
                .first()
                .is_some_and(|segment| segment == "rinzu")
            {
                return Err(vec![unsupported(
                    import.range,
                    format!("module `{name}` is not available in this workspace"),
                )]);
            } else {
                let resolved = [
                    parent(entry_path),
                    &format!("{}.rinzu", import.path.join("/")),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("/");
                let dependency = find_source(sources, &resolved, import.range)?;
                imports.push(Visit::Enter(dependency, import.range));
                module_name(dependency)
            };
            bind_import(&mut qualifiers, &syntax, index, target)?;
        }
        pending.push(Visit::Leave(file.id()));
        pending.extend(imports.into_iter().rev());
        loaded.push(Loaded {
            file,
            name: module_name(file),
            qualifiers,
            syntax,
        });
    }
    Ok(loaded)
}

fn module_name(file: &SourceFile) -> String {
    format!("__file_{}", file.id().0)
}

fn find_source<'a>(
    sources: &HashMap<&str, &'a SourceFile>,
    path: &str,
    range: SourceRange,
) -> Result<&'a SourceFile, Vec<Diagnostic>> {
    sources
        .get(path)
        .copied()
        .ok_or_else(|| path_error(range, format!("source file `{path}` was not supplied")))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn valid_path(path: &str) -> bool {
    !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && path
            .rsplit('/')
            .next()
            .and_then(|part| part.strip_suffix(".rinzu"))
            .is_some_and(|stem| !stem.is_empty())
}

fn relative_import(directory: &str, path: &str) -> Option<String> {
    let mut parts: Vec<_> = if path.starts_with('/') || directory.is_empty() {
        Vec::new()
    } else {
        directory.split('/').collect()
    };
    for segment in path.split('/') {
        match segment {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(segment),
        }
    }
    let normalized = parts.join("/");
    valid_path(&normalized).then_some(normalized)
}

fn path_error(range: SourceRange, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::error(
        DiagnosticCode::InvalidModulePath,
        range,
        message,
        "use paths to Rinzu files in the workspace",
    )]
}

fn unsupported(range: SourceRange, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::UnsupportedLanguageFeature,
        range,
        message,
        "use a portable builtin module or another source file in the workspace",
    )
}
