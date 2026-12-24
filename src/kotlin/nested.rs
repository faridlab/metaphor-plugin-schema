//! Data classes for the types a module's fields are typed by.
//!
//! The shared parser stores a field typed by a `types:` entry as one JSON column, which is what
//! a database needs. An app reads the JSON inside it, so this module looks at the declared type
//! again and records, in [`ModuleSchema::type_defs`], every type the generated code has to
//! declare.

use std::collections::{BTreeSet, HashMap};

use indexmap::IndexMap;

use crate::ast::{Field, ModuleSchema, TypeDef, TypeDefField, TypeRef};
use crate::kotlin::error::{MobileGenError, Result};
use crate::kotlin::lang::named_types;
use crate::parser::yaml_parser::{
    resolve_shared_types, YamlField, YamlModelSchema, YamlSharedType,
};

/// The audit columns every model shares. Generated code holds them as the `Metadata` map.
const METADATA: &str = "Metadata";

type TypeFields = IndexMap<String, YamlField>;

/// What a module's schema files declare, gathered before any of it is generated.
#[derive(Default)]
pub(super) struct Declarations {
    /// `shared_types:` of the index file.
    shared: IndexMap<String, TypeFields>,
    /// `types:` of the model files and of single models.
    local: IndexMap<String, TypeFields>,
    /// Names `types:` declares twice with different fields.
    conflicting: BTreeSet<String>,
    /// The fields of each model as written.
    model_fields: HashMap<String, TypeFields>,
}

impl Declarations {
    pub(super) fn add_shared(&mut self, shared: &IndexMap<String, YamlSharedType>) {
        self.shared.extend(resolve_shared_types(shared));
    }

    pub(super) fn add_model_file(&mut self, file: &YamlModelSchema) {
        for def in &file.types {
            self.add_local(&def.name, &def.fields);
        }
        for model in &file.models {
            for (name, fields) in &model.types {
                self.add_local(name, fields);
            }
            self.model_fields
                .insert(model.name.clone(), model.fields.clone());
        }
    }

    fn add_local(&mut self, name: &str, fields: &TypeFields) {
        match self.local.get(name) {
            None => {
                self.local.insert(name.to_string(), fields.clone());
            }
            Some(known) if same(known, fields) => {}
            Some(_) => {
                self.conflicting.insert(name.to_string());
            }
        }
    }

    fn get(&self, name: &str) -> Option<&TypeFields> {
        if name == METADATA {
            return None;
        }
        self.local.get(name).or_else(|| self.shared.get(name))
    }

    /// Fill `schema.type_defs` with the types its fields need. With `typed`, first give the
    /// fields the parser turned into JSON columns their declared type back.
    pub(super) fn apply(&self, schema: &mut ModuleSchema, typed: bool) -> Result<()> {
        if typed {
            for model in &mut schema.models {
                let Some(declared) = self.model_fields.get(&model.name) else {
                    continue;
                };
                for field in &mut model.fields {
                    if let Some(written) = declared.get(&field.name) {
                        self.retype(field, written)?;
                    }
                }
            }
        }

        let taken: BTreeSet<String> = schema
            .models
            .iter()
            .map(|m| m.name.clone())
            .chain(schema.enums.iter().map(|e| e.name.clone()))
            .collect();
        let mut wanted: Vec<String> = schema
            .models
            .iter()
            .flat_map(|m| &m.fields)
            .flat_map(|f| named_types(&f.type_ref))
            .map(str::to_string)
            .collect();
        let mut seen = BTreeSet::new();
        let mut next = 0;
        while let Some(name) = wanted.get(next).cloned() {
            next += 1;
            let Some(fields) = self.get(&name) else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            if self.conflicting.contains(&name) {
                return Err(MobileGenError::SchemaParse(format!(
                    "type '{name}' is declared twice with different fields; \
                     a module has one data class per type name"
                )));
            }
            if taken.contains(&name) {
                // `types:` and a model or enum share the name: the model or enum is generated.
                if typed && self.local.contains_key(&name) {
                    return Err(MobileGenError::SchemaParse(format!(
                        "type '{name}' has the same name as a model or an enum"
                    )));
                }
                continue;
            }
            let def = type_def(&name, fields)?;
            wanted.extend(
                def.fields
                    .iter()
                    .flat_map(|f| named_types(&f.type_ref))
                    .map(str::to_string),
            );
            schema.type_defs.push(def);
        }
        Ok(())
    }

    /// Replace a field's JSON column type with what the schema wrote, where that names a type or
    /// an optional list.
    fn retype(&self, field: &mut Field, written: &YamlField) -> Result<()> {
        let names_a_type = written
            .get_type_name()
            .is_some_and(|name| self.get(&name).is_some());
        if names_a_type {
            let declared = written
                .clone()
                .into_field(field.name.clone())
                .map_err(MobileGenError::SchemaParse)?;
            field.type_ref = declared.type_ref;
            field.attributes = declared.attributes;
        }
        keep_list_optional(&mut field.type_ref, written);
        Ok(())
    }
}

fn same(a: &TypeFields, b: &TypeFields) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// The shared parser reads `T[]?` as a required list. An app must accept its absence.
fn keep_list_optional(type_ref: &mut TypeRef, written: &YamlField) {
    let written = match written {
        YamlField::Simple(s) => s,
        YamlField::Full { field_type, .. } => field_type,
    };
    if written.trim().ends_with("[]?") && matches!(type_ref, TypeRef::Array(_)) {
        *type_ref = TypeRef::Optional(Box::new(type_ref.clone()));
    }
}

fn type_def(name: &str, fields: &TypeFields) -> Result<TypeDef> {
    let fields = fields
        .iter()
        .map(|(field_name, written)| {
            let mut field = written
                .clone()
                .into_field(field_name.clone())
                .map_err(MobileGenError::SchemaParse)?;
            keep_list_optional(&mut field.type_ref, written);
            Ok(TypeDefField {
                name: field.name,
                type_ref: field.type_ref,
                attributes: field.attributes,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(TypeDef {
        name: name.to_string(),
        fields,
        ..Default::default()
    })
}
