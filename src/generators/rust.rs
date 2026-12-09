//! Rust code generator
//!
//! Generates Rust structs and enums from schema.
//!
//! ## Entity Trait
//!
//! Generated entities implement the `Entity` trait providing:
//! - `id()` - Get entity identifier
//! - `is_new()` - Check if entity is newly created
//! - `created_at()` / `updated_at()` - Timestamp accessors
//!
//! ## Generated Entity Methods
//!
//! Each entity includes methods based on its fields:
//! - Relationship accessors
//! - Status checkers (is_active(), is_deleted(), etc.)
//! - Computed properties

use super::includable_relations::includable_relations;
use super::{GenerateError, GeneratedOutput, Generator};
use crate::ast::hook::StateMachine;
use crate::ast::{AttributeValue, Entity, EntityMethod, EnumDef, Model, PrimitiveType, TypeRef};
use crate::resolver::ResolvedSchema;
use crate::utils::{escape_rust_keyword, to_pascal_case, to_snake_case};
use std::fmt::Write;
use std::path::PathBuf;

/// Generates Rust code from schema
pub struct RustGenerator;

/// A model's secrets as response keys (camelCase): its `@sensitive` and `@hashed`
/// fields, which no generic response carries.
fn secret_keys(model: &Model) -> Vec<String> {
    model
        .fields
        .iter()
        .filter(|f| f.has_attribute("sensitive") || f.has_attribute("hashed"))
        .map(|f| crate::webgen::parser::to_camel_case(&f.name))
        .collect()
}

/// Appends one formatted line to generated source. Writing to a `String` cannot fail, so the
/// unwrap lives here once, rather than at every line a template emits.
#[allow(clippy::unwrap_used, reason = "fmt::Write for String never returns an error")]
pub(crate) fn push_line(out: &mut String, line: std::fmt::Arguments<'_>) {
    writeln!(out, "{line}").unwrap();
}

/// `Type::default()` for a Rust type written out in full, the form clippy's
/// `default_trait_access` wants in place of a bare `Default::default()`. A generic type needs
/// the qualified `<Type>::default()` spelling to parse in expression position.
pub(crate) fn default_call(rust_type: &str) -> String {
    if rust_type.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':') {
        format!("{rust_type}::default()")
    } else {
        format!("<{rust_type}>::default()")
    }
}

/// The most `apply_patch` match arms that stay under clippy's 100-line function limit once
/// rustfmt has laid each arm out over five lines.
const MAX_PATCH_ARMS: usize = 19;

/// The most `bool` fields clippy accepts in one struct (`struct_excessive_bools`).
pub(crate) const MAX_CLIPPY_BOOLS: usize = 3;

/// The most parameters clippy accepts on one function (`too_many_arguments`).
const MAX_CLIPPY_ARGUMENTS: usize = 7;

/// The argument a generated constructor or builder takes the current time through. Domain code
/// never reads the clock (NS06): the edge reads it and passes it in.
const CLOCK_PARAM: &str = "now";

impl RustGenerator {
    pub fn new() -> Self {
        Self
    }

    /// Check if model has audit metadata JSONB field (new pattern)
    /// Only checks for @audit_metadata attribute to avoid ambiguity with non-audit metadata fields
    fn has_audit_metadata(&self, model: &Model) -> bool {
        model
            .fields
            .iter()
            .any(|f| f.has_attribute("audit_metadata"))
    }

    /// Check if model has a created_at field (legacy pattern)
    fn has_created_at(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| f.name == "created_at")
    }

    /// Check if model has an updated_at field (legacy pattern)
    fn has_updated_at(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| f.name == "updated_at")
    }

    /// Check if model has soft delete (deleted_at field) (legacy pattern)
    fn has_soft_delete(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| f.name == "deleted_at")
    }

    /// Check if model has an is_deleted boolean field
    fn has_is_deleted_field(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| f.name == "is_deleted")
    }

    /// Check if a specific field is optional (wrapped in Option<>)
    fn is_field_optional(&self, model: &Model, field_name: &str) -> bool {
        model
            .fields
            .iter()
            .find(|f| f.name == field_name)
            .map(|f| matches!(f.type_ref, TypeRef::Optional(_)))
            .unwrap_or(false)
    }

    /// Get the Rust type for a specific field (planned for future validation)
    fn _get_field_type(&self, model: &Model, field_name: &str) -> Option<String> {
        model
            .fields
            .iter()
            .find(|f| f.name == field_name)
            .map(|f| self.type_to_rust(&f.type_ref))
    }

    /// Check if model has a status field (planned for future status handling)
    fn _has_status_field(&self, model: &Model) -> bool {
        model
            .fields
            .iter()
            .any(|f| f.name == "status" || f.name.ends_with("_status"))
    }

    /// Check if model has a field with @hashed attribute (for password hashing)
    fn has_hashed_field(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| f.has_attribute("hashed"))
    }

    /// Get the hashed field name (e.g., "password_hash")
    fn get_hashed_field_name<'a>(&self, model: &'a Model) -> Option<&'a str> {
        model
            .fields
            .iter()
            .find(|f| f.has_attribute("hashed"))
            .map(|f| f.name.as_str())
    }

    /// Check if hashed field is optional
    fn is_hashed_field_optional(&self, model: &Model) -> bool {
        model
            .fields
            .iter()
            .find(|f| f.has_attribute("hashed"))
            .map(|f| f.type_ref.is_optional())
            .unwrap_or(false)
    }

    /// Return the hook carrying this model's state machine, if any.
    ///
    /// Looks through `schema.schema.hooks` for a hook associated with this model
    /// (matched by `model_ref` or `name`) that carries a `state_machine` definition.
    ///
    /// State-machine TYPE names derive from the HOOK's name (see
    /// `StateMachineGenerator::generate_hook_file`), so every entity-side
    /// reference must use the hook name too — deriving them from the model
    /// name breaks whenever the two differ.
    fn find_state_machine_hook<'a>(
        &self,
        model: &Model,
        schema: &'a ResolvedSchema,
    ) -> Option<&'a crate::ast::hook::Hook> {
        schema.schema.hooks.iter().find(|h| {
            (h.model_ref == model.name || h.name == model.name) && h.state_machine.is_some()
        })
    }

    /// Return the `StateMachine` config for this model if its hook defines one.
    fn find_state_machine_field<'a>(
        &self,
        model: &Model,
        schema: &'a ResolvedSchema,
    ) -> Option<&'a StateMachine> {
        self.find_state_machine_hook(model, schema)
            .and_then(|h| h.state_machine.as_ref())
    }

    /// Get the primary key field name
    fn get_pk_field<'a>(&self, model: &'a Model) -> &'a str {
        model
            .fields
            .iter()
            .find(|f| f.is_primary_key())
            .map(|f| f.name.as_str())
            .unwrap_or("id")
    }

    /// Get the primary key type
    fn get_pk_type(&self, model: &Model) -> String {
        model
            .fields
            .iter()
            .find(|f| f.is_primary_key())
            .map(|f| self.type_to_rust(&f.type_ref))
            .unwrap_or_else(|| "Uuid".to_string())
    }

    /// Generate strongly-typed ID newtype for an entity
    fn generate_typed_id(&self, entity_name: &str, output: &mut String) {
        let id_type = format!("{}Id", entity_name);

        push_line(output, format_args!("/// Strongly-typed ID for `{}`", entity_name));
        writeln!(
            output,
            "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]"
        )
        .unwrap();
        writeln!(output, "#[serde(transparent)]").unwrap();
        writeln!(output, "pub struct {}(pub Uuid);", id_type).unwrap();
        writeln!(output).unwrap();
        writeln!(output, "impl {} {{", id_type).unwrap();
        output.push_str("    #[must_use]\n");
        writeln!(output, "    pub fn new(id: Uuid) -> Self {{ Self(id) }}").unwrap();
        output.push_str("    #[must_use]\n");
        writeln!(
            output,
            "    pub fn generate() -> Self {{ Self(Uuid::new_v4()) }}"
        )
        .unwrap();
        output.push_str("    #[must_use]\n");
        writeln!(output, "    pub fn into_inner(self) -> Uuid {{ self.0 }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "impl std::fmt::Display for {} {{", id_type).unwrap();
        writeln!(
            output,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        )
        .unwrap();
        writeln!(output, "        write!(f, \"{{}}\", self.0)").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "impl std::str::FromStr for {} {{", id_type).unwrap();
        writeln!(output, "    type Err = uuid::Error;").unwrap();
        writeln!(
            output,
            "    fn from_str(s: &str) -> Result<Self, Self::Err> {{"
        )
        .unwrap();
        writeln!(output, "        Ok(Self(Uuid::parse_str(s)?))").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "impl From<Uuid> for {} {{", id_type).unwrap();
        writeln!(output, "    fn from(id: Uuid) -> Self {{ Self(id) }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "impl From<{}> for Uuid {{", id_type).unwrap();
        writeln!(output, "    fn from(id: {}) -> Self {{ id.0 }}", id_type).unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // AsRef<Uuid> — enables generic code to access inner Uuid by reference
        writeln!(output, "impl AsRef<Uuid> for {} {{", id_type).unwrap();
        writeln!(output, "    fn as_ref(&self) -> &Uuid {{ &self.0 }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Deref — allows transparent use as &Uuid
        writeln!(output, "impl std::ops::Deref for {} {{", id_type).unwrap();
        writeln!(output, "    type Target = Uuid;").unwrap();
        writeln!(output, "    fn deref(&self) -> &Self::Target {{ &self.0 }}").unwrap();
        writeln!(output, "}}").unwrap();
    }

    /// Find the Entity definition for a model (if exists)
    fn find_entity_for_model<'a>(
        &self,
        model: &Model,
        schema: &'a ResolvedSchema,
    ) -> Option<&'a Entity> {
        schema
            .schema
            .entities
            .iter()
            .find(|e| e.model_ref == model.name)
    }

    /// Check if a field is an audit/system field that should be auto-defaulted in constructors
    fn is_system_field(&self, field: &crate::ast::Field, model: &Model) -> bool {
        let pk_field = self.get_pk_field(model);
        let system_names = [
            "created_at",
            "updated_at",
            "deleted_at",
            "created_by",
            "updated_by",
            "deleted_by",
            "is_deleted",
        ];
        field.name == pk_field
            || field.has_attribute("audit_metadata")
            || system_names.contains(&field.name.as_str())
    }

    /// Get the default value expression for a field in the new() constructor
    fn field_default_expr(&self, field: &crate::ast::Field, model: &Model) -> String {
        let pk_field = self.get_pk_field(model);
        let pk_type = self.get_pk_type(model);

        if field.name == pk_field {
            if pk_type.starts_with("Option<") {
                "None".to_string()
            } else if pk_type == "Uuid" {
                "Uuid::new_v4()".to_string()
            } else {
                default_call(&pk_type)
            }
        } else if field.has_attribute("audit_metadata") {
            "AuditMetadata::default()".to_string()
        } else if field.type_ref.is_optional() {
            "None".to_string()
        } else {
            // System timestamp fields take the `now` the caller passes in (domain code never
            // reads the clock, NS06); everything else uses Default::default() (bool defaults to
            // false, numbers to 0, String to "", etc.)
            match field.name.as_str() {
                "created_at" | "updated_at" => CLOCK_PARAM.to_string(),
                _ => default_call(&self.type_to_rust(&field.type_ref)),
            }
        }
    }

    /// Whether `new()` stamps a system timestamp, and so takes the time as its last argument.
    fn new_reads_clock(&self, model: &Model) -> bool {
        model.fields.iter().any(|f| {
            (self.is_system_field(f, model) || f.type_ref.is_optional())
                && self.field_default_expr(f, model) == CLOCK_PARAM
        })
    }

    /// Whether the builder stamps a time default (a system timestamp or a `@default(now)`
    /// column), and so builds through `build_at(now)`; `build()` passes the system clock's time
    /// from the infrastructure edge (`src/infrastructure/persistence/entity_io/`).
    fn build_reads_clock(&self, model: &Model, schema: &ResolvedSchema) -> bool {
        model.fields.iter().any(|f| {
            if self.is_system_field(f, model) {
                self.field_default_expr(f, model) == CLOCK_PARAM
            } else {
                !f.type_ref.is_optional()
                    && self.builder_field_default_expr(f, schema).as_deref() == Some(CLOCK_PARAM)
            }
        })
    }

    /// Get the builder default expression for a field's @default attribute.
    /// Returns None if the field has no @default.
    fn builder_field_default_expr(
        &self,
        field: &crate::ast::Field,
        schema: &ResolvedSchema,
    ) -> Option<String> {
        let attr_value = field.default_value()?;
        let rust_type = self.type_to_rust(&field.type_ref);
        let is_decimal = matches!(rust_type.as_str(), "Decimal");

        match attr_value {
            AttributeValue::Ident(ident) => {
                match ident.as_str() {
                    "uuid" => Some("Uuid::new_v4()".to_string()),
                    "now" => Some(CLOCK_PARAM.to_string()),
                    "true" => Some("true".to_string()),
                    "false" => Some("false".to_string()),
                    _ => {
                        // Check if field type is a schema-defined enum
                        let is_enum = schema
                            .schema
                            .enums
                            .iter()
                            .any(|e| to_pascal_case(&e.name) == rust_type);
                        if is_enum {
                            // Use Default::default() — generated enums always impl Default
                            Some(format!("{}::default()", rust_type))
                        } else {
                            Some(default_call(&rust_type))
                        }
                    }
                }
            }
            AttributeValue::String(s) => {
                let s_trimmed = s.trim();
                // A list field's `{}` or `[]` default is the empty list (the DDL's `DEFAULT '{}'`
                // is an empty Postgres array), not a JSON object.
                if rust_type.starts_with("Vec<") && matches!(s_trimmed, "{}" | "[]") {
                    return Some("Vec::new()".to_string());
                }
                if s_trimmed.starts_with('{') || s_trimmed.starts_with('[') {
                    Some(format!("serde_json::json!({})", s_trimmed))
                } else if s.is_empty() {
                    Some("String::new()".to_string())
                } else {
                    Some(format!("\"{}\".to_string()", s))
                }
            }
            AttributeValue::Int(i) => {
                if is_decimal {
                    Some(format!("Decimal::from({})", i))
                } else {
                    Some(format!("{}", i))
                }
            }
            AttributeValue::Float(f) => {
                if is_decimal {
                    Some(format!("Decimal::try_from({}_f64).unwrap_or_default()", f))
                } else {
                    Some(format!("{}_f64", f))
                }
            }
            AttributeValue::Bool(b) => Some(format!("{}", b)),
            _ => None,
        }
    }

    /// Generate entity methods implementation block
    fn generate_entity_methods(
        &self,
        model: &Model,
        entity: Option<&Entity>,
        state_machine: Option<&StateMachine>,
        sm_type_name: Option<&str>,
        enums: &[EnumDef],
        output: &mut String,
    ) {
        let name = &model.name;
        let pk_field = self.get_pk_field(model);
        let pk_type = self.get_pk_type(model);

        writeln!(output).unwrap();
        writeln!(output, "impl {} {{", name).unwrap();

        // Builder static method
        push_line(output, format_args!("    /// Create a builder for `{}`", name));
        output.push_str("    #[must_use]\n");
        writeln!(output, "    pub fn builder() -> {}Builder {{", name).unwrap();
        // Qualified call: a builder field literally named `default` emits an
        // inherent `fn default(self, ..)` setter that shadows the trait method.
        writeln!(output, "        <{}Builder as Default>::default()", name).unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Constructor: new() with required fields
        {
            // Collect constructor params (required, non-system fields)
            let param_fields: Vec<&crate::ast::Field> = model
                .fields
                .iter()
                .filter(|f| !self.is_system_field(f, model) && !f.type_ref.is_optional())
                .collect();

            // Build parameter list
            let mut params: Vec<String> = param_fields
                .iter()
                .map(|f| {
                    let rust_type = self.type_to_rust(&f.type_ref);
                    let field_name = escape_rust_keyword(&f.name);
                    format!("{}: {}", field_name, rust_type)
                })
                .collect();
            let stamps = self.new_reads_clock(model);
            if stamps {
                params.push(format!("{CLOCK_PARAM}: DateTime<Utc>"));
            }

            push_line(output, format_args!("    /// Create a new `{}` with required fields", name));
            if stamps {
                // The entity is pure domain code: the caller (a service at the edge) reads
                // the clock and passes the time in.
                output.push_str("    ///\n    /// `now` stamps its creation and update times.\n");
            }
            output.push_str("    #[must_use]\n");
            // The signature is public API (one parameter per required column), so these lints
            // cannot be removed; `builder()` is the way to build a wide entity.
            let bool_params = param_fields
                .iter()
                .filter(|f| self.type_to_rust(&f.type_ref) == "bool")
                .count();
            let mut wide_lints = Vec::new();
            if params.len() > MAX_CLIPPY_ARGUMENTS {
                wide_lints.push("clippy::too_many_arguments");
            }
            if bool_params > MAX_CLIPPY_BOOLS {
                wide_lints.push("clippy::fn_params_excessive_bools");
            }
            if !wide_lints.is_empty() {
                push_line(output, format_args!(
                    "    #[allow({}, reason = \"one parameter per required column; use builder() for a wide entity\")]",
                    wide_lints.join(", ")
                ));
            }
            writeln!(output, "    pub fn new({}) -> Self {{", params.join(", ")).unwrap();
            writeln!(output, "        Self {{").unwrap();

            for field in &model.fields {
                let field_name = escape_rust_keyword(&field.name);
                if self.is_system_field(field, model) || field.type_ref.is_optional() {
                    writeln!(
                        output,
                        "            {}: {},",
                        field_name,
                        self.field_default_expr(field, model)
                    )
                    .unwrap();
                } else {
                    writeln!(output, "            {},", field_name).unwrap();
                }
            }

            writeln!(output, "        }}").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // ID accessor
        writeln!(output, "    /// Get the entity's unique identifier").unwrap();
        if pk_type.starts_with("Option<") {
            output.push_str("    ///\n");
            output.push_str("    /// # Panics\n");
            output.push_str("    ///\n");
            output.push_str("    /// Panics if the entity has not been given an id yet; check `is_new()` first.\n");
        }
        output.push_str("    #[must_use]\n");
        writeln!(
            output,
            "    pub fn id(&self) -> &{} {{",
            pk_type.trim_start_matches("Option<").trim_end_matches('>')
        )
        .unwrap();
        if pk_type.starts_with("Option<") {
            writeln!(
                output,
                "        self.{}.as_ref().expect(\"Entity must have an ID\")",
                pk_field
            )
            .unwrap();
        } else {
            writeln!(output, "        &self.{}", pk_field).unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Strongly-typed ID accessor (only for Uuid primary keys)
        if pk_type == "Uuid" {
            writeln!(output, "    /// Get a strongly-typed ID for this entity").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn typed_id(&self) -> {}Id {{", name).unwrap();
            writeln!(output, "        {}Id(self.{})", name, pk_field).unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // is_new check (if id is optional)
        if pk_type.starts_with("Option<") {
            writeln!(
                output,
                "    /// Check if this is a new entity (not yet persisted)"
            )
            .unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn is_new(&self) -> bool {{").unwrap();
            writeln!(output, "        self.{}.is_none()", pk_field).unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // Audit metadata accessors - new pattern with JSONB metadata field
        if self.has_audit_metadata(model) {
            // created_at accessor
            writeln!(output, "    /// Get when this entity was created").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(
                output,
                "    pub fn created_at(&self) -> Option<&DateTime<Utc>> {{"
            )
            .unwrap();
            writeln!(output, "        self.metadata.created_at.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // updated_at accessor
            writeln!(output, "    /// Get when this entity was last updated").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(
                output,
                "    pub fn updated_at(&self) -> Option<&DateTime<Utc>> {{"
            )
            .unwrap();
            writeln!(output, "        self.metadata.updated_at.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // is_deleted accessor
            writeln!(output, "    /// Check if this entity is soft deleted").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn is_deleted(&self) -> bool {{").unwrap();
            writeln!(output, "        self.metadata.deleted_at.is_some()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // is_active accessor
            writeln!(
                output,
                "    /// Check if this entity is active (not deleted)"
            )
            .unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn is_active(&self) -> bool {{").unwrap();
            writeln!(output, "        self.metadata.deleted_at.is_none()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // deleted_at accessor
            writeln!(output, "    /// Get when this entity was deleted").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(
                output,
                "    pub fn deleted_at(&self) -> Option<&DateTime<Utc>> {{"
            )
            .unwrap();
            writeln!(output, "        self.metadata.deleted_at.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // created_by accessor
            writeln!(output, "    /// Get who created this entity").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn created_by(&self) -> Option<&Uuid> {{").unwrap();
            writeln!(output, "        self.metadata.created_by.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // updated_by accessor
            writeln!(output, "    /// Get who last updated this entity").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn updated_by(&self) -> Option<&Uuid> {{").unwrap();
            writeln!(output, "        self.metadata.updated_by.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            // deleted_by accessor
            writeln!(output, "    /// Get who deleted this entity").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn deleted_by(&self) -> Option<&Uuid> {{").unwrap();
            writeln!(output, "        self.metadata.deleted_by.as_ref()").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }
        // Legacy pattern: Timestamp accessors - handle both optional and non-optional datetime fields
        else if self.has_created_at(model) {
            writeln!(output, "    /// Get when this entity was created").unwrap();
            if self.is_field_optional(model, "created_at") {
                output.push_str("    #[must_use]\n");
                writeln!(
                    output,
                    "    pub fn created_at(&self) -> Option<&DateTime<Utc>> {{"
                )
                .unwrap();
                writeln!(output, "        self.created_at.as_ref()").unwrap();
            } else {
                output.push_str("    #[must_use]\n");
                writeln!(output, "    pub fn created_at(&self) -> &DateTime<Utc> {{").unwrap();
                writeln!(output, "        &self.created_at").unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // Legacy pattern: updated_at accessor
        if !self.has_audit_metadata(model) && self.has_updated_at(model) {
            writeln!(output, "    /// Get when this entity was last updated").unwrap();
            if self.is_field_optional(model, "updated_at") {
                output.push_str("    #[must_use]\n");
                writeln!(
                    output,
                    "    pub fn updated_at(&self) -> Option<&DateTime<Utc>> {{"
                )
                .unwrap();
                writeln!(output, "        self.updated_at.as_ref()").unwrap();
            } else {
                output.push_str("    #[must_use]\n");
                writeln!(output, "    pub fn updated_at(&self) -> &DateTime<Utc> {{").unwrap();
                writeln!(output, "        &self.updated_at").unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // Legacy pattern: Soft delete methods - handle both is_deleted boolean and optional deleted_at
        if !self.has_audit_metadata(model) && self.has_soft_delete(model) {
            let deleted_at_optional = self.is_field_optional(model, "deleted_at");
            let has_is_deleted = self.has_is_deleted_field(model);

            writeln!(output, "    /// Check if this entity is soft deleted").unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn is_deleted(&self) -> bool {{").unwrap();
            if has_is_deleted {
                // Use the explicit is_deleted boolean field
                writeln!(output, "        self.is_deleted").unwrap();
            } else if deleted_at_optional {
                // Use deleted_at.is_some() for optional deleted_at
                writeln!(output, "        self.deleted_at.is_some()").unwrap();
            } else {
                // Non-optional deleted_at without is_deleted field - always return false
                // (This is a schema design issue, but we handle it gracefully)
                writeln!(output, "        false // Note: deleted_at is non-optional, consider adding is_deleted field").unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            writeln!(
                output,
                "    /// Check if this entity is active (not deleted)"
            )
            .unwrap();
            output.push_str("    #[must_use]\n");
            writeln!(output, "    pub fn is_active(&self) -> bool {{").unwrap();
            if has_is_deleted {
                writeln!(output, "        !self.is_deleted").unwrap();
            } else if deleted_at_optional {
                writeln!(output, "        self.deleted_at.is_none()").unwrap();
            } else {
                writeln!(output, "        true // Note: deleted_at is non-optional, consider adding is_deleted field").unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();

            writeln!(output, "    /// Get when this entity was deleted").unwrap();
            if deleted_at_optional {
                output.push_str("    #[must_use]\n");
                writeln!(
                    output,
                    "    pub fn deleted_at(&self) -> Option<&DateTime<Utc>> {{"
                )
                .unwrap();
                writeln!(output, "        self.deleted_at.as_ref()").unwrap();
            } else if has_is_deleted {
                // Non-optional deleted_at with is_deleted flag - return Option based on flag
                output.push_str("    #[must_use]\n");
                writeln!(
                    output,
                    "    pub fn deleted_at(&self) -> Option<&DateTime<Utc>> {{"
                )
                .unwrap();
                writeln!(
                    output,
                    "        if self.is_deleted {{ Some(&self.deleted_at) }} else {{ None }}"
                )
                .unwrap();
            } else {
                // Non-optional deleted_at without is_deleted - return direct reference
                output.push_str("    #[must_use]\n");
                writeln!(output, "    pub fn deleted_at(&self) -> &DateTime<Utc> {{").unwrap();
                writeln!(output, "        &self.deleted_at").unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // Status-based methods
        for field in &model.fields {
            if field.name == "status" {
                let status_type = self.type_to_rust(&field.type_ref);
                let inner_type = status_type
                    .trim_start_matches("Option<")
                    .trim_end_matches('>');

                writeln!(output, "    /// Get the current status").unwrap();
                if status_type.starts_with("Option<") {
                    output.push_str("    #[must_use]\n");
                    writeln!(
                        output,
                        "    pub fn status(&self) -> Option<&{}> {{",
                        inner_type
                    )
                    .unwrap();
                    writeln!(output, "        self.status.as_ref()").unwrap();
                } else {
                    output.push_str("    #[must_use]\n");
                    writeln!(output, "    pub fn status(&self) -> &{} {{", inner_type).unwrap();
                    writeln!(output, "        &self.status").unwrap();
                }
                writeln!(output, "    }}").unwrap();
                writeln!(output).unwrap();
                break;
            }
        }

        // ===================================================================
        // Password verification for @hashed fields
        // ===================================================================
        if self.has_hashed_field(model) {
            if let Some(hash_field) = self.get_hashed_field_name(model) {
                let is_optional = self.is_hashed_field_optional(model);
                writeln!(output).unwrap();
                writeln!(output, "    /// Verify a password against the stored hash").unwrap();
                writeln!(output, "    ///").unwrap();
                writeln!(
                    output,
                    "    /// Uses `argon2` for secure password verification."
                )
                .unwrap();
                if is_optional {
                    output.push_str("    /// Returns `true` if no password is set (hash is `None`) and no password is provided.\n");
                    output.push_str("    #[must_use]\n");
                    writeln!(
                        output,
                        "    pub fn verify_password(&self, password: Option<&str>) -> bool {{"
                    )
                    .unwrap();
                    writeln!(output, "        match (&self.{}, password) {{", hash_field).unwrap();
                    writeln!(output, "            (Some(hash), Some(pwd)) => {{").unwrap();
                    writeln!(output, "                use argon2::PasswordVerifier;").unwrap();
                    writeln!(
                        output,
                        "                use argon2::password_hash::PasswordHash;"
                    )
                    .unwrap();
                    writeln!(
                        output,
                        "                let parsed_hash = PasswordHash::new(hash);"
                    )
                    .unwrap();
                    writeln!(output, "                match parsed_hash {{").unwrap();
                    writeln!(output, "                    Ok(h) => {{").unwrap();
                    writeln!(
                        output,
                        "                        let argon2 = argon2::Argon2::default();"
                    )
                    .unwrap();
                    writeln!(output, "                        argon2.verify_password(pwd.as_bytes(), &h).is_ok()").unwrap();
                    writeln!(output, "                    }}").unwrap();
                    writeln!(output, "                    Err(_) => false,").unwrap();
                    writeln!(output, "                }}").unwrap();
                    writeln!(output, "            }}").unwrap();
                    writeln!(
                        output,
                        "            (None, _) => true,  // No password required"
                    )
                    .unwrap();
                    writeln!(output, "            (Some(_), None) => false,  // Password required but not provided").unwrap();
                    writeln!(output, "        }}").unwrap();
                    writeln!(output, "    }}").unwrap();
                } else {
                    output.push_str("    #[must_use]\n");
                    writeln!(
                        output,
                        "    pub fn verify_password(&self, password: &str) -> bool {{"
                    )
                    .unwrap();
                    writeln!(output, "        use argon2::PasswordVerifier;").unwrap();
                    writeln!(output, "        use argon2::password_hash::PasswordHash;").unwrap();
                    writeln!(
                        output,
                        "        let parsed_hash = PasswordHash::new(&self.{});",
                        hash_field
                    )
                    .unwrap();
                    writeln!(output, "        match parsed_hash {{").unwrap();
                    writeln!(output, "            Ok(hash) => {{").unwrap();
                    writeln!(
                        output,
                        "                let argon2 = argon2::Argon2::default();"
                    )
                    .unwrap();
                    writeln!(output, "                argon2.verify_password(password.as_bytes(), &hash).is_ok()").unwrap();
                    writeln!(output, "            }}").unwrap();
                    writeln!(output, "            Err(_) => false,").unwrap();
                    writeln!(output, "        }}").unwrap();
                    writeln!(output, "    }}").unwrap();
                }
                writeln!(output).unwrap();

                // Also generate a hash_password helper as associated function
                writeln!(output, "    /// Hash a password for storage").unwrap();
                writeln!(output, "    ///").unwrap();
                output.push_str("    /// Uses `argon2` with default parameters.\n");
                output.push_str("    ///\n");
                output.push_str("    /// # Errors\n");
                output.push_str("    ///\n");
                output.push_str("    /// Returns the hasher's message when hashing fails.\n");
                writeln!(
                    output,
                    "    pub fn hash_password(password: &str) -> Result<String, String> {{"
                )
                .unwrap();
                writeln!(output, "        use argon2::PasswordHasher;").unwrap();
                writeln!(
                    output,
                    "        use argon2::password_hash::{{SaltString, rand_core::OsRng}};"
                )
                .unwrap();
                writeln!(output, "        let argon2 = argon2::Argon2::default();").unwrap();
                writeln!(
                    output,
                    "        let salt = SaltString::generate(&mut OsRng);"
                )
                .unwrap();
                writeln!(
                    output,
                    "        argon2.hash_password(password.as_bytes(), &salt)"
                )
                .unwrap();
                writeln!(output, "            .map(|hash| hash.to_string())").unwrap();
                writeln!(output, "            .map_err(|e| e.to_string())").unwrap();
                writeln!(output, "    }}").unwrap();
                writeln!(output).unwrap();
            }
        }

        // ===================================================================
        // FLUENT SETTERS for optional fields (with_* methods)
        // ===================================================================
        {
            let optional_fields: Vec<&crate::ast::Field> = model
                .fields
                .iter()
                .filter(|f| f.type_ref.is_optional() && !self.is_system_field(f, model))
                .collect();

            if !optional_fields.is_empty() {
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();
                writeln!(output, "    // Fluent Setters (with_* for optional fields)").unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();

                for field in &optional_fields {
                    let field_name = escape_rust_keyword(&field.name);
                    let inner_type = self.type_to_rust(field.type_ref.inner_type().unwrap());
                    writeln!(output).unwrap();
                    push_line(output, format_args!("    /// Set the `{}` field (chainable)", field.name));
                    output.push_str("    #[must_use]\n");
                    writeln!(
                        output,
                        "    pub fn with_{}(mut self, value: {}) -> Self {{",
                        field_name, inner_type
                    )
                    .unwrap();
                    writeln!(output, "        self.{} = Some(value);", field_name).unwrap();
                    writeln!(output, "        self").unwrap();
                    writeln!(output, "    }}").unwrap();
                }
            }
        }

        // ===================================================================
        // TRANSITION_TO — state machine transition method (Phase 2)
        // ===================================================================
        if let Some(sm) = state_machine {
            // The machine's types are named from the HOOK (see
            // StateMachineGenerator), not from the model.
            let sm_name = sm_type_name.unwrap_or(name);
            let sm_field = &sm.field;
            // Find the Rust type for the state machine field (for explicit parse turbofish)
            let sm_field_rust_type = model
                .fields
                .iter()
                .find(|f| f.name == *sm_field)
                .map(|f| self.type_to_rust(&f.type_ref))
                .unwrap_or_else(|| "String".to_string());
            // For a nullable field the write-back parses the INNER type and
            // re-wraps in Option — Option<...> implements no FromStr.
            let sm_field_inner_type = model
                .fields
                .iter()
                .find(|f| f.name == *sm_field)
                .map(|f| match &f.type_ref {
                    crate::ast::TypeRef::Optional(inner) => self.type_to_rust(inner),
                    _ => self.type_to_rust(&f.type_ref),
                })
                .unwrap_or_else(|| "String".to_string());
            // A schema enum parses with `Err = String`, which the machine's error takes as is;
            // any other type's parse error is converted by `to_string()`.
            let to_state_error = |field_type: &str| {
                if enums.iter().any(|e| to_pascal_case(&e.name) == field_type) {
                    "StateMachineError::InvalidState"
                } else {
                    "|e| StateMachineError::InvalidState(e.to_string())"
                }
            };
            writeln!(output).unwrap();
            writeln!(
                output,
                "    // =========================================================="
            )
            .unwrap();
            writeln!(output, "    // State Machine").unwrap();
            writeln!(
                output,
                "    // =========================================================="
            )
            .unwrap();
            writeln!(output).unwrap();
            writeln!(
                output,
                "    /// Transition to a new state via the `{}` state machine.",
                sm_field
            )
            .unwrap();
            writeln!(output, "    ///").unwrap();
            output.push_str("    /// # Errors\n");
            output.push_str("    ///\n");
            writeln!(
                output,
                "    /// Returns `Err` if the transition is not permitted from the current state."
            )
            .unwrap();
            writeln!(
                output,
                "    /// Use this method instead of assigning `self.{}` directly.",
                sm_field
            )
            .unwrap();
            if sm.is_nullable() {
                // Nullable state field: the column's NULL is the machine's null
                // boundary — arm enters from it, end writes it back.
                writeln!(output, "    pub fn transition_to(&mut self, new_state: Option<{name}State>) -> Result<(), StateMachineError> {{",
                    name = sm_name).unwrap();
                writeln!(
                    output,
                    "        let current = self.{field}.as_ref().map(|v| v.to_string().parse::<{name}State>()).transpose()?;",
                    field = sm_field,
                    name = sm_name
                )
                .unwrap();
                writeln!(
                    output,
                    "        let mut sm = {name}StateMachine::from_opt_state(current);",
                    name = sm_name
                )
                .unwrap();
                writeln!(output, "        sm.transition_to_state(new_state)?;").unwrap();
                writeln!(
                    output,
                    "        self.{field} = new_state.map(|s| s.to_string().parse::<{field_type}>()\
                    \n            .map_err({to_error})).transpose()?;",
                    field = sm_field,
                    field_type = sm_field_inner_type,
                    to_error = to_state_error(&sm_field_inner_type)
                )
                .unwrap();
                writeln!(output, "        Ok(())").unwrap();
                writeln!(output, "    }}").unwrap();
            } else {
                writeln!(output, "    pub fn transition_to(&mut self, new_state: {name}State) -> Result<(), StateMachineError> {{",
                    name = sm_name).unwrap();
                // Convert entity's field type to state machine's state type via Display/FromStr
                // parse::<{Name}State>() returns Result<_, StateMachineError> so ? works directly
                writeln!(
                    output,
                    "        let current = self.{field}.to_string().parse::<{name}State>()?;",
                    field = sm_field,
                    name = sm_name
                )
                .unwrap();
                writeln!(
                    output,
                    "        let mut sm = {name}StateMachine::from_state(current);",
                    name = sm_name
                )
                .unwrap();
                writeln!(output, "        sm.transition_to_state(new_state)?;").unwrap();
                // Convert state machine's state type back to entity's field type via Display/FromStr
                // Explicit turbofish type avoids type inference failures for non-String error types
                writeln!(
                    output,
                    "        self.{field} = new_state.to_string().parse::<{field_type}>()\
                    \n            .map_err({to_error})?;",
                    field = sm_field,
                    field_type = sm_field_rust_type,
                    to_error = to_state_error(&sm_field_rust_type)
                )
                .unwrap();
                writeln!(output, "        Ok(())").unwrap();
                writeln!(output, "    }}").unwrap();
            }
        }

        // ===================================================================
        // APPLY PATCH — apply partial updates from a field map
        // ===================================================================
        {
            let patchable_fields: Vec<&crate::ast::Field> = model
                .fields
                .iter()
                .filter(|f| !self.is_system_field(f, model))
                .collect();

            if !patchable_fields.is_empty() {
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();
                writeln!(output, "    // Partial Update").unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    /// Apply partial updates from a map of field name to JSON value"
                )
                .unwrap();
                // Skip the state machine field — callers must use transition_to() (Phase 2)
                let arms: Vec<&&crate::ast::Field> = patchable_fields
                    .iter()
                    .filter(|f| state_machine.is_none_or(|sm| sm.field != f.name))
                    .collect();
                let fields_param = if arms.is_empty() { "_fields" } else { "fields" };
                if arms.is_empty() {
                    // Every patchable column is moved by a state-machine verb: nothing to apply.
                    output.push_str("    #[allow(clippy::unused_self, reason = \"every patchable column is moved by a state-machine verb\")]\n");
                } else if arms.len() > MAX_PATCH_ARMS {
                    output.push_str("    #[allow(clippy::too_many_lines, reason = \"one match arm per patchable column\")]\n");
                }
                push_line(output, format_args!("    pub fn apply_patch(&mut self, {fields_param}: std::collections::HashMap<String, serde_json::Value>) {{"));
                match arms.as_slice() {
                    [] => {}
                    // A `match` with one arm and a wildcard is clippy's `single_match`.
                    [field] => {
                        let field_name = escape_rust_keyword(&field.name);
                        output.push_str("        for (key, value) in fields {\n");
                        push_line(output, format_args!("            if key != \"{}\" {{", field.name));
                        output.push_str("                continue; // ignore unknown fields\n");
                        output.push_str("            }\n");
                        push_line(output, format_args!("            if let Ok(v) = serde_json::from_value(value) {{ self.{} = v; }}", field_name));
                        output.push_str("        }\n");
                    }
                    _ => {
                        output.push_str("        for (key, value) in fields {\n");
                        output.push_str("            match key.as_str() {\n");
                        for field in &arms {
                            let field_name = escape_rust_keyword(&field.name);
                            push_line(output, format_args!("                \"{}\" => {{", field.name));
                            push_line(output, format_args!("                    if let Ok(v) = serde_json::from_value(value) {{ self.{} = v; }}", field_name));
                            output.push_str("                }\n");
                        }
                        output.push_str("                _ => {} // ignore unknown fields\n");
                        output.push_str("            }\n");
                        output.push_str("        }\n");
                    }
                }
                writeln!(output, "    }}").unwrap();
            }
        }

        // Custom section for user-defined methods (preserved across regeneration)
        writeln!(output).unwrap();
        writeln!(output, "    // <<< CUSTOM METHODS START >>>").unwrap();

        // Generate DDD method stubs and invariant checks inside the custom block.
        // On first generation these are todo!() stubs; once implemented by the user,
        // the merge_custom_methods_block() function preserves the entire block verbatim.
        if let Some(entity) = entity {
            if !entity.methods.is_empty() {
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();
                writeln!(output, "    // DDD Entity Methods").unwrap();
                writeln!(
                    output,
                    "    // =========================================================="
                )
                .unwrap();

                // Collect auto-generated method names to detect conflicts
                let reserved_methods = self.get_reserved_method_names(model);

                for method in &entity.methods {
                    // Skip if method name conflicts with auto-generated methods
                    if reserved_methods.contains(&method.name.as_str()) {
                        writeln!(
                            output,
                            "    // Note: Method '{}' is auto-generated and skipped here",
                            method.name
                        )
                        .unwrap();
                        continue;
                    }
                    self.generate_ddd_method(method, output);
                }
            }

            // A declared invariant is prose: a hook rule or hand-written code enforces it. No
            // unchecked stub is emitted for it.
        }

        writeln!(output, "    // <<< CUSTOM METHODS END >>>").unwrap();

        writeln!(output, "}}").unwrap();

        // Generate Entity trait implementation
        self.generate_entity_trait_impl(model, output);

        // The PersistentEntity implementation follows, from generate_model(), where the schema
        // (and so the entity's state machines) is available; EntityRepoMeta is generated there too.
    }

    /// Generate builder struct and implementation for an entity
    fn generate_builder(&self, model: &Model, schema: &ResolvedSchema, output: &mut String) {
        let name = &model.name;
        let builder_name = format!("{}Builder", name);

        // Collect non-system fields for builder
        let builder_fields: Vec<&crate::ast::Field> = model
            .fields
            .iter()
            .filter(|f| !self.is_system_field(f, model))
            .collect();

        // ---- Builder struct ----
        writeln!(output).unwrap();
        push_line(output, format_args!("/// Builder for the `{}` entity", name));
        writeln!(output, "///").unwrap();
        writeln!(
            output,
            "/// Provides a fluent API for constructing `{}` instances.",
            name
        )
        .unwrap();
        writeln!(
            output,
            "/// System fields (`id`, `metadata`, timestamps) are auto-initialized."
        )
        .unwrap();
        writeln!(output, "#[derive(Debug, Clone, Default)]").unwrap();
        writeln!(output, "pub struct {} {{", builder_name).unwrap();

        for field in &builder_fields {
            let field_name = escape_rust_keyword(&field.name);
            if field.type_ref.is_optional() {
                // Entity type is Option<T>; builder stores Option<InnerT> (no double-wrapping)
                let inner_type = self.type_to_rust(field.type_ref.inner_type().unwrap());
                writeln!(output, "    {}: Option<{}>,", field_name, inner_type).unwrap();
            } else {
                // Entity type is T; builder stores Option<T>
                let rust_type = self.type_to_rust(&field.type_ref);
                writeln!(output, "    {}: Option<{}>,", field_name, rust_type).unwrap();
            }
        }

        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // ---- Builder impl ----
        writeln!(output, "impl {} {{", builder_name).unwrap();

        // Setter methods
        for field in &builder_fields {
            let field_name = escape_rust_keyword(&field.name);
            // Setter always takes the inner type (unwrapped for optionals)
            let setter_type = if field.type_ref.is_optional() {
                self.type_to_rust(field.type_ref.inner_type().unwrap())
            } else {
                self.type_to_rust(&field.type_ref)
            };

            // Doc comment
            if self.builder_field_default_expr(field, schema).as_deref() == Some(CLOCK_PARAM) {
                push_line(output, format_args!("    /// Set the `{}` field (default: the time `build_at` is given)", field.name));
            } else if let Some(default_expr) = self.builder_field_default_expr(field, schema) {
                writeln!(
                    output,
                    "    /// Set the `{}` field (default: `{}`)",
                    field.name, default_expr
                )
                .unwrap();
            } else if field.type_ref.is_optional() {
                push_line(output, format_args!("    /// Set the `{}` field (optional)", field.name));
            } else {
                push_line(output, format_args!("    /// Set the `{}` field (required)", field.name));
            }

            output.push_str("    #[must_use]\n");
            writeln!(
                output,
                "    pub fn {}(mut self, value: {}) -> Self {{",
                field_name, setter_type
            )
            .unwrap();
            writeln!(output, "        self.{} = Some(value);", field_name).unwrap();
            writeln!(output, "        self").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // build() method; a builder with a time default builds through build_at(now), and the
        // clock-reading build() lives at the infrastructure edge.
        let stamps = self.build_reads_clock(model, schema);
        push_line(output, format_args!("    /// Build the `{}` entity", name));
        if stamps {
            output.push_str("    ///\n    /// `now` fills the time defaults no setter gave.\n");
        }
        writeln!(output, "    ///").unwrap();
        writeln!(
            output,
            "    /// # Errors\n    ///\n    /// Returns `Err` if any required field without a default is missing."
        )
        .unwrap();
        if stamps {
            push_line(output, format_args!("    pub fn build_at(self, {CLOCK_PARAM}: DateTime<Utc>) -> Result<{name}, String> {{"));
        } else {
            writeln!(
                output,
                "    pub fn build(self) -> Result<{}, String> {{",
                name
            )
            .unwrap();
        }

        // Phase 1: Validate required fields without @default
        for field in &builder_fields {
            if !field.type_ref.is_optional()
                && self.builder_field_default_expr(field, schema).is_none()
            {
                let field_name = escape_rust_keyword(&field.name);
                writeln!(
                    output,
                    "        let {} = self.{}.ok_or_else(|| \"{} is required\".to_string())?;",
                    field_name, field_name, field.name
                )
                .unwrap();
            }
        }

        writeln!(output).unwrap();
        writeln!(output, "        Ok({} {{", name).unwrap();

        // Phase 2: Construct entity with all fields
        for field in &model.fields {
            let field_name = escape_rust_keyword(&field.name);

            if self.is_system_field(field, model) {
                // System: auto-initialize
                writeln!(
                    output,
                    "            {}: {},",
                    field_name,
                    self.field_default_expr(field, model)
                )
                .unwrap();
            } else if field.type_ref.is_optional() {
                // Optional: pass through (builder Option<T> -> entity Option<T>)
                writeln!(output, "            {}: self.{},", field_name, field_name).unwrap();
            } else if let Some(default_expr) = self.builder_field_default_expr(field, schema) {
                // Required with @default: unwrap_or (unwrap_or_default when the
                // default is the type's own default — clippy::unwrap_or_default)
                if default_expr.ends_with("::default()")
                    || matches!(default_expr.as_str(), "Vec::new()" | "String::new()")
                {
                    writeln!(
                        output,
                        "            {}: self.{}.unwrap_or_default(),",
                        field_name, field_name
                    )
                    .unwrap();
                } else {
                    writeln!(
                        output,
                        "            {}: self.{}.unwrap_or({}),",
                        field_name, field_name, default_expr
                    )
                    .unwrap();
                }
            } else {
                // Required without default: use validated local variable
                writeln!(output, "            {},", field_name).unwrap();
            }
        }

        writeln!(output, "        }})").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
    }

    /// Extract custom error types from entity method return signatures
    /// Returns a list of error type names that need to be generated
    fn extract_error_types(&self, entity: Option<&Entity>, schema: &ResolvedSchema) -> Vec<String> {
        let mut error_types = Vec::new();

        if let Some(entity) = entity {
            for method in &entity.methods {
                if let Some(return_type) = &method.returns {
                    // Look for Result<T, E> patterns
                    let type_str = self.type_to_rust(return_type);
                    if type_str.starts_with("Result<") {
                        // Extract the error type from Result<T, E>
                        if let Some(comma_pos) = type_str.rfind(',') {
                            let error_part = type_str[comma_pos + 1..].trim();
                            let error_type = error_part.trim_end_matches('>').trim();

                            // Check if it's a custom error type (not a standard type)
                            let standard_types = [
                                "String",
                                "&str",
                                "anyhow::Error",
                                "std::io::Error",
                                "Box<dyn std::error::Error>",
                                "()",
                            ];
                            if !standard_types.contains(&error_type)
                                && !error_type.starts_with("Vec<")
                                && !error_type.starts_with("Option<")
                                && !schema.schema.enums.iter().any(|e| e.name == error_type)
                                && !error_types.contains(&error_type.to_string())
                            {
                                error_types.push(error_type.to_string());
                            }
                        }
                    }
                }
            }
        }

        error_types
    }

    /// Generate domain error type definitions as enums with common variants
    fn generate_error_types(&self, error_types: &[String], output: &mut String) {
        if error_types.is_empty() {
            return;
        }

        writeln!(output, "use thiserror::Error;").unwrap();
        writeln!(output).unwrap();

        for error_type in error_types {
            writeln!(
                output,
                "/// Domain error for {} operations",
                error_type.to_lowercase().replace("_", " ")
            )
            .unwrap();
            writeln!(output, "#[derive(Debug, Clone, Error)]").unwrap();
            writeln!(output, "pub enum {} {{", error_type).unwrap();
            writeln!(output, "    #[error(\"{{0}}\")]").unwrap();
            writeln!(output, "    Message(String),").unwrap();
            writeln!(output).unwrap();
            writeln!(output, "    #[error(\"Not found: {{0}}\")]").unwrap();
            writeln!(output, "    NotFound(String),").unwrap();
            writeln!(output).unwrap();
            writeln!(output, "    #[error(\"Validation failed: {{0}}\")]").unwrap();
            writeln!(output, "    ValidationFailed(String),").unwrap();
            writeln!(output).unwrap();
            writeln!(output, "    #[error(\"Conflict: {{0}}\")]").unwrap();
            writeln!(output, "    Conflict(String),").unwrap();
            writeln!(output, "}}").unwrap();
            writeln!(output).unwrap();

            // From<String> conversion for ergonomic error creation
            writeln!(output, "impl From<String> for {} {{", error_type).unwrap();
            writeln!(
                output,
                "    fn from(msg: String) -> Self {{ Self::Message(msg) }}"
            )
            .unwrap();
            writeln!(output, "}}").unwrap();
            writeln!(output).unwrap();
            writeln!(output, "impl From<&str> for {} {{", error_type).unwrap();
            writeln!(
                output,
                "    fn from(msg: &str) -> Self {{ Self::Message(msg.to_string()) }}"
            )
            .unwrap();
            writeln!(output, "}}").unwrap();
            writeln!(output).unwrap();
        }
    }

    /// Generate a single DDD method from EntityMethod definition
    fn generate_ddd_method(&self, method: &EntityMethod, output: &mut String) {
        writeln!(output).unwrap();

        // Add doc comment if description is provided
        if let Some(desc) = &method.description {
            writeln!(output, "    /// {}", desc).unwrap();
        }

        // Build method signature
        let async_kw = if method.is_async { "async " } else { "" };
        let self_ref = if method.mutates { "&mut self" } else { "&self" };

        // Build parameter list (prefix with _ since body is todo!())
        let params: Vec<String> = method
            .params
            .iter()
            .map(|(name, type_ref)| format!("_{}: {}", name, self.type_to_rust(type_ref)))
            .collect();

        let param_str = if params.is_empty() {
            String::new()
        } else {
            format!(", {}", params.join(", "))
        };

        // Build return type
        let return_type = method
            .returns
            .as_ref()
            .map(|t| format!(" -> {}", self.type_to_rust(t)))
            .unwrap_or_default();

        // Write method signature
        writeln!(
            output,
            "    pub {}fn {}({}{}){}{{",
            async_kw, method.name, self_ref, param_str, return_type
        )
        .unwrap();
        writeln!(output, "        // TODO: Implement {} method", method.name).unwrap();
        writeln!(output, "        todo!(\"Implement {}\");", method.name).unwrap();
        writeln!(output, "    }}").unwrap();
    }

    /// Generate Entity trait implementation for a model
    fn generate_entity_trait_impl(&self, model: &Model, output: &mut String) {
        let name = &model.name;
        let pk_field = self.get_pk_field(model);
        let pk_type = self.get_pk_type(model);
        let inner_pk_type = pk_type.trim_start_matches("Option<").trim_end_matches('>');

        writeln!(output).unwrap();
        writeln!(output, "impl super::Entity for {} {{", name).unwrap();
        writeln!(output, "    type Id = {};", inner_pk_type).unwrap();
        writeln!(output).unwrap();
        writeln!(output, "    fn entity_id(&self) -> &Self::Id {{").unwrap();
        if pk_type.starts_with("Option<") {
            writeln!(
                output,
                "        self.{}.as_ref().expect(\"Entity must have an ID\")",
                pk_field
            )
            .unwrap();
        } else {
            writeln!(output, "        &self.{}", pk_field).unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "    fn entity_type() -> &'static str {{").unwrap();
        writeln!(output, "        \"{}\"", name).unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
    }

    /// Generate backbone_core::PersistentEntity implementation for a model
    fn generate_persistent_entity_impl(&self, model: &Model, state_fields: &[String], references: &[super::sql::ForeignKeyRef], output: &mut String) {
        let name = &model.name;
        let pk_field = self.get_pk_field(model);
        let has_audit = self.has_audit_metadata(model);

        // Determine if created_at/updated_at are direct fields or via metadata
        let has_direct_created_at = model.fields.iter().any(|f| f.name == "created_at");
        let has_direct_updated_at = model.fields.iter().any(|f| f.name == "updated_at");
        let has_direct_deleted_at = model.fields.iter().any(|f| f.name == "deleted_at");

        writeln!(output).unwrap();
        writeln!(
            output,
            "impl backbone_core::PersistentEntity for {} {{",
            name
        )
        .unwrap();

        // Fields the schema declares as not freely writable; the generic
        // service refuses a PUT or PATCH that changes them. Left out when the
        // list is empty, so a model that declares none is generated unchanged.
        let protected = model.write_protected_fields();
        if !protected.is_empty() {
            let list = protected.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
            writeln!(output, "    fn write_protected_fields() -> &'static [&'static str] {{").unwrap();
            writeln!(output, "        &[{list}]").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // The fields the entity's state machines move. Inside a transition the generic service
        // lets these through its write protection, so a machine-bound field that is also
        // write-protected (a hand-set status) is moved by its generated verb and by nothing else.
        if !state_fields.is_empty() {
            let list = state_fields.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
            writeln!(output, "    fn state_fields() -> &'static [&'static str] {{").unwrap();
            writeln!(output, "        &[{list}]").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // The rows the entity's foreign keys reference. The generic service checks each written
        // key names a row the writer can see: Postgres's own key check reads rows row-level
        // security hides. A const, so the slice is `'static`. Left out without foreign keys.
        if !references.is_empty() {
            writeln!(output, "    fn references() -> &'static [backbone_core::Reference] {{").unwrap();
            writeln!(output, "        const REFERENCES: &[backbone_core::Reference] = &[").unwrap();
            for r in references {
                writeln!(output, "            backbone_core::Reference::new({:?}, {:?}, {:?}),", r.column, r.target_table, r.target_column).unwrap();
            }
            writeln!(output, "        ];").unwrap();
            writeln!(output, "        REFERENCES").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        let pk_type = self.get_pk_type(model);
        writeln!(output, "    fn entity_id(&self) -> String {{").unwrap();
        // A text key is copied out; `to_string()` on a `String` is the `implicit_clone` lint.
        let to_text = if pk_type == "String" { "clone" } else { "to_string" };
        push_line(output, format_args!("        self.{}.{}()", pk_field, to_text));
        writeln!(output, "    }}").unwrap();

        // The key arrives as text; it is stored by the key's declared type. A key that is
        // itself text (a version label, a token hash) is taken as is, so a non-Uuid key
        // never meets a Uuid parse; a text that does not parse leaves the key unchanged.
        let (parse, value) = match pk_type.as_str() {
            "String" => (None, "id"),
            "Option<String>" => (None, "Some(id)"),
            "Uuid" => (Some("uuid::Uuid::parse_str(&id)"), "key"),
            "Option<Uuid>" => (Some("uuid::Uuid::parse_str(&id)"), "Some(key)"),
            other if other.starts_with("Option<") => (Some("id.parse()"), "Some(key)"),
            _ => (Some("id.parse()"), "key"),
        };
        output.push_str("    fn set_entity_id(&mut self, id: String) {\n");
        let assign = ["self.", pk_field, " = ", value, ";\n"].concat();
        match parse {
            None => output.push_str(&["        ", &assign].concat()),
            Some(parse) => output.push_str(
                &[
                    "        if let Ok(key) = ",
                    parse,
                    " {\n            ",
                    &assign,
                    "        }\n",
                ]
                .concat(),
            ),
        }
        output.push_str("    }\n");

        // created_at
        writeln!(
            output,
            "    fn created_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.created_at").unwrap();
        } else if has_direct_created_at {
            writeln!(output, "        Some(self.created_at)").unwrap();
        } else {
            writeln!(output, "        None").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // An entity without the column ignores the value: the parameter is named `_ts`.
        let ts = if has_audit || has_direct_created_at { "ts" } else { "_ts" };
        writeln!(
            output,
            "    fn set_created_at(&mut self, {ts}: chrono::DateTime<chrono::Utc>) {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.created_at = Some(ts);").unwrap();
        } else if has_direct_created_at {
            writeln!(output, "        self.created_at = ts;").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // updated_at
        writeln!(
            output,
            "    fn updated_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.updated_at").unwrap();
        } else if has_direct_updated_at {
            writeln!(output, "        Some(self.updated_at)").unwrap();
        } else {
            writeln!(output, "        None").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // An entity without the column ignores the value: the parameter is named `_ts`.
        let ts = if has_audit || has_direct_updated_at { "ts" } else { "_ts" };
        writeln!(
            output,
            "    fn set_updated_at(&mut self, {ts}: chrono::DateTime<chrono::Utc>) {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.updated_at = Some(ts);").unwrap();
        } else if has_direct_updated_at {
            writeln!(output, "        self.updated_at = ts;").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // deleted_at
        writeln!(
            output,
            "    fn deleted_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.deleted_at").unwrap();
        } else if has_direct_deleted_at {
            writeln!(output, "        self.deleted_at").unwrap();
        } else {
            writeln!(output, "        None").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // An entity without the column ignores the value: the parameter is named `_ts`.
        let ts = if has_audit || has_direct_deleted_at { "ts" } else { "_ts" };
        writeln!(
            output,
            "    fn set_deleted_at(&mut self, {ts}: Option<chrono::DateTime<chrono::Utc>>) {{"
        )
        .unwrap();
        if has_audit {
            writeln!(output, "        self.metadata.deleted_at = ts;").unwrap();
        } else if has_direct_deleted_at {
            writeln!(output, "        self.deleted_at = ts;").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        writeln!(output, "}}").unwrap();
    }

    /// Generate `impl backbone_orm::EntityRepoMeta for {Name}` block.
    ///
    /// `column_types()` — hints for UUID, enum and temporal fields so
    /// `run_filtered_query` can emit the right PostgreSQL type casts
    /// (filters arrive as text; `date = $1` without a cast dies on
    /// "operator does not exist: date = text").
    /// `search_fields()` — the fields eligible for full-text `search=` queries: the model's
    /// declared `search:` list when present, else derived (required text fields plus every
    /// `@searchable` field; never a secret or a permission-gated field).
    fn generate_entity_repo_meta_impl(
        &self,
        model: &Model,
        enum_names: &std::collections::HashSet<String>,
        module: &crate::ast::ModuleSchema,
        secrets: &std::collections::HashMap<String, Vec<String>>,
        output: &mut String,
    ) {
        let name = &model.name;

        // Collect UUID column hints (id + *_id fields whose type is Uuid)
        let uuid_cols: Vec<&str> = model
            .fields
            .iter()
            .filter(|f| {
                let is_uuid = match &f.type_ref {
                    TypeRef::Primitive(PrimitiveType::Uuid) => true,
                    TypeRef::Optional(inner) => {
                        matches!(inner.as_ref(), TypeRef::Primitive(PrimitiveType::Uuid))
                    }
                    _ => false,
                };
                is_uuid && (f.name == "id" || f.name.ends_with("_id"))
            })
            .map(|f| f.name.as_str())
            .collect();

        // Collect temporal column hints: date/datetime/timestamp/time fields
        // cast on the filter's bound parameter (filters arrive as text and
        // PostgreSQL has no implicit date-vs-text comparison).
        let temporal_cols: Vec<(&str, &str)> = model
            .fields
            .iter()
            .filter_map(|f| {
                let t = match &f.type_ref {
                    TypeRef::Primitive(p) => Some(p),
                    TypeRef::Optional(inner) => match inner.as_ref() {
                        TypeRef::Primitive(p) => Some(p),
                        _ => None,
                    },
                    _ => None,
                }?;
                let pg = match t {
                    PrimitiveType::Date => "date",
                    PrimitiveType::DateTime | PrimitiveType::Timestamp => "timestamptz",
                    PrimitiveType::Time => "time",
                    _ => return None,
                };
                Some((f.name.as_str(), pg))
            })
            .collect();

        // Collect enum column hints: field -> snake_case pg type name
        let enum_cols: Vec<(&str, String)> = model
            .fields
            .iter()
            .filter_map(|f| {
                let type_name = match &f.type_ref {
                    TypeRef::Custom(n) => Some(n.as_str()),
                    TypeRef::Optional(inner) => match inner.as_ref() {
                        TypeRef::Custom(n) => Some(n.as_str()),
                        _ => None,
                    },
                    _ => None,
                };
                type_name.and_then(|n| {
                    if enum_names.contains(n) {
                        Some((f.name.as_str(), to_snake_case(n)))
                    } else {
                        None
                    }
                })
            })
            .collect();

        // Collect search fields from the model's single source ([`crate::ast::Model::search_fields`]):
        // the declared `search:` list when present, else derived — required text fields plus every
        // `@searchable` field — never a secret and never a permission-gated field, because
        // `?search=` is a substring match served to any caller holding the route's read (a gated
        // field in the list would let a non-holder probe the value one character at a time).
        let search_fields: Vec<&str> = model.search_fields();

        // Field-level security, emitted as RESPONSE keys (camelCase) to match the
        // serialized response the handler prunes — see backbone-core's `secure`.
        // `@sensitive` and `@hashed` fields are secrets: no caller is served them, a
        // platform caller or the row's owner included. `@private` fields are served
        // only to the owner (`@owner`, the tenant-id column) and platform callers.
        let secret_fields = secret_keys(model);
        let private_fields: Vec<String> = model
            .fields
            .iter()
            .filter(|f| f.has_attribute("private"))
            .map(|f| crate::webgen::parser::to_camel_case(&f.name))
            .collect();
        let owner_field: Option<String> = model
            .fields
            .iter()
            .find(|f| f.has_attribute("owner"))
            .map(|f| crate::webgen::parser::to_camel_case(&f.name));

        // Row-level tenant isolation: STRUCTURAL, not declared. If the model carries the
        // tenant column, it is fenced — unless it explicitly opts out with `@global`.
        //
        // Deliberately the inverse of `@owner`/`@private` above: those are opt-in, and in a
        // year not one model ever declared them, so `apply_field_security` short-circuited on
        // every request and nobody noticed — a permissive default is an invisible one. Deriving
        // from column presence uses a fact the generator already has and cannot forget, so a new
        // entity (a `make entity`, a schema PR, an ERPNext import) is fenced by default and an
        // author must sign their name to `@global` to unfence it.
        //
        // NOTE: this only sees entities that HAVE the column. A child row scoped by its parent
        // (e.g. SalesInvoiceItem) has no `company_id` and is indistinguishable here from true
        // reference data — it yields `None` and is NOT fenced. That gap is closed by
        // classification + the CI guard, not by this function. Do not read `None` as "verified
        // global"; read it as "not fenced here".
        const COMPANY_COLUMN: &str = "company_id";
        let company_field: Option<String> = model
            .fields
            .iter()
            .find(|f| f.name == COMPANY_COLUMN && !f.has_attribute("global"))
            .map(|f| f.name.clone());

        // To-one relations expandable via `?include=` — (relation_name, target_table,
        // local_fk). relation_name + local_fk are response keys (camelCase); the target table
        // comes from the target model's collection. The webapp's `<entity>IncludableRelations`
        // export reads the same function, so the screens offer exactly what the service accepts.
        let relations: Vec<(String, String, String)> = includable_relations(module, model)
            .into_iter()
            .map(|r| (r.name, r.table, r.fk))
            .collect();
        // The secrets of each related model, stripped from the row an `?include=`
        // hydrates (it is read raw). A cross-module `@include` names only a table, so
        // its target's secrets are not known here.
        let mut relation_secrets: Vec<(String, Vec<String>)> = Vec::new();
        for r in includable_relations(module, model) {
            if let Some(keys) = r.target.as_ref().and_then(|t| secrets.get(t)).filter(|k| !k.is_empty()) {
                relation_secrets.push((r.name, keys.clone()));
            }
        }

        writeln!(output).unwrap();
        writeln!(output, "impl backbone_orm::EntityRepoMeta for {name} {{").unwrap();

        // column_types()
        writeln!(
            output,
            "    fn column_types() -> std::collections::HashMap<String, String> {{"
        )
        .unwrap();
        if uuid_cols.is_empty() && enum_cols.is_empty() && temporal_cols.is_empty() {
            writeln!(output, "        std::collections::HashMap::new()").unwrap();
        } else {
            writeln!(
                output,
                "        let mut m = std::collections::HashMap::new();"
            )
            .unwrap();
            for col in &uuid_cols {
                writeln!(
                    output,
                    "        m.insert(\"{col}\".to_string(), \"uuid\".to_string());"
                )
                .unwrap();
            }
            for (col, pg_type) in &enum_cols {
                writeln!(
                    output,
                    "        m.insert(\"{col}\".to_string(), \"{pg_type}\".to_string());"
                )
                .unwrap();
            }
            for (col, pg_type) in &temporal_cols {
                writeln!(
                    output,
                    "        m.insert(\"{col}\".to_string(), \"{pg_type}\".to_string());"
                )
                .unwrap();
            }
            writeln!(output, "        m").unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // search_fields()
        writeln!(
            output,
            "    fn search_fields() -> &'static [&'static str] {{"
        )
        .unwrap();
        if search_fields.is_empty() {
            writeln!(output, "        &[]").unwrap();
        } else {
            let joined: Vec<String> = search_fields.iter().map(|f| format!("\"{f}\"")).collect();
            writeln!(output, "        &[{}]", joined.join(", ")).unwrap();
        }
        writeln!(output, "    }}").unwrap();

        // secret_fields() — only override when the model declares @sensitive or @hashed fields.
        if !secret_fields.is_empty() {
            let joined: Vec<String> = secret_fields.iter().map(|f| format!("\"{f}\"")).collect();
            writeln!(output, "    fn secret_fields() -> &'static [&'static str] {{").unwrap();
            writeln!(output, "        &[{}]", joined.join(", ")).unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // private_fields() — only override when the model declares @private fields.
        if !private_fields.is_empty() {
            let joined: Vec<String> = private_fields.iter().map(|f| format!("\"{f}\"")).collect();
            writeln!(
                output,
                "    fn private_fields() -> &'static [&'static str] {{"
            )
            .unwrap();
            writeln!(output, "        &[{}]", joined.join(", ")).unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // owner_field() — only override when the model declares an @owner column.
        if let Some(of) = &owner_field {
            writeln!(output, "    fn owner_field() -> Option<&'static str> {{").unwrap();
            writeln!(output, "        Some(\"{of}\")").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // company_field() — emitted whenever the tenant column is present and not `@global`.
        // Unlike every other override here, this one is derived from structure rather than a
        // declaration, so the unsafe state (a tenant-scoped entity with no fence) cannot be
        // reached by forgetting — only by writing `@global` on purpose.
        if let Some(tf) = &company_field {
            writeln!(output, "    fn company_field() -> Option<&'static str> {{").unwrap();
            writeln!(output, "        Some(\"{tf}\")").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // relation_secret_fields() — only override when a related model has secrets.
        if !relation_secrets.is_empty() {
            writeln!(
                output,
                "    fn relation_secret_fields(relation: &str) -> &'static [&'static str] {{"
            )
            .unwrap();
            writeln!(output, "        match relation {{").unwrap();
            // Relations to models with the same secrets share one arm (clippy's `match_same_arms`).
            let mut arms: Vec<(Vec<&str>, &Vec<String>)> = Vec::new();
            for (rel, keys) in &relation_secrets {
                match arms.iter_mut().find(|(_, k)| *k == keys) {
                    Some((relations, _)) => relations.push(rel),
                    None => arms.push((vec![rel.as_str()], keys)),
                }
            }
            for (relations, keys) in &arms {
                let patterns: Vec<String> = relations.iter().map(|r| format!("\"{r}\"")).collect();
                let joined: Vec<String> = keys.iter().map(|f| format!("\"{f}\"")).collect();
                push_line(output, format_args!("            {} => &[{}],", patterns.join(" | "), joined.join(", ")));
            }
            writeln!(output, "            _ => &[],").unwrap();
            writeln!(output, "        }}").unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // field_permissions() — only override when a field declares `requires:`: the response key
        // (camelCase) with the permission a caller must hold to see and set it, canonicalised the
        // way the register and the seed read it. The serialization seam redacts the value to null
        // for a caller without the permission, on this entity's rows and on the rows an
        // `?include=` of this table expands.
        let gated: Vec<(String, String)> = crate::rbac::Rbac::new(module)
            .field_permissions()
            .into_iter()
            .filter(|g| g.model == model.name)
            .map(|g| (g.key, g.permission))
            .collect();
        if !gated.is_empty() {
            let joined: Vec<String> = gated
                .iter()
                .map(|(key, permission)| format!("(\"{key}\", \"{permission}\")"))
                .collect();
            writeln!(
                output,
                "    fn field_permissions() -> &'static [(&'static str, &'static str)] {{"
            )
            .unwrap();
            writeln!(output, "        &[{}]", joined.join(", ")).unwrap();
            writeln!(output, "    }}").unwrap();
        }

        // relations() — only override when the model has includable to-one relations.
        if !relations.is_empty() {
            let joined: Vec<String> = relations
                .iter()
                .map(|(n, t, fk)| format!("(\"{n}\", \"{t}\", \"{fk}\")"))
                .collect();
            writeln!(
                output,
                "    fn relations() -> &'static [(&'static str, &'static str, &'static str)] {{"
            )
            .unwrap();
            writeln!(output, "        &[{}]", joined.join(", ")).unwrap();
            writeln!(output, "    }}").unwrap();
        }

        writeln!(output, "}}").unwrap();
    }

    fn generate_model(
        &self,
        model: &Model,
        schema: &ResolvedSchema,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();

        // Find matching Entity definition early (needed for error type extraction)
        let entity = self.find_entity_for_model(model, schema);

        // Detect state machine hook for this model (Phase 2)
        let state_machine = self.find_state_machine_field(model, schema);

        // Extract error types from entity methods
        let error_types = self.extract_error_types(entity, schema);

        // Collect which imports are actually needed
        let mut needs_datetime = false;
        let mut needs_naive_date = false;
        let mut needs_naive_time = false;
        let mut needs_duration = false;
        let mut needs_uuid = false;
        let mut needs_decimal = false;
        let mut needs_other_entities = false; // For wildcard import of other entities
        let mut needs_value_objects = false; // For value_objects import
        let needs_audit_metadata = self.has_audit_metadata(model);
        let has_hashed_field = self.has_hashed_field(model);
        let mut custom_types: Vec<String> = Vec::new();

        for field in &model.fields {
            self.collect_type_imports(
                &field.type_ref,
                &mut needs_datetime,
                &mut needs_naive_date,
                &mut needs_naive_time,
                &mut needs_duration,
                &mut needs_uuid,
                &mut needs_decimal,
                &mut needs_other_entities,
                &mut needs_value_objects,
                &mut custom_types,
                schema,
            );
        }

        // AuditMetadata accessor methods need DateTime<Utc> and Uuid
        if needs_audit_metadata {
            needs_datetime = true;
            needs_uuid = true;
        }

        // Collect imports from entity method parameters and return types
        if let Some(entity) = entity {
            for method in &entity.methods {
                // Collect from parameters
                for (_name, type_ref) in &method.params {
                    self.collect_type_imports(
                        type_ref,
                        &mut needs_datetime,
                        &mut needs_naive_date,
                        &mut needs_naive_time,
                        &mut needs_duration,
                        &mut needs_uuid,
                        &mut needs_decimal,
                        &mut needs_other_entities,
                        &mut needs_value_objects,
                        &mut custom_types,
                        schema,
                    );
                }
                // Collect from return type
                if let Some(return_type) = &method.returns {
                    self.collect_type_imports(
                        return_type,
                        &mut needs_datetime,
                        &mut needs_naive_date,
                        &mut needs_naive_time,
                        &mut needs_duration,
                        &mut needs_uuid,
                        &mut needs_decimal,
                        &mut needs_other_entities,
                        &mut needs_value_objects,
                        &mut custom_types,
                        schema,
                    );
                }
            }
        }

        // Write imports based on what's needed
        // Note: argon2 is used with inline `use` statements in generated methods
        // to avoid top-level import conflicts

        let mut chrono_imports = Vec::new();
        if needs_datetime {
            chrono_imports.push("DateTime");
            chrono_imports.push("Utc");
        }
        if needs_duration {
            chrono_imports.push("Duration");
        }
        if needs_naive_date {
            chrono_imports.push("NaiveDate");
        }
        if needs_naive_time {
            chrono_imports.push("NaiveTime");
        }
        if !chrono_imports.is_empty() {
            writeln!(output, "use chrono::{{{}}};", chrono_imports.join(", ")).unwrap();
        }

        writeln!(output, "use serde::{{Deserialize, Serialize}};").unwrap();
        if needs_uuid {
            writeln!(output, "use uuid::Uuid;").unwrap();
        }
        if needs_decimal {
            writeln!(output, "use rust_decimal::Decimal;").unwrap();
        }

        // Note: has_hashed_field is used to determine if password methods should be generated
        let _ = has_hashed_field;

        // Import custom types (enums defined in the same module)
        if !custom_types.is_empty() {
            writeln!(output).unwrap();
            for custom_type in &custom_types {
                writeln!(output, "use super::{};", custom_type).unwrap();
            }
        }

        // Import AuditMetadata for models with @audit_metadata field
        if needs_audit_metadata {
            writeln!(output, "use super::AuditMetadata;").unwrap();
        }

        // Import wildcard for other entity types if referenced in domain methods
        if needs_other_entities {
            writeln!(output).unwrap();
            writeln!(output, "use super::*;").unwrap();
        }

        // Import value_objects if referenced in domain methods
        if needs_value_objects {
            writeln!(output).unwrap();
            writeln!(output, "use crate::domain::value_objects::*;").unwrap();
        }

        // Import state machine types when the model has a state machine hook (Phase 2).
        // The types are named from the HOOK's name (StateMachineGenerator), not the model's.
        if let Some(sm_hook) = self.find_state_machine_hook(model, schema) {
            writeln!(output).unwrap();
            writeln!(output, "use crate::domain::state_machine::{{{name}StateMachine, {name}State, StateMachineError}};",
                name = sm_hook.type_prefix()).unwrap();
        }

        // Generate error types used in entity methods (before struct definition)
        if !error_types.is_empty() {
            writeln!(output).unwrap();
            self.generate_error_types(&error_types, &mut output);
        }

        // Generate strongly-typed ID newtype (before struct definition)
        let pk_type = self.get_pk_type(model);
        if pk_type == "Uuid" {
            writeln!(output).unwrap();
            self.generate_typed_id(&model.name, &mut output);
        }

        writeln!(output).unwrap();

        // Struct derives. The database row mapping (`sqlx::FromRow`) is infrastructure: it is
        // generated in `src/infrastructure/persistence/entity_io/`, so the domain type does no
        // IO and names no database crate (NS06, NS07).
        writeln!(output, "#[derive(Debug, Clone, Serialize, Deserialize)]").unwrap();

        // One struct per table row: the schema declares each flag as a column, so more than
        // three `bool` fields cannot be folded into an enum or a bit set.
        let bool_columns = model
            .fields
            .iter()
            .filter(|f| self.type_to_rust(&f.type_ref) == "bool")
            .count();
        if bool_columns > MAX_CLIPPY_BOOLS {
            output.push_str("#[allow(clippy::struct_excessive_bools, reason = \"each flag is a column the schema declares\")]\n");
        }

        // Struct
        writeln!(output, "pub struct {} {{", model.name).unwrap();

        for field in &model.fields {
            // Use AuditMetadata struct for @audit_metadata fields instead of serde_json::Value
            let rust_type = if field.has_attribute("audit_metadata") {
                "AuditMetadata".to_string()
            } else {
                self.type_to_rust(&field.type_ref)
            };

            // Add serde attributes if needed
            if field.has_attribute("json_name") {
                if let Some(name) = field
                    .get_attribute("json_name")
                    .and_then(|a| a.first_arg())
                    .and_then(|v| v.as_str())
                {
                    writeln!(output, "    #[serde(rename = \"{}\")]", name).unwrap();
                }
            }

            if field.has_attribute("skip_serializing") {
                writeln!(output, "    #[serde(skip_serializing)]").unwrap();
            }

            // Default: nullable fields serialize as explicit `null` (present, not omitted),
            // so the response shape is stable for typed clients. Opt out per field with
            // `@omit_if_none` when absence is semantically meaningful. See
            // apps/bersihir-service/docs/field-shaping.md (Phase 1).
            if field.type_ref.is_optional() && field.has_attribute("omit_if_none") {
                writeln!(
                    output,
                    "    #[serde(skip_serializing_if = \"Option::is_none\")]"
                )
                .unwrap();
            }

            // serde(default) ensures metadata is not required in request bodies (server populates
            // it); the row mapping in entity_io decodes the JSONB column.
            if field.has_attribute("audit_metadata") {
                writeln!(output, "    #[serde(default)]").unwrap();
            }

            let field_name = escape_rust_keyword(&field.name);
            // State machine field is pub(crate): external code must use transition_to() (Phase 2)
            let visibility = if state_machine.map_or(false, |sm| sm.field == field.name) {
                "pub(crate)"
            } else {
                "pub"
            };
            writeln!(output, "    {} {}: {},", visibility, field_name, rust_type).unwrap();
        }

        writeln!(output, "}}").unwrap();

        // Generate entity methods implementation block (including DDD methods if entity exists)
        // Note: entity was already found at the beginning of this function for error type extraction
        // An entity with its own extension file (`<entity>.ext.rs`, ADR-0031) implements its
        // declared domain methods there, so no default stubs are emitted for it.
        let entity_ext = super::uses_extensions(schema)
            && schema
                .schema
                .extension_files
                .contains(&format!("src/domain/entity/{}.ext.rs", to_snake_case(&model.name)));
        self.generate_entity_methods(
            model,
            if entity_ext { None } else { entity },
            state_machine,
            self.find_state_machine_hook(model, schema)
                .map(|h| h.type_prefix())
                .as_deref(),
            &schema.schema.enums,
            &mut output,
        );
        // Generate backbone_core::PersistentEntity implementation
        let state_fields = crate::rules::compile::model_state_fields(&schema.schema, model);
        let references = super::sql::model_foreign_keys(model, &schema.schema);
        self.generate_persistent_entity_impl(model, &state_fields, &references, &mut output);

        // Generate backbone_orm::EntityRepoMeta implementation (needs schema for enum detection)
        {
            let enum_names: std::collections::HashSet<String> =
                schema.schema.enums.iter().map(|e| e.name.clone()).collect();
            // entity name → its secrets, so a relation strips them from the included row.
            let secrets: std::collections::HashMap<String, Vec<String>> = schema
                .schema
                .models
                .iter()
                .map(|m| (m.name.clone(), secret_keys(m)))
                .collect();
            self.generate_entity_repo_meta_impl(model, &enum_names, &schema.schema, &secrets, &mut output);
        }

        // Generate builder struct for fluent entity construction
        self.generate_builder(model, schema, &mut output);

        Ok(output)
    }

    /// Collect which imports are needed based on field types
    fn collect_type_imports(
        &self,
        type_ref: &TypeRef,
        needs_datetime: &mut bool,
        needs_naive_date: &mut bool,
        needs_naive_time: &mut bool,
        needs_duration: &mut bool,
        needs_uuid: &mut bool,
        needs_decimal: &mut bool,
        needs_other_entities: &mut bool,
        needs_value_objects: &mut bool,
        custom_types: &mut Vec<String>,
        schema: &ResolvedSchema,
    ) {
        use crate::ast::PrimitiveType;

        match type_ref {
            TypeRef::Primitive(p) => match p {
                PrimitiveType::DateTime | PrimitiveType::Timestamp => *needs_datetime = true,
                PrimitiveType::Date => *needs_naive_date = true,
                PrimitiveType::Time => *needs_naive_time = true,
                PrimitiveType::Duration => *needs_duration = true,
                PrimitiveType::Uuid => *needs_uuid = true,
                PrimitiveType::Decimal | PrimitiveType::Money | PrimitiveType::Percentage => {
                    *needs_decimal = true
                }
                _ => {}
            },
            TypeRef::Custom(name) => {
                // Handle common Rust types that may appear as Custom in return types
                match name.as_str() {
                    "Decimal" => *needs_decimal = true,
                    "DateTime" | "Utc" | "NaiveDateTime" => {
                        *needs_datetime = true;
                    }
                    "NaiveDate" => *needs_naive_date = true,
                    "NaiveTime" => *needs_naive_time = true,
                    "Duration" => {
                        *needs_duration = true;
                    }
                    "Uuid" => *needs_uuid = true,
                    // Check if this is an enum defined in the schema
                    _ => {
                        // Check if this is a value object (shared_type or value_object)
                        let is_value_object = schema.schema.shared_types.contains_key(name)
                            || schema
                                .schema
                                .value_objects
                                .iter()
                                .any(|vo| &vo.name == name);

                        if is_value_object {
                            *needs_value_objects = true;
                        } else if schema.schema.enums.iter().any(|e| &e.name == name) {
                            let pascal_name = to_pascal_case(name);
                            if !custom_types.contains(&pascal_name) {
                                custom_types.push(pascal_name);
                            }
                        } else {
                            // Other custom types (entities) require wildcard import
                            *needs_other_entities = true;
                        }
                    }
                }
            }
            TypeRef::Optional(inner) => {
                self.collect_type_imports(
                    inner,
                    needs_datetime,
                    needs_naive_date,
                    needs_naive_time,
                    needs_duration,
                    needs_uuid,
                    needs_decimal,
                    needs_other_entities,
                    needs_value_objects,
                    custom_types,
                    schema,
                );
            }
            TypeRef::Array(inner) => {
                self.collect_type_imports(
                    inner,
                    needs_datetime,
                    needs_naive_date,
                    needs_naive_time,
                    needs_duration,
                    needs_uuid,
                    needs_decimal,
                    needs_other_entities,
                    needs_value_objects,
                    custom_types,
                    schema,
                );
            }
            TypeRef::Map { key, value } => {
                self.collect_type_imports(
                    key,
                    needs_datetime,
                    needs_naive_date,
                    needs_naive_time,
                    needs_duration,
                    needs_uuid,
                    needs_decimal,
                    needs_other_entities,
                    needs_value_objects,
                    custom_types,
                    schema,
                );
                self.collect_type_imports(
                    value,
                    needs_datetime,
                    needs_naive_date,
                    needs_naive_time,
                    needs_duration,
                    needs_uuid,
                    needs_decimal,
                    needs_other_entities,
                    needs_value_objects,
                    custom_types,
                    schema,
                );
            }
            TypeRef::ModuleRef { .. } => {}
        }
    }

    /// Get the set of auto-generated method names for a model
    /// These are reserved and should not be generated from DDD methods
    fn get_reserved_method_names(&self, model: &Model) -> Vec<&'static str> {
        let mut reserved = Vec::new();

        // Always generated: id accessor
        reserved.push("id");

        // Generated if primary key is optional
        if self.get_pk_type(model).starts_with("Option<") {
            reserved.push("is_new");
        }

        // Generated based on timestamp fields
        if self.has_created_at(model) {
            reserved.push("created_at");
        }
        if self.has_updated_at(model) {
            reserved.push("updated_at");
        }

        // Generated for soft delete entities
        if self.has_soft_delete(model) {
            reserved.push("is_deleted");
            reserved.push("is_active");
            reserved.push("deleted_at");
        }

        // Generated for entities with status field
        if model.fields.iter().any(|f| f.name == "status") {
            reserved.push("status");
        }

        // Generated for entities with @hashed password field
        if self.has_hashed_field(model) {
            reserved.push("verify_password");
            reserved.push("hash_password");
        }

        reserved
    }

    fn generate_enum(&self, enum_def: &EnumDef) -> Result<String, GenerateError> {
        let mut output = String::new();

        // Imports. The PostgreSQL mapping (`sqlx::Type`, `Encode`, `Decode`) is infrastructure,
        // generated in `src/infrastructure/persistence/entity_io/`.
        writeln!(output, "use serde::{{Deserialize, Serialize}};").unwrap();
        writeln!(output, "use std::str::FromStr;").unwrap();
        writeln!(output, "#[cfg(feature = \"openapi\")]").unwrap();
        writeln!(output, "use utoipa::ToSchema;").unwrap();
        writeln!(output).unwrap();

        // Convert to PascalCase first (needed for enum)
        let pascal_enum_name = to_pascal_case(&enum_def.name);
        let escaped_enum_name = escape_rust_keyword(&pascal_enum_name);

        // The variant marked `@default` becomes the derived `Default`: a hand-written impl that
        // returns one unit variant is what clippy's `derivable_impls` asks to be a derive.
        let default_variant = enum_def
            .variants
            .iter()
            .find(|v| v.attributes.iter().any(|a| a.name == "default"));

        writeln!(
            output,
            "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize{})]",
            if default_variant.is_some() { ", Default" } else { "" }
        )
        .unwrap();
        writeln!(
            output,
            "#[cfg_attr(feature = \"openapi\", derive(ToSchema))]"
        )
        .unwrap();
        writeln!(output, "#[serde(rename_all = \"snake_case\")]").unwrap();

        // Enum - use escaped PascalCase name
        writeln!(output, "pub enum {} {{", escaped_enum_name).unwrap();

        for variant in &enum_def.variants {
            let variant_name = to_pascal_case(&variant.name);

            // Check for label attribute
            if let Some(label) = variant
                .attributes
                .iter()
                .find(|a| a.name == "label")
                .and_then(|a| a.first_arg())
                .and_then(|v| v.as_str())
            {
                writeln!(output, "    /// {}", label).unwrap();
            }

            // serde spells `rename_all = "snake_case"` without a break before a digit
            // (`Moved301` reads `moved301`); a label that has one (`moved_301`, as the SQL type
            // and Display write it) is named on its variant, or it would never round-trip.
            let label = crate::utils::enum_label(&variant.name);
            if serde_snake_case(&variant_name) != label {
                writeln!(output, "    #[serde(rename = \"{label}\")]").unwrap();
            }
            if default_variant.is_some_and(|d| d.name == variant.name) {
                output.push_str("    #[default]\n");
            }
            writeln!(output, "    {},", variant_name).unwrap();
        }

        writeln!(output, "}}").unwrap();

        // Implement Display
        writeln!(output).unwrap();
        writeln!(
            output,
            "impl std::fmt::Display for {} {{",
            escaped_enum_name
        )
        .unwrap();
        writeln!(
            output,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        )
        .unwrap();
        writeln!(output, "        match self {{").unwrap();

        for variant in &enum_def.variants {
            let variant_name = to_pascal_case(&variant.name);
            let display_name = to_snake_case(&variant.name);
            writeln!(
                output,
                "            Self::{} => write!(f, \"{}\"),",
                variant_name, display_name
            )
            .unwrap();
        }

        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();

        // Implement FromStr
        writeln!(output).unwrap();
        writeln!(output, "impl FromStr for {} {{", escaped_enum_name).unwrap();
        writeln!(output, "    type Err = String;").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    fn from_str(s: &str) -> Result<Self, Self::Err> {{"
        )
        .unwrap();
        writeln!(output, "        match s.to_lowercase().as_str() {{").unwrap();

        for variant in &enum_def.variants {
            let variant_name = to_pascal_case(&variant.name);
            let match_name = to_snake_case(&variant.name);
            writeln!(
                output,
                "            \"{}\" => Ok(Self::{}),",
                match_name, variant_name
            )
            .unwrap();
        }

        writeln!(
            output,
            "            _ => Err(format!(\"Unknown {} variant: {{s}}\")),",
            enum_def.name
        )
        .unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();

        Ok(output)
    }

    fn type_to_rust(&self, type_ref: &TypeRef) -> String {
        match type_ref {
            TypeRef::Primitive(p) => p.rust_type().to_string(),
            TypeRef::Custom(name) => {
                // Preserve Rust primitive types and common types as-is
                match name.as_str() {
                    // Rust primitive types - must be lowercase
                    "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32"
                    | "i64" | "i128" | "isize" | "f32" | "f64" | "bool" | "str" | "String"
                    | "char" | "()" => name.clone(),
                    // Common Rust types - preserve exact casing
                    "Vec" | "Option" | "Result" | "Box" | "Arc" | "Rc" | "HashMap" | "BTreeMap"
                    | "HashSet" | "BTreeSet" | "DateTime" | "Utc" | "NaiveDate" | "NaiveTime"
                    | "NaiveDateTime" | "Duration" | "Uuid" | "Decimal" | "Value" => name.clone(),
                    // Custom types - convert to PascalCase
                    _ => to_pascal_case(name),
                }
            }
            TypeRef::Array(inner) => format!("Vec<{}>", self.type_to_rust(inner)),
            TypeRef::Optional(inner) => format!("Option<{}>", self.type_to_rust(inner)),
            TypeRef::Map { key, value } => {
                format!(
                    "std::collections::HashMap<{}, {}>",
                    self.type_to_rust(key),
                    self.type_to_rust(value)
                )
            }
            TypeRef::ModuleRef { module, name } => format!("{}::{}", module, name),
        }
    }
}

impl Default for RustGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// How serde and sqlx spell a PascalCase variant under `rename_all = "snake_case"`: an underscore
/// before every uppercase letter but the first, nothing before a digit.
fn serde_snake_case(variant: &str) -> String {
    let mut out = String::new();
    for (i, c) in variant.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

impl RustGenerator {
    /// The files of `src/infrastructure/persistence/entity_io/`: one per model and enum whose
    /// domain file is generated (a hand-owned one keeps its own mapping), and the clock-reading
    /// `AuditMetadata` stamps unless the hand owns the entity index that defines it.
    fn generate_entity_io(&self, schema: &ResolvedSchema, output: &mut GeneratedOutput) {
        use super::entity_io::{render_audit_metadata, render_enum, render_index, render_model, EnumLabel, RowColumn};
        let hand = &schema.schema.hand_owned;
        let dir = "src/infrastructure/persistence/entity_io";
        let mut modules: Vec<String> = Vec::new();
        for model in schema.schema.models.iter().filter(|m| !hand.entities.contains(&m.name)) {
            let columns: Vec<RowColumn> = model
                .fields
                .iter()
                .map(|f| RowColumn {
                    field: escape_rust_keyword(&f.name),
                    column: f.name.clone(),
                    json: f.has_attribute("audit_metadata").then(|| "AuditMetadata".to_string()),
                })
                .collect();
            let clock_build = self.build_reads_clock(model, schema);
            let module = to_snake_case(&model.name);
            output.add_file(
                PathBuf::from(format!("{dir}/{module}.rs")),
                render_model(&model.name, &columns, clock_build),
            );
            modules.push(module);
        }
        for enum_def in schema.schema.enums.iter().filter(|e| !hand.entities.contains(&e.name)) {
            let labels: Vec<EnumLabel> = enum_def
                .variants
                .iter()
                .map(|v| EnumLabel {
                    variant: to_pascal_case(&v.name),
                    label: crate::utils::enum_label(&v.name),
                })
                .collect();
            let name = escape_rust_keyword(&to_pascal_case(&enum_def.name));
            let module = to_snake_case(&enum_def.name);
            output.add_file(
                PathBuf::from(format!("{dir}/{module}.rs")),
                render_enum(&name, &enum_def.pg_type_name(), &labels),
            );
            modules.push(module);
        }
        if !hand.entity_index {
            output.add_file(PathBuf::from(format!("{dir}/audit_metadata.rs")), render_audit_metadata());
            modules.push("audit_metadata".to_string());
        }
        modules.sort();
        modules.dedup();
        let modules: Vec<String> = modules.iter().map(|m| escape_rust_keyword(m)).collect();
        output.add_file(PathBuf::from(format!("{dir}/mod.rs")), render_index(&modules));
    }
}

impl Generator for RustGenerator {
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        let mut output = GeneratedOutput::new();

        // Generate model files
        for model in &schema.schema.models {
            let content = self.generate_model(model, schema)?;
            let path = PathBuf::from(format!(
                "src/domain/entity/{}.rs",
                to_snake_case(&model.name)
            ));
            output.add_file(path, content);
        }

        // Generate enum files
        for enum_def in &schema.schema.enums {
            let content = self.generate_enum(enum_def)?;
            let path = PathBuf::from(format!(
                "src/domain/entity/{}.rs",
                to_snake_case(&enum_def.name)
            ));
            output.add_file(path, content);
        }

        // The infrastructure edge: row and enum mappings, clock-reading constructors. The
        // persistence index declares it, and only a module with models has that index.
        if !schema.schema.models.is_empty() {
            self.generate_entity_io(schema, &mut output);
        }

        // Generate mod.rs
        let mut mod_content = String::new();

        writeln!(mod_content, "//! Domain Entities").unwrap();
        writeln!(mod_content, "//!").unwrap();
        writeln!(
            mod_content,
            "//! Generated by metaphor-schema. Do not edit manually."
        )
        .unwrap();
        writeln!(mod_content).unwrap();

        // Collect unique module names (models + enums) to avoid duplicates
        use std::collections::HashSet;
        let mut module_names = HashSet::new();

        // Module declarations with deduplication and keyword escaping
        // All entity modules are public to allow external access
        for model in &schema.schema.models {
            let snake_name = to_snake_case(&model.name);
            let escaped_name = escape_rust_keyword(&snake_name);
            if module_names.insert(escaped_name.clone()) {
                writeln!(mod_content, "pub mod {};", escaped_name).unwrap();
            }
        }
        for enum_def in &schema.schema.enums {
            let snake_name = to_snake_case(&enum_def.name);
            let escaped_name = escape_rust_keyword(&snake_name);
            if module_names.insert(escaped_name.clone()) {
                writeln!(mod_content, "pub mod {};", escaped_name).unwrap();
            }
        }
        writeln!(mod_content).unwrap();

        // Re-exports with deduplication and keyword escaping
        writeln!(mod_content, "// Re-exports").unwrap();
        let mut reexports = HashSet::new();
        for model in &schema.schema.models {
            let snake_name = to_snake_case(&model.name);
            let escaped_name = escape_rust_keyword(&snake_name);
            let reexport_line = format!("pub use {}::{};", escaped_name, model.name);
            if reexports.insert(reexport_line.clone()) {
                writeln!(mod_content, "{}", reexport_line).unwrap();
            }
            // Re-export builder
            let builder_reexport = format!("pub use {}::{}Builder;", escaped_name, model.name);
            if reexports.insert(builder_reexport.clone()) {
                writeln!(mod_content, "{}", builder_reexport).unwrap();
            }
            // Re-export typed ID (only for models with Uuid primary key)
            let pk_type = self.get_pk_type(model);
            if pk_type == "Uuid" {
                let id_reexport = format!("pub use {}::{}Id;", escaped_name, model.name);
                if reexports.insert(id_reexport.clone()) {
                    writeln!(mod_content, "{}", id_reexport).unwrap();
                }
            }
        }
        for enum_def in &schema.schema.enums {
            let snake_name = to_snake_case(&enum_def.name);
            let pascal_name = to_pascal_case(&enum_def.name);
            let escaped_name = escape_rust_keyword(&snake_name);
            let reexport_line = format!("pub use {}::{};", escaped_name, pascal_name);
            if reexports.insert(reexport_line.clone()) {
                writeln!(mod_content, "{}", reexport_line).unwrap();
            }
        }
        writeln!(mod_content).unwrap();

        // Entity trait
        writeln!(
            mod_content,
            "// =========================================================================="
        )
        .unwrap();
        writeln!(mod_content, "// Entity Trait").unwrap();
        writeln!(
            mod_content,
            "// =========================================================================="
        )
        .unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "use std::fmt::Debug;").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "/// Trait for domain entities").unwrap();
        writeln!(mod_content, "///").unwrap();
        writeln!(
            mod_content,
            "/// All generated entities implement this trait, providing"
        )
        .unwrap();
        writeln!(
            mod_content,
            "/// a common interface for working with domain objects."
        )
        .unwrap();
        writeln!(mod_content, "pub trait Entity: Debug + Clone {{").unwrap();
        writeln!(
            mod_content,
            "    /// The type of the entity's unique identifier"
        )
        .unwrap();
        writeln!(mod_content, "    type Id: Debug + Clone + PartialEq;").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// Get the entity's unique identifier").unwrap();
        writeln!(mod_content, "    fn entity_id(&self) -> &Self::Id;").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// Get the entity type name").unwrap();
        writeln!(mod_content, "    fn entity_type() -> &'static str;").unwrap();
        writeln!(mod_content, "}}").unwrap();
        writeln!(mod_content).unwrap();

        // AuditMetadata struct for JSONB audit fields
        writeln!(
            mod_content,
            "// =========================================================================="
        )
        .unwrap();
        writeln!(mod_content, "// Audit Metadata").unwrap();
        writeln!(
            mod_content,
            "// =========================================================================="
        )
        .unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "use chrono::{{DateTime, Utc}};").unwrap();
        writeln!(mod_content, "use serde::{{Deserialize, Serialize}};").unwrap();
        writeln!(mod_content, "use uuid::Uuid;").unwrap();
        writeln!(mod_content, "#[cfg(feature = \"openapi\")]").unwrap();
        writeln!(mod_content, "use utoipa::ToSchema;").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(
            mod_content,
            "/// Audit metadata stored as JSONB in the database"
        )
        .unwrap();
        writeln!(mod_content, "///").unwrap();
        writeln!(
            mod_content,
            "/// This struct consolidates audit fields (timestamps and actors) into a single"
        )
        .unwrap();
        writeln!(
            mod_content,
            "/// JSONB column for efficient storage and flexible querying."
        )
        .unwrap();
        writeln!(
            mod_content,
            "#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]"
        )
        .unwrap();
        writeln!(
            mod_content,
            "#[cfg_attr(feature = \"openapi\", derive(ToSchema))]"
        )
        .unwrap();
        writeln!(mod_content, "pub struct AuditMetadata {{").unwrap();
        writeln!(mod_content, "    /// Timestamp when the record was created").unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub created_at: Option<DateTime<Utc>>,").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(
            mod_content,
            "    /// Timestamp when the record was last updated"
        )
        .unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub updated_at: Option<DateTime<Utc>>,").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(
            mod_content,
            "    /// Timestamp when the record was soft-deleted"
        )
        .unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub deleted_at: Option<DateTime<Utc>>,").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// User ID who created the record").unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub created_by: Option<Uuid>,").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// User ID who last updated the record").unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub updated_by: Option<Uuid>,").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// User ID who deleted the record").unwrap();
        writeln!(
            mod_content,
            "    #[serde(skip_serializing_if = \"Option::is_none\")]"
        )
        .unwrap();
        writeln!(mod_content, "    pub deleted_by: Option<Uuid>,").unwrap();
        writeln!(mod_content, "}}").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "impl AuditMetadata {{").unwrap();
        // Every stamp takes the time from the caller: domain code never reads the clock (NS06).
        // The clock-reading forms (`new()`, `touch()`, ...) live at the infrastructure edge,
        // `src/infrastructure/persistence/entity_io/audit_metadata.rs`.
        mod_content.push_str(
            "    /// Create new audit metadata created at `now`\n\
             \x20   #[must_use]\n\
             \x20   pub fn new_at(now: DateTime<Utc>) -> Self {\n\
             \x20       Self {\n\
             \x20           created_at: Some(now),\n\
             \x20           ..Self::default()\n\
             \x20       }\n\
             \x20   }\n\n\
             \x20   /// Create audit metadata created by `creator_id` at `now`\n\
             \x20   #[must_use]\n\
             \x20   pub fn with_creator_at(creator_id: Uuid, now: DateTime<Utc>) -> Self {\n\
             \x20       Self {\n\
             \x20           created_at: Some(now),\n\
             \x20           created_by: Some(creator_id),\n\
             \x20           ..Self::default()\n\
             \x20       }\n\
             \x20   }\n\n\
             \x20   /// Touch the record: it was updated at `now`\n\
             \x20   pub fn touch_at(&mut self, now: DateTime<Utc>) {\n\
             \x20       self.updated_at = Some(now);\n\
             \x20   }\n\n\
             \x20   /// Touch the record: `updater_id` updated it at `now`\n\
             \x20   pub fn touch_by_at(&mut self, updater_id: Uuid, now: DateTime<Utc>) {\n\
             \x20       self.updated_at = Some(now);\n\
             \x20       self.updated_by = Some(updater_id);\n\
             \x20   }\n\n\
             \x20   /// Soft delete the record at `now`\n\
             \x20   pub fn soft_delete_at(&mut self, now: DateTime<Utc>) {\n\
             \x20       self.deleted_at = Some(now);\n\
             \x20   }\n\n\
             \x20   /// Soft delete the record: `deleter_id` deleted it at `now`\n\
             \x20   pub fn soft_delete_by_at(&mut self, deleter_id: Uuid, now: DateTime<Utc>) {\n\
             \x20       self.deleted_at = Some(now);\n\
             \x20       self.deleted_by = Some(deleter_id);\n\
             \x20   }\n\n",
        );
        writeln!(mod_content, "    /// Restore a soft-deleted record").unwrap();
        writeln!(mod_content, "    pub fn restore(&mut self) {{").unwrap();
        writeln!(mod_content, "        self.deleted_at = None;").unwrap();
        writeln!(mod_content, "        self.deleted_by = None;").unwrap();
        writeln!(mod_content, "    }}").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(mod_content, "    /// Check if record is deleted").unwrap();
        mod_content.push_str("    #[must_use]\n");
        writeln!(mod_content, "    pub fn is_deleted(&self) -> bool {{").unwrap();
        writeln!(mod_content, "        self.deleted_at.is_some()").unwrap();
        writeln!(mod_content, "    }}").unwrap();
        writeln!(mod_content).unwrap();
        writeln!(
            mod_content,
            "    /// Check if record is active (not deleted)"
        )
        .unwrap();
        mod_content.push_str("    #[must_use]\n");
        writeln!(mod_content, "    pub fn is_active(&self) -> bool {{").unwrap();
        writeln!(mod_content, "        self.deleted_at.is_none()").unwrap();
        writeln!(mod_content, "    }}").unwrap();
        writeln!(mod_content, "}}").unwrap();

        output.add_file(PathBuf::from("src/domain/entity/mod.rs"), mod_content);

        Ok(output)
    }

    fn name(&self) -> &'static str {
        "rust"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::hook::{Hook, State, StateMachine, Transition};
    use crate::ast::{Attribute, Field, ModuleSchema, PrimitiveType};

    fn make_model_with_status() -> Model {
        let mut model = Model::new("Payment");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "status".to_string(),
                type_ref: TypeRef::Custom("PaymentStatus".to_string()),
                attributes: vec![],
                ..Default::default()
            },
            Field {
                name: "amount".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Decimal),
                attributes: vec![],
                ..Default::default()
            },
        ];
        model
    }

    fn make_schema_with_state_machine() -> ResolvedSchema {
        let mut schema = ModuleSchema::new("test");
        schema.models.push(make_model_with_status());

        let mut hook = Hook::new("Payment", "Payment");
        hook.state_machine = Some(StateMachine {
            field: "status".to_string(),
            states: vec![
                State {
                    name: "pending".to_string(),
                    initial: true,
                    ..Default::default()
                },
                State {
                    name: "paid".to_string(),
                    ..Default::default()
                },
            ],
            transitions: vec![Transition::new("pay", vec!["pending".to_string()], "paid")],
            span: Default::default(),
        });
        schema.hooks.push(hook);

        ResolvedSchema { schema }
    }

    /// A model whose state field is nullable, guarded by a machine that arms
    /// from the null boundary and ends back to it (the survey session shape).
    fn make_schema_with_nullable_state_machine() -> ResolvedSchema {
        let mut schema = ModuleSchema::new("test");
        let mut model = Model::new("Session");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "session_state".to_string(),
                type_ref: TypeRef::Optional(Box::new(TypeRef::Custom("SessionState".to_string()))),
                attributes: vec![],
                ..Default::default()
            },
        ];
        schema.models.push(model);

        let mut hook = Hook::new("SessionFlow", "Session");
        hook.state_machine = Some(StateMachine {
            field: "session_state".to_string(),
            states: vec![
                State {
                    name: "ready".to_string(),
                    initial: true,
                    ..Default::default()
                },
                State {
                    name: "in_progress".to_string(),
                    ..Default::default()
                },
            ],
            transitions: vec![
                Transition::new(
                    "arm",
                    vec![crate::ast::NULL_STATE.to_string()],
                    "ready",
                ),
                Transition::new("start", vec!["ready".to_string()], "in_progress"),
                Transition::new(
                    "end",
                    vec!["ready".to_string(), "in_progress".to_string()],
                    crate::ast::NULL_STATE,
                ),
            ],
            span: Default::default(),
        });
        schema.hooks.push(hook);

        ResolvedSchema { schema }
    }

    // ── Row-level tenant fence: the polarity guard ────────────────────────────
    //
    // These pin the ONE property that matters: an entity carrying the tenant column is
    // fenced unless someone explicitly wrote `@global`. The `@private`/`@owner` feature
    // shipped complete and correct and enforced nothing for a year because it was opt-in
    // and nobody ever opted in — a permissive default is an invisible one. If a future
    // refactor flips this back to opt-in, `company_fence_is_structural_not_declared` fails.

    /// A model carrying the tenant column, with no security annotations at all.
    fn make_tenant_scoped_model() -> Model {
        let mut model = Model::new("SalesInvoice");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "company_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
        ];
        model
    }

    fn generate_entity_file(model: Model, file: &str) -> String {
        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let output = RustGenerator::new()
            .generate(&ResolvedSchema { schema })
            .unwrap();
        output
            .files
            .get(&PathBuf::from(file))
            .unwrap_or_else(|| panic!("{file} should be generated"))
            .clone()
    }

    /// A model with stamped columns: direct `created_at`/`updated_at`, an audit metadata column, a
    /// `@default(now)` column and an enum column.
    fn stamped_session_schema() -> ModuleSchema {
        let yaml = "models:\n  - name: Visit\n    collection: visits\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      kind:\n        type: VisitKind\n      seen_at:\n        type: datetime\n        attributes: [\"@default(now)\"]\n      metadata:\n        type: json\n        attributes: [\"@audit_metadata\"]\n      created_at:\n        type: datetime\n      updated_at:\n        type: datetime\n";
        let mut schema = ModuleSchema::new("visits");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml)
            .unwrap()
            .into_models()
            .unwrap();
        let variant = |n: &str| crate::ast::EnumVariant { name: n.into(), ..Default::default() };
        schema.enums.push(EnumDef { name: "VisitKind".into(), variants: vec![variant("walk_in"), variant("booked")], ..Default::default() });
        schema
    }

    /// Domain code does no IO (NS06, NS07): no generated file under src/domain names sqlx or
    /// reads the clock. The row mapping, the enum's PostgreSQL mapping and the clock-reading
    /// constructors are generated under src/infrastructure instead.
    #[test]
    fn the_domain_output_names_no_database_crate_and_reads_no_clock() {
        let output = RustGenerator::new()
            .generate(&ResolvedSchema { schema: stamped_session_schema() })
            .unwrap();
        for (path, text) in &output.files {
            if path.starts_with("src/domain") {
                assert!(!text.contains("sqlx"), "{}: {text}", path.display());
                assert!(!text.contains("Utc::now"), "{}: {text}", path.display());
                assert!(!text.contains("FromRow"), "{}: {text}", path.display());
            }
        }
        let io = |name: &str| output.files[&PathBuf::from(format!("src/infrastructure/persistence/entity_io/{name}"))].clone();
        let visit = io("visit.rs");
        assert!(visit.contains("impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Visit {"), "{visit}");
        assert!(visit.contains("kind: row.try_get(\"kind\")?,"), "{visit}");
        assert!(visit.contains("metadata: row.try_get::<sqlx::types::Json<AuditMetadata>, _>(\"metadata\")?.0,"), "{visit}");
        assert!(visit.contains("self.build_at(chrono::Utc::now())"), "{visit}");
        let kind = io("visit_kind.rs");
        assert!(kind.contains("impl<'r> sqlx::Decode<'r, sqlx::Postgres> for VisitKind {"), "{kind}");
        assert!(kind.contains("impl sqlx::postgres::PgHasArrayType for VisitKind {"), "{kind}");
        let index = io("mod.rs");
        for m in ["mod audit_metadata;", "mod visit;", "mod visit_kind;"] {
            assert!(index.contains(m), "{index}");
        }
        assert!(io("audit_metadata.rs").contains("self.touch_at(Utc::now());"));
    }

    /// The constructor and the builder take the time they stamp: `new(.., now)` and
    /// `build_at(now)`; `build()` stays, at the edge, for the callers that have no time.
    #[test]
    fn a_stamped_entity_takes_the_time_from_its_caller() {
        let output = RustGenerator::new()
            .generate(&ResolvedSchema { schema: stamped_session_schema() })
            .unwrap();
        let entity = &output.files[&PathBuf::from("src/domain/entity/visit.rs")];
        assert!(entity.contains("pub fn new(kind: VisitKind, seen_at: DateTime<Utc>, now: DateTime<Utc>) -> Self {"), "{entity}");
        assert!(entity.contains("            created_at: now,"), "{entity}");
        assert!(entity.contains("pub fn build_at(self, now: DateTime<Utc>) -> Result<Visit, String> {"), "{entity}");
        assert!(entity.contains("seen_at: self.seen_at.unwrap_or(now),"), "{entity}");
        assert!(!entity.contains("pub fn build(self)"), "{entity}");
        let index = &output.files[&PathBuf::from("src/domain/entity/mod.rs")];
        assert!(index.contains("pub fn touch_at(&mut self, now: DateTime<Utc>) {"), "{index}");
    }

    /// An entity without a time default keeps its plain `build()` in the domain and gets no
    /// clock edge.
    #[test]
    fn an_entity_without_a_time_default_builds_in_the_domain() {
        let mut model = Model::new("Tag");
        model.fields = vec![
            Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() },
            Field { name: "label".into(), type_ref: TypeRef::Primitive(PrimitiveType::String), ..Default::default() },
        ];
        let entity = generate_entity_file(model.clone(), "src/domain/entity/tag.rs");
        assert!(entity.contains("pub fn build(self) -> Result<Tag, String> {"), "{entity}");
        let io = generate_entity_file(model, "src/infrastructure/persistence/entity_io/tag.rs");
        assert!(!io.contains("Builder"), "{io}");
    }

    /// A hand-owned entity, enum or entity index keeps its own mapping and stamps: the edge
    /// would otherwise implement `FromRow` twice or call `*_at` methods the hand never wrote.
    #[test]
    fn a_hand_owned_entity_file_gets_no_generated_mapping() {
        let mut schema = stamped_session_schema();
        schema.hand_owned.entities.insert("Visit".into());
        schema.hand_owned.entities.insert("VisitKind".into());
        schema.hand_owned.entity_index = true;
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let dir = PathBuf::from("src/infrastructure/persistence/entity_io");
        assert!(!output.files.contains_key(&dir.join("visit.rs")));
        assert!(!output.files.contains_key(&dir.join("visit_kind.rs")));
        assert!(!output.files.contains_key(&dir.join("audit_metadata.rs")));
        let index = &output.files[&dir.join("mod.rs")];
        assert!(!index.contains("mod "), "{index}");
    }

    #[test]
    fn a_list_field_defaulting_to_an_empty_array_builds_an_empty_vec() {
        let mut model = Model::new("Menu");
        model.fields = vec![
            Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() },
            Field {
                name: "roles".into(),
                type_ref: TypeRef::Array(Box::new(TypeRef::Primitive(PrimitiveType::String))),
                attributes: vec![Attribute::new("default").with_arg(AttributeValue::String("{}".into()))],
                ..Default::default()
            },
        ];
        let file = generate_entity_file(model, "src/domain/entity/menu.rs");
        assert!(file.contains("roles: self.roles.unwrap_or_default()"), "{file}");
        assert!(!file.contains("serde_json::json!({})"), "a list is not a JSON object");
    }

    #[test]
    fn an_enum_label_with_a_digit_boundary_is_named_on_its_variant() {
        let mut schema = ModuleSchema::new("test");
        let variant = |n: &str| crate::ast::EnumVariant { name: n.into(), ..Default::default() };
        schema.enums.push(EnumDef { name: "RedirectType".into(), variants: vec![variant("moved_301"), variant("temporary")], ..Default::default() });
        schema.models.push(Model::new("Redirect"));
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let file = &output.files[&PathBuf::from("src/domain/entity/redirect_type.rs")];
        assert!(file.contains("    #[serde(rename = \"moved_301\")]\n    Moved301,"), "{file}");
        let io = &output.files[&PathBuf::from("src/infrastructure/persistence/entity_io/redirect_type.rs")];
        assert!(io.contains("\"moved_301\" => Ok(Self::Moved301),"), "{io}");
        assert!(io.contains("RedirectType::Moved301 => \"moved_301\","), "{io}");
        assert!(file.contains("    Temporary,") && !file.contains("rename = \"temporary\""), "a label serde spells right needs no rename");
        assert_eq!(serde_snake_case("Moved301"), "moved301");
    }

    #[test]
    fn company_fence_is_structural_not_declared() {
        // No `@owner`, no `@tenant`, no annotation whatsoever — the fence must come from the
        // column's presence, a fact the author cannot forget to state.
        let file = generate_entity_file(
            make_tenant_scoped_model(),
            "src/domain/entity/sales_invoice.rs",
        );
        assert!(
            file.contains("fn company_field() -> Option<&'static str>"),
            "an entity with a tenant column must be fenced without being annotated"
        );
        assert!(
            file.contains("Some(\"company_id\")"),
            "the fence must name the DB column (snake_case) — it lands in SQL, not in a response"
        );
    }

    #[test]
    fn global_opt_out_unfences_and_must_be_written_deliberately() {
        let mut model = make_tenant_scoped_model();
        model
            .fields
            .iter_mut()
            .find(|f| f.name == "company_id")
            .unwrap()
            .attributes
            .push(Attribute::new("global"));

        let file = generate_entity_file(model, "src/domain/entity/sales_invoice.rs");
        assert!(
            !file.contains("fn company_field()"),
            "@global must unfence — but only because someone wrote it, in a diff, on purpose"
        );
    }

    #[test]
    fn an_entity_without_a_tenant_column_is_not_fenced() {
        // Reference data (currencies, tax codes) must still read without a tenant.
        //
        // NOTE the known gap this encodes: a CHILD row scoped by its parent (e.g.
        // SalesInvoiceItem) also has no tenant column and is indistinguishable here from
        // true reference data. It yields no fence. That is closed by classification, not by
        // this generator — do not read "no fence" as "verified global".
        let mut model = Model::new("Currency");
        model.fields = vec![Field {
            name: "id".to_string(),
            type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
            attributes: vec![Attribute::new("id")],
            ..Default::default()
        }];

        let file = generate_entity_file(model, "src/domain/entity/currency.rs");
        assert!(
            !file.contains("fn company_field()"),
            "global reference data must not be fenced"
        );
    }

    #[test]
    fn test_state_machine_generates_transition_to() {
        let schema = make_schema_with_state_machine();
        let generator = RustGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let payment_file = output
            .files
            .get(&PathBuf::from("src/domain/entity/payment.rs"))
            .expect("payment.rs should be generated");

        assert!(
            payment_file.contains("pub fn transition_to("),
            "Expected transition_to() method in payment.rs"
        );
        assert!(
            payment_file.contains("PaymentStateMachine::from_state(current)"),
            "Expected PaymentStateMachine::from_state call"
        );
        assert!(
            payment_file.contains("sm.transition_to_state(new_state)"),
            "Expected sm.transition_to_state call"
        );
        assert!(
            payment_file.contains("use crate::domain::state_machine::{PaymentStateMachine"),
            "Expected PaymentStateMachine import"
        );
    }

    #[test]
    fn test_nullable_state_machine_generates_option_transition_to() {
        let schema = make_schema_with_nullable_state_machine();
        let output = RustGenerator::new().generate(&schema).unwrap();

        let session_file = output
            .files
            .get(&PathBuf::from("src/domain/entity/session.rs"))
            .expect("session.rs should be generated");

        assert!(
            session_file
                .contains("pub fn transition_to(&mut self, new_state: Option<SessionFlowState>)"),
            "Expected Option-taking transition_to() for a nullable state field"
        );
        assert!(
            session_file.contains("SessionFlowStateMachine::from_opt_state(current)"),
            "Expected from_opt_state construction"
        );
        assert!(
            session_file
                .contains(".as_ref().map(|v| v.to_string().parse::<SessionFlowState>())"),
            "Expected Option-aware current-state parse"
        );
        assert!(
            session_file.contains(".transpose()?;"),
            "Expected transpose on the Option parse results"
        );
        assert!(
            session_file.contains(".parse::<SessionState>()"),
            "the write-back parses the inner enum type"
        );
        assert!(
            !session_file.contains("parse::<Option<SessionState>>()"),
            "Option<...> implements no FromStr — the write-back must not target it"
        );
    }

    /// A model declaring every kind of field a generic write must not change,
    /// beside ones it may.
    fn make_schema_with_write_protected_fields() -> ResolvedSchema {
        use crate::ast::{Lifecycle, LifecycleShape};
        let lifecycle = |shape| Some(Lifecycle { shape, ..Default::default() });
        let field = |name: &str, attributes: Vec<Attribute>| Field {
            name: name.to_string(),
            type_ref: TypeRef::Primitive(PrimitiveType::String),
            attributes,
            ..Default::default()
        };
        let mut model = Model::new("Account");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            field("name", vec![]),
            field("password_hash", vec![Attribute::new("hashed")]),
            field("code", vec![Attribute::new("immutable")]),
            field("risk_score", vec![Attribute::new("exclude_from_dto")]),
            Field { lifecycle: lifecycle(LifecycleShape::HandSet), ..field("status", vec![]) },
            Field { lifecycle: lifecycle(LifecycleShape::Projection), ..field("balance", vec![]) },
            Field { lifecycle: lifecycle(LifecycleShape::Label), ..field("stage_label", vec![]) },
        ];
        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        ResolvedSchema { schema }
    }

    #[test]
    fn secrets_are_emitted_for_the_model_and_for_each_relation_to_a_model_with_secrets() {
        let field = |name: &str, attributes: Vec<Attribute>| Field {
            name: name.to_string(),
            type_ref: TypeRef::Primitive(PrimitiveType::String),
            attributes,
            ..Default::default()
        };
        let id = || Field {
            name: "id".to_string(),
            type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
            attributes: vec![Attribute::new("id")],
            ..Default::default()
        };
        let mut user = Model::new("User");
        user.fields = vec![id(), field("email", vec![]), field("password_hash", vec![Attribute::new("hashed")])];
        let mut session = Model::new("Session");
        session.fields = vec![
            id(),
            field("user_id", vec![]),
            field("token_hash", vec![Attribute::new("sensitive"), Attribute::new("immutable")]),
        ];
        session.relations.push(crate::ast::Relation {
            name: "user".to_string(),
            target: TypeRef::Custom("User".to_string()),
            relation_type: crate::ast::model::RelationType::One,
            attributes: vec![Attribute::new("foreign_key").with_arg(AttributeValue::Ident("user_id".to_string()))],
            ..Default::default()
        });
        let mut schema = ModuleSchema::new("test");
        schema.models = vec![user, session];
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let file = |p: &str| output.files.get(&PathBuf::from(p)).cloned().unwrap_or_default();
        let (session, user) = (file("src/domain/entity/session.rs"), file("src/domain/entity/user.rs"));
        assert!(session.contains("fn secret_fields() -> &'static [&'static str] {\n        &[\"tokenHash\"]"), "{session}");
        assert!(session.contains("\"user\" => &[\"passwordHash\"],"), "the included user loses its hash");
        assert!(user.contains("&[\"passwordHash\"]"), "a @hashed field is a secret too");
        assert!(!session.contains("fn private_fields()"), "a secret is not a private field");
        let search = session.split("fn search_fields()").nth(1).and_then(|r| r.split('}').next()).unwrap_or_default();
        assert!(search.contains("user_id") && !search.contains("token_hash"), "a secret is not searchable: {search}");
    }

    /// The employee shape: required `employee_number` + `first_name`, optional `last_name` +
    /// `email` (the widening a module used to need a user-owned entity file for), and a gated
    /// `mobile_phone` that must stay out of the search set while `field_permissions()` carries it.
    fn employee_model(search: Option<Vec<String>>, searchable_on: &[&str]) -> Model {
        let mut model = Model::new("Employee");
        let mut field = |name: &str, optional: bool| {
            let t = TypeRef::Primitive(PrimitiveType::String);
            Field {
                name: name.to_string(),
                type_ref: if optional { TypeRef::Optional(Box::new(t)) } else { t },
                ..Default::default()
            }
        };
        let mut gated = field("mobile_phone", true);
        gated.requires = Some("employee:read_confidential".to_string());
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            field("employee_number", false),
            field("first_name", false),
            field("last_name", true),
            field("email", true),
            gated,
        ];
        for name in searchable_on {
            model
                .find_field_mut(name)
                .expect("a real field")
                .attributes
                .push(Attribute::new("searchable"));
        }
        if let Some(list) = search {
            model.search = list;
        }
        model
    }

    fn entity_file(model: Model) -> String {
        let mut schema = ModuleSchema::new("test");
        schema.models = vec![model];
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        output
            .files
            .get(&PathBuf::from("src/domain/entity/employee.rs"))
            .cloned()
            .unwrap_or_default()
    }

    fn search_list_of(file: &str) -> String {
        file.split("fn search_fields()")
            .nth(1)
            .and_then(|r| r.split('{').nth(1))
            .and_then(|r| r.split('}').next())
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    #[test]
    fn a_declared_search_list_is_emitted_in_its_order_beside_the_field_gate() {
        let file = entity_file(employee_model(
            Some(vec![
                "employee_number".into(),
                "first_name".into(),
                "last_name".into(),
                "email".into(),
            ]),
            &[],
        ));
        let search = search_list_of(&file);
        assert_eq!(search.trim(), "&[\"employee_number\", \"first_name\", \"last_name\", \"email\"]", "{search}");
        assert!(
            file.contains("fn field_permissions() -> &'static [(&'static str, &'static str)] {\n        &[(\"mobilePhone\", \"employee:read_confidential\")]"),
            "the gated field is emitted as the entity's field gate: {file}"
        );
        assert!(!search.contains("mobile_phone"), "a gated field never lands in search_fields: {search}");
    }

    #[test]
    fn searchable_attributes_widen_the_derived_set_to_optional_text() {
        let file = entity_file(employee_model(None, &["last_name", "email"]));
        let search = search_list_of(&file);
        assert_eq!(search.trim(), "&[\"employee_number\", \"first_name\", \"last_name\", \"email\"]", "{search}");
        assert!(!search.contains("mobile_phone"), "a gated field stays out of the derived set: {search}");
    }

    #[test]
    fn without_a_declaration_the_derived_set_is_unchanged() {
        let file = entity_file(employee_model(None, &[]));
        let search = search_list_of(&file);
        assert_eq!(search.trim(), "&[\"employee_number\", \"first_name\"]", "{search}");
    }

    fn persistent_entity_impl(file: &str, model: &str) -> String {
        let start = file
            .find(&format!("impl backbone_core::PersistentEntity for {model} {{"))
            .expect("PersistentEntity impl should be generated");
        let end = file[start..].find("\n}\n").map(|e| start + e).unwrap_or(file.len());
        file[start..end].to_string()
    }

    /// An entity lists the rows its foreign keys reference, from the same source as the
    /// `fk_<table>_<column>` constraints, so the service can check a written key names a row the
    /// writer can see. An entity without foreign keys is generated unchanged.
    #[test]
    fn foreign_keys_are_listed_as_references() {
        let yaml = "schema: work\nmodels:\n  - name: Project\n    collection: projects\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      name:\n        type: string\n  - name: Ticket\n    collection: tickets\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      project_id:\n        type: uuid\n        attributes: [\"@foreign_key(Project.id)\"]\n      parent_id:\n        type: uuid?\n        attributes: [\"@foreign_key(Ticket.id)\"]\n";
        let mut schema = ModuleSchema::new("work");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let fks = crate::generators::sql::model_foreign_keys(&schema.models[1], &schema);
        assert_eq!(fks.iter().map(|f| f.constraint.as_str()).collect::<Vec<_>>(), ["fk_tickets_project_id", "fk_tickets_parent_id"]);
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let file = |p: &str| output.files.get(&PathBuf::from(p)).cloned().unwrap_or_default();
        let ticket = persistent_entity_impl(&file("src/domain/entity/ticket.rs"), "Ticket");
        let table = |t: &str| if ticket.contains(&format!("\"work.{t}\"")) { format!("work.{t}") } else { t.to_string() };
        let expected = format!(
            "    fn references() -> &'static [backbone_core::Reference] {{\n        const REFERENCES: &[backbone_core::Reference] = &[\n            backbone_core::Reference::new(\"project_id\", \"{}\", \"id\"),\n            backbone_core::Reference::new(\"parent_id\", \"{}\", \"id\"),\n        ];\n        REFERENCES\n    }}",
            table("projects"),
            table("tickets")
        );
        assert!(ticket.contains(&expected), "{ticket}");
        assert!(!persistent_entity_impl(&file("src/domain/entity/project.rs"), "Project").contains("fn references()"));
    }

    #[test]
    fn test_write_protected_fields_come_from_the_schema() {
        let output = RustGenerator::new().generate(&make_schema_with_write_protected_fields()).unwrap();
        let file = output
            .files
            .get(&PathBuf::from("src/domain/entity/account.rs"))
            .expect("account.rs should be generated");
        let section = persistent_entity_impl(file, "Account");

        assert!(
            section.contains("fn write_protected_fields() -> &'static [&'static str] {"),
            "the impl should override write_protected_fields:\n{section}"
        );
        assert!(
            section.contains(r#"&["password_hash", "code", "risk_score", "status", "balance"]"#),
            "hashed, immutable, DTO-excluded, hand_set and projection fields are protected, in schema order; \
             a plain field and a label are not:\n{section}"
        );
    }

    /// A hand-set status bound to a state machine (the digest shape): write-protected, so no
    /// generic write moves it, and a state field, so its generated transition can.
    #[test]
    fn a_machine_bound_hand_set_field_is_a_state_field_too() {
        let mut resolved = make_schema_with_write_protected_fields();
        resolved.schema.rule_register.machines.push(crate::rules::DeclaredMachine {
            source: Default::default(),
            target: "Account".into(),
            alternatives: vec![],
            bound_model: Some("Account".into()),
            field: "status".into(),
            initial: Some("draft".into()),
            states: vec!["draft".into(), "sent".into()],
            transitions: vec![],
            guards: vec![],
            effects: vec![],
            verbs: Some("generated".into()),
        });
        let output = RustGenerator::new().generate(&resolved).unwrap();
        let file = output.files.get(&PathBuf::from("src/domain/entity/account.rs")).expect("account.rs");
        let section = persistent_entity_impl(file, "Account");
        assert!(section.contains(r#"&["password_hash", "code", "risk_score", "status", "balance"]"#), "still write-protected:\n{section}");
        assert!(
            section.contains("fn state_fields() -> &'static [&'static str] {\n        &[\"status\"]"),
            "the machine's field is a state field:\n{section}"
        );
        // The webapp's `<entity>StateFields` list comes from the same function.
        let model = resolved.schema.models.iter().find(|m| m.name == "Account").unwrap();
        assert_eq!(crate::rules::compile::model_state_fields(&resolved.schema, model), vec!["status".to_string()]);
        // A model with no machine keeps its impl unchanged.
        let plain = RustGenerator::new().generate(&make_schema_with_write_protected_fields()).unwrap();
        assert!(!persistent_entity_impl(plain.files.get(&PathBuf::from("src/domain/entity/account.rs")).unwrap(), "Account").contains("state_fields"));
    }

    #[test]
    fn test_no_write_protected_override_when_the_schema_declares_none() {
        let output = RustGenerator::new().generate(&make_schema_with_state_machine()).unwrap();
        let file = output
            .files
            .get(&PathBuf::from("src/domain/entity/payment.rs"))
            .expect("payment.rs should be generated");

        // Models that declare nothing keep their generated file byte-identical.
        assert!(!persistent_entity_impl(file, "Payment").contains("write_protected_fields"));
    }

    /// A foreign key into another module's table cannot be a relation (the
    /// target is not a model here), so `?include=` could only hydrate it when
    /// the entity's `relations()` was written by hand, freezing the file.
    /// `@include("name", "schema.table")` on the key declares it instead.
    #[test]
    fn test_include_attribute_declares_a_cross_module_relation() {
        use crate::ast::AttributeValue;
        let mut model = Model::new("Timesheet");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "employee_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("include")
                    .with_arg(AttributeValue::String("employee".to_string()))
                    .with_arg(AttributeValue::String("employee.employees".to_string()))],
                ..Default::default()
            },
        ];
        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let file = output.files.get(&PathBuf::from("src/domain/entity/timesheet.rs")).unwrap();
        assert!(
            file.contains(r#"&[("employee", "employee.employees", "employeeId")]"#),
            "relations() should carry the declared include:\n{file}"
        );
    }

    #[test]
    fn test_state_machine_field_skipped_in_apply_patch() {
        let schema = make_schema_with_state_machine();
        let generator = RustGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let payment_file = output
            .files
            .get(&PathBuf::from("src/domain/entity/payment.rs"))
            .expect("payment.rs should be generated");

        // apply_patch should NOT contain a direct assignment to status
        // (the status arm should be absent from the match block)
        let patch_section = payment_file
            .find("pub fn apply_patch")
            .map(|start| &payment_file[start..start + 600])
            .unwrap_or("");

        assert!(
            !patch_section.contains("\"status\""),
            "apply_patch should not include a direct match arm for the state machine field 'status'"
        );
    }

    #[test]
    fn test_state_machine_field_is_pub_crate() {
        let schema = make_schema_with_state_machine();
        let generator = RustGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let payment_file = output
            .files
            .get(&PathBuf::from("src/domain/entity/payment.rs"))
            .expect("payment.rs should be generated");

        assert!(
            payment_file.contains("pub(crate) status:"),
            "State machine field 'status' should be pub(crate) in struct definition"
        );
    }

    #[test]
    fn test_no_state_machine_keeps_pub_and_no_transition_to() {
        let mut module_schema = ModuleSchema::new("test");
        let mut model = Model::new("Product");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "name".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![],
                ..Default::default()
            },
        ];
        module_schema.models.push(model);
        let schema = ResolvedSchema {
            schema: module_schema,
        };

        let generator = RustGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let product_file = output
            .files
            .get(&PathBuf::from("src/domain/entity/product.rs"))
            .expect("product.rs should be generated");

        assert!(
            !product_file.contains("transition_to"),
            "Models without state machine should not have transition_to()"
        );
        assert!(
            product_file.contains("pub name:"),
            "Regular fields should remain pub"
        );
    }

    #[test]
    fn enum_with_a_schema_names_its_sqlx_type_with_it() {
        let mut module_schema = ModuleSchema::new("project");
        let mut scoped = crate::ast::EnumDef::new("TaskStatus");
        scoped.schema = Some("project".to_string());
        module_schema.enums.push(scoped);
        module_schema.enums.push(crate::ast::EnumDef::new("ProjectType"));
        module_schema.models.push(Model::new("Task"));
        let schema = ResolvedSchema { schema: module_schema };

        let output = RustGenerator::new().generate(&schema).unwrap();
        let io = "src/infrastructure/persistence/entity_io";
        let task = &output.files[&PathBuf::from(format!("{io}/task_status.rs"))];
        let kind = &output.files[&PathBuf::from(format!("{io}/project_type.rs"))];

        assert!(
            task.contains(r#"PgTypeInfo::with_name("project.task_status")"#),
            "an enum declaring its schema must name its type with it:\n{}",
            task
        );
        assert!(
            kind.contains(r#"PgTypeInfo::with_name("project_type")"#),
            "an enum without a schema keeps the bare name:\n{}",
            kind
        );
    }

    /// A model keyed by a string (a version label) sets its key from the text as is: parsing
    /// it as a Uuid assigned the wrong type and the generated entity did not compile.
    #[test]
    fn a_string_primary_key_is_set_without_a_uuid_parse() {
        let yaml = "models:\n  - name: ConsentText\n    collection: consent_texts\n    fields:\n      version_id:\n        type: string\n        attributes: [\"@id\", \"@max(64)\"]\n      body:\n        type: string\n        attributes: [\"@required\"]\n";
        let mut schema = ModuleSchema::new("consent");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml)
            .unwrap()
            .into_models()
            .unwrap();
        let output = RustGenerator::new()
            .generate(&ResolvedSchema { schema })
            .unwrap();
        let entity = &output.files[&PathBuf::from("src/domain/entity/consent_text.rs")];
        let set_id = &entity[entity.find("fn set_entity_id").unwrap()..];
        let set_id = &set_id[..set_id.find("\n    }").unwrap()];
        assert!(set_id.contains("self.version_id = id;"), "{set_id}");
        assert!(
            !set_id.contains("Uuid"),
            "a string key must not be parsed as a Uuid: {set_id}"
        );
    }

    // ── Lint-clean output ─────────────────────────────────────────────────────
    //
    // The generated entity files are compiled under `clippy::pedantic` by the consumer. Each
    // test pins one lint's cause in the emitted text, so a template change that brings it back
    // fails here rather than in a consumer's gate.

    /// A model with a Uuid key, eight required columns, four `bool` columns and an enum column.
    fn wide_account_schema() -> ModuleSchema {
        let yaml = "models:\n  - name: LedgerAccount\n    collection: ledger_accounts\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      display_name:\n        type: string\n      owner_id:\n        type: uuid\n      parent_id:\n        type: uuid\n      currency:\n        type: string\n      balance:\n        type: decimal\n      limit_amount:\n        type: decimal\n      kind:\n        type: AccountKind\n        attributes: [\"@default(asset)\"]\n      is_open:\n        type: bool\n      is_frozen:\n        type: bool\n      is_internal:\n        type: bool\n      is_visible:\n        type: bool\n      note:\n        type: string?\n";
        let mut schema = ModuleSchema::new("ledger");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml)
            .unwrap()
            .into_models()
            .unwrap();
        let mut kind = crate::ast::EnumDef::new("AccountKind");
        for (i, name) in ["asset", "liability"].into_iter().enumerate() {
            let attributes = if i == 0 { vec![Attribute::new("default")] } else { vec![] };
            kind.variants.push(crate::ast::EnumVariant { name: name.into(), attributes, ..Default::default() });
        }
        schema.enums.push(kind);
        schema
    }

    fn wide_account_files() -> std::collections::BTreeMap<String, String> {
        let output = RustGenerator::new()
            .generate(&ResolvedSchema { schema: wide_account_schema() })
            .unwrap();
        output
            .files
            .iter()
            .map(|(path, text)| (path.to_string_lossy().into_owned(), text.clone()))
            .collect()
    }

    /// Every public function that hands back a value carries `#[must_use]`, so a dropped result
    /// is a compiler warning (clippy's `must_use_candidate` and `return_self_not_must_use`).
    #[test]
    fn every_value_returning_public_function_is_must_use() {
        let files = wide_account_files();
        for (path, text) in &files {
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let sig = line.trim_start();
                let returns_value = sig.starts_with("pub fn ")
                    && sig.contains(" -> ")
                    && !sig.contains("&mut self")
                    && !sig.contains("-> Result<");
                if returns_value {
                    // `#[must_use]` may be followed by other attributes (an `#[allow]`).
                    let attributes = lines[..i]
                        .iter()
                        .rev()
                        .take_while(|l| l.trim_start().starts_with("#["));
                    assert!(
                        attributes.into_iter().any(|l| l.trim() == "#[must_use]"),
                        "{path}:{}: `{sig}` needs #[must_use]",
                        i + 1
                    );
                }
            }
        }
    }

    /// Every `#[allow]` the entity layer emits names its reason.
    #[test]
    fn every_emitted_allow_carries_a_reason() {
        for (path, text) in &wide_account_files() {
            for line in text.lines().filter(|l| l.trim_start().starts_with("#[allow(")) {
                assert!(line.contains("reason = \""), "{path}: `{line}` has no reason");
            }
        }
    }

    /// A required column past the seventh makes the public `new()` too wide for clippy; the
    /// signature is public API, so the lint is allowed with a reason, and only then.
    #[test]
    fn a_wide_constructor_allows_too_many_arguments_with_a_reason() {
        let files = wide_account_files();
        let entity = &files["src/domain/entity/ledger_account.rs"];
        let at = entity.find("pub fn new(display_name").unwrap();
        let before = entity[..at].trim_end().lines().last().unwrap();
        assert!(before.contains("clippy::too_many_arguments"), "{before}");
        assert!(before.contains("clippy::fn_params_excessive_bools"), "four bool parameters: {before}");
        assert!(before.contains("reason = \""), "{before}");

        let narrow = generate_entity_file(make_tenant_scoped_model(), "src/domain/entity/sales_invoice.rs");
        assert!(!narrow.contains("too_many_arguments"), "{narrow}");
    }

    /// More than three `bool` columns trip `struct_excessive_bools`; the entity allows it with a
    /// reason, a narrow one does not.
    #[test]
    fn an_entity_with_many_flag_columns_allows_excessive_bools_with_a_reason() {
        let files = wide_account_files();
        let entity = &files["src/domain/entity/ledger_account.rs"];
        let at = entity.find("pub struct LedgerAccount {").unwrap();
        let before = entity[..at].trim_end().lines().last().unwrap();
        assert!(before.contains("allow(clippy::struct_excessive_bools, reason = "), "{before}");
        let narrow = generate_entity_file(make_tenant_scoped_model(), "src/domain/entity/sales_invoice.rs");
        assert!(!narrow.contains("struct_excessive_bools"), "{narrow}");
    }

    /// The `@default` variant is the derived `Default`: a hand-written impl returning one unit
    /// variant is clippy's `derivable_impls`. The enum's serde names are untouched.
    #[test]
    fn an_enum_default_variant_is_derived_not_hand_written() {
        let files = wide_account_files();
        let kind = &files["src/domain/entity/account_kind.rs"];
        assert!(
            kind.contains("#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]"),
            "{kind}"
        );
        assert!(kind.contains("    #[default]\n    Asset,\n    Liability,"), "{kind}");
        assert!(!kind.contains("impl Default"), "{kind}");
        assert!(kind.contains("#[serde(rename_all = \"snake_case\")]"), "{kind}");
        assert!(kind.contains("Unknown AccountKind variant: {s}\")"), "format args are inlined: {kind}");
    }

    /// An enum with no `@default` derives no `Default`.
    #[test]
    fn an_enum_without_a_default_variant_derives_no_default() {
        let mut schema = ModuleSchema::new("ledger");
        let mut kind = crate::ast::EnumDef::new("Plain");
        kind.variants.push(crate::ast::EnumVariant { name: "one".into(), ..Default::default() });
        schema.enums.push(kind);
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let plain = &output.files[&PathBuf::from("src/domain/entity/plain.rs")];
        assert!(!plain.contains("Default"), "{plain}");
        assert!(!plain.contains("#[default]"), "{plain}");
    }

    /// `Default::default()` names no type, which `default_trait_access` rejects: the constructor
    /// and the audit metadata spell the type.
    #[test]
    fn defaults_name_their_type() {
        let yaml = "models:\n  - name: ConsentText\n    collection: consent_texts\n    fields:\n      version_id:\n        type: string\n        attributes: [\"@id\"]\n      body:\n        type: string\n        attributes: [\"@required\"]\n";
        let mut schema = ModuleSchema::new("consent");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let entity = &output.files[&PathBuf::from("src/domain/entity/consent_text.rs")];
        assert!(entity.contains("version_id: String::default(),"), "{entity}");
        assert!(!entity.contains("Default::default()"), "{entity}");
        let index = &output.files[&PathBuf::from("src/domain/entity/mod.rs")];
        assert!(index.contains("..Self::default()"), "{index}");
        assert!(!index.contains("Default::default()"), "{index}");
    }

    /// A generic type needs the qualified spelling to parse in expression position.
    #[test]
    fn a_generic_type_default_is_written_qualified() {
        assert_eq!(default_call("String"), "String::default()");
        assert_eq!(default_call("std::time::Duration"), "std::time::Duration::default()");
        assert_eq!(default_call("Vec<u8>"), "<Vec<u8>>::default()");
    }

    /// A text key is copied out; `to_string()` on a `String` is `implicit_clone`. An entity
    /// without a timestamp column names the unused parameter `_ts` instead of `let _ = ts;`.
    #[test]
    fn persistent_entity_copies_a_text_key_and_names_unused_parameters() {
        let yaml = "models:\n  - name: ConsentText\n    collection: consent_texts\n    fields:\n      version_id:\n        type: string\n        attributes: [\"@id\"]\n      body:\n        type: string\n        attributes: [\"@required\"]\n";
        let mut schema = ModuleSchema::new("consent");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let entity = &output.files[&PathBuf::from("src/domain/entity/consent_text.rs")];
        assert!(entity.contains("fn entity_id(&self) -> String {\n        self.version_id.clone()\n    }"), "{entity}");
        assert!(entity.contains("fn set_created_at(&mut self, _ts: chrono::DateTime<chrono::Utc>) {\n    }"), "{entity}");
        assert!(!entity.contains("let _ = ts;"), "{entity}");
        // A Uuid key still goes through `to_string()`.
        let files = wide_account_files();
        let account = &files["src/domain/entity/ledger_account.rs"];
        assert!(account.contains("self.id.to_string()"), "{account}");
    }

    /// Public functions that return a `Result` document it, for `missing_errors_doc`.
    #[test]
    fn a_result_returning_public_function_documents_its_errors() {
        let files = wide_account_files();
        let entity = &files["src/domain/entity/ledger_account.rs"];
        let at = entity.find("pub fn build(self)").unwrap();
        let doc: String = entity[..at].trim_end().lines().rev().take_while(|l| l.trim_start().starts_with("///")).collect::<Vec<_>>().join("\n");
        assert!(doc.contains("# Errors"), "{doc}");
    }

    /// Names in the emitted doc comments are in backticks, or `doc_markdown` flags each.
    #[test]
    fn identifiers_in_emitted_docs_are_in_backticks() {
        let files = wide_account_files();
        let entity = &files["src/domain/entity/ledger_account.rs"];
        for expect in [
            "/// Strongly-typed ID for `LedgerAccount`",
            "/// Create a builder for `LedgerAccount`",
            "/// Create a new `LedgerAccount` with required fields",
            "/// Builder for the `LedgerAccount` entity",
            "/// Set the `display_name` field (required)",
            "/// Set the `note` field (optional)",
            "/// Build the `LedgerAccount` entity",
        ] {
            assert!(entity.contains(expect), "missing `{expect}` in:\n{entity}");
        }
    }

    /// `apply_patch` with one patchable column is not a one-arm `match` (clippy's
    /// `single_match`); with several it keeps the `match`.
    #[test]
    fn apply_patch_with_one_column_is_not_a_single_arm_match() {
        let one = generate_entity_file(
            {
                let mut model = Model::new("Label");
                model.fields = vec![
                    Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() },
                    Field { name: "name".into(), type_ref: TypeRef::Primitive(PrimitiveType::String), ..Default::default() },
                ];
                model
            },
            "src/domain/entity/label.rs",
        );
        let patch = &one[one.find("pub fn apply_patch").unwrap()..];
        let patch = &patch[..patch.find("\n    }").unwrap()];
        assert!(!patch.contains("match key"), "{patch}");
        assert!(patch.contains("if key != \"name\" {\n                continue; // ignore unknown fields\n            }"), "{patch}");
        assert!(patch.contains("self.name = v;"), "{patch}");

        let files = wide_account_files();
        let many = &files["src/domain/entity/ledger_account.rs"];
        assert!(many.contains("match key.as_str() {"), "{many}");
    }

    /// When the only patchable column is the machine's own, `apply_patch` has nothing to apply
    /// and says so, with a reason on the allowed lint.
    #[test]
    fn apply_patch_with_only_the_machine_field_is_empty() {
        let mut schema = make_schema_with_state_machine();
        schema.schema.models[0].fields.retain(|f| f.name != "amount");
        let output = RustGenerator::new().generate(&schema).unwrap();
        let payment = &output.files[&PathBuf::from("src/domain/entity/payment.rs")];
        let patch = &payment[payment.find("pub fn apply_patch").unwrap() - 160..];
        let patch = &patch[..patch.find("\n    }").unwrap()];
        assert!(patch.contains("allow(clippy::unused_self, reason = "), "{patch}");
        assert!(patch.contains("_fields: std::collections::HashMap"), "{patch}");
        assert!(!patch.contains("match key"), "{patch}");
    }

    /// A constructor with eight columns but no `bool` allows only the argument count, and a
    /// narrow one allows nothing.
    #[test]
    fn the_constructor_allow_names_only_the_lints_that_fire() {
        let mut model = Model::new("Wide");
        model.fields = vec![Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() }];
        for i in 0..8 {
            model.fields.push(Field { name: format!("col_{i}"), type_ref: TypeRef::Primitive(PrimitiveType::String), ..Default::default() });
        }
        let file = generate_entity_file(model, "src/domain/entity/wide.rs");
        let at = file.find("pub fn new(col_0").unwrap();
        let before = file[..at].trim_end().lines().last().unwrap();
        assert!(before.contains("clippy::too_many_arguments"), "{before}");
        assert!(!before.contains("fn_params_excessive_bools"), "{before}");
    }

    /// Relations to models with the same secrets share one arm: separate arms with one body
    /// are clippy's `match_same_arms`.
    #[test]
    fn relations_with_the_same_secrets_share_one_match_arm() {
        let field = |name: &str, attributes: Vec<Attribute>| Field {
            name: name.to_string(),
            type_ref: TypeRef::Primitive(PrimitiveType::String),
            attributes,
            ..Default::default()
        };
        let id = || Field { name: "id".to_string(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() };
        let mut user = Model::new("User");
        user.fields = vec![id(), field("password_hash", vec![Attribute::new("hashed")])];
        let mut audit = Model::new("AuditEntry");
        audit.fields = vec![id(), field("actor_id", vec![]), field("subject_id", vec![])];
        for (name, fk) in [("actor", "actor_id"), ("subject", "subject_id")] {
            audit.relations.push(crate::ast::Relation {
                name: name.to_string(),
                target: TypeRef::Custom("User".to_string()),
                relation_type: crate::ast::model::RelationType::One,
                attributes: vec![Attribute::new("foreign_key").with_arg(AttributeValue::Ident(fk.to_string()))],
                ..Default::default()
            });
        }
        let mut schema = ModuleSchema::new("test");
        schema.models = vec![user, audit];
        let output = RustGenerator::new().generate(&ResolvedSchema { schema }).unwrap();
        let audit = &output.files[&PathBuf::from("src/domain/entity/audit_entry.rs")];
        assert!(audit.contains("\"actor\" | \"subject\" => &[\"passwordHash\"],"), "{audit}");
        assert_eq!(audit.matches("&[\"passwordHash\"],").count(), 1, "{audit}");
    }

    /// The state machine's write-back parses the field's enum, whose error is already the
    /// machine's `String`: no `to_string()` on a `String` (clippy's `implicit_clone`). A field
    /// that is not a schema enum keeps the conversion.
    #[test]
    fn the_state_write_back_takes_an_enum_parse_error_as_is() {
        let mut schema = make_schema_with_state_machine();
        schema.schema.enums.push(crate::ast::EnumDef::new("PaymentStatus"));
        let output = RustGenerator::new().generate(&schema).unwrap();
        let payment = &output.files[&PathBuf::from("src/domain/entity/payment.rs")];
        assert!(payment.contains(".map_err(StateMachineError::InvalidState)?;"), "{payment}");
        assert!(!payment.contains("|e| StateMachineError"), "{payment}");

        let output = RustGenerator::new().generate(&make_schema_with_state_machine()).unwrap();
        let payment = &output.files[&PathBuf::from("src/domain/entity/payment.rs")];
        assert!(payment.contains(".map_err(|e| StateMachineError::InvalidState(e.to_string()))?;"), "{payment}");
    }

    /// A patch table past the function-length limit allows `too_many_lines` with a reason.
    #[test]
    fn a_long_patch_table_allows_too_many_lines_with_a_reason() {
        let mut model = Model::new("Big");
        model.fields = vec![Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() }];
        for i in 0..=MAX_PATCH_ARMS {
            model.fields.push(Field { name: format!("col_{i}"), type_ref: TypeRef::Primitive(PrimitiveType::String), attributes: vec![Attribute::new("optional")], ..Default::default() });
        }
        let big = generate_entity_file(model, "src/domain/entity/big.rs");
        let at = big.find("pub fn apply_patch").unwrap();
        assert!(big[..at].trim_end().ends_with("#[allow(clippy::too_many_lines, reason = \"one match arm per patchable column\")]"), "{big}");
        let files = wide_account_files();
        assert!(!files["src/domain/entity/ledger_account.rs"].contains("too_many_lines"));
    }

    /// An empty-string or empty-list `@default` builds with `unwrap_or_default()`; the longhand
    /// `unwrap_or("".to_string())` is clippy's `manual_string_new` and `unwrap_or_default`.
    #[test]
    fn an_empty_literal_default_builds_with_unwrap_or_default() {
        let mut model = Model::new("Scope");
        model.fields = vec![
            Field { name: "id".into(), type_ref: TypeRef::Primitive(PrimitiveType::Uuid), attributes: vec![Attribute::new("id")], ..Default::default() },
            Field {
                name: "scopes".into(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("default").with_arg(AttributeValue::String(String::new()))],
                ..Default::default()
            },
            Field {
                name: "label".into(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("default").with_arg(AttributeValue::String("none".into()))],
                ..Default::default()
            },
        ];
        let file = generate_entity_file(model, "src/domain/entity/scope.rs");
        assert!(file.contains("scopes: self.scopes.unwrap_or_default(),"), "{file}");
        assert!(file.contains("/// Set the `scopes` field (default: `String::new()`)"), "{file}");
        assert!(file.contains("label: self.label.unwrap_or(\"none\".to_string()),"), "{file}");
    }
}
