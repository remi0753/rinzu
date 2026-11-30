//! Link a resolved source graph without accessing its host filesystem.
use super::{RewriteContext, module_declarations, rewrite_declaration, rewrite_native_block};
use crate::ast::{Declaration, Export, Module};
use crate::{Diagnostic, DiagnosticCode, FileId, SourceRange};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) struct ModuleRef<'a> {
    pub(crate) name: &'a str,
    pub(crate) qualifiers: &'a BTreeMap<String, String>,
    pub(crate) syntax: &'a Module,
}

type MethodExports = HashMap<String, BTreeMap<String, (String, SourceRange)>>;

pub(crate) struct Links {
    names: HashMap<String, HashSet<String>>,
    pub(crate) aliases: HashMap<(String, String), String>,
    implicit_exports: MethodExports,
}

pub(crate) fn resolve_exports(
    entry: &str,
    modules: &[ModuleRef<'_>],
    namespace: &str,
    external: &HashMap<String, HashMap<String, String>>,
) -> Result<Links, Vec<Diagnostic>> {
    let mut names: HashMap<_, _> = modules
        .iter()
        .map(|module| {
            (
                module.name.to_owned(),
                module_declarations(module.syntax)
                    .map(|(name, _)| name.to_owned())
                    .collect::<HashSet<_>>(),
            )
        })
        .collect();
    let mut aliases: HashMap<_, _> = external
        .iter()
        .flat_map(|(module, symbols)| {
            symbols
                .iter()
                .map(move |(name, target)| ((module.clone(), name.clone()), target.clone()))
        })
        .collect();
    for (module, symbols) in external {
        if names.contains_key(module) {
            return Err(vec![Diagnostic::error(
                DiagnosticCode::PackageIo,
                SourceRange::empty(FileId::MANIFEST, 0),
                format!("ambiguous local and dependency module `{module}`"),
                "rename the local module",
            )]);
        }
        names.insert(module.clone(), symbols.keys().cloned().collect());
    }
    let mut methods: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    let mut all_methods = HashSet::new();
    for module in modules {
        let context = RewriteContext {
            module: module.name,
            entry,
            imports: module.qualifiers,
            names: &names,
            aliases: &aliases,
            namespace,
            #[cfg(feature = "host")]
            package: None,
        };
        for (owner, members) in crate::methods::public_methods(module.syntax) {
            methods
                .entry(context.internal(module.name, &owner))
                .or_default()
                .extend(
                    members
                        .iter()
                        .map(|name| context.internal(module.name, name)),
                );
        }
        for declaration in &module.syntax.declarations {
            if let Declaration::Function(function) = declaration
                && crate::methods::parts(&function.name).is_some()
            {
                all_methods.insert(context.internal(module.name, &function.name));
            }
        }
    }
    for target in external.values().flat_map(|symbols| symbols.values()) {
        if let Some((owner, _)) = crate::methods::parts(target) {
            methods
                .entry(owner.to_owned())
                .or_default()
                .insert(target.clone());
            all_methods.insert(target.clone());
        }
    }
    let mut implicit_exports = MethodExports::new();
    let mut pending: Vec<_> = modules
        .iter()
        .flat_map(|module| {
            module
                .syntax
                .exports
                .iter()
                .map(move |export| (module, export))
        })
        .collect();
    while !pending.is_empty() {
        let mut next = Vec::new();
        let before = pending.len();
        for (module, export) in pending {
            let imports = module.qualifiers;
            let context = RewriteContext {
                module: module.name,
                entry,
                imports,
                names: &names,
                aliases: &aliases,
                namespace,
                #[cfg(feature = "host")]
                package: None,
            };
            let mut path = export.path.clone();
            context.rewrite_symbol_path(&mut path);
            if !export.implicit && all_methods.contains(&path.join(".")) {
                return Err(vec![crate::methods::method_export_error(
                    &export.path.join("."),
                    export.range,
                )]);
            }
            let target = path
                .first()
                .filter(|_| path.len() == 1)
                .filter(|target| {
                    aliases.values().any(|value| value == *target)
                        || names.iter().any(|(owner, symbols)| {
                            symbols
                                .iter()
                                .any(|symbol| context.internal(owner, symbol) == **target)
                        })
                })
                .cloned();
            let Some(target) = target else {
                next.push((module, export));
                continue;
            };
            let name = crate::methods::export_name(&export.path, &target);
            let local = context.internal(module.name, &name);
            let members: Vec<_> = methods
                .get(&target)
                .into_iter()
                .flatten()
                .map(|method| {
                    let (_, member) = crate::methods::parts(method).expect("method identity");
                    let member_name = format!("{name}.{member}");
                    let local = context.internal(module.name, &member_name);
                    (member_name, method.clone(), local)
                })
                .collect();
            register_export_alias(
                module.name,
                name,
                target,
                local,
                export.range,
                &mut names,
                &mut aliases,
            )?;
            for (name, target, local) in members {
                register_export_alias(
                    module.name,
                    name.clone(),
                    target.clone(),
                    local,
                    export.range,
                    &mut names,
                    &mut aliases,
                )?;
                implicit_exports
                    .entry(module.name.to_owned())
                    .or_default()
                    .insert(name, (target, export.range));
            }
        }
        if next.len() == before {
            return Err(next
                .into_iter()
                .map(|(_, export)| {
                    Diagnostic::error(
                        DiagnosticCode::InvalidModulePath,
                        export.range,
                        format!("unresolved or cyclic export `{}`", export.path.join(".")),
                        "export an existing local or imported declaration",
                    )
                })
                .collect());
        }
        pending = next;
    }
    Ok(Links {
        names,
        aliases,
        implicit_exports,
    })
}

pub(crate) fn merge(
    entry: &str,
    modules: impl IntoIterator<Item = (String, BTreeMap<String, String>, Module)>,
    namespace: &str,
    mut links: Links,
    #[cfg(feature = "host")] package: Option<&str>,
) -> Result<Module, Vec<Diagnostic>> {
    let mut declarations = Vec::new();
    let mut native_blocks = Vec::new();
    let mut exports = Vec::new();
    let mut entry_source = None;
    for (name, imports, syntax) in modules {
        if name == entry {
            entry_source = Some((syntax.file_id, syntax.range));
        }
        let context = RewriteContext {
            module: &name,
            entry,
            imports: &imports,
            names: &links.names,
            aliases: &links.aliases,
            namespace,
            #[cfg(feature = "host")]
            package: package.filter(|_| name == entry),
        };
        for mut block in syntax.native_blocks {
            rewrite_native_block(&mut block, &context);
            native_blocks.push(block);
        }
        for mut export in syntax.exports {
            context.rewrite_symbol_path(&mut export.path);
            exports.push(export);
        }
        if let Some(members) = links.implicit_exports.remove(&name) {
            exports.extend(members.into_values().map(|(target, range)| Export {
                path: vec![target],
                implicit: true,
                range,
            }));
        }
        for mut declaration in syntax.declarations {
            rewrite_declaration(&mut declaration, &context);
            declarations.push(declaration);
        }
    }
    let (file_id, range) = entry_source.ok_or_else(|| {
        vec![Diagnostic::error(
            DiagnosticCode::PackageIo,
            SourceRange::empty(FileId::MANIFEST, 0),
            "entry module was not loaded",
            "check the entry path and its source file",
        )]
    })?;
    Ok(Module {
        file_id,
        imports: Vec::new(),
        exports,
        declarations,
        native_blocks,
        range,
    })
}

fn register_export_alias(
    module: &str,
    name: String,
    target: String,
    local: String,
    range: SourceRange,
    names: &mut HashMap<String, HashSet<String>>,
    aliases: &mut HashMap<(String, String), String>,
) -> Result<(), Vec<Diagnostic>> {
    let key = (module.to_owned(), name.clone());
    if let Some(previous) = aliases.get(&key) {
        if previous != &target {
            return Err(vec![Diagnostic::error(
                DiagnosticCode::InvalidModulePath,
                range,
                format!("conflicting exports named `{name}`"),
                "export each name from one declaration",
            )]);
        }
    } else if names
        .get(module)
        .is_some_and(|symbols| symbols.contains(&name))
        && target != local
    {
        return Err(vec![Diagnostic::error(
            DiagnosticCode::InvalidModulePath,
            range,
            format!("export `{name}` conflicts with a local declaration"),
            "rename the local declaration",
        )]);
    }
    aliases.insert(key, target);
    names
        .get_mut(module)
        .expect("exporting module")
        .insert(name);
    Ok(())
}
