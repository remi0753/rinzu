//! Resolve imports and rewrite source names to their checked identities.
pub(crate) mod linkage;

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::{
    Arguments, Block, Declaration, Expression, ExpressionKind, Module, NativeMember, Statement,
    StatementKind, TypeRef, TypeRefKind,
};
use crate::{Diagnostic, DiagnosticCode, SourceRange};

pub(crate) fn builtin_symbols() -> HashMap<String, HashMap<String, String>> {
    let mut modules: HashMap<_, _> = [
        ("rinzu.list", crate::collections::LIST_SYMBOLS),
        ("rinzu.map", crate::collections::MAP_SYMBOLS),
        ("rinzu.stdio", crate::stdio::FUNCTIONS.as_slice()),
        (
            "rinzu.timer",
            crate::runtime_library::TIMER_FUNCTIONS.as_slice(),
        ),
    ]
    .into_iter()
    .map(|(module, functions)| {
        (
            module.to_owned(),
            functions
                .iter()
                .map(|name| (name.to_string(), format!("{module}::{name}")))
                .collect(),
        )
    })
    .collect();
    for (module, members) in crate::core::PUBLIC_MODULES {
        modules.insert(
            (*module).to_owned(),
            members
                .iter()
                .map(|(public, id)| (public.to_string(), format!("rinzu.core::{id}")))
                .collect(),
        );
    }
    modules
}

/// The in-memory checker can resolve builtin imports without a source graph.
pub(crate) fn link_builtin_imports(module: &mut Module) -> Result<(), Vec<Diagnostic>> {
    if module.imports.is_empty() {
        return Ok(());
    }
    validate_import_aliases(module)?;
    let builtins = builtin_symbols();
    let mut imports = BTreeMap::new();
    for (index, import) in module.imports.iter().enumerate() {
        let name = import.path.join(".");
        if import.file.is_none() && builtins.contains_key(&name) {
            bind_import(&mut imports, module, index, name)?;
        }
    }
    if imports.is_empty() {
        return Ok(());
    }
    let mut names = HashMap::from([(
        String::new(),
        module_declarations(module)
            .map(|(name, _)| name.to_owned())
            .collect(),
    )]);
    let mut aliases = HashMap::new();
    for (target, symbols) in builtins {
        names.insert(target.clone(), symbols.keys().cloned().collect());
        aliases.extend(
            symbols
                .into_iter()
                .map(|(name, id)| ((target.clone(), name), id)),
        );
    }
    let context = RewriteContext {
        module: "",
        entry: "",
        imports: &imports,
        names: &names,
        aliases: &aliases,
        namespace: "",
        #[cfg(feature = "host")]
        package: None,
    };
    for declaration in &mut module.declarations {
        rewrite_declaration(declaration, &context);
    }
    for block in &mut module.native_blocks {
        rewrite_native_block(block, &context);
    }
    for export in &mut module.exports {
        context.rewrite_symbol_path(&mut export.path);
    }
    Ok(())
}

pub(crate) fn bind_import(
    bindings: &mut BTreeMap<String, String>,
    syntax: &Module,
    index: usize,
    target: String,
) -> Result<(), Vec<Diagnostic>> {
    let import = &syntax.imports[index];
    let qualifier = import.qualifier().join(".");
    if let Some(previous) = bindings.insert(qualifier.clone(), target.clone())
        && previous != target
    {
        let earlier = syntax.imports[..index]
            .iter()
            .find(|earlier| earlier.qualifier() == import.qualifier())
            .expect("previous qualifier binding");
        return Err(vec![
            Diagnostic::error(
                DiagnosticCode::InvalidModulePath,
                import.alias_range().unwrap_or(import.range),
                format!("conflicting import alias `{qualifier}`"),
                "use a different alias for each target",
            )
            .with_secondary(
                earlier.alias_range().unwrap_or(earlier.range),
                "previous binding",
            ),
        ]);
    }
    Ok(())
}

pub(crate) fn module_declarations(syntax: &Module) -> impl Iterator<Item = (&str, SourceRange)> {
    syntax
        .declarations
        .iter()
        .map(|declaration| (declaration.name(), declaration.range()))
        .chain(syntax.native_blocks.iter().flat_map(|block| {
            block.members.iter().map(|member| match member {
                NativeMember::Opaque { name, range } => (name.as_str(), *range),
                NativeMember::Record(record) => (record.name.as_str(), record.range),
                NativeMember::Function(function) => (function.name.as_str(), function.range),
            })
        }))
}

pub(crate) fn validate_import_aliases(syntax: &Module) -> Result<(), Vec<Diagnostic>> {
    for (index, import) in syntax.imports.iter().enumerate() {
        let alias = import.alias_range();
        let root = import.qualifier().first().map(String::as_str);
        for earlier in &syntax.imports[..index] {
            let earlier_alias = earlier.alias_range();
            if alias.is_some() != earlier_alias.is_some()
                && root == earlier.qualifier().first().map(String::as_str)
            {
                return Err(vec![
                    Diagnostic::error(
                        DiagnosticCode::InvalidModulePath,
                        alias.unwrap_or(import.range),
                        "import alias conflicts with a dotted import root",
                        "choose a distinct alias",
                    )
                    .with_secondary(earlier_alias.unwrap_or(earlier.range), "previous import"),
                ]);
            }
        }
        if let Some(alias) = alias
            && let Some((_, range)) =
                module_declarations(syntax).find(|(name, _)| name.split('.').next() == root)
        {
            return Err(vec![
                Diagnostic::error(
                    DiagnosticCode::InvalidModulePath,
                    range,
                    format!(
                        "declaration conflicts with import alias `{}`",
                        import.qualifier()[0]
                    ),
                    "rename the declaration or alias",
                )
                .with_secondary(alias, "import alias"),
            ]);
        }
    }
    Ok(())
}

pub(crate) struct RewriteContext<'a> {
    pub(crate) module: &'a str,
    pub(crate) entry: &'a str,
    pub(crate) imports: &'a BTreeMap<String, String>,
    pub(crate) names: &'a HashMap<String, HashSet<String>>,
    pub(crate) aliases: &'a HashMap<(String, String), String>,
    pub(crate) namespace: &'a str,
    #[cfg(feature = "host")]
    pub(crate) package: Option<&'a str>,
}

impl RewriteContext<'_> {
    pub(crate) fn internal(&self, module: &str, symbol: &str) -> String {
        let local = if module == self.entry {
            symbol.to_owned()
        } else {
            format!("{module}::{symbol}")
        };
        if self.namespace.is_empty() {
            local
        } else {
            format!("{}::{local}", self.namespace)
        }
    }

    fn local_symbol(&self, symbol: &str) -> Option<String> {
        self.names
            .get(self.module)
            .is_some_and(|names| names.contains(symbol))
            .then(|| self.symbol_identity(self.module, symbol))
    }

    fn symbol_identity(&self, module: &str, symbol: &str) -> String {
        self.aliases
            .get(&(module.to_owned(), symbol.to_owned()))
            .cloned()
            .unwrap_or_else(|| self.internal(module, symbol))
    }

    fn qualified_symbol(&self, path: &[String]) -> Option<(String, usize)> {
        for (qualifier, module) in self.imports.iter().rev() {
            let module_segments: Vec<_> = qualifier.split('.').collect();
            if path.len() <= module_segments.len()
                || !path
                    .iter()
                    .zip(&module_segments)
                    .all(|(left, right)| left == right)
            {
                continue;
            }
            let symbol_index = module_segments.len();
            let qualified = path[symbol_index..].join(".");
            if self
                .names
                .get(module)
                .is_some_and(|names| names.contains(&qualified))
                && (module == self.module
                    || self
                        .aliases
                        .contains_key(&(module.clone(), qualified.clone())))
            {
                return Some((self.symbol_identity(module, &qualified), path.len()));
            }
            if module == "rinzu.core"
                && symbol_index + 1 == path.len()
                && let Some(id) = crate::core::legacy_core_member(&qualified)
            {
                return Some((id, path.len()));
            }
            let symbol = &path[symbol_index];
            if self
                .names
                .get(module)
                .is_some_and(|names| names.contains(symbol))
                && (module == self.module
                    || self.aliases.contains_key(&(module.clone(), symbol.clone())))
            {
                return Some((self.symbol_identity(module, symbol), symbol_index + 1));
            }
        }
        None
    }

    pub(crate) fn rewrite_symbol_path(&self, path: &mut Vec<String>) {
        if let Some(internal) = self.local_symbol(&path.join(".")) {
            *path = vec![internal];
            return;
        }
        if let Some(first) = path.first().cloned()
            && let Some(internal) = self.local_symbol(&first)
        {
            path[0] = internal;
            return;
        }
        if let Some((internal, consumed)) = self.qualified_symbol(path) {
            let mut rewritten = vec![internal];
            rewritten.extend(path.drain(consumed..));
            *path = rewritten;
            #[cfg(feature = "host")]
            return;
        }
        #[cfg(feature = "host")]
        self.rewrite_sdk_private_symbol(path);
    }

    #[cfg(feature = "host")]
    fn rewrite_sdk_private_symbol(&self, path: &mut [String]) {
        if self.package == Some("rinzu.io") && path == ["readResourceSize"] {
            path[0] = "$io::readResourceSize".into();
        } else if self.package == Some("rinzu.process") && path == ["setProcessExitStatus"] {
            path[0] = "$process::setExitStatus".into();
        } else if self.package == Some("rinzu.process") && path == ["argumentSnapshot"] {
            path[0] = crate::DataOperation::ProcessArguments.name().into();
        } else if self.package == Some("rinzu.json")
            && path.len() == 1
            && let Some(name) = crate::json::private_operation(&path[0])
        {
            path[0] = name.into();
        }
    }
}

pub(crate) fn rewrite_native_block(
    block: &mut crate::ast::NativeBlock,
    context: &RewriteContext<'_>,
) {
    for member in &mut block.members {
        match member {
            NativeMember::Opaque { name, .. } => *name = context.internal(context.module, name),
            NativeMember::Record(record) => {
                for field in &mut record.fields {
                    rewrite_type(&mut field.ty, context, &HashSet::new());
                }
                record.name = context.internal(context.module, &record.name);
            }
            NativeMember::Function(function) => {
                let locals = function.parameters.iter().map(|p| p.name.clone()).collect();
                for parameter in &mut function.parameters {
                    rewrite_type(&mut parameter.ty, context, &locals);
                }
                rewrite_type(&mut function.result, context, &locals);
                function.name = context.internal(context.module, &function.name);
            }
        }
    }
}

pub(crate) fn rewrite_declaration(declaration: &mut Declaration, context: &RewriteContext<'_>) {
    let type_parameters = match declaration {
        Declaration::Interface(i) => &mut i.type_parameters,
        Declaration::Function(f) => &mut f.type_parameters,
        Declaration::Record(r) => &mut r.type_parameters,
        Declaration::Enum(e) => &mut e.type_parameters,
        Declaration::Error(e) => &mut e.type_parameters,
        Declaration::TypeAlias(a) => &mut a.type_parameters,
        Declaration::Constant(_) => &mut Vec::new(),
    };
    let locals = type_parameters.iter().map(|p| p.name.clone()).collect();
    for p in type_parameters {
        for ty in &mut p.interfaces {
            rewrite_type(ty, context, &locals);
        }
    }
    match declaration {
        Declaration::Interface(interface) => {
            let mut locals: HashSet<_> = interface
                .type_parameters
                .iter()
                .map(|p| p.name.clone())
                .collect();
            locals.insert("Self".into());
            for method in &mut interface.methods {
                for p in &mut method.parameters {
                    rewrite_type(&mut p.ty, context, &locals);
                }
                rewrite_type(&mut method.result, context, &locals);
                if let Some(contract) = &mut method.error_contract {
                    for ty in &mut contract.types {
                        rewrite_type(ty, context, &locals);
                    }
                }
            }
            interface.name = context.internal(context.module, &interface.name);
        }
        Declaration::Error(error) => {
            let parameters = error
                .type_parameters
                .iter()
                .map(|parameter| parameter.name.clone())
                .collect();
            if let Some(payload) = &mut error.payload {
                rewrite_type(&mut payload.ty, context, &parameters);
            }
            error.name = context.internal(context.module, &error.name);
        }
        Declaration::TypeAlias(alias) => {
            let locals = alias
                .type_parameters
                .iter()
                .map(|p| p.name.clone())
                .collect();
            rewrite_type(&mut alias.ty, context, &locals);
            alias.name = context.internal(context.module, &alias.name);
        }
        Declaration::Function(function) => {
            if let Some(owner) = &mut function.lexical_owner {
                *owner = context.internal(context.module, owner);
            }
            let locals: HashSet<_> = function
                .parameters
                .iter()
                .map(|p| p.name.clone())
                .chain(function.type_parameters.iter().map(|p| p.name.clone()))
                .collect();
            for parameter in &mut function.parameters {
                rewrite_type(&mut parameter.ty, context, &locals);
            }
            rewrite_type(&mut function.result, context, &locals);
            if let Some(contract) = &mut function.error_contract {
                for ty in &mut contract.types {
                    rewrite_type(ty, context, &locals);
                }
            }
            rewrite_block(&mut function.body, context, &locals);
            if let Some(fallback) = &mut function.fallback {
                rewrite_expression(fallback, context, &HashSet::new());
            }
            function.name = context.internal(context.module, &function.name);
        }
        Declaration::Constant(constant) => {
            if let Some(annotation) = &mut constant.annotation {
                rewrite_type(annotation, context, &HashSet::new());
            }
            rewrite_expression(&mut constant.initializer, context, &HashSet::new());
            constant.name = context.internal(context.module, &constant.name);
        }
        Declaration::Record(record) => {
            let parameters = record
                .type_parameters
                .iter()
                .map(|p| p.name.clone())
                .collect();
            for field in &mut record.fields {
                rewrite_type(&mut field.ty, context, &parameters);
            }
            for ty in &mut record.interfaces {
                rewrite_type(ty, context, &parameters);
            }
            record.name = context.internal(context.module, &record.name);
        }
        Declaration::Enum(enum_decl) => {
            let parameters = enum_decl
                .type_parameters
                .iter()
                .map(|p| p.name.clone())
                .collect();
            for variant in &mut enum_decl.variants {
                for field in &mut variant.fields {
                    rewrite_type(&mut field.ty, context, &parameters);
                }
            }
            for ty in &mut enum_decl.interfaces {
                rewrite_type(ty, context, &parameters);
            }
            enum_decl.name = context.internal(context.module, &enum_decl.name);
        }
    }
}
fn rewrite_type(ty: &mut TypeRef, context: &RewriteContext<'_>, locals: &HashSet<String>) {
    match &mut ty.kind {
        TypeRefKind::Record(fields) => {
            for field in fields {
                rewrite_type(&mut field.ty, context, locals);
            }
        }
        TypeRefKind::Named(path) => {
            if !path.first().is_some_and(|name| locals.contains(name)) {
                context.rewrite_symbol_path(path);
            }
        }
        TypeRefKind::Generic { path, arguments } => {
            context.rewrite_symbol_path(path);
            for argument in arguments {
                rewrite_type(argument, context, locals);
            }
        }
        TypeRefKind::Bytes(length) => rewrite_expression(length, context, locals),
        TypeRefKind::ConcreteBytes(_) => {}
        TypeRefKind::Function {
            parameters,
            result,
            error_contract,
            ..
        } => {
            for parameter in parameters {
                rewrite_type(parameter, context, locals);
            }
            rewrite_type(result, context, locals);
            if let Some(contract) = error_contract {
                for ty in &mut contract.types {
                    rewrite_type(ty, context, locals);
                }
            }
        }
        TypeRefKind::List(element) | TypeRefKind::Future(element) => {
            rewrite_type(element, context, locals)
        }
        TypeRefKind::Map(key, value) => {
            rewrite_type(key, context, locals);
            rewrite_type(value, context, locals);
        }
    }
}
fn rewrite_block(block: &mut Block, context: &RewriteContext<'_>, outer: &HashSet<String>) {
    let mut locals = outer.clone();
    for statement in &mut block.statements {
        rewrite_statement(statement, context, &mut locals);
    }
}
fn rewrite_statement(
    statement: &mut Statement,
    context: &RewriteContext<'_>,
    locals: &mut HashSet<String>,
) {
    match &mut statement.kind {
        StatementKind::Block(block) => rewrite_block(block, context, locals),
        StatementKind::Local {
            name,
            annotation,
            initializer,
            ..
        } => {
            if let Some(annotation) = annotation {
                rewrite_type(annotation, context, locals);
            }
            rewrite_expression(initializer, context, locals);
            locals.insert(name.clone());
        }
        StatementKind::FieldAssign { base, value, .. } => {
            rewrite_expression(base, context, locals);
            rewrite_expression(value, context, locals);
        }
        StatementKind::Assign { value, .. }
        | StatementKind::Expression(value)
        | StatementKind::Throw(value) => rewrite_expression(value, context, locals),
        StatementKind::Return(value) => {
            if let Some(value) = value {
                rewrite_expression(value, context, locals);
            }
        }
        StatementKind::If {
            condition,
            then_block,
            else_branch,
        } => {
            rewrite_expression(condition, context, locals);
            rewrite_block(then_block, context, locals);
            if let Some(branch) = else_branch {
                rewrite_statement(branch, context, &mut locals.clone());
            }
        }
        StatementKind::While { condition, body } => {
            rewrite_expression(condition, context, locals);
            rewrite_block(body, context, locals);
        }
        StatementKind::For {
            binding,
            iterable,
            body,
            ..
        } => {
            rewrite_expression(iterable, context, locals);
            let mut bindings = locals.clone();
            bindings.insert(binding.clone());
            rewrite_block(body, context, &bindings);
        }
        StatementKind::Switch { value, cases } => {
            rewrite_expression(value, context, locals);
            for case in cases {
                context.rewrite_symbol_path(&mut case.path);
                let mut bindings = locals.clone();
                bindings.extend(case.bindings.iter().cloned());
                rewrite_block(&mut case.body, context, &bindings);
            }
        }
        StatementKind::TryErrors {
            body,
            handlers,
            cleanup,
            ..
        } => {
            rewrite_block(body, context, locals);
            for handler in handlers {
                if let crate::ast::CatchPattern::List { elements, .. } = &mut handler.pattern {
                    for element in elements {
                        rewrite_type(&mut element.ty, context, locals);
                    }
                }
                let mut bindings = locals.clone();
                bindings.extend(
                    handler
                        .pattern
                        .bindings()
                        .map(|binding| binding.name.clone()),
                );
                rewrite_block(&mut handler.body, context, &bindings);
            }
            if let Some(cleanup) = cleanup {
                rewrite_block(cleanup, context, locals);
            }
        }
        StatementKind::TryAll {
            body,
            handler,
            cleanup,
        } => {
            rewrite_block(body, context, locals);
            if let Some(h) = handler {
                let mut names = locals.clone();
                names.insert(h.binding.clone());
                rewrite_block(&mut h.body, context, &names);
            }
            if let Some(c) = cleanup {
                rewrite_block(c, context, locals);
            }
        }
        StatementKind::TryCatch {
            body,
            binding,
            handler,
            cleanup,
            ..
        } => {
            rewrite_block(body, context, locals);
            let mut bindings = locals.clone();
            bindings.insert(binding.clone());
            rewrite_block(handler, context, &bindings);
            if let Some(cleanup) = cleanup {
                rewrite_block(cleanup, context, locals);
            }
        }
        StatementKind::TryFinally { body, cleanup }
        | StatementKind::TaskScope { body, cleanup } => {
            rewrite_block(body, context, locals);
            rewrite_block(cleanup, context, locals);
        }
        StatementKind::Rethrow { .. } | StatementKind::Break | StatementKind::Continue => {}
    }
}
fn rewrite_value_path(
    path: &mut Vec<String>,
    context: &RewriteContext<'_>,
    locals: &HashSet<String>,
) {
    if !path.first().is_some_and(|first| locals.contains(first)) {
        context.rewrite_symbol_path(path);
    }
}
fn rewrite_expression(
    expression: &mut Expression,
    context: &RewriteContext<'_>,
    locals: &HashSet<String>,
) {
    match &mut expression.kind {
        ExpressionKind::Function(f) => {
            let mut local = locals.clone();
            for p in &f.parameters {
                local.insert(p.name.clone());
            }
            for p in &mut f.parameters {
                rewrite_type(&mut p.ty, context, &local);
            }
            rewrite_type(&mut f.result, context, &local);
            if let Some(contract) = &mut f.error_contract {
                for ty in &mut contract.types {
                    rewrite_type(ty, context, &local);
                }
            }
            rewrite_block(&mut f.body, context, &local);
            if let Some(e) = &mut f.fallback {
                rewrite_expression(e, context, &local);
            }
        }
        ExpressionKind::Record(fields) => {
            for field in fields {
                if let Some(t) = &mut field.annotation {
                    rewrite_type(t, context, locals);
                }
                rewrite_expression(&mut field.value, context, locals);
            }
        }
        ExpressionKind::GenericCall {
            target,
            type_arguments,
            member_type_arguments,
            arguments,
            ..
        } => {
            rewrite_value_path(target, context, locals);
            for argument in type_arguments.iter_mut().chain(member_type_arguments) {
                rewrite_type(argument, context, locals);
            }
            rewrite_arguments(arguments, context, locals);
        }
        ExpressionKind::GenericReference {
            target,
            type_arguments,
            member_type_arguments,
            ..
        } => {
            rewrite_value_path(target, context, locals);
            for argument in type_arguments.iter_mut().chain(member_type_arguments) {
                rewrite_type(argument, context, locals);
            }
        }
        ExpressionKind::Bind {
            target,
            type_arguments,
            arguments,
        } => {
            rewrite_value_path(target, context, locals);
            for argument in type_arguments {
                rewrite_type(argument, context, locals);
            }
            rewrite_arguments(arguments, context, locals);
        }
        ExpressionKind::Name(path) => rewrite_value_path(path, context, locals),
        ExpressionKind::Call { target, arguments }
        | ExpressionKind::Spawn { target, arguments } => {
            rewrite_value_path(target, context, locals);
            rewrite_arguments(arguments, context, locals);
        }
        ExpressionKind::List(values) | ExpressionKind::FormatString(values) => {
            for value in values {
                rewrite_expression(value, context, locals);
            }
        }
        ExpressionKind::RecordUpdate { base, fields } => {
            rewrite_expression(base, context, locals);
            for (_, value, _) in fields {
                rewrite_expression(value, context, locals);
            }
        }
        ExpressionKind::Map(entries) => {
            for (key, value) in entries {
                rewrite_expression(key, context, locals);
                rewrite_expression(value, context, locals);
            }
        }
        ExpressionKind::Unary { operand, .. } | ExpressionKind::Await(operand) => {
            rewrite_expression(operand, context, locals)
        }
        ExpressionKind::Binary { left, right, .. } => {
            rewrite_expression(left, context, locals);
            rewrite_expression(right, context, locals);
        }
        ExpressionKind::Is { value, ty } => {
            rewrite_expression(value, context, locals);
            rewrite_type(ty, context, locals);
        }
        ExpressionKind::Literal(_) | ExpressionKind::Unit => {}
    }
}
fn rewrite_arguments(
    arguments: &mut Arguments,
    context: &RewriteContext<'_>,
    locals: &HashSet<String>,
) {
    match arguments {
        Arguments::Positional(values) => {
            for value in values {
                rewrite_expression(value, context, locals);
            }
        }
        Arguments::Named(values) => {
            for (_, value, _) in values {
                rewrite_expression(value, context, locals);
            }
        }
    }
}
