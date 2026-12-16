//! Concrete frontend specialization. Templates never enter verified IR.
use crate::ast::*;
use crate::{AbiScalar, CompilerOptions, Diagnostic, DiagnosticCode, SourceRange};
use std::collections::{HashMap, HashSet};
mod inference;
mod methods;

#[derive(Clone, Debug)]
pub(crate) struct Requirement {
    pub ty: TypeRef,
    pub marker: String,
    pub range: SourceRange,
    pub instance: String,
}

// Expansion can recurse through the full specialization depth. Keep the
// diagnostic payload off those stack frames until the public entry returns.
type ExpansionResult<T> = Result<T, Box<Diagnostic>>;

pub(crate) fn expand(
    module: &Module,
    options: &CompilerOptions,
    option_shadow_modules: &HashSet<String>,
) -> Result<(Module, Vec<Requirement>), Vec<Diagnostic>> {
    Expander::new(module, options, option_shadow_modules)
        .run()
        .map_err(|error| vec![*error])
}

fn parameters(declaration: &Declaration) -> &[TypeParameter] {
    match declaration {
        Declaration::Interface(_) => &[],
        Declaration::Function(value) => &value.type_parameters,
        Declaration::Record(value) => &value.type_parameters,
        Declaration::Enum(value) => &value.type_parameters,
        Declaration::Error(value) => &value.type_parameters,
        Declaration::Constant(_) | Declaration::TypeAlias(_) => &[],
    }
}

struct Expander<'a> {
    module: Module,
    options: &'a CompilerOptions,
    option_shadow_modules: &'a HashSet<String>,
    prelude_option: bool,
    templates: HashMap<String, Declaration>,
    instances: HashMap<String, String>,
    output: Vec<Declaration>,
    requirements: Vec<Requirement>,
    depth: usize,
    next_instance: u32,
    constants: std::collections::BTreeMap<String, crate::IntegerConstant>,
    module_constants: std::collections::BTreeMap<String, crate::IntegerConstant>,
    locals: HashSet<String>,
    known: HashMap<String, Declaration>,
    type_locals: HashMap<String, TypeRef>,
    expected_result: Option<TypeRef>,
    function_name: String,
    inference_active: bool,
    instance_types: HashMap<String, (String, Vec<TypeRef>)>,
    signature_revision: usize,
    probe_builds: u64,
    type_probe: Option<inference::CachedProbe>,
}

impl<'a> Expander<'a> {
    fn new(
        module: &Module,
        options: &'a CompilerOptions,
        option_shadow_modules: &'a HashSet<String>,
    ) -> Self {
        let constants = crate::evaluate_module_constants(module).unwrap_or_default();
        let mut module = module.clone();
        // Prelude templates use ordinary enum specialization and can be shadowed by
        // module declarations. Only Option is provided by the language.
        let prelude_option = !module.declarations.iter().any(|d| d.name() == "Option");
        if prelude_option {
            let range = module.range;
            module.declarations.push(Declaration::Enum(EnumDecl {
                interfaces: Vec::new(),
                name: "Option".into(),
                type_parameters: vec![TypeParameter {
                    interfaces: Vec::new(),
                    name: "T".into(),
                    constraints: Vec::new(),
                    range,
                }],
                variants: [("None", None), ("Some", Some(("value", "T")))]
                    .into_iter()
                    .map(|(name, field)| EnumVariant {
                        name: name.to_owned(),
                        range,
                        fields: field
                            .into_iter()
                            .map(|(name, ty)| FieldDecl {
                                is_const: true,
                                is_private: false,
                                name: name.to_owned(),
                                ty: TypeRef {
                                    kind: TypeRefKind::Named(vec![ty.to_owned()]),
                                    range,
                                },
                                range,
                            })
                            .collect(),
                    })
                    .collect(),
                range,
            }));
        }
        let known = module
            .declarations
            .iter()
            .map(|d| (d.name().to_owned(), inference::probe_declaration(d)))
            .collect();
        Self {
            module,
            options,
            option_shadow_modules,
            prelude_option,
            templates: HashMap::new(),
            instances: HashMap::new(),
            output: Vec::new(),
            requirements: Vec::new(),
            depth: 0,
            next_instance: 1,
            constants: constants.clone(),
            module_constants: constants,
            locals: HashSet::new(),
            known,
            type_locals: HashMap::new(),
            expected_result: None,
            function_name: String::new(),
            inference_active: false,
            instance_types: HashMap::new(),
            signature_revision: 0,
            probe_builds: 0,
            type_probe: None,
        }
    }

    fn run(mut self) -> ExpansionResult<(Module, Vec<Requirement>)> {
        let mut timing = crate::timing::span("frontend.generics");
        let declarations = std::mem::take(&mut self.module.declarations);
        let mut names = HashSet::new();
        for declaration in &declarations {
            if !names.insert(declaration.name()) {
                return Err(Diagnostic::error(
                    DiagnosticCode::DuplicateName,
                    declaration.range(),
                    "duplicate declaration before generic expansion",
                    "use a unique declaration name",
                )
                .into());
            }
            let mut seen = HashSet::new();
            for parameter in parameters(declaration) {
                if !seen.insert(&parameter.name) {
                    return Err(error(parameter.range, "duplicate type parameter"));
                }
                for marker in &parameter.constraints {
                    if !matches!(marker.as_str(), "Transferable" | "Equality" | "Key") {
                        return Err(error(
                            parameter.range,
                            &format!("unknown sealed constraint `{marker}`"),
                        ));
                    }
                }
            }
            if !parameters(declaration).is_empty() {
                self.templates
                    .insert(declaration.name().to_owned(), declaration.clone());
            }
        }
        self.module.exports.retain(|export| {
            !self.templates.contains_key(&export.path.join("."))
                && !matches!(
                    self.known.get(&export.path.join(".")),
                    Some(Declaration::Interface(_))
                )
        });
        let mut native = std::mem::take(&mut self.module.native_blocks);
        for block in &mut native {
            for member in &mut block.members {
                match member {
                    NativeMember::Record(record) => {
                        if !record.type_parameters.is_empty() {
                            return Err(error(
                                record.range,
                                "native record cannot declare type parameters",
                            ));
                        }
                        for field in &mut record.fields {
                            self.ty(&mut field.ty, &HashMap::new(), 0)?;
                        }
                    }
                    NativeMember::Function(function) => {
                        for parameter in &mut function.parameters {
                            self.ty(&mut parameter.ty, &HashMap::new(), 0)?;
                        }
                        self.ty(&mut function.result, &HashMap::new(), 0)?;
                    }
                    _ => {}
                }
            }
        }
        self.module.native_blocks = native;
        self.type_probe = None;
        for mut declaration in declarations {
            if matches!(declaration, Declaration::Interface(_)) {
                continue;
            }
            if parameters(&declaration).is_empty() {
                let instance = if declaration.name().contains(".$interface_") {
                    let id = self.next_instance;
                    self.next_instance += 1;
                    id
                } else {
                    0
                };
                self.declaration(&mut declaration, &HashMap::new(), instance)?;
                self.emit(declaration);
            }
        }
        timing.set_counter("probe_builds", self.probe_builds);
        self.module.declarations = self.output;
        Ok((self.module, self.requirements))
    }

    fn update_probe_revision(&mut self, declaration: &Declaration) {
        let previous = self
            .output
            .iter()
            .rev()
            .find(|candidate| candidate.name() == declaration.name())
            .or_else(|| self.known.get(declaration.name()));
        if previous.is_some_and(|previous| inference::same_probe_declaration(previous, declaration))
        {
            return;
        }
        if let Some(cached) = &mut self.type_probe
            && cached.update(
                self.signature_revision,
                declaration,
                self.options,
                self.option_shadow_modules,
            )
        {
            return;
        }
        self.signature_revision += 1;
    }

    fn emit(&mut self, declaration: Declaration) {
        self.update_probe_revision(&declaration);
        self.output.push(declaration);
    }

    fn instantiate(
        &mut self,
        name: &str,
        args: &[TypeRef],
        range: SourceRange,
    ) -> ExpansionResult<String> {
        let Some(mut declaration) = self.templates.get(name).cloned() else {
            return Err(error(
                range,
                &format!("`{name}` is not a generic declaration"),
            ));
        };
        let parameters = parameters(&declaration).to_vec();
        if args.len() != parameters.len() {
            return Err(error(
                range,
                &format!(
                    "`{name}` expects {} type arguments, got {}",
                    parameters.len(),
                    args.len()
                ),
            ));
        }
        let identity = if self.prelude_option && name == "Option" {
            // Intrinsics use the checked identity of the payload, including
            // interned structural records nested inside it.
            crate::sema::option_instance_name(&self.module, self.options, &args[0])
                .ok_or_else(|| error(range, "Option requires a concrete payload type"))?
        } else if let Declaration::Function(f) = &declaration
            && let Some((owner, member)) = crate::methods::parts(name)
        {
            let count = f.owner_type_parameter_count;
            let owner = if count > 0 {
                format!(
                    "{owner}<{}>",
                    args[..count]
                        .iter()
                        .map(spelling)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            } else {
                owner.to_owned()
            };
            let member = if count < args.len() {
                format!(
                    "{member}<{}>",
                    args[count..]
                        .iter()
                        .map(spelling)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            } else {
                member.to_owned()
            };
            format!("{owner}.{member}")
        } else {
            format!(
                "{name}<{}>",
                args.iter().map(spelling).collect::<Vec<_>>().join(",")
            )
        };
        if let Some(instance) = self.instances.get(&identity) {
            return Ok(instance.clone());
        }
        if self.instances.len() >= 512 || self.depth >= 32 {
            return Err(error(
                range,
                "generic specialization limit exceeded (512 instances / depth 32)",
            ));
        }
        self.instances.insert(identity.clone(), identity.clone());
        self.instance_types
            .insert(identity.clone(), (name.to_owned(), args.to_vec()));
        if let Declaration::Function(f) = &declaration
            && f.owner_type_parameter_count > 0
            && let Some((owner, _)) = crate::methods::parts(name)
        {
            self.instantiate(owner, &args[..f.owner_type_parameter_count], range)?;
        }
        let substitution: HashMap<String, TypeRef> = parameters
            .iter()
            .zip(args)
            .map(|(p, ty)| (p.name.clone(), ty.clone()))
            .collect();
        for (parameter, ty) in parameters.iter().zip(args) {
            for source in &parameter.interfaces {
                let mut expected = source.clone();
                crate::interfaces::substitute(&mut expected, &substitution);
                self.interface_application(&mut expected, &HashMap::new(), 0, &mut HashSet::new())?;
                self.require_interface(ty, &expected, range)?;
            }
        }
        let instance = self.next_instance;
        self.next_instance += 1;
        for (parameter, ty) in parameters.iter().zip(args) {
            for marker in &parameter.constraints {
                self.requirements.push(Requirement {
                    ty: ty.clone(),
                    marker: marker.clone(),
                    range,
                    instance: identity.clone(),
                });
            }
        }
        match &mut declaration {
            Declaration::Interface(_) => {
                unreachable!("interfaces are contracts, not concrete types")
            }
            Declaration::Function(value) => {
                value.name = identity.clone();
                value.type_parameters.clear();
                value.owner_type_parameter_count = 0;
            }
            Declaration::Record(value) => {
                value.name = identity.clone();
                value.type_parameters.clear();
            }
            Declaration::Enum(value) => {
                value.name = identity.clone();
                value.type_parameters.clear();
            }
            Declaration::Error(value) => {
                value.name = identity.clone();
                value.type_parameters.clear();
            }
            Declaration::Constant(_) | Declaration::TypeAlias(_) => {
                unreachable!("aliases expanded before generics")
            }
        }
        self.depth += 1;
        let result = self.declaration(&mut declaration, &substitution, instance);
        self.depth -= 1;
        result?;
        self.emit(declaration);
        // A constructed generic owner must satisfy all of its interface
        // contracts, even if no constrained call happens to use that method.
        let required: Vec<_> = match self.known.get(name) {
            Some(Declaration::Record(r)) => r.interfaces.clone(),
            Some(Declaration::Enum(e)) => e.interfaces.clone(),
            _ => Vec::new(),
        };
        if !required.is_empty() {
            let mut members = HashSet::new();
            for bound in required {
                let path = match bound.kind {
                    TypeRefKind::Named(p) | TypeRefKind::Generic { path: p, .. } => p.join("."),
                    _ => continue,
                };
                if let Some(Declaration::Interface(i)) = self.known.get(&path) {
                    members.extend(i.methods.iter().map(|m| m.name.clone()));
                }
            }
            let methods = self
                .known
                .values()
                .filter_map(|d| match d {
                    Declaration::Function(f)
                        if f.owner_type_parameter_count == args.len()
                            && f.type_parameters.len() == args.len()
                            && crate::methods::parts(&f.name).is_some_and(|(owner, member)| {
                                owner == name
                                    && (members.contains(member)
                                        || member.starts_with("$interface_"))
                            }) =>
                    {
                        Some(f.name.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            for method in methods {
                self.instantiate(&method, args, range)?;
            }
        }
        Ok(identity)
    }

    fn ty(
        &mut self,
        ty: &mut TypeRef,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        ty.range.instance = instance;
        match &mut ty.kind {
            TypeRefKind::Record(fields) => {
                for field in fields {
                    self.ty(&mut field.ty, substitution, instance)?;
                }
            }
            TypeRefKind::Named(path) => {
                if path.len() == 1
                    && let Some(concrete) = substitution.get(&path[0])
                {
                    ty.kind = concrete.kind.clone();
                } else if self.templates.contains_key(&path.join(".")) {
                    return Err(error(
                        ty.range,
                        "generic type requires explicit type arguments",
                    ));
                } else if path.len() == 1
                    && let Some(scalar) = AbiScalar::from_name(&path[0])
                {
                    path[0] = match scalar {
                        AbiScalar::I64 => "Int",
                        AbiScalar::F64 => "Float",
                        AbiScalar::Bool => "Bool",
                        _ => scalar.name(),
                    }
                    .to_owned();
                }
            }
            TypeRefKind::Generic { path, arguments } => {
                for argument in arguments.iter_mut() {
                    self.ty(argument, substitution, instance)?;
                    self.canonical_argument(argument)?;
                }
                let name = self.instantiate(&path.join("."), arguments, ty.range)?;
                ty.kind = TypeRefKind::Named(vec![name]);
            }
            TypeRefKind::List(child) | TypeRefKind::Future(child) => {
                self.ty(child, substitution, instance)?
            }
            TypeRefKind::Map(key, value) => {
                self.ty(key, substitution, instance)?;
                self.ty(value, substitution, instance)?;
            }
            TypeRefKind::Function {
                parameters,
                result,
                error_contract,
                ..
            } => {
                for parameter in parameters {
                    self.ty(parameter, substitution, instance)?;
                }
                self.ty(result, substitution, instance)?;
                if let Some(contract) = error_contract {
                    for ty in &mut contract.types {
                        self.ty(ty, substitution, instance)?;
                    }
                }
            }
            TypeRefKind::Bytes(length) => {
                self.expression(length, substitution, instance)?;
            }
            TypeRefKind::ConcreteBytes(_) => {}
        }
        Ok(())
    }

    fn canonical_argument(&self, ty: &mut TypeRef) -> ExpansionResult<()> {
        match &mut ty.kind {
            TypeRefKind::Record(fields) => {
                for field in fields.iter_mut() {
                    self.canonical_argument(&mut field.ty)?;
                }
                fields.sort_by(|a, b| a.name.cmp(&b.name));
            }
            TypeRefKind::Bytes(length) => {
                let value =
                    crate::constants::evaluate_integer_expression(length, None, &self.constants)
                        .or_else(|_| {
                            crate::constants::evaluate_integer_expression(
                                length,
                                Some(AbiScalar::U64),
                                &self.constants,
                            )
                        })?;
                if !(0..=u64::MAX as i128).contains(&value.value) {
                    return Err(error(
                        ty.range,
                        "generic fixed Bytes length is outside CSize range",
                    ));
                }
                ty.kind = TypeRefKind::ConcreteBytes(value.value as u64);
            }
            TypeRefKind::List(inner) | TypeRefKind::Future(inner) => {
                self.canonical_argument(inner)?
            }
            TypeRefKind::Map(key, value) => {
                self.canonical_argument(key)?;
                self.canonical_argument(value)?;
            }
            TypeRefKind::Function {
                parameters,
                result,
                error_contract,
                ..
            } => {
                for parameter in parameters {
                    self.canonical_argument(parameter)?;
                }
                self.canonical_argument(result)?;
                if let Some(contract) = error_contract {
                    for ty in &mut contract.types {
                        self.canonical_argument(ty)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn declaration(
        &mut self,
        declaration: &mut Declaration,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        let saved_constants = std::mem::replace(&mut self.constants, self.module_constants.clone());
        let saved_locals = std::mem::take(&mut self.locals);
        let saved_types = std::mem::take(&mut self.type_locals);
        let saved_result = self.expected_result.take();
        let saved_function = std::mem::take(&mut self.function_name);
        let saved_active = self.inference_active;
        match declaration {
            Declaration::Interface(_) => {
                unreachable!("interface declarations do not enter specialization")
            }
            Declaration::TypeAlias(alias) => self.ty(&mut alias.ty, substitution, instance)?,
            Declaration::Error(error) => {
                error.range.instance = instance;
                if let Some(payload) = &mut error.payload {
                    payload.range.instance = instance;
                    self.ty(&mut payload.ty, substitution, instance)?;
                }
            }
            Declaration::Function(value) => {
                self.inference_active = self.needs_inference(&value.body);
                self.function_name = value.name.clone();
                for parameter in &value.parameters {
                    self.constants.remove(&parameter.name);
                    self.locals.insert(parameter.name.clone());
                }
                value.range.instance = instance;
                for parameter in &mut value.parameters {
                    parameter.range.instance = instance;
                    self.ty(&mut parameter.ty, substitution, instance)?;
                    self.type_locals
                        .insert(parameter.name.clone(), parameter.ty.clone());
                }
                self.ty(&mut value.result, substitution, instance)?;
                if let Some(contract) = &mut value.error_contract {
                    contract.range.instance = instance;
                    for ty in &mut contract.types {
                        self.ty(ty, substitution, instance)?;
                    }
                }
                self.expected_result = Some(value.result.clone());
                let signature = Declaration::Function(inference::probe_function(value));
                self.update_probe_revision(&signature);
                self.known.insert(value.name.clone(), signature);
                self.block(&mut value.body, substitution, instance)?;
                if let Some(fallback) = &mut value.fallback {
                    self.expression(fallback, substitution, instance)?;
                }
            }
            Declaration::Record(value) => {
                value.range.instance = instance;
                for source in &mut value.interfaces {
                    self.interface_application(
                        source,
                        substitution,
                        instance,
                        &mut HashSet::new(),
                    )?;
                }
                for field in &mut value.fields {
                    field.range.instance = instance;
                    self.ty(&mut field.ty, substitution, instance)?;
                }
            }
            Declaration::Enum(value) => {
                value.range.instance = instance;
                for source in &mut value.interfaces {
                    self.interface_application(
                        source,
                        substitution,
                        instance,
                        &mut HashSet::new(),
                    )?;
                }
                for variant in &mut value.variants {
                    variant.range.instance = instance;
                    for field in &mut variant.fields {
                        field.range.instance = instance;
                        self.ty(&mut field.ty, substitution, instance)?;
                    }
                }
            }
            Declaration::Constant(value) => {
                if let Some(ty) = &mut value.annotation {
                    self.ty(ty, substitution, instance)?;
                }
                self.expression(&mut value.initializer, substitution, instance)?;
            }
        }
        self.constants = saved_constants;
        self.locals = saved_locals;
        self.type_locals = saved_types;
        self.expected_result = saved_result;
        self.function_name = saved_function;
        self.inference_active = saved_active;
        Ok(())
    }

    fn require_interface(
        &self,
        ty: &TypeRef,
        expected: &TypeRef,
        range: SourceRange,
    ) -> ExpansionResult<()> {
        let (base, args) = match &ty.kind {
            TypeRefKind::Named(path) => self
                .instance_types
                .get(&path.join("."))
                .cloned()
                .unwrap_or((path.join("."), Vec::new())),
            TypeRefKind::Generic { path, arguments } => (path.join("."), arguments.clone()),
            _ => (String::new(), Vec::new()),
        };
        if self
            .known
            .get(&base)
            .is_some_and(|owner| crate::interfaces::satisfies(owner, &args, expected))
        {
            return Ok(());
        }
        Err(Diagnostic::error(
            DiagnosticCode::InvalidInterface,
            range,
            format!(
                "type `{}` does not declare conformance to `{}`",
                spelling(ty),
                spelling(expected)
            ),
            "declare the interface on the concrete class or enum; matching methods alone do not imply conformance",
        ).into())
    }

    fn interface_application(
        &mut self,
        source: &mut TypeRef,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
        visited: &mut HashSet<String>,
    ) -> ExpansionResult<()> {
        let (name, args) = match &mut source.kind {
            TypeRefKind::Named(path) => (path.join("."), &mut Vec::new()),
            TypeRefKind::Generic { path, arguments } => (path.join("."), arguments),
            _ => {
                return Err(error(
                    source.range,
                    "an interface constraint requires an interface name",
                ));
            }
        };
        for a in args.iter_mut() {
            self.ty(a, substitution, instance)?;
        }
        let Some(Declaration::Interface(interface)) = self.known.get(&name).cloned() else {
            return Err(error(source.range, "unknown interface constraint"));
        };
        let identity = format!(
            "{name}<{}>",
            args.iter().map(spelling).collect::<Vec<_>>().join(",")
        );
        if !visited.insert(identity.clone()) {
            return Ok(());
        }
        if args.len() != interface.type_parameters.len() {
            return Err(error(source.range, "interface argument count mismatch"));
        }
        let values = interface
            .type_parameters
            .iter()
            .zip(args.iter())
            .map(|(p, t)| (p.name.clone(), t.clone()))
            .collect();
        for (p, arg) in interface.type_parameters.iter().zip(args.iter()) {
            for marker in &p.constraints {
                self.requirements.push(Requirement {
                    ty: arg.clone(),
                    marker: marker.clone(),
                    range: source.range,
                    instance: identity.clone(),
                });
            }
            for bound in &p.interfaces {
                let mut bound = bound.clone();
                self.interface_application(&mut bound, &values, instance, visited)?;
                self.require_interface(arg, &bound, source.range)?;
            }
        }
        Ok(())
    }

    fn block(
        &mut self,
        block: &mut Block,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        let saved_constants = self.constants.clone();
        let saved_locals = self.locals.clone();
        let saved_types = self.type_locals.clone();
        block.range.instance = instance;
        let mut result = Ok(());
        for statement in &mut block.statements {
            result = self.statement(statement, substitution, instance);
            if result.is_err() {
                break;
            }
        }
        self.constants = saved_constants;
        self.locals = saved_locals;
        self.type_locals = saved_types;
        result
    }

    fn block_with_bindings<'b>(
        &mut self,
        block: &mut Block,
        bindings: impl IntoIterator<Item = (&'b str, Option<TypeRef>)>,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        let saved_constants = self.constants.clone();
        let saved_locals = self.locals.clone();
        let saved_types = self.type_locals.clone();
        for (name, ty) in bindings {
            self.constants.remove(name);
            self.locals.insert(name.to_owned());
            if let Some(ty) = ty {
                self.type_locals.insert(name.to_owned(), ty);
            } else {
                self.type_locals.remove(name);
            }
        }
        let result = self.block(block, substitution, instance);
        self.constants = saved_constants;
        self.locals = saved_locals;
        self.type_locals = saved_types;
        result
    }

    fn statement(
        &mut self,
        statement: &mut Statement,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        statement.range.instance = instance;
        match &mut statement.kind {
            StatementKind::Block(block) => self.block(block, substitution, instance)?,
            StatementKind::Local {
                annotation,
                initializer,
                name,
                mutable,
            } => {
                if let Some(ty) = annotation {
                    self.ty(ty, substitution, instance)?;
                }
                self.expression_expected(initializer, substitution, instance, annotation.as_ref())?;
                if self.inference_active
                    && let Some(ty) = annotation
                        .clone()
                        .or_else(|| self.probe_type(initializer, None))
                {
                    self.type_locals.insert(name.clone(), ty);
                }
                let expected = annotation.as_ref().and_then(|ty| match &ty.kind {
                    TypeRefKind::Named(path) if path.len() == 1 => AbiScalar::from_name(&path[0])
                        .filter(|scalar| scalar.integer_bounds().is_some()),
                    _ => None,
                });
                let value = if !*mutable && (annotation.is_none() || expected.is_some()) {
                    crate::constants::evaluate_integer_expression(
                        initializer,
                        expected,
                        &self.constants,
                    )
                    .ok()
                } else {
                    None
                };
                self.constants.remove(name);
                if let Some(value) = value {
                    self.constants.insert(name.clone(), value);
                }
                self.locals.insert(name.clone());
            }
            StatementKind::FieldAssign { base, field, value } => {
                self.expression(base, substitution, instance)?;
                let expected = if self.inference_active
                    && let ExpressionKind::Name(path) = &base.kind
                {
                    let mut path = path.clone();
                    path.push(field.clone());
                    self.probe_type(
                        &Expression {
                            kind: ExpressionKind::Name(path),
                            range: base.range,
                        },
                        None,
                    )
                } else {
                    None
                };
                self.expression_expected(value, substitution, instance, expected.as_ref())?;
            }
            StatementKind::Assign { name, value } => {
                let expected = self.type_locals.get(name).cloned();
                self.expression_expected(value, substitution, instance, expected.as_ref())?;
            }
            StatementKind::Expression(value) | StatementKind::Throw(value) => {
                self.expression(value, substitution, instance)?
            }
            StatementKind::Rethrow { elements, rest } => {
                for binding in elements.iter_mut().chain(rest.iter_mut()) {
                    binding.range.instance = instance;
                }
            }
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    let expected = self.expected_result.clone();
                    self.expression_expected(value, substitution, instance, expected.as_ref())?;
                }
            }
            StatementKind::If {
                condition,
                then_block,
                else_branch,
            } => {
                self.expression(condition, substitution, instance)?;
                self.block(then_block, substitution, instance)?;
                if let Some(branch) = else_branch {
                    self.statement(branch, substitution, instance)?;
                }
            }
            StatementKind::While { condition, body } => {
                self.expression(condition, substitution, instance)?;
                self.block(body, substitution, instance)?;
            }
            StatementKind::For {
                binding,
                iterable,
                binding_range,
                body,
                ..
            } => {
                binding_range.instance = instance;
                self.expression(iterable, substitution, instance)?;
                let element = if self.inference_active
                    && let Some(TypeRef {
                        kind: TypeRefKind::List(element),
                        ..
                    }) = self.probe_type(iterable, None)
                {
                    Some(*element)
                } else {
                    None
                };
                self.block_with_bindings(
                    body,
                    [(binding.as_str(), element)],
                    substitution,
                    instance,
                )?;
            }
            StatementKind::Switch { value, cases } => {
                self.expression(value, substitution, instance)?;
                let enumeration = if self.inference_active
                    && cases.iter().any(|case| !case.bindings.is_empty())
                    && let Some(TypeRef {
                        kind: TypeRefKind::Named(path),
                        ..
                    }) = self.probe_type(value, None)
                    && let Some(Declaration::Enum(enumeration)) =
                        self.declaration_named(&path.join("."))
                {
                    Some(enumeration.clone())
                } else {
                    None
                };
                for case in cases {
                    let fields = enumeration
                        .as_ref()
                        .and_then(|e| case.variant(e))
                        .map_or(&[][..], |v| v.fields.as_slice());
                    let mut bindings = Vec::new();
                    for (index, name) in case.bindings.iter().enumerate() {
                        let ty = if let Some(field) = fields.get(index) {
                            let mut ty = field.ty.clone();
                            self.ty(&mut ty, &HashMap::new(), instance)?;
                            Some(ty)
                        } else {
                            None
                        };
                        bindings.push((name.as_str(), ty));
                    }
                    case.range.instance = instance;
                    self.block_with_bindings(&mut case.body, bindings, substitution, instance)?;
                }
            }
            StatementKind::TryErrors {
                body,
                handlers,
                cleanup,
                ..
            } => {
                self.block(body, substitution, instance)?;
                for handler in handlers {
                    handler.range.instance = instance;
                    let mut bindings = Vec::new();
                    match &mut handler.pattern {
                        CatchPattern::Binding(binding) => {
                            binding.range.instance = instance;
                            bindings.push((
                                binding.name.as_str(),
                                Some(error_list_type(binding.range)),
                            ));
                        }
                        CatchPattern::List {
                            elements,
                            rest,
                            range,
                        } => {
                            range.instance = instance;
                            for element in elements {
                                element.range.instance = instance;
                                self.ty(&mut element.ty, substitution, instance)?;
                                if let Some(binding) = &mut element.binding {
                                    binding.range.instance = instance;
                                    bindings
                                        .push((binding.name.as_str(), Some(element.ty.clone())));
                                }
                            }
                            if let Some(rest) = rest {
                                rest.range.instance = instance;
                                bindings
                                    .push((rest.name.as_str(), Some(error_list_type(rest.range))));
                            }
                        }
                    }
                    self.block_with_bindings(&mut handler.body, bindings, substitution, instance)?;
                }
                if let Some(cleanup) = cleanup {
                    self.block(cleanup, substitution, instance)?;
                }
            }
            StatementKind::TryAll {
                body,
                handler,
                cleanup,
            } => {
                self.block(body, substitution, instance)?;
                if let Some(h) = handler {
                    h.binding_range.instance = instance;
                    self.block_with_bindings(
                        &mut h.body,
                        [(h.binding.as_str(), Some(error_list_type(h.binding_range)))],
                        substitution,
                        instance,
                    )?;
                }
                if let Some(c) = cleanup {
                    self.block(c, substitution, instance)?;
                }
            }
            StatementKind::TryCatch {
                body,
                binding_range,
                binding,
                handler,
                cleanup,
                ..
            } => {
                binding_range.instance = instance;
                self.block(body, substitution, instance)?;
                self.block_with_bindings(
                    handler,
                    [(binding.as_str(), Some(error_list_type(*binding_range)))],
                    substitution,
                    instance,
                )?;
                if let Some(cleanup) = cleanup {
                    self.block(cleanup, substitution, instance)?;
                }
            }
            StatementKind::TryFinally { body, cleanup } => {
                self.block(body, substitution, instance)?;
                self.block(cleanup, substitution, instance)?;
            }
            StatementKind::Break | StatementKind::Continue => {}
        }
        Ok(())
    }

    fn arguments(
        &mut self,
        arguments: &mut Arguments,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        match arguments {
            Arguments::Positional(values) => {
                for value in values {
                    self.expression(value, substitution, instance)?;
                }
            }
            Arguments::Named(values) => {
                for (_, value, range) in values {
                    range.instance = instance;
                    self.expression(value, substitution, instance)?;
                }
            }
        }
        Ok(())
    }

    fn expression(
        &mut self,
        expression: &mut Expression,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        self.expression_expected(expression, substitution, instance, None)
    }

    fn expression_expected(
        &mut self,
        expression: &mut Expression,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
        expected: Option<&TypeRef>,
    ) -> ExpansionResult<()> {
        expression.range.instance = instance;
        if let ExpressionKind::Spawn { target, .. }
        | ExpressionKind::GenericCall {
            target,
            spawn: true,
            ..
        } = &expression.kind
            && self.local_target(target)
        {
            return Err(crate::sema::local_spawn_error(expression.range).into());
        }
        // Unbound requirements such as R.read retain their interface contract
        // just like receiver calls. Resolve the owner after selecting R.
        let path = match &expression.kind {
            ExpressionKind::Name(path) | ExpressionKind::Call { target: path, .. } => Some(path),
            _ => None,
        };
        if let Some(path) = path
            && path.len() == 2
            && path[1].starts_with("$interface_")
            && let Some(ty) = substitution.get(&path[0])
        {
            let member = path[1].clone();
            let mut ty = ty.clone();
            self.ty(&mut ty, substitution, instance)?;
            if let TypeRefKind::Named(owner) = ty.kind {
                let owner = owner.join(".");
                if let Some((base, args)) = self.instance_types.get(&owner).cloned() {
                    expression.kind = match &expression.kind {
                        ExpressionKind::Name(_) => ExpressionKind::GenericReference {
                            target: vec![base],
                            type_arguments: args,
                            member: Some(member),
                            member_type_arguments: vec![],
                        },
                        ExpressionKind::Call { arguments, .. } => ExpressionKind::GenericCall {
                            target: vec![base],
                            type_arguments: args,
                            variant: Some(member),
                            member_type_arguments: vec![],
                            arguments: arguments.clone(),
                            spawn: false,
                        },
                        _ => unreachable!(),
                    };
                } else {
                    match &mut expression.kind {
                        ExpressionKind::Name(path) | ExpressionKind::Call { target: path, .. } => {
                            path[0] = owner
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
        if self.method_expression(expression, substitution, instance, expected)? {
            return Ok(());
        }
        if let ExpressionKind::Call { target, arguments }
        | ExpressionKind::Spawn { target, arguments } = &mut expression.kind
            && !self.local_target(target)
        {
            let template = if self.templates.contains_key(&target.join(".")) {
                Some((target.join("."), None))
            } else if target.len() > 1
                && self
                    .templates
                    .contains_key(&target[..target.len() - 1].join("."))
            {
                Some((target[..target.len() - 1].join("."), target.last().cloned()))
            } else {
                None
            };
            if let Some((name, variant)) = template {
                let type_arguments = self.inferred_arguments(
                    &name,
                    variant.as_deref(),
                    arguments,
                    expected,
                    substitution,
                    instance,
                    expression.range,
                    &[],
                )?;
                let arguments = arguments.clone();
                let spawn = matches!(expression.kind, ExpressionKind::Spawn { .. });
                expression.kind = ExpressionKind::GenericCall {
                    target: vec![name],
                    type_arguments,
                    variant,
                    member_type_arguments: Vec::new(),
                    arguments,
                    spawn,
                };
            }
        }
        match &mut expression.kind {
            ExpressionKind::Function(f) => self.function_expression(f, substitution, instance)?,
            ExpressionKind::Record(fields) => {
                for field in fields {
                    field.range.instance = instance;
                    if let Some(t) = &mut field.annotation {
                        self.ty(t, substitution, instance)?;
                    }
                    let contextual = expected.and_then(|t| match &t.kind {
                        TypeRefKind::Record(fields) => {
                            fields.iter().find(|f| f.name == field.name).map(|f| &f.ty)
                        }
                        _ => None,
                    });
                    self.expression_expected(
                        &mut field.value,
                        substitution,
                        instance,
                        field.annotation.as_ref().or(contextual),
                    )?;
                }
            }
            ExpressionKind::Bind {
                target,
                type_arguments,
                arguments,
            } => {
                if !type_arguments.is_empty() {
                    self.require_template_visible(target, expression.range)?;
                    for argument in type_arguments.iter_mut() {
                        self.ty(argument, substitution, instance)?;
                        self.canonical_argument(argument)?;
                    }
                    let name =
                        self.instantiate(&target.join("."), type_arguments, expression.range)?;
                    *target = vec![name];
                    type_arguments.clear();
                } else if !self.local_target(target)
                    && self.templates.contains_key(&target.join("."))
                {
                    return Err(error(
                        expression.range,
                        "generic bind requires explicit type arguments",
                    ));
                }
                self.arguments(arguments, substitution, instance)?;
            }
            ExpressionKind::GenericCall {
                target,
                type_arguments,
                variant,
                member_type_arguments,
                arguments,
                spawn,
            } => {
                if !member_type_arguments.is_empty() {
                    return Err(error(
                        expression.range,
                        "this generic invocation has no generic member",
                    ));
                }
                self.require_template_visible(target, expression.range)?;
                for argument in type_arguments.iter_mut() {
                    self.ty(argument, substitution, instance)?;
                    self.canonical_argument(argument)?;
                }
                let name = self.instantiate(&target.join("."), type_arguments, expression.range)?;
                let mut target = vec![name];
                if let Some(variant) = variant {
                    target.push(variant.clone());
                }
                self.arguments_expected(&target, arguments, substitution, instance)?;
                expression.kind = if *spawn {
                    ExpressionKind::Spawn {
                        target,
                        arguments: arguments.clone(),
                    }
                } else {
                    ExpressionKind::Call {
                        target,
                        arguments: arguments.clone(),
                    }
                };
            }
            ExpressionKind::GenericReference {
                target,
                type_arguments,
                member,
                ..
            } => {
                if self.local_target(target) || member.is_some() {
                    return Err(error(
                        expression.range,
                        "use a concrete unbound function or method reference",
                    ));
                }
                for t in type_arguments.iter_mut() {
                    self.ty(t, substitution, instance)?;
                    self.canonical_argument(t)?;
                }
                let name = self.instantiate(&target.join("."), type_arguments, expression.range)?;
                expression.kind = ExpressionKind::Name(vec![name]);
            }
            ExpressionKind::Call { target, arguments }
            | ExpressionKind::Spawn { target, arguments } => {
                if !self.local_target(target)
                    && (self.templates.contains_key(&target.join("."))
                        || (target.len() > 1
                            && self
                                .templates
                                .contains_key(&target[..target.len() - 1].join("."))))
                {
                    return Err(error(
                        expression.range,
                        "generic invocation requires explicit type arguments",
                    ));
                }
                self.arguments_expected(target, arguments, substitution, instance)?;
            }
            ExpressionKind::Name(path)
                if !self.local_target(path) && self.templates.contains_key(&path.join(".")) =>
            {
                let name = path.join(".");
                let args =
                    self.inferred_reference(&name, &[], expected, instance, expression.range)?;
                *path = vec![self.instantiate(&name, &args, expression.range)?];
            }
            ExpressionKind::List(values) => {
                let element = expected.and_then(|t| {
                    if let TypeRefKind::List(element) = &t.kind {
                        Some(element.as_ref())
                    } else {
                        None
                    }
                });
                for value in values {
                    self.expression_expected(value, substitution, instance, element)?;
                }
            }
            ExpressionKind::FormatString(values) => {
                for value in values {
                    self.expression(value, substitution, instance)?;
                }
            }
            ExpressionKind::RecordUpdate { base, fields } => {
                self.expression(base, substitution, instance)?;
                let base_type = if self.inference_active {
                    self.probe_type(base, None)
                } else {
                    None
                };
                for (name, value, range) in fields {
                    range.instance = instance;
                    let expected = base_type.as_ref().and_then(|t| match &t.kind {
                        TypeRefKind::Record(fields) => {
                            fields.iter().find(|f| &f.name == name).map(|f| &f.ty)
                        }
                        _ => None,
                    });
                    self.expression_expected(value, substitution, instance, expected)?;
                }
            }
            ExpressionKind::Map(entries) => {
                let (key_type, value_type) = expected.map_or((None, None), |t| {
                    if let TypeRefKind::Map(k, v) = &t.kind {
                        (Some(k.as_ref()), Some(v.as_ref()))
                    } else {
                        (None, None)
                    }
                });
                for (key, value) in entries {
                    self.expression_expected(key, substitution, instance, key_type)?;
                    self.expression_expected(value, substitution, instance, value_type)?;
                }
            }
            ExpressionKind::Await(operand) => {
                let expected = expected.map(|t| TypeRef {
                    range: t.range,
                    kind: TypeRefKind::Future(Box::new(t.clone())),
                });
                self.expression_expected(operand, substitution, instance, expected.as_ref())?;
            }
            ExpressionKind::Unary { operand, .. } => {
                self.expression_expected(operand, substitution, instance, expected)?
            }
            ExpressionKind::Binary { left, right, .. } => {
                self.expression(left, substitution, instance)?;
                self.expression(right, substitution, instance)?;
            }
            ExpressionKind::Is { value, ty } => {
                self.expression(value, substitution, instance)?;
                self.ty(ty, substitution, instance)?;
            }
            ExpressionKind::Literal(_) | ExpressionKind::Name(_) | ExpressionKind::Unit => {}
        }
        Ok(())
    }

    // Keep the lambda's saved scopes off the recursive specialization stack
    // for expressions that are not lambdas.
    fn function_expression(
        &mut self,
        f: &mut FunctionDecl,
        substitution: &HashMap<String, TypeRef>,
        instance: u32,
    ) -> ExpansionResult<()> {
        let saved_constants = self.constants.clone();
        let saved_locals = self.locals.clone();
        let saved_types = self.type_locals.clone();
        let saved_result = self.expected_result.clone();
        for parameter in &f.parameters {
            self.constants.remove(&parameter.name);
            self.locals.insert(parameter.name.clone());
        }
        for p in &mut f.parameters {
            self.ty(&mut p.ty, substitution, instance)?;
            self.type_locals.insert(p.name.clone(), p.ty.clone());
        }
        self.ty(&mut f.result, substitution, instance)?;
        if let Some(contract) = &mut f.error_contract {
            contract.range.instance = instance;
            for ty in &mut contract.types {
                self.ty(ty, substitution, instance)?;
            }
        }
        self.expected_result = Some(f.result.clone());
        self.block(&mut f.body, substitution, instance)?;
        if let Some(e) = &mut f.fallback {
            self.expression(e, substitution, instance)?;
        }
        self.constants = saved_constants;
        self.locals = saved_locals;
        self.type_locals = saved_types;
        self.expected_result = saved_result;
        f.range.instance = instance;
        Ok(())
    }

    fn local_target(&self, path: &[String]) -> bool {
        path.first().is_some_and(|name| self.locals.contains(name))
    }

    fn require_template_visible(&self, path: &[String], range: SourceRange) -> ExpansionResult<()> {
        if self.local_target(path) {
            Err(error(
                range,
                "local values do not accept explicit type arguments",
            ))
        } else {
            Ok(())
        }
    }
}

fn error_list_type(range: SourceRange) -> TypeRef {
    crate::core::type_ref(&crate::Type::List(Box::new(crate::Type::Error)), range)
}

pub(crate) fn spelling(ty: &TypeRef) -> String {
    match &ty.kind {
        TypeRefKind::Record(fields) => {
            let mut fields = fields
                .iter()
                .map(|f| format!("{}:{}", f.name, spelling(&f.ty)))
                .collect::<Vec<_>>();
            fields.sort();
            format!("{{{}}}", fields.join(","))
        }
        TypeRefKind::Named(path) => path.join("."),
        TypeRefKind::List(inner) => format!("List<{}>", spelling(inner)),
        TypeRefKind::Future(inner) => format!("Future<{}>", spelling(inner)),
        TypeRefKind::Map(key, value) => format!("Map<{},{}>", spelling(key), spelling(value)),
        TypeRefKind::Bytes(length) => match &length.kind {
            ExpressionKind::Literal(Literal::Int(value)) => format!("Bytes({value})"),
            ExpressionKind::Literal(Literal::Unsigned(value)) => format!("Bytes({value})"),
            _ => format!("Bytes({:?})", length.kind),
        },
        TypeRefKind::ConcreteBytes(length) => format!("Bytes({length})"),
        TypeRefKind::Function {
            supplant,
            parameters,
            result,
            error_contract,
        } => format!(
            "{}fn({}){}->{}",
            if *supplant { "supplant " } else { "" },
            parameters
                .iter()
                .map(spelling)
                .collect::<Vec<_>>()
                .join(","),
            error_contract
                .as_ref()
                .map_or_else(String::new, |contract| contract.spelling(spelling)),
            spelling(result)
        ),
        TypeRefKind::Generic { path, arguments } => format!(
            "{}<{}>",
            path.join("."),
            arguments.iter().map(spelling).collect::<Vec<_>>().join(",")
        ),
    }
}

fn error(range: SourceRange, message: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        DiagnosticCode::TypeMismatch,
        range,
        message,
        "use explicit concrete type arguments within the supported generic contract",
    )
    .into()
}
