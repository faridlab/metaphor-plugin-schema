//! Entity (data class) generator

use crate::ast::model::AttributeValue;
use crate::ast::{Field, Model, ModuleSchema};
use crate::kotlin::error::{MobileGenError, Result};
use crate::kotlin::generators::GenerationResult;
use crate::kotlin::generators::MobileGenerator;
use crate::kotlin::generators::{is_data_class, write_generated_file};
use crate::kotlin::lang::named_types;
use std::path::{Path, PathBuf};

/// Context data for entity template rendering
#[derive(Debug, Clone, serde::Serialize)]
pub struct EntityData {
    /// Base package name (e.g., "com.bersihir")
    pub base_package: String,
    /// Package name
    pub package: String,
    /// Entity name (PascalCase)
    pub name: String,
    /// Collection name (snake_case plural); empty for a `types:` entry, which is no record
    pub collection: String,
    /// Entity fields
    pub fields: Vec<FieldData>,
    /// Entity imports
    pub imports: Vec<String>,
    /// Whether this entity has soft delete
    pub has_soft_delete: bool,
    /// Whether this entity has soft delete AND has a metadata field
    pub has_soft_delete_with_metadata: bool,
    /// Whether this entity has any Map<String, Any?> fields
    pub has_map_any: bool,
    /// Primary key field name
    pub primary_key: Option<String>,
    /// Entity description
    pub description: Option<String>,
}

/// Field data for template rendering
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldData {
    /// Field name (camelCase)
    pub name: String,
    /// Original field name (snake_case)
    pub original_name: String,
    /// Kotlin type
    pub kotlin_type: String,
    /// Whether field is nullable
    pub is_nullable: bool,
    /// Whether field is the primary key
    pub is_primary_key: bool,
    /// Whether field has default value
    pub has_default: bool,
    /// Default value as string
    pub default_value: Option<String>,
    /// Field description
    pub description: Option<String>,
    /// Whether field contains sensitive data (passwords, tokens, secrets)
    pub is_sensitive: bool,
    /// Whether the Kotlin type contains a Map (for @Contextual annotation)
    pub kotlin_type_contains_map: bool,
    /// The JSON key, when the service spells it differently from the property
    pub wire_name: Option<String>,
}

impl EntityData {
    /// Create entity data from a model
    pub fn from_model(
        generator: &MobileGenerator,
        model: &Model,
        package: &str,
        base_package: &str,
    ) -> Result<Self> {
        let fields = model
            .fields
            .iter()
            .map(|f| FieldData::from_field(generator, f))
            .collect::<Result<Vec<_>>>()?;

        // Get primary key field name (Kotlin property name)
        let primary_key = model
            .primary_key()
            .map(|f| generator.type_mapper.to_kotlin_property_name(&f.name));

        // Collect imports needed
        let mut imports: Vec<String> = vec![];
        let needs_contextual = fields.iter().any(|f| f.kotlin_type_contains_map);

        if needs_contextual {
            imports.push("kotlinx.serialization.Contextual".to_string());
        }

        // Module-first package format: {base_package}.{module}.domain.entity
        // -> the module is the first segment after the base package.
        let module_name = package
            .strip_prefix(&format!("{}.", base_package))
            .and_then(|rest| rest.split('.').next())
            .unwrap_or("common");

        for (field, source) in fields.iter().zip(&model.fields) {
            let mentions = |name: &str| {
                field
                    .kotlin_type
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word == name)
            };
            for name in ["Instant", "LocalDate", "LocalTime"] {
                if mentions(name) {
                    imports.push(format!("kotlinx.datetime.{name}"));
                }
            }
            if mentions("Duration") {
                imports.push("kotlin.time.Duration".to_string());
            }
            if mentions("JsonElement") {
                imports.push("kotlinx.serialization.json.JsonElement".to_string());
            }

            // Enums live in the enums subdirectory of the same module.
            let declared = if source.has_attribute("audit_metadata") {
                vec!["Metadata"]
            } else {
                named_types(&source.type_ref)
            };
            for type_name in declared {
                if !generator.type_mapper.is_alias(type_name) && !Self::is_builtin_type(type_name) {
                    imports.push(format!(
                        "{}.{}.domain.enums.{}",
                        base_package, module_name, type_name
                    ));
                }
            }
        }

        // Check if entity has a metadata field
        let has_metadata_field = fields.iter().any(|f| f.original_name == "metadata");
        // Check if entity has an explicit `is_deleted` schema field — if so, the
        // derived `val isDeleted` helper must be suppressed to avoid a duplicate
        // declaration (Conflicting declarations / overload-resolution ambiguity).
        let has_is_deleted_field = fields.iter().any(|f| f.original_name == "is_deleted");
        // Check if any field uses Map<String, Any?>
        let has_map_any = fields
            .iter()
            .any(|f| f.kotlin_type.contains("Map<String, Any?>"));

        Ok(Self {
            base_package: base_package.to_string(),
            package: package.to_string(),
            name: model.name.clone(),
            collection: model.collection_name(),
            fields,
            imports: {
                use indexmap::IndexSet;
                let set: IndexSet<_> = imports.into_iter().collect();
                set.into_iter().collect()
            },
            has_soft_delete: model.has_soft_delete(),
            has_soft_delete_with_metadata: model.has_soft_delete()
                && has_metadata_field
                && !has_is_deleted_field,
            has_map_any,
            primary_key,
            description: None,
        })
    }

    /// Create entity data from a model with base package
    pub fn from_model_with_base(
        generator: &MobileGenerator,
        model: &Model,
        package: &str,
        base_package: &str,
    ) -> Result<Self> {
        Self::from_model(generator, model, package, base_package)
    }

    /// Check if a type name is a built-in Kotlin/stdlib type
    fn is_builtin_type(type_name: &str) -> bool {
        matches!(
            type_name,
            "String"
                | "Int"
                | "Long"
                | "Double"
                | "Float"
                | "Boolean"
                | "ByteArray"
                | "Unit"
                | "Any"
                | "List"
                | "Map"
                | "Set"
                | "Collection"
                | "Instant"
                | "LocalDate"
                | "LocalTime"
                | "Duration"
                | "UUID"
                | "Pair"
                | "Triple"
                | "Array"
                | "CharSequence"
                | "Number"
                | "Comparable"
                | "Enum"
                | "Throwable"
                | "Nothing"
                | "JsonElement"
                | "JsonObject"
                | "JsonArray"
                | "JsonPrimitive"
        )
    }

    /// Get the relative file path for this entity
    /// Outputs to: domain/{module}/entity/{Entity}.kt
    pub fn relative_path(&self, module_name: &str) -> String {
        format!("{}/domain/entity/{}.kt", module_name, self.name)
    }

    /// Get the file path for this entity
    /// Outputs to: domain/{module}/entity/{Entity}.kt
    #[deprecated(note = "Use relative_path() with write_generated_file() instead")]
    pub fn file_path(&self, base_dir: &Path, module_name: &str) -> PathBuf {
        base_dir.join(self.relative_path(module_name))
    }
}

impl FieldData {
    /// Create field data from a schema field
    pub fn from_field(generator: &MobileGenerator, field: &Field) -> Result<Self> {
        let kotlin_type = generator.type_mapper.to_kotlin_field_type(field);
        let is_nullable = field.type_ref.is_optional();
        let kotlin_type_contains_map = kotlin_type.contains("Map<");

        let default_value = match field.default_value() {
            Some(AttributeValue::String(s)) => Some(format!("\"{}\"", s)),
            Some(AttributeValue::Int(i)) => Some(i.to_string()),
            Some(AttributeValue::Float(f)) => Some(f.to_string()),
            Some(AttributeValue::Bool(b)) => Some(b.to_string()),
            Some(AttributeValue::Ident(s)) => Some(s.clone()),
            Some(AttributeValue::Array(_)) => Some("emptyList()".to_string()),
            Some(AttributeValue::Object(_)) => Some("emptyMap()".to_string()),
            None => None,
        };

        let has_default = default_value.is_some();

        // Detect sensitive field names (passwords, tokens, secrets)
        let is_sensitive = is_sensitive_field(&field.name);

        let camel_case_name = generator.type_mapper.to_kotlin_property_name(&field.name);

        Ok(Self {
            name: camel_case_name,
            original_name: field.name.clone(),
            kotlin_type,
            is_nullable,
            is_primary_key: field.is_primary_key(),
            has_default,
            default_value,
            description: None,
            is_sensitive,
            kotlin_type_contains_map,
            wire_name: generator.wire_name(&field.name),
        })
    }
}

/// Check if a field name suggests sensitive data
/// Detects passwords, tokens, secrets, and similar sensitive fields
fn is_sensitive_field(name: &str) -> bool {
    let name_lower = name.to_lowercase();
    name_lower.contains("password")
        || name_lower.contains("token")
        || name_lower.contains("secret")
        || name_lower.contains("hash")
        || name_lower.contains("salt")
        || name_lower.contains("pin")
        || name_lower.contains("credential")
        || name_lower.contains("key")
        || name_lower.ends_with("_hash")
}

/// Generate entity data classes for all models in a schema
pub fn generate_entities(
    generator: &MobileGenerator,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<GenerationResult> {
    let mut result = GenerationResult::default();

    for model in &schema.models {
        if generator.is_disabled_for_model(model, crate::kotlin::config::GenerationTarget::Entities)
        {
            continue;
        }
        match generate_entity(generator, model, false, schema, output_dir) {
            Ok(Some(path)) => {
                result.generated_files.push(path);
                result.entities_count += 1;
            }
            Ok(None) => {
                result.skipped_files.push(model.name.clone().into());
            }
            Err(e) => return Err(e),
        }
    }

    for def in &schema.type_defs {
        let mut shape = Model::new(&def.name);
        shape.fields = def
            .fields
            .iter()
            .map(|f| {
                let mut field = Field::new(&f.name, f.type_ref.clone());
                field.attributes.clone_from(&f.attributes);
                field
            })
            .collect();
        match generate_entity(generator, &shape, true, schema, output_dir)? {
            Some(path) => {
                result.generated_files.push(path);
                result.entities_count += 1;
            }
            None => result.skipped_files.push(def.name.clone().into()),
        }
    }

    Ok(result)
}

/// Generate a single entity data class
fn generate_entity(
    generator: &MobileGenerator,
    model: &Model,
    nested: bool,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<Option<PathBuf>> {
    let module_name = &schema.name;
    // Get package from generator and format for entity layer
    // Format: {base_package}.domain.{module}.entity
    let module_lower = module_name.to_lowercase();
    let base_package = &generator.package_name;
    let package_name = format!("{}.{}.domain.entity", base_package, module_lower);
    let mut entity_data =
        EntityData::from_model_with_base(generator, model, &package_name, base_package)?;
    if nested {
        entity_data.collection = String::new();
    }
    // A field typed by another data class needs no import: they share this package.
    let enums_package = format!("{}.{}.domain.enums.", base_package, module_lower);
    entity_data.imports.retain(|import| {
        import
            .strip_prefix(&enums_package)
            .is_none_or(|name| !is_data_class(schema, name))
    });

    // Render the template
    let content = generator
        .handlebars
        .render("entity", &entity_data)
        .map_err(|e| MobileGenError::template(format!("Entity template error: {}", e)))?;

    // Write file using helper - use base package from generator
    let relative_path = entity_data.relative_path(module_name);
    match write_generated_file(
        output_dir,
        base_package,
        &relative_path,
        &content,
        generator.skip_existing,
    )? {
        crate::kotlin::generators::WriteOutcome::Written(path) => Ok(Some(path)),
        crate::kotlin::generators::WriteOutcome::Skipped(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    include!("entity_test.rs");
}
