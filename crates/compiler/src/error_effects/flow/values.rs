use super::*;

impl Analyzer<'_> {
    pub(super) fn condition_value(&self, value: Value, paths: &[language::Guards]) -> Value {
        let mut result = Value::Bottom;
        for guards in paths {
            result.join(value.clone().conditioned(guards.clone()));
        }
        result
    }
    pub(super) fn candidate_guards(
        &self,
        expression: &Expression,
        target: &[String],
        env: &Environment,
        name: &str,
    ) -> Vec<language::Guards> {
        if self
            .checked
            .fact_indirect_calls(&expression.range)
            .is_some()
            && env.contains_key(&target[0])
        {
            self.project_name(target, env, Value::Plain)
                .target_guards(name)
        } else {
            vec![BTreeMap::new()]
        }
    }
    pub(super) fn condition_branch(
        &self,
        mut branch: Flow,
        env: &mut Environment,
        paths: &[language::Guards],
    ) -> Flow {
        let restrict = |errors: &Language| {
            let mut restricted = Language::new();
            for guards in paths {
                restricted.extend(language::restricted(errors, guards));
            }
            restricted
        };
        let restrict_value = |value: &Value| {
            let mut result = Value::Bottom;
            for guards in paths {
                result.join(value.clone().conditioned(guards.clone()));
            }
            result
        };
        branch.errors = restrict(&branch.errors);
        branch.returned = restrict_value(&branch.returned);
        branch.collected = branch.collected.as_ref().map(restrict);
        for value in env.values_mut() {
            *value = restrict_value(value);
        }
        branch
    }

    /// The converter's function object has one private environment field. It
    /// is never writable by source programs. Keep its existing state schema
    /// and marker/ABI rules, while retaining its constructor's immutable facts.
    fn closure_environment(&self, ty: &str) -> bool {
        self.checked.memo_private_environment(ty)
    }
    pub(super) fn project_name(
        &self,
        path: &[String],
        env: &Environment,
        fallback: Value,
    ) -> Value {
        let Some(value) = env.get(&path[0]) else {
            return fallback;
        };
        let mut value = value.clone();
        if let Value::Unbound(inner) = value {
            value = *inner;
        }
        let mut owner = value.nominal().map(str::to_owned);
        for field in &path[1..] {
            let next = owner
                .as_ref()
                .and_then(|owner| self.checked.memo_schema(owner))
                .and_then(|schema| schema.fields.iter().find(|(name, _)| name == field))
                .map(|(_, ty)| ty.clone());
            value = value.project(
                Projection::Field(
                    owner.as_deref().unwrap_or_default().into(),
                    field.as_str().into(),
                ),
                next.as_ref()
                    .map_or_else(|| fallback.clone(), |ty| self.typed(ty)),
            );
            owner = if let Some(Type::Named(name)) = next {
                Some(name)
            } else {
                None
            };
        }
        value
    }

    pub(super) fn variant_field(&self, ty: Option<&Type>, variant: &str, index: usize) -> Value {
        let Some(Type::Named(name)) = ty else {
            return Value::Plain;
        };
        self.checked
            .memo_schema(name)
            .and_then(|schema| schema.variants.iter().find(|(name, _)| name == variant))
            .and_then(|(_, fields)| fields.get(index))
            .map_or(Value::Plain, |(_, ty)| self.typed(ty))
    }

    pub(super) fn record_value(
        &mut self,
        expression: &Expression,
        fields: &[RecordField],
        env: &Environment,
    ) -> Evaluated {
        let mut result = Evaluated::pure(Value::Bottom);
        let mut values = BTreeMap::new();
        for field in fields {
            let evaluated = self.expression(&field.value, env, false);
            if result.success {
                result.errors.extend(evaluated.errors);
                result.success = evaluated.success;
            }
            values.insert(field.name.clone(), evaluated.value);
        }
        result.value = self
            .immutable_record(expression, values)
            .unwrap_or_else(|| self.expression_value(expression));
        result
    }

    fn immutable_record(
        &self,
        expression: &Expression,
        fields: BTreeMap<String, Value>,
    ) -> Option<Value> {
        let Type::Named(ty) = self.checked.expression_type(expression.range)? else {
            return None;
        };
        let schema = self.checked.memo_schema(ty)?;
        // A class alias may be mutated through another name. Preserve facts
        // only for immutable records / classes whose fields are all const.
        (schema.kind == "record" || self.closure_environment(ty)).then(|| Value::Aggregate {
            ty: ty.clone(),
            fields,
        })
    }

    pub(super) fn record_update(
        &mut self,
        expression: &Expression,
        base: &Expression,
        fields: &[(String, Expression, SourceRange)],
        env: &Environment,
    ) -> Evaluated {
        let mut result = self.expression(base, env, false);
        let mut values = if let Value::Aggregate { fields, .. } = &result.value {
            fields.clone()
        } else {
            BTreeMap::new()
        };
        for (name, value, _) in fields {
            let value = self.expression(value, env, false);
            if result.success {
                result.errors.extend(value.errors);
                result.success = value.success;
            }
            values.insert(name.clone(), value.value);
        }
        result.value = self
            .immutable_record(expression, values)
            .unwrap_or_else(|| self.expression_value(expression));
        result
    }

    pub(super) fn collection_literal<'a>(
        &mut self,
        entries: impl Iterator<Item = (Option<&'a Expression>, &'a Expression)>,
        env: &Environment,
    ) -> Evaluated {
        let mut result = Evaluated::pure(Value::Bottom);
        let mut element = Value::Bottom;
        for (key, value) in entries {
            if let Some(key) = key {
                let key = self.expression(key, env, false);
                if result.success {
                    result.errors.extend(key.errors);
                    result.success = key.success;
                }
            }
            let value = self.expression(value, env, false);
            if result.success {
                result.errors.extend(value.errors);
                result.success = value.success;
            }
            element.join(value.value);
        }
        result.value = Value::Collection(Box::new(element));
        result
    }

    pub(super) fn constructed_value(
        &self,
        expression: &Expression,
        target: &[String],
        arguments: &Arguments,
        values: &[Value],
    ) -> Option<Value> {
        let Type::Named(ty) = self.checked.expression_type(expression.range)? else {
            return None;
        };
        let schema = self.checked.memo_schema(ty)?;
        let target_name = target.join(".");
        if (schema.kind == "record" || self.closure_environment(ty)) && target_name == *ty {
            let fields = match arguments {
                Arguments::Named(arguments) => arguments
                    .iter()
                    .zip(values)
                    .map(|((name, _, _), value)| (name.clone(), value.clone()))
                    .collect(),
                Arguments::Positional(_) => schema
                    .fields
                    .iter()
                    .zip(values)
                    .map(|((name, _), value)| (name.clone(), value.clone()))
                    .collect(),
            };
            return Some(Value::Aggregate {
                ty: ty.clone(),
                fields,
            });
        }
        if schema.kind == "enum" && target.len() > 1 && target[..target.len() - 1].join(".") == *ty
        {
            let variant = target.last()?;
            let fields = &schema.variants.iter().find(|(name, _)| name == variant)?.1;
            let values = match arguments {
                Arguments::Positional(_) => values.to_vec(),
                Arguments::Named(arguments) => fields
                    .iter()
                    .map(|(field, _)| {
                        arguments
                            .iter()
                            .position(|(name, _, _)| name == field)
                            .and_then(|index| values.get(index))
                            .cloned()
                            .unwrap_or(Value::Plain)
                    })
                    .collect(),
            };
            return Some(Value::Variants {
                ty: ty.clone(),
                variants: BTreeMap::from([(variant.clone(), values)]),
            });
        }
        None
    }

    pub(super) fn collection_operation(
        &self,
        expression: &Expression,
        values: &[Value],
    ) -> Option<Value> {
        use crate::DataOperation::*;
        let operation = self.checked.fact_data_operations(&expression.range)?;
        let first = values.first()?;
        let collection_type = match &expression.kind {
            ExpressionKind::Call {
                arguments: Arguments::Positional(values),
                ..
            }
            | ExpressionKind::GenericCall {
                arguments: Arguments::Positional(values),
                ..
            } => values
                .first()
                .and_then(|value| self.checked.expression_type(value.range))
                .map_or_else(String::new, ToString::to_string),
            _ => String::new(),
        };
        let option = |value| {
            let ty = self
                .checked
                .expression_type(expression.range)
                .unwrap()
                .to_string();
            Value::Variants {
                ty,
                variants: BTreeMap::from([("None".into(), vec![]), ("Some".into(), vec![value])]),
            }
        };
        Some(match operation {
            ListAt => {
                let at = expression.range;
                first.project(
                    Projection::Element(
                        collection_type.into(),
                        (at.file_id.0, at.start_byte, at.end_byte, at.instance, 0),
                    ),
                    self.typed(self.checked.expression_type(expression.range)?),
                )
            }
            ListGet | MapGet => {
                let fallback =
                    self.variant_field(self.checked.expression_type(expression.range), "Some", 0);
                let at = expression.range;
                option(first.project(
                    Projection::Element(
                        collection_type.into(),
                        (at.file_id.0, at.start_byte, at.end_byte, at.instance, 0),
                    ),
                    fallback,
                ))
            }
            ListAppend | ListBufferAppend | MapInsert | MapBufferInsert | ListSet => {
                let added = values.last()?.clone();
                let fallback = match self.checked.expression_type(expression.range) {
                    Some(Type::List(element)) => self.typed(element),
                    Some(Type::Map(_, value)) => self.typed(value),
                    _ => Value::Plain,
                };
                let mut element =
                    first.project(Projection::AllElements(collection_type.into()), fallback);
                element.join(added);
                let collection = Value::Collection(Box::new(element));
                if *operation == ListSet {
                    option(collection)
                } else {
                    collection
                }
            }
            ListRemove => option(first.clone()),
            MapRemove | ListBufferReserve | ListSlice | CollectionFinish => first.clone(),
            ListConcatAll => {
                let Type::List(element) = self.checked.expression_type(expression.range)? else {
                    return None;
                };
                let part = Type::List(element.clone());
                let lists = first.project(
                    Projection::AllElements(collection_type.into()),
                    self.typed(&part),
                );
                Value::Collection(Box::new(lists.project(
                    Projection::AllElements(part.to_string().into()),
                    self.typed(element),
                )))
            }
            MapEntries => {
                let Type::List(entry) = self.checked.expression_type(expression.range)? else {
                    return None;
                };
                let Type::Named(entry) = entry.as_ref() else {
                    return None;
                };
                let [(_, key), (_, value)] = self.checked.memo_schema(entry)?.fields.as_slice()
                else {
                    return None;
                };
                Value::Collection(Box::new(Value::Aggregate {
                    ty: entry.clone(),
                    fields: BTreeMap::from([
                        ("key".into(), self.typed(key)),
                        (
                            "value".into(),
                            first.project(
                                Projection::AllElements(collection_type.into()),
                                self.typed(value),
                            ),
                        ),
                    ]),
                }))
            }
            _ => return None,
        })
    }
}
