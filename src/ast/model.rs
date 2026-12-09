//! Model AST definitions
//!
//! Defines AST nodes for model schemas including models, fields, relations, and enums.

use super::{PrimitiveType, Span, TypeRef};
use crate::utils::{pluralize, to_snake_case};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// A model definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Model {
    /// Model name (PascalCase)
    pub name: String,
    /// Database collection/table name
    pub collection: Option<String>,
    /// Postgres schema this model's table lives in. `None` (or empty) means the
    /// default schema (`public`). When set, the table, its FK references, audit
    /// trigger function, and `CREATE SCHEMA` prelude are schema-qualified;
    /// index and trigger *names* stay bare (Postgres scopes them to the table's
    /// schema automatically).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Model fields
    pub fields: Vec<Field>,
    /// Model relations
    pub relations: Vec<Relation>,
    /// Model indexes
    pub indexes: Vec<Index>,
    /// Model-level attributes
    pub attributes: Vec<Attribute>,
    /// Generator targets disabled for this specific model (from YAML `generators.disabled`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_generators: Vec<String>,
    /// Generator targets enabled for this specific model (from YAML `generators.only` / `generators.enabled`)
    /// When non-empty: ONLY these targets are generated for this model (whitelist).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_generators: Vec<String>,
    /// Entity is read-only over HTTP: the default CRUD composers mount only the GET
    /// (read) routes for it. Use for append-only / event-sourced entities (e.g. a
    /// ledger written solely by event handlers) whose rows must never be created,
    /// updated, or deleted through generic CRUD. Set via `read_only: true` in the
    /// model YAML (or the `@read_only` model attribute). Defaults to false.
    #[serde(default)]
    pub read_only: bool,
    /// `hand_built: true` — the schema declares this model as a spec only; its code (entity,
    /// repository, service, handler, routes, wiring) and its migrations are written by hand.
    /// The model is still parsed, validated and read by `schema rules` and `schema doctor`,
    /// but no generation target emits a file, an index line or a wiring line for it, and an
    /// enum only hand-built models use is not generated either
    /// ([`crate::generators::model_skips_target`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hand_built: bool,
    /// `requires:` — the permission a generic action of this entity needs when it is not the
    /// default `<entity>:<action>`, keyed by `read`, `create`, `update`, `delete`, `restore` or
    /// `purge`. Values are as written in the schema (either spelling); [`crate::rbac`] reads them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub requires: std::collections::BTreeMap<String, String>,
    /// `public:` — the generic actions served without a permission (`read`, `create`, `update`,
    /// `delete`, `restore`, `purge`), as written; `public: true` reads as `["read"]`. [`crate::rbac`]
    /// validates them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub public: Vec<String>,
    /// `public_scoped:` — the model carries a company or org fence and is public only to callers
    /// the tenant scope admits, acknowledged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_scoped: bool,
    /// `search:` — the fields a `?search=` substring query may match, declared as the whole
    /// list (its order is the emitted order). Empty means derive: every required text field
    /// that is neither a secret nor permission-gated, plus every `@searchable` field. A name
    /// that is no field, no text, a secret (`@sensitive`/`@hashed`) or permission-gated
    /// (`requires:`) is a validation error ([`crate::resolver::validator`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search: Vec<String>,
    /// `filters:` — the fields a list may be filtered on, when the service applies a filter on
    /// those only and ignores any other (a service whose query layer reads a per-model allow list).
    /// The webapp's `<Entity>ListFilterSchema` then offers exactly these. Empty means every simple
    /// field, as before. A name that is no field, or a secret, is a validation error
    /// ([`crate::resolver::validator`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl Model {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Get the collection name (defaults to snake_case pluralized model name)
    pub fn collection_name(&self) -> String {
        self.collection
            .clone()
            .unwrap_or_else(|| to_snake_case_plural(&self.name))
    }

    /// Schema-qualified table name (`schema.collection`) when a non-empty schema
    /// is set, otherwise the bare collection name.
    ///
    /// Use this anywhere SQL references the *table* (CREATE TABLE, ALTER TABLE,
    /// FK REFERENCES target, trigger `ON` clause). Keep [`Self::collection_name`]
    /// for derived identifiers (index / trigger names) — Postgres scopes those to
    /// the table's schema automatically, so they must stay unqualified.
    pub fn qualified_table_name(&self) -> String {
        match self.schema.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => format!("{}.{}", s, self.collection_name()),
            None => self.collection_name(),
        }
    }

    /// Name of the audit trigger function for this model, schema-qualified so
    /// two same-named tables in different schemas don't collide on a single
    /// `public` function (e.g. `sapiens.notification_preferences_audit_timestamp`
    /// vs `public.notification_preferences_audit_timestamp`).
    pub fn audit_function_name(&self) -> String {
        match self.schema.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => format!("{}.{}_audit_timestamp", s, self.collection_name()),
            None => format!("{}_audit_timestamp", self.collection_name()),
        }
    }

    /// Fill in this model's Postgres schema from a default (file-level or
    /// module-level) when the model didn't set its own. A per-model `schema:`
    /// always wins; an explicit empty string counts as "set" (means `public`)
    /// and is left untouched, so the resolution order is
    /// per-model → file-level → module-level → none.
    pub fn apply_schema_default(&mut self, default: &Option<String>) {
        if self.schema.is_none() {
            self.schema = default.clone();
        }
    }

    /// Find a field by name
    pub fn find_field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Find a field by name, mutably
    pub fn find_field_mut(&mut self, name: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|f| f.name == name)
    }

    /// Find a relation by name
    pub fn find_relation(&self, name: &str) -> Option<&Relation> {
        self.relations.iter().find(|r| r.name == name)
    }

    /// Get the primary key field
    pub fn primary_key(&self) -> Option<&Field> {
        self.fields.iter().find(|f| f.has_attribute("id"))
    }

    /// Check if model has soft delete
    ///
    /// Returns true if:
    /// - Model has a direct `deleted_at` field
    /// - Model has `@soft_delete` attribute
    /// - Model has a `metadata` field with `@audit_metadata` attribute (contains `deleted_at` via Timestamps composite)
    pub fn has_soft_delete(&self) -> bool {
        self.fields.iter().any(|f| f.name == "deleted_at")
            || self.has_attribute("soft_delete")
            || self
                .fields
                .iter()
                .any(|f| f.name == "metadata" && f.has_attribute("audit_metadata"))
    }

    /// Check if model has a specific attribute
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes.iter().any(|a| a.name == name)
    }

    /// Whether this entity's HTTP surface defaults to read-only — append-only /
    /// event-sourced entities (e.g. a ledger written only by event handlers) that
    /// must not be mutated through generic CRUD. Set by `read_only: true` or
    /// `@read_only`.
    pub fn has_read_only(&self) -> bool {
        self.read_only || self.has_attribute("read_only")
    }

    /// Whether the composer mounts the generic write routes for this model. A read-only model
    /// and one with a hand-set lifecycle mount only their reads (list, one, trash), so nothing
    /// that documents the routes may offer more.
    pub fn mounts_writes(&self) -> bool {
        !(self.has_read_only() || self.has_hand_set_lifecycle())
    }

    /// Whether any field declares a `hand_set` lifecycle (ADR-0016): the field's
    /// value moves only through the module's validated verbs — a declared state
    /// machine or a recorded declaration-of-record — so a generic CRUD write
    /// (full-row PATCH/PUT) would bypass the legal-transition set and the side
    /// effects the verbs carry. Like `has_read_only`, this narrows the default
    /// HTTP surface to reads; the write path is the verbs'.
    pub fn has_hand_set_lifecycle(&self) -> bool {
        self.fields.iter().any(|f| {
            f.lifecycle
                .as_ref()
                .map(|l| l.shape == LifecycleShape::HandSet)
                .unwrap_or(false)
        })
    }

    /// The fields a generic write (PUT, PATCH and their bulk forms) may not
    /// change, in schema order: `@immutable` and `@hashed` fields, fields kept
    /// out of the write DTOs (`@exclude_from_dto`, `@readonly`, `@no_input`),
    /// fields whose lifecycle is `hand_set` (moved only by verbs) or
    /// `projection` (derived by the module), and a directly stored
    /// `created_at` or `deleted_at`. A field no DTO takes is the server's to
    /// set, so a generic PATCH, which merges any entity field, must not set it
    /// either.
    /// The generic service still accepts a write that carries one of these
    /// unchanged; it refuses only a new value.
    pub fn write_protected_fields(&self) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|f| {
                f.has_attribute("immutable")
                    || f.has_attribute("hashed")
                    || f.has_attribute("exclude_from_dto")
                    || f.has_attribute("readonly")
                    || f.has_attribute("no_input")
                    || matches!(
                        f.lifecycle.as_ref().map(|l| l.shape),
                        Some(LifecycleShape::HandSet | LifecycleShape::Projection)
                    )
                    || f.name == "created_at"
                    || f.name == "deleted_at"
            })
            .map(|f| f.name.as_str())
            .collect()
    }

    /// The fields a `?search=` substring query may match, from the single source the Rust
    /// entity's `EntityRepoMeta::search_fields()` emits: the model's declared `search:` list
    /// when present (its order; trusted because validation refuses a name that is no field,
    /// no text, a secret or permission-gated), else derived — every required text field
    /// (`string`, `email`, `slug`; an optional one never matches structurally, which is why
    /// `@searchable` exists) that is neither a secret (`@sensitive`/`@hashed`) nor
    /// permission-gated (`requires:`), plus every field carrying `@searchable`.
    ///
    /// A gated field never lands in the derived set: `?search=` is a substring match any
    /// caller holding the route's read may send, so a searchable gated field would hand a
    /// non-holder the value one character at a time — the exact leak the field gate closes.
    /// Declaring one (`@searchable` + `requires:`, or `search:` naming it) is a validation
    /// error instead; a grants-aware search path does not exist yet.
    pub fn search_fields(&self) -> Vec<&str> {
        if !self.search.is_empty() {
            return self.search.iter().map(|s| s.as_str()).collect();
        }
        self.fields
            .iter()
            .filter(|f| {
                (f.has_attribute("searchable") || f.is_required_text()) &&
                    !f.has_attribute("sensitive") &&
                    !f.has_attribute("hashed") &&
                    f.requires.is_none()
            })
            .map(|f| f.name.as_str())
            .collect()
    }

    /// The default route-function name for this model in a CRUD composer:
    /// `create_{snake}_read_routes` when read-only (GET endpoints only) or when
    /// any field declares a hand_set lifecycle (verb-guarded state generic writes
    /// must not reach), otherwise the full `create_{snake}_routes`. Both fns are
    /// always emitted by the handler generator, so either resolves at the call
    /// site.
    pub fn default_route_fn(&self) -> String {
        let snake = to_snake_case(&self.name);
        if !self.mounts_writes() {
            format!("create_{}_read_routes", snake)
        } else {
            format!("create_{}_routes", snake)
        }
    }

    /// Check if model has a strongly-typed ID (Uuid primary key)
    pub fn has_typed_id(&self) -> bool {
        self.primary_key()
            .map(|f| matches!(&f.type_ref, TypeRef::Primitive(PrimitiveType::Uuid)))
            .unwrap_or(true) // Default Uuid when no explicit PK
    }
}

/// A field in a model
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Field {
    /// Field name (snake_case)
    pub name: String,
    /// Field type
    pub type_ref: TypeRef,
    /// Field attributes
    pub attributes: Vec<Attribute>,
    /// Lifecycle shape declaration (ADR-0016): how this field's value comes
    /// to be and moves. `None` = undeclared (legacy field — no behavior
    /// change). Metadata-only in v1: preserved for ports and review, with
    /// structural validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Lifecycle>,
    /// `requires:` — the permission a caller must hold to see and set this field, as written in
    /// the schema ([`crate::rbac`] canonicalises and validates it). `None` = no gate. The value
    /// is redacted to `null` for a caller without the permission, on this entity's own rows and
    /// on the rows an `?include=` expands; a list request may not filter, sort, search or
    /// aggregate over it, and a write that sets it is refused, both naming the permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

/// The field-level lifecycle declaration (ADR-0016) — the observed 10-pattern
/// state taxonomy as vocabulary, plus the marks that ride with it.
///
/// The shape is a *classification*, not a state machine: patterns like the
/// two-field split or the stage-driven projection aren't machines, which is
/// why this lives on fields rather than enlarging `state_machines`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lifecycle {
    /// Which of the ten observed patterns this field follows
    pub shape: LifecycleShape,
    /// A sticky mark (Odoo `kanban_state` class): once set, it survives
    /// transitions it would otherwise be reset by — preserved, not "corrected"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticky: Option<bool>,
    /// A latched mark: once set it can only be cleared by an explicit,
    /// declared action (not by any write)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latched: Option<bool>,
    /// Label inversions preserved verbatim (Odoo `sent='Delivered'` class) —
    /// the stored value is the contract; the display label is metadata
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub display_labels: std::collections::HashMap<String, String>,
    /// The field (same model) that drives a `split` or `projection` shape
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// For `hand_set` fields: the hook `state_machines` entry guarding the
    /// field (its `states.field` must name this field)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_machine: Option<String>,
}

/// The ten observed lifecycle shapes (ADR-0016 / recurring-themes A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleShape {
    /// Stored compute re-derived from the row on every write (e.g. MO state)
    #[default]
    Projection,
    /// Hand-set value with a guarded transition graph (the classic state field)
    HandSet,
    /// Compute with a hand-set override that wins until re-derived (hybrid)
    Hybrid,
    /// Two fields split the lifecycle: a stage field + a sub-state field
    /// (requires `driver:`)
    Split,
    /// This field is the stage another field's lifecycle hangs off
    /// (requires an M2O relation on this field)
    StageRef,
    /// A time window (from/until pair) rather than a discrete state
    Window,
    /// Read-time computation, never stored (no column)
    Virtual,
    /// A label/flag that mirrors or summarizes another field, no lifecycle of
    /// its own
    Label,
    /// Present in the source system, inert here — carried for fidelity only
    Inert,
    /// Explicitly declared as having no lifecycle semantics at all
    None,
}

impl LifecycleShape {
    /// Parse a shape name (`"hand_set"` → [`LifecycleShape::HandSet`]);
    /// `None` for an unknown name (callers turn that into a named error).
    pub fn from_name(name: &str) -> Option<Self> {
        serde_yaml::from_str(name).ok()
    }

    /// The declared name of this shape (`HandSet` → `"hand_set"`) — for
    /// validator messages that quote the declaration back at its author.
    pub fn shape_name(&self) -> &'static str {
        match self {
            LifecycleShape::Projection => "projection",
            LifecycleShape::HandSet => "hand_set",
            LifecycleShape::Hybrid => "hybrid",
            LifecycleShape::Split => "split",
            LifecycleShape::StageRef => "stage_ref",
            LifecycleShape::Window => "window",
            LifecycleShape::Virtual => "virtual",
            LifecycleShape::Label => "label",
            LifecycleShape::Inert => "inert",
            LifecycleShape::None => "none",
        }
    }
}

impl Field {
    pub fn new(name: impl Into<String>, type_ref: TypeRef) -> Self {
        Self {
            name: name.into(),
            type_ref,
            attributes: Vec::new(),
            lifecycle: None,
            requires: None,
            span: Span::default(),
        }
    }

    /// Check if field has a specific attribute
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes.iter().any(|a| a.name == name)
    }

    /// Get an attribute by name
    pub fn get_attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }

    /// Find an attribute by name (alias for get_attribute)
    pub fn find_attribute(&self, name: &str) -> Option<&Attribute> {
        self.get_attribute(name)
    }

    /// Check if field is required (has @required or no ?)
    pub fn is_required(&self) -> bool {
        self.has_attribute("required") || !self.type_ref.is_optional()
    }

    /// Whether the field's type is one of the text kinds a substring search runs over
    /// (`string`, `email`, `slug`), optional included — the kinds `@searchable` and a
    /// model's `search:` list accept.
    pub fn is_search_text(&self) -> bool {
        let text = |t: &TypeRef| {
            matches!(
                t,
                TypeRef::Primitive(PrimitiveType::String)
                    | TypeRef::Primitive(PrimitiveType::Email)
                    | TypeRef::Primitive(PrimitiveType::Slug)
            )
        };
        match &self.type_ref {
            TypeRef::Optional(inner) => text(inner),
            t => text(t),
        }
    }

    /// Whether the field is a required (non-optional) text kind — the structural shape
    /// [`Model::search_fields`] has always derived its default set from.
    pub fn is_required_text(&self) -> bool {
        matches!(
            &self.type_ref,
            TypeRef::Primitive(PrimitiveType::String)
                | TypeRef::Primitive(PrimitiveType::Email)
                | TypeRef::Primitive(PrimitiveType::Slug)
        )
    }

    /// Check if field is the primary key
    pub fn is_primary_key(&self) -> bool {
        self.has_attribute("id")
    }

    /// Check if field is unique
    pub fn is_unique(&self) -> bool {
        self.has_attribute("unique")
    }

    /// Get the default value if any
    pub fn default_value(&self) -> Option<&AttributeValue> {
        self.get_attribute("default")
            .and_then(|a| a.args.first())
            .map(|(_, v)| v)
    }
}

/// A relation between models
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relation {
    /// Relation field name
    pub name: String,
    /// Related model type
    pub target: TypeRef,
    /// Relation type
    pub relation_type: RelationType,
    /// Relation attributes
    pub attributes: Vec<Attribute>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl Default for Relation {
    fn default() -> Self {
        Self {
            name: String::new(),
            target: TypeRef::Custom(String::new()),
            relation_type: RelationType::One,
            attributes: Vec::new(),
            span: Span::default(),
        }
    }
}

impl Relation {
    /// Get the foreign key field name
    pub fn foreign_key(&self) -> Option<String> {
        self.attributes
            .iter()
            .find(|a| a.name == "foreign_key")
            .and_then(|a| a.args.first())
            .and_then(|(_, v)| match v {
                // Written quoted or bare: `@foreign_key(customer_id)` parses as an identifier.
                AttributeValue::String(s) | AttributeValue::Ident(s) => Some(s.clone()),
                _ => None,
            })
    }

    /// Get the ON DELETE action for this relation's foreign key
    pub fn on_delete(&self) -> ForeignKeyAction {
        self.attributes
            .iter()
            .find(|a| a.name == "on_delete")
            .and_then(|a| a.first_arg())
            .and_then(|v| match v {
                AttributeValue::Ident(s) => match s.as_str() {
                    "cascade" => Some(ForeignKeyAction::Cascade),
                    "set_null" => Some(ForeignKeyAction::SetNull),
                    "set_default" => Some(ForeignKeyAction::SetDefault),
                    "restrict" => Some(ForeignKeyAction::Restrict),
                    "no_action" => Some(ForeignKeyAction::NoAction),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Get the ON UPDATE action for this relation's foreign key
    pub fn on_update(&self) -> ForeignKeyAction {
        self.attributes
            .iter()
            .find(|a| a.name == "on_update")
            .and_then(|a| a.first_arg())
            .and_then(|v| match v {
                AttributeValue::Ident(s) => match s.as_str() {
                    "cascade" => Some(ForeignKeyAction::Cascade),
                    "set_null" => Some(ForeignKeyAction::SetNull),
                    "set_default" => Some(ForeignKeyAction::SetDefault),
                    "restrict" => Some(ForeignKeyAction::Restrict),
                    "no_action" => Some(ForeignKeyAction::NoAction),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Get the referenced column name (defaults to "id")
    pub fn references(&self) -> String {
        self.attributes
            .iter()
            .find(|a| a.name == "references")
            .and_then(|a| a.first_arg())
            .and_then(|v| v.as_str())
            .unwrap_or("id")
            .to_string()
    }

    /// Get the join table name for many-to-many relations
    pub fn join_table(&self) -> Option<String> {
        self.attributes
            .iter()
            .find(|a| a.name == "join_table")
            .and_then(|a| a.first_arg())
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    /// Get the foreign key column name for this side of many-to-many relation
    pub fn join_foreign_key(&self) -> Option<String> {
        self.attributes
            .iter()
            .find(|a| a.name == "join_fk")
            .and_then(|a| a.first_arg())
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    /// Check if this relation should have a database foreign key constraint
    pub fn has_database_fk(&self) -> bool {
        // Has explicit foreign_key attribute, OR
        // Is one-to-many/one-to-one (not many-to-many) and not explicitly skipped
        self.foreign_key().is_some()
            || (self.relation_type != RelationType::ManyToMany && !self.has_attribute("no_fk"))
    }

    /// Check if relation has a specific attribute
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes.iter().any(|a| a.name == name)
    }
}

/// Relation type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationType {
    /// One-to-one relation
    #[default]
    One,
    /// One-to-many relation (this side is "one")
    Many,
    /// Many-to-many relation
    ManyToMany,
}

/// The module-level company fence declaration (ADR-0014).
///
/// Declared in `index.model.yaml` as `company_fence:`; drives RLS emission.
/// The module-level declaration is the *default posture* — a per-model
/// `@global` attribute still unfences that individual model under any
/// declaration. `Option<CompanyFence>::None` means the declaration is absent
/// (legacy module → inference, byte-identical to pre-ADR behavior);
/// `Some(CompanyFence::None)` is an explicit "this module has no company
/// dimension at all" — no fence, no RLS, no synthesized columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanyFence {
    /// Rows are visible only within the declaring company (RLS, fail-closed)
    Strict,
    /// Master-data posture: rows with a NULL `company_id` are shared
    /// (visible to every company); non-NULL rows stay company-fenced
    SharedBlank,
    /// Hierarchical posture: rows are visible within the company *subtree*
    /// rooted at the declaring company (`organization.company_subtree`)
    SharedTree,
    /// No company dimension at all — nothing is emitted (must not be combined
    /// with a non-`@global` `company_id` column; validated as an error)
    None,
}

/// The module-level org fence declaration (ADR-0028).
///
/// Declared in `index.model.yaml` as `org_fence:`; drives the entitlement-union RLS
/// emission for every model carrying an `org_unit_id` column. Coexists with
/// `company_fence` during the re-key sweep: each declaration governs its own column
/// set (a model is company-fenced via `company_id`, org-fenced via `org_unit_id` —
/// never both, validated as an error). Once a module's sweep completes,
/// `company_fence` drops to `none` and only `org_fence` remains.
///
/// `Option<OrgFence>::None` (undeclared) combined with a model that carries
/// `org_unit_id` is a validation error — unlike the company fence there is no legacy
/// posture to infer, so the declaration must be explicit before the first
/// org-scoped column lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgFence {
    /// Org-scoped models are fenced by the session's entitlement-union over
    /// `app.scope_unit_ids`: `org_unit_id` is NOT NULL and must name a company or
    /// branch node (a per-model `@org_root_shared` widens the write-path kind
    /// guard to the root node — the ADR-0028 replacement for the old NULL-arm
    /// shared escape; the union always contains the root, so root-anchored rows
    /// are shared through the fence itself, never through NULL).
    Strict,
    /// No org dimension at all — nothing is emitted (must not be combined with an
    /// `org_unit_id` column; validated as an error).
    None,
}

/// Foreign key action for ON DELETE and ON UPDATE
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForeignKeyAction {
    /// NO ACTION - default behavior
    #[default]
    NoAction,
    /// CASCADE - delete/update dependent rows
    Cascade,
    /// SET NULL - set foreign key to NULL
    SetNull,
    /// SET DEFAULT - set foreign key to default value
    SetDefault,
    /// RESTRICT - prevent deletion/update
    Restrict,
}

/// An index definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Index {
    /// Index type
    pub index_type: IndexType,
    /// Fields included in the index
    pub fields: Vec<String>,
    /// Index name (optional, auto-generated if not specified)
    pub name: Option<String>,
    /// Additional attributes
    pub attributes: Vec<Attribute>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

/// Index type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexType {
    /// Regular index
    #[default]
    Index,
    /// Unique index
    Unique,
    /// Full-text search index
    Fulltext,
    /// GIN index (for JSONB)
    Gin,
}

/// An enum definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnumDef {
    /// Enum name (PascalCase)
    pub name: String,
    /// Enum variants
    pub variants: Vec<EnumVariant>,
    /// Enum attributes
    pub attributes: Vec<Attribute>,
    /// Postgres schema the enum type lives in, when it is not the search path's.
    ///
    /// Two modules that each declare an enum of the same name (`task_status` in
    /// lifecycle and in project) must keep their types apart in their own
    /// schemas, and every reader must name the type with its schema: sqlx checks
    /// a column's type by name, so a bare `task_status` matches neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl EnumDef {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// The Postgres type name: `schema.name` when the enum declares a schema,
    /// otherwise the bare snake_case name.
    pub fn pg_type_name(&self) -> String {
        let bare = crate::utils::to_snake_case(&self.name);
        match self.schema.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => format!("{}.{}", s, bare),
            None => bare,
        }
    }
}

/// An enum variant
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnumVariant {
    /// Variant name (snake_case or SCREAMING_CASE)
    pub name: String,
    /// Optional numeric value
    pub value: Option<i32>,
    /// Variant attributes (e.g., @label("Active User"))
    pub attributes: Vec<Attribute>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

/// A custom type definition (for shared/reusable types)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TypeDef {
    /// Type name
    pub name: String,
    /// Type fields
    pub fields: Vec<TypeDefField>,
    /// Type attributes
    pub attributes: Vec<Attribute>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

/// A field in a custom type definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TypeDefField {
    /// Field name
    pub name: String,
    /// Field type
    pub type_ref: TypeRef,
    /// Field attributes
    pub attributes: Vec<Attribute>,
}

// =============================================================================
// DDD ENTITY & VALUE OBJECT DEFINITIONS
// =============================================================================

/// A DDD Entity definition (enhanced model with behavior)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Entity {
    /// Entity name (PascalCase)
    pub name: String,
    /// Reference to underlying model
    pub model_ref: String,
    /// Description
    pub description: Option<String>,
    /// Implemented traits/behaviors (e.g., Auditable, SoftDeletable)
    pub implements: Vec<String>,
    /// Value object field mappings (field_name -> ValueObject type)
    pub value_objects: IndexMap<String, String>,
    /// Entity methods (domain behavior)
    pub methods: Vec<EntityMethod>,
    /// Business invariants (always-true conditions)
    pub invariants: Vec<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl Entity {
    pub fn new(name: impl Into<String>, model_ref: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            model_ref: model_ref.into(),
            ..Default::default()
        }
    }

    /// Check if entity implements a specific trait
    pub fn implements(&self, trait_name: &str) -> bool {
        self.implements.iter().any(|t| t == trait_name)
    }

    /// Find a method by name
    pub fn find_method(&self, name: &str) -> Option<&EntityMethod> {
        self.methods.iter().find(|m| m.name == name)
    }
}

/// An entity method (domain behavior)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityMethod {
    /// Method name (snake_case)
    pub name: String,
    /// Whether this mutates entity state
    pub mutates: bool,
    /// Whether this is async
    pub is_async: bool,
    /// Method parameters (name -> type)
    pub params: IndexMap<String, TypeRef>,
    /// Return type
    pub returns: Option<TypeRef>,
    /// Description
    pub description: Option<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl EntityMethod {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Check if method is a query (doesn't mutate)
    pub fn is_query(&self) -> bool {
        !self.mutates
    }

    /// Check if method is a command (mutates state)
    pub fn is_command(&self) -> bool {
        self.mutates
    }
}

/// A DDD Value Object definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValueObject {
    /// Value object name (PascalCase)
    pub name: String,
    /// Description
    pub description: Option<String>,
    /// Inner/underlying type (for simple value objects)
    pub inner_type: Option<TypeRef>,
    /// Validation rule or expression
    pub validation: Option<String>,
    /// Value object methods
    pub methods: Vec<ValueObjectMethod>,
    /// Fields (for composite value objects)
    pub fields: Vec<Field>,
    /// Additional derives (e.g., Copy, Hash)
    pub derives: Vec<String>,
    /// Validation messages
    pub messages: IndexMap<String, String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl ValueObject {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Check if this is a simple (single-value) value object
    pub fn is_simple(&self) -> bool {
        self.inner_type.is_some() && self.fields.is_empty()
    }

    /// Check if this is a composite (multi-field) value object
    pub fn is_composite(&self) -> bool {
        !self.fields.is_empty()
    }

    /// Find a method by name
    pub fn find_method(&self, name: &str) -> Option<&ValueObjectMethod> {
        self.methods.iter().find(|m| m.name == name)
    }
}

/// A value object method
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValueObjectMethod {
    /// Method name
    pub name: String,
    /// Return type
    pub returns: TypeRef,
    /// Parameters
    pub params: IndexMap<String, TypeRef>,
    /// Whether method is const/pure (doesn't mutate)
    pub is_const: bool,
    /// Description
    pub description: Option<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl ValueObjectMethod {
    pub fn new(name: impl Into<String>, returns: TypeRef) -> Self {
        Self {
            name: name.into(),
            returns,
            is_const: true, // Value objects are immutable by default
            ..Default::default()
        }
    }
}

// =============================================================================
// DOMAIN SERVICE DEFINITIONS
// =============================================================================

/// A DDD Domain Service definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomainService {
    /// Service name (PascalCase)
    pub name: String,
    /// Description
    pub description: Option<String>,
    /// Whether stateless (true by default for domain services)
    pub stateless: bool,
    /// Service dependencies
    pub dependencies: Vec<ServiceDependency>,
    /// Service methods
    pub methods: Vec<ServiceMethod>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl DomainService {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            stateless: true,
            ..Default::default()
        }
    }

    /// Find a method by name
    pub fn find_method(&self, name: &str) -> Option<&ServiceMethod> {
        self.methods.iter().find(|m| m.name == name)
    }
}

/// Service dependency types
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceDependency {
    /// Repository dependency
    Repository(String),
    /// Other service dependency
    Service(String),
    /// External client dependency
    Client(String),
}

impl Default for ServiceDependency {
    fn default() -> Self {
        Self::Repository(String::new())
    }
}

/// A service method definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceMethod {
    /// Method name
    pub name: String,
    /// Whether async
    pub is_async: bool,
    /// Method parameters (name -> type)
    pub params: IndexMap<String, TypeRef>,
    /// Return type
    pub returns: Option<TypeRef>,
    /// Error type (defaults to anyhow::Error)
    pub error_type: Option<String>,
    /// Description
    pub description: Option<String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl ServiceMethod {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_async: true, // Domain services are typically async
            ..Default::default()
        }
    }
}

// =============================================================================
// EVENT SOURCING DEFINITIONS
// =============================================================================

/// Event sourcing configuration for an aggregate
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventSourcedConfig {
    /// Entity/aggregate name
    pub entity_name: String,
    /// Description
    pub description: Option<String>,
    /// Domain events this entity can emit
    pub events: Vec<String>,
    /// Snapshot configuration
    pub snapshot: Option<SnapshotConfig>,
    /// Event handlers mapping event type -> handler expression
    pub handlers: IndexMap<String, String>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl EventSourcedConfig {
    pub fn new(entity_name: impl Into<String>) -> Self {
        Self {
            entity_name: entity_name.into(),
            ..Default::default()
        }
    }

    /// Check if snapshots are enabled
    pub fn snapshots_enabled(&self) -> bool {
        self.snapshot.as_ref().map(|s| s.enabled).unwrap_or(false)
    }
}

/// Snapshot configuration for event sourced aggregates
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnapshotConfig {
    /// Whether snapshots are enabled
    pub enabled: bool,
    /// Create snapshot every N events
    pub every_n_events: u32,
    /// Maximum age before snapshot (in seconds)
    pub max_age_seconds: Option<u64>,
    /// Storage backend (e.g., "postgres", "redis")
    pub storage: Option<String>,
}

impl SnapshotConfig {
    pub fn new(every_n_events: u32) -> Self {
        Self {
            enabled: true,
            every_n_events,
            ..Default::default()
        }
    }
}

// =============================================================================
// USE CASE DEFINITIONS (Application Layer)
// =============================================================================

/// DDD Use Case - Application layer operation
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UseCase {
    /// Use case name (PascalCase, e.g., CreateUser, UploadFile)
    pub name: String,
    /// Description of what this use case does
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Actor who initiates (User, Admin, System, Anonymous)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Input parameters (param_name -> type)
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub input: IndexMap<String, TypeRef>,
    /// Output type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<TypeRef>,
    /// Execution steps (documentation/pseudocode)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Whether this use case is async
    #[serde(default)]
    pub is_async: bool,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

impl UseCase {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_async: true,
            ..Default::default()
        }
    }
}

// =============================================================================
// DDD DOMAIN EVENT
// =============================================================================

/// DDD Domain Event - Facts about what happened in the domain
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomainEvent {
    /// Event name (PascalCase, e.g., UserRegistered, OrderPlaced)
    pub name: String,
    /// Description of what this event represents
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Aggregate this event belongs to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<String>,
    /// Event version for schema evolution
    #[serde(default)]
    pub version: u32,
    /// Storage configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<EventStorage>,
    /// Event fields/payload
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<EventField>,
    /// Version migrations (from_v1 -> field defaults)
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub migrations: IndexMap<String, IndexMap<String, String>>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Event storage configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventStorage {
    /// Whether to persist this event to event store
    #[serde(default)]
    pub store: bool,
    /// Retention period (e.g., "7_years", "90_days")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<String>,
    /// Fields containing PII (for GDPR compliance)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pii_fields: Vec<String>,
    /// Fields to index for fast lookup
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub index_fields: Vec<String>,
}

/// Event field definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventField {
    /// Field name
    pub name: String,
    /// Field type
    pub field_type: TypeRef,
    /// Field description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl DomainEvent {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: 1,
            storage: Some(EventStorage {
                store: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

// =============================================================================
// CQRS PROJECTION
// =============================================================================

/// CQRS Projection - Denormalized read model built from events
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Projection {
    /// Projection name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether this is an aggregate projection
    #[serde(default)]
    pub aggregation: bool,
    /// Partition key for time-series
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_by: Option<String>,
    /// Storage configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<ProjectionStorage>,
    /// Source events
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_events: Vec<SourceEvent>,
    /// External events from other modules
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_events: Vec<SourceEvent>,
    /// Projection fields
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ProjectionField>,
    /// Indexes
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<ProjectionIndex>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Projection storage configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectionStorage {
    /// Storage type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_type: Option<String>,
    /// Table name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
}

/// Source event for projection
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceEvent {
    /// Event name
    pub name: String,
    /// Action type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Fields to update
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

/// Projection field
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectionField {
    /// Field name
    pub name: String,
    /// Field type
    pub field_type: TypeRef,
    /// Is primary key
    #[serde(default)]
    pub primary: bool,
    /// Source field mapping
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Default value
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Is nullable
    #[serde(default)]
    pub nullable: bool,
}

/// Projection index
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectionIndex {
    /// Fields in index
    pub fields: Vec<String>,
    /// Is unique
    #[serde(default)]
    pub unique: bool,
}

// =============================================================================
// APPLICATION SERVICE
// =============================================================================

/// Application Service - Shared application logic
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppService {
    /// Service name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Is async
    #[serde(default)]
    pub is_async: bool,
    /// Dependencies
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<(String, String)>,
    /// Methods
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<AppServiceMethod>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Application service method
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppServiceMethod {
    /// Method name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Parameters
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub params: IndexMap<String, TypeRef>,
    /// Return type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<TypeRef>,
}

// =============================================================================
// EVENT HANDLER
// =============================================================================

/// Event Handler - Reacts to domain events
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Handler {
    /// Handler name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Event this handler responds to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// Dependencies
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<(String, String)>,
    /// Retry policy
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<HandlerRetryPolicy>,
    /// Async dispatch
    #[serde(default)]
    pub async_dispatch: bool,
    /// Transaction requirement
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Handler retry policy
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HandlerRetryPolicy {
    /// Max attempts
    #[serde(default)]
    pub max_attempts: u32,
    /// Backoff strategy
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff: Option<String>,
    /// Initial delay
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_delay: Option<String>,
    /// Max delay
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delay: Option<String>,
}

/// Event subscription
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Subscription {
    /// Source module
    pub module: String,
    /// Event name
    pub event: String,
    /// Handler name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Condition
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

// =============================================================================
// INTEGRATION / ACL
// =============================================================================

/// Integration adapter (Anti-Corruption Layer)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Integration {
    /// Integration name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Is async
    #[serde(default)]
    pub is_async: bool,
    /// Methods
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<IntegrationMethod>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Integration method
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrationMethod {
    /// Method name
    pub name: String,
    /// Parameters
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub params: IndexMap<String, TypeRef>,
    /// Return type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<TypeRef>,
}

// =============================================================================
// PRESENTATION LAYER
// =============================================================================

/// Presentation layer configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Presentation {
    /// HTTP configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpConfig>,
    /// gRPC configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpc: Option<GrpcConfig>,
}

/// HTTP configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HttpConfig {
    /// API prefix
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Route groups
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub routes: IndexMap<String, RouteGroup>,
}

/// Route group
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RouteGroup {
    /// Prefix
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Middleware
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub middleware: Vec<String>,
    /// Endpoints
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<Endpoint>,
}

/// HTTP Endpoint
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Endpoint {
    /// Name
    pub name: String,
    /// HTTP method
    pub method: String,
    /// Path
    pub path: String,
    /// Use case
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usecase: Option<String>,
    /// Response type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<String>,
    /// Status code
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Is public
    #[serde(default)]
    pub public: bool,
}

/// gRPC configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GrpcConfig {
    /// Package name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Services
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub services: IndexMap<String, GrpcService>,
}

/// gRPC service
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GrpcService {
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Methods
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<GrpcMethod>,
}

/// gRPC method
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GrpcMethod {
    /// Name
    pub name: String,
    /// Input type
    pub input: String,
    /// Output type
    pub output: String,
    /// Is public
    #[serde(default)]
    pub public: bool,
}

// =============================================================================
// DTO
// =============================================================================

/// DTO definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dto {
    /// DTO name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Is generic
    #[serde(default)]
    pub generic: bool,
    /// Source entity
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_entity: Option<String>,
    /// Fields
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<DtoField>,
    /// Excluded fields
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Computed fields
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computed: Vec<ComputedDtoField>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// DTO field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DtoField {
    /// Simple field name
    Simple(String),
    /// Full field definition
    Full {
        name: String,
        field_type: TypeRef,
        optional: bool,
    },
}

/// Computed DTO field
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComputedDtoField {
    /// Name
    pub name: String,
    /// Type
    pub field_type: TypeRef,
    /// Expression
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
}

// =============================================================================
// VERSIONING
// =============================================================================

/// API Versioning configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Versioning {
    /// Strategy
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Current version
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Supported versions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported: Vec<String>,
    /// Deprecated versions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deprecated: Vec<String>,
}

// =============================================================================
// REPOSITORY TRAIT
// =============================================================================

/// Repository trait definition
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepositoryTrait {
    /// Trait name
    pub name: String,
    /// Description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Parent trait
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// Entity type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    /// Is async
    #[serde(default)]
    pub is_async: bool,
    /// Error type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_type: Option<String>,
    /// Auto methods
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_methods: Vec<String>,
    /// Custom methods
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<TraitMethod>,
    /// Source span
    #[serde(skip)]
    pub span: Span,
}

/// Trait method
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TraitMethod {
    /// Name
    pub name: String,
    /// Parameters
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub params: IndexMap<String, TypeRef>,
    /// Return type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<TypeRef>,
}

/// An attribute on a field, model, enum, etc.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Attribute {
    /// Attribute name (without @)
    pub name: String,
    /// Attribute arguments (can be positional or named)
    pub args: Vec<(Option<String>, AttributeValue)>,
    /// Source location
    #[serde(skip)]
    pub span: Span,
}

impl Attribute {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            args: Vec::new(),
            span: Span::default(),
        }
    }

    pub fn with_arg(mut self, value: AttributeValue) -> Self {
        self.args.push((None, value));
        self
    }

    pub fn with_named_arg(mut self, name: impl Into<String>, value: AttributeValue) -> Self {
        self.args.push((Some(name.into()), value));
        self
    }

    /// Get first positional argument
    pub fn first_arg(&self) -> Option<&AttributeValue> {
        self.args.first().map(|(_, v)| v)
    }

    /// Get a named argument
    pub fn get_named(&self, name: &str) -> Option<&AttributeValue> {
        self.args
            .iter()
            .find(|(n, _)| n.as_deref() == Some(name))
            .map(|(_, v)| v)
    }

    /// Get first positional argument as string
    pub fn get_string_arg(&self) -> Option<&str> {
        self.first_arg().and_then(|v| v.as_str())
    }
}

/// Attribute value types
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AttributeValue {
    /// String value
    String(String),
    /// Integer value
    Int(i64),
    /// Float value
    Float(f64),
    /// Boolean value
    Bool(bool),
    /// Identifier reference (e.g., field name, enum variant)
    Ident(String),
    /// Array of values
    Array(Vec<AttributeValue>),
    /// Nested object/map
    Object(IndexMap<String, AttributeValue>),
}

impl Default for AttributeValue {
    fn default() -> Self {
        Self::Bool(true)
    }
}

impl AttributeValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) | Self::Ident(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

// Helper function to convert PascalCase to snake_case plural
fn to_snake_case_plural(name: &str) -> String {
    pluralize(&to_snake_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_snake_case_plural() {
        assert_eq!(to_snake_case_plural("User"), "users");
        assert_eq!(to_snake_case_plural("UserRole"), "user_roles");
        assert_eq!(to_snake_case_plural("APIKey"), "api_keys");
        assert_eq!(to_snake_case_plural("MFADevice"), "mfa_devices");
    }

    #[test]
    fn read_only_bool_picks_read_routes_fn() {
        let mut m = Model::new("CompensationChange");
        // Default: full CRUD route fn, not read-only.
        assert!(!m.has_read_only());
        assert_eq!(m.default_route_fn(), "create_compensation_change_routes");

        m.read_only = true;
        assert!(m.has_read_only());
        assert_eq!(
            m.default_route_fn(),
            "create_compensation_change_read_routes"
        );
    }

    #[test]
    fn read_only_attribute_also_enables_read_routes() {
        // The `@read_only` model attribute is honored too (parallel to @soft_delete).
        let mut m = Model::new("AuditLog");
        m.attributes.push(Attribute::new("read_only"));
        assert!(m.has_read_only());
        assert_eq!(m.default_route_fn(), "create_audit_log_read_routes");
    }

    #[test]
    fn hand_set_lifecycle_picks_read_routes_fn() {
        // A field declaring lifecycle.shape: hand_set marks the entity as
        // verb-guarded: generic CRUD cannot write it, so the default mount is
        // the read surface — with or without a state_machine ref.
        let mut m = Model::new("GamificationChallenge");
        assert!(!m.has_hand_set_lifecycle());
        assert_eq!(m.default_route_fn(), "create_gamification_challenge_routes");

        let mut state = Field::new("state", TypeRef::Custom("ChallengeState".to_string()));
        state.lifecycle = Some(Lifecycle {
            shape: LifecycleShape::HandSet,
            state_machine: Some("challenge_state".to_string()),
            ..Default::default()
        });
        m.fields.push(state);
        assert!(m.has_hand_set_lifecycle());
        assert_eq!(
            m.default_route_fn(),
            "create_gamification_challenge_read_routes"
        );

        // read_only and hand_set compose to the same read mount.
        m.read_only = true;
        assert_eq!(
            m.default_route_fn(),
            "create_gamification_challenge_read_routes"
        );
    }

    #[test]
    fn other_lifecycle_shapes_keep_full_routes_fn() {
        // Only hand_set narrows the surface; projection/hybrid/... fields are
        // derived or split concerns that do not by themselves forbid generic
        // writes.
        let mut m = Model::new("ManufacturingOrder");
        let mut mo_state = Field::new("state", TypeRef::Custom("MoState".to_string()));
        mo_state.lifecycle = Some(Lifecycle::default()); // Projection (default shape)
        m.fields.push(mo_state);
        assert!(!m.has_hand_set_lifecycle());
        assert_eq!(m.default_route_fn(), "create_manufacturing_order_routes");
    }

    fn text(name: &str, optional: bool, attributes: &[&str]) -> Field {
        let inner = TypeRef::Primitive(PrimitiveType::String);
        let mut f = Field::new(
            name,
            if optional {
                TypeRef::Optional(Box::new(inner))
            } else {
                inner
            },
        );
        for a in attributes {
            f.attributes.push(Attribute::new(*a));
        }
        f
    }

    #[test]
    fn search_fields_derive_from_required_text_only() {
        // The structural default is unchanged: required string/email/slug fields,
        // never a secret. Optional text stays out until declared.
        let mut m = Model::new("Session");
        m.fields = vec![
            text("employee_number", false, &[]),
            text("last_name", true, &[]),
            text("email", true, &[]),
            text("password_hash", false, &["hashed"]),
            text("legacy_token", false, &["sensitive"]),
        ];
        assert_eq!(m.search_fields(), vec!["employee_number"]);
    }

    #[test]
    fn searchable_attribute_widens_the_derived_set_to_optional_text() {
        let mut m = Model::new("Employee");
        m.fields = vec![
            text("employee_number", false, &[]),
            text("first_name", false, &[]),
            {
                let mut f = text("last_name", true, &[]);
                f.attributes.push(Attribute::new("searchable"));
                f
            },
            {
                let mut f = text("email", true, &[]);
                f.attributes.push(Attribute::new("searchable"));
                f
            },
        ];
        assert_eq!(
            m.search_fields(),
            vec!["employee_number", "first_name", "last_name", "email"]
        );
    }

    #[test]
    fn declared_search_list_overrides_the_derived_set_in_its_order() {
        let mut m = Model::new("Employee");
        m.fields = vec![
            text("employee_number", false, &[]),
            text("first_name", false, &[]),
            text("last_name", true, &[]),
            text("email", true, &[]),
            Field::new("budget", TypeRef::Primitive(PrimitiveType::Decimal)),
        ];
        m.search = vec![
            "employee_number".to_string(),
            "first_name".to_string(),
            "last_name".to_string(),
            "email".to_string(),
        ];
        assert_eq!(
            m.search_fields(),
            vec!["employee_number", "first_name", "last_name", "email"]
        );
    }

    #[test]
    fn a_permission_gated_field_never_lands_in_the_derived_search_set() {
        // `?search=` is a substring probe any holder of the route's read may send, so a
        // gated required-text field is excluded at the source, not left to callers.
        let mut m = Model::new("Employee");
        let mut gated = text("mobile_phone", false, &[]);
        gated.requires = Some("employee:read_confidential".to_string());
        m.fields = vec![text("employee_number", false, &[]), gated];
        assert_eq!(m.search_fields(), vec!["employee_number"]);
    }
}
