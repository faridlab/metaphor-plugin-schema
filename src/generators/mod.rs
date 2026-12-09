//! Code generators module
//!
//! This module contains all code generators that transform the AST
//! into various output formats.

pub mod audit_triggers;
pub mod auth;
pub mod bulk_operations;
pub mod computed;
pub mod config;
pub mod cqrs;
pub mod data_change_audit;
pub mod declared_events;
pub mod state_transition_check;
pub mod domain_service;
pub mod events;
pub mod graphql;
pub mod grpc;
pub mod handler;
pub mod includable_relations;
pub mod module;
pub mod openapi;
// TODO: pub mod permission;
pub mod dto;
pub(crate) mod entity_io;
pub(crate) mod imports;
pub mod export;
pub mod integration;
pub mod integration_test;
pub mod projection;
pub mod proto;
pub mod repository;
pub mod repository_trait;
pub mod rust;
pub mod seeder;
pub mod service;
pub mod triggers;
pub mod sql;
pub mod state_machine;
pub mod value_object;
pub mod versioning;
pub mod workflows;

// Framework compliance generators
pub mod app_state;
pub mod handlers_module;
pub mod routes_composer;

pub use audit_triggers::AuditTriggersGenerator;
pub use auth::AuthGenerator;
pub use bulk_operations::BulkOperationsGenerator;
pub use computed::ComputedGenerator;
pub use config::ConfigGenerator;
pub use cqrs::CqrsGenerator;
pub use data_change_audit::DataChangeAuditGenerator;
pub use state_transition_check::StateTransitionCheckGenerator;
pub use domain_service::DomainServiceGenerator;
pub use events::EventsGenerator;
pub use graphql::GraphqlGenerator;
pub use grpc::GrpcGenerator;
pub use handler::HandlerGenerator;
pub use module::ModuleGenerator;
pub use workflows::WorkflowsGenerator;
pub use openapi::OpenApiGenerator;
// TODO: pub use permission::PermissionGenerator;
pub use dto::DtoGenerator;
pub use export::ExportGenerator;
pub use integration::IntegrationGenerator;
pub use integration_test::IntegrationTestGenerator;
pub use projection::ProjectionGenerator;
pub use proto::ProtoGenerator;
pub use repository::RepositoryGenerator;
pub use repository_trait::RepositoryTraitGenerator;
pub use rust::RustGenerator;
pub use seeder::SeederGenerator;
pub use service::ServiceGenerator;
pub use sql::SqlGenerator;
pub use state_machine::StateMachineGenerator;
pub use value_object::ValueObjectGenerator;
pub use versioning::VersioningGenerator;

// Framework compliance generators
pub use app_state::AppStateGenerator;
pub use handlers_module::HandlersModuleGenerator;
pub use routes_composer::RoutesComposerGenerator;

use crate::resolver::ResolvedSchema;
use crate::utils::to_snake_case;
use std::collections::HashMap;
use std::path::PathBuf;
use thiserror::Error;

/// Generator error types
#[derive(Debug, Error)]
pub enum GenerateError {
    #[error("Template error: {0}")]
    TemplateError(String),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Generation error: {0}")]
    GenerationError(String),
}

/// Output from a generator
#[derive(Debug, Default)]
pub struct GeneratedOutput {
    /// Map of file path to content
    pub files: HashMap<PathBuf, String>,
}

impl GeneratedOutput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&mut self, path: impl Into<PathBuf>, content: impl Into<String>) {
        self.files.insert(path.into(), content.into());
    }

    pub fn merge(&mut self, other: GeneratedOutput) {
        self.files.extend(other.files);
    }
}

/// Trait for code generators
pub trait Generator {
    /// Generate code from a resolved schema
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError>;

    /// Get the generator name
    fn name(&self) -> &'static str;
}

/// Generation options
#[derive(Debug, Clone, Default)]
pub struct GenerationOptions {
    /// Split output into multiple files (e.g., for OpenAPI: one file per entity)
    pub split: bool,

    /// Group generated files by model/domain (creates subdirectories per model)
    /// Example: src/application/commands/user/user_commands.rs instead of src/application/commands/user_commands.rs
    pub group_by_domain: bool,

    /// The module root the emitted paths are relative to. Emitters that must
    /// read module context (e.g. the seeder binary resolving the host crate
    /// name from the module's Cargo.toml) read it from HERE, never from the
    /// process cwd — generation must emit the same bytes regardless of where
    /// the command runs from.
    pub output_dir: Option<std::path::PathBuf>,
}

/// The extension files (`*.ext.rs`, ADR-0031) under `<module_root>/src`, as paths relative to
/// the module root (`src/lib.ext.rs`, `src/application/service/mod.ext.rs`).
pub fn extension_files_in(module_root: &std::path::Path) -> std::collections::BTreeSet<String> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut std::collections::BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.to_string_lossy().ends_with(".ext.rs") {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.insert(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(&module_root.join("src"), module_root, &mut out);
    out
}

/// Whether the module uses the extension-file layout (`generators: extensions: true`).
pub(crate) fn uses_extensions(schema: &crate::resolver::ResolvedSchema) -> bool {
    schema.schema.generators_config.as_ref().and_then(|c| c.extensions) == Some(true)
}

/// Build file path for generated code, optionally grouping by domain
///
/// # Examples
/// ```ignore
/// // Flat structure (group_by_domain = false):
/// build_generated_path("src/application/commands", "User", "user_commands.rs", false)
/// // => "src/application/commands/user_commands.rs"
///
/// // Grouped structure (group_by_domain = true):
/// build_generated_path("src/application/commands", "User", "user_commands.rs", true)
/// // => "src/application/commands/user/user_commands.rs"
/// ```
pub fn build_generated_path(
    base_dir: &str,
    model_name: &str,
    file_name: &str,
    group_by_domain: bool,
) -> PathBuf {
    if group_by_domain {
        let model_snake = to_snake_case(model_name);
        PathBuf::from(format!("{}/{}/{}", base_dir, model_snake, file_name))
    } else {
        PathBuf::from(format!("{}/{}", base_dir, file_name))
    }
}

/// First-generation SEED timestamp for migration filenames.
///
/// Fixed base epoch (2026-04-26 22:00:00 UTC) plus a 1-second offset per
/// migration index, producing `YYYYMMDDHHMMSS` prefixes that sort lexically.
/// Shared across generators (sql, audit_triggers, …) so every emitter agrees
/// on the format and ordering.
///
/// **This is a seed, not the final timestamp.** The index is positional
/// (topological generation order), so these values are NOT stable across
/// regenerations — adding or reordering an entity shifts every index. The
/// authoritative layer is `stabilize_migration_timestamps`: on every
/// `generate` it remaps each generated migration to a disk-aware timestamp
/// (reuse the existing on-disk timestamp for an existing identity; assign
/// max-existing + 1s for a new one). The seed only ever lands on disk on the
/// very first generation, when no `migrations/` dir exists yet — where
/// positional ordering is exactly what's wanted. Generators can't see disk,
/// so the disk-aware decision must live in the pipeline, not here.
pub fn migration_timestamp_for(index: usize) -> String {
    use chrono::TimeZone;
    let base = chrono::Utc.with_ymd_and_hms(2026, 4, 26, 22, 0, 0).unwrap();
    let ts = base + chrono::Duration::seconds(index as i64);
    ts.format("%Y%m%d%H%M%S").to_string()
}

/// Generate mod.rs content for a model subdirectory
///
/// Creates the index file for a model-specific subdirectory that re-exports
/// the generated items.
///
/// # Examples
/// ```ignore
/// build_subdirectory_mod("User", "user_commands", "user")
/// // Returns:
/// // //! User module
/// // //!
/// // //! Generated by metaphor-schema. Do not edit manually.
/// //
/// // pub mod user_commands;
/// //
/// // pub use user_commands::*;
/// ```
pub fn build_subdirectory_mod(model_name: &str, module_file: &str) -> String {
    let model_pascal = if model_name
        .chars()
        .next()
        .map(|c| c.is_uppercase())
        .unwrap_or(false)
    {
        model_name.to_string()
    } else {
        // Convert snake_case to PascalCase for display
        model_name
            .split('_')
            .map(|s| {
                let mut chars = s.chars();
                match chars.next() {
                    None => String::new(),
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                }
            })
            .collect::<String>()
    };

    format!(
        r#"//! {} module
//!
//! Generated by metaphor-schema. Do not edit manually.

pub mod {};

pub use {}::*;
"#,
        model_pascal, module_file, module_file
    )
}

/// Build the path to a subdirectory's mod.rs file
///
/// Creates the PathBuf for a model subdirectory's mod.rs file.
///
/// # Examples
/// ```ignore
/// // For model "User" in "src/application/commands":
/// build_subdirectory_mod_path("src/application/commands", "User")
/// // => PathBuf("src/application/commands/user/mod.rs")
/// ```
pub fn build_subdirectory_mod_path(base_dir: &str, model_name: &str) -> PathBuf {
    let model_snake = to_snake_case(model_name);
    let mut path = PathBuf::from(base_dir);
    path.push(&model_snake);
    path.push("mod.rs");
    path
}

/// Generate mod.rs content for a parent directory with grouped subdirectories
///
/// Creates the parent mod.rs that declares all model subdirectories.
///
/// # Example
/// ```ignore
/// // For src/application/commands/mod.rs with models: User, Role
/// build_parent_mod_with_groups(&["User", "Role"])
/// // Returns:
/// // pub mod user;
/// // pub mod role;
/// ```
pub fn build_parent_mod_with_groups(models: &[String]) -> String {
    let mut content = String::new();
    for model in models {
        let model_snake = to_snake_case(model);
        content.push_str(&format!("pub mod {};\n", model_snake));
    }
    content
}

/// Helper for caching model name conversions during code generation
///
/// For large schemas (100+ models), this avoids repeated string allocations.
/// Use during generation loops to cache snake_case conversions.
///
/// # Example
/// ```ignore
/// let mut cache = NameCache::new();
/// for model in &models {
///     let snake = cache.get_snake(&model.name);
///     // Use cached snake_case value
/// }
/// ```
#[derive(Debug, Default)]
pub struct NameCache {
    snake_cache: std::collections::HashMap<String, String>,
    pascal_cache: std::collections::HashMap<String, String>,
}

impl NameCache {
    /// Create a new empty cache
    pub fn new() -> Self {
        Self::default()
    }

    /// Get or compute snake_case for a model name
    pub fn get_snake(&mut self, name: &str) -> &str {
        if !self.snake_cache.contains_key(name) {
            self.snake_cache
                .insert(name.to_string(), to_snake_case(name));
        }
        self.snake_cache.get(name).map(|s| s.as_str()).unwrap()
    }

    /// Get or compute PascalCase for a model name
    pub fn get_pascal(&mut self, name: &str) -> &str {
        if !self.pascal_cache.contains_key(name) {
            self.pascal_cache
                .insert(name.to_string(), to_pascal_case(name));
        }
        self.pascal_cache.get(name).map(|s| s.as_str()).unwrap()
    }

    /// Clear the cache (useful between generation batches)
    pub fn clear(&mut self) {
        self.snake_cache.clear();
        self.pascal_cache.clear();
    }

    /// Get the number of cached entries
    pub fn len(&self) -> usize {
        self.snake_cache.len()
    }

    /// Check if cache is empty
    pub fn is_empty(&self) -> bool {
        self.snake_cache.is_empty()
    }
}

/// Performance metrics for code generation
///
/// Optionally used to track generation time and file counts.
/// Enabled via "telemetry" feature flag.
#[cfg(feature = "telemetry")]
#[derive(Debug, Default)]
pub struct GenerationMetrics {
    /// Time taken for each generator
    pub generator_times: std::collections::HashMap<String, std::time::Duration>,
    /// Number of files generated per generator
    pub file_counts: std::collections::HashMap<String, usize>,
    /// Total files generated
    pub total_files: usize,
}

#[cfg(feature = "telemetry")]
impl GenerationMetrics {
    /// Create a new metrics collector
    pub fn new() -> Self {
        Self::default()
    }

    /// Record generation time for a generator
    pub fn record_time(&mut self, generator_name: &str, duration: std::time::Duration) {
        self.generator_times
            .entry(generator_name.to_string())
            .and_modify(|t| *t += duration)
            .or_insert(duration);
    }

    /// Record file count for a generator
    pub fn record_files(&mut self, generator_name: &str, count: usize) {
        self.file_counts
            .entry(generator_name.to_string())
            .and_modify(|c| *c += count)
            .or_insert(count);
        self.total_files += count;
    }

    /// Get a summary of metrics
    pub fn summary(&self) -> String {
        let mut summary = String::new();
        summary.push_str("=== Code Generation Metrics ===\n");
        summary.push_str(&format!("Total files generated: {}\n\n", self.total_files));

        summary.push_str("Generator times:\n");
        let mut times: Vec<_> = self.generator_times.iter().collect();
        times.sort_by(|a, b| b.1.cmp(a.1));
        for (name, duration) in times.iter().take(10) {
            summary.push_str(&format!("  {:<20}: {:?}\n", name, duration));
        }

        summary.push_str("\nFile counts:\n");
        let mut counts: Vec<_> = self.file_counts.iter().collect();
        counts.sort_by(|a, b| b.1.cmp(a.1));
        for (name, count) in counts.iter().take(10) {
            summary.push_str(&format!("  {:<20}: {} files\n", name, count));
        }

        summary
    }
}

/// Simple timing helper for code generation
///
/// Usage:
/// ```ignore
/// let _timer = Timer::new("cqrs");
/// // ... generation code ...
/// // Timer drops and records time if telemetry is enabled
/// ```
pub struct Timer {
    #[allow(dead_code)]
    name: String,
    #[allow(dead_code)]
    start: std::time::Instant,
}

impl Timer {
    /// Start a new timer
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            start: std::time::Instant::now(),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        #[cfg(feature = "telemetry")]
        {
            let duration = self.start.elapsed();
            // In a real implementation, this would update a global metrics store
            // For now, we just log it
            if duration.as_millis() > 100 {
                eprintln!("Warning: Generator '{}' took {:?}", self.name, duration);
            }
        }
    }
}

/// Convert a string to PascalCase
///
/// This is a centralized utility for consistent PascalCase conversion
/// across all generators.
fn to_pascal_case(name: &str) -> String {
    name.split(['_', '-', ' '])
        .map(|s| {
            let mut chars = s.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect::<String>()
}

/// Generate all code for a schema
pub fn generate_all(
    schema: &ResolvedSchema,
    targets: &[GenerationTarget],
) -> Result<GeneratedOutput, GenerateError> {
    generate_all_with_options(schema, targets, &GenerationOptions::default())
}

/// Generate all code for a schema with options
pub fn generate_all_with_options(
    schema: &ResolvedSchema,
    targets: &[GenerationTarget],
    options: &GenerationOptions,
) -> Result<GeneratedOutput, GenerateError> {
    let mut output = GeneratedOutput::new();

    // Apply generators config from schema (enabled/disabled targets)
    let targets = filter_targets_by_config(targets, &schema.schema.generators_config);

    // Per-model gating: produce a filtered schema view per target so models
    // that disable the target (via `config.generators.disabled:` or limit it
    // via `config.generators.enabled:` in their YAML) are skipped wholesale —
    // no file emitted, no entry in the parent mod.rs.
    let schema_for = |target: GenerationTarget| -> std::borrow::Cow<'_, ResolvedSchema> {
        let needs_filter = schema
            .schema
            .models
            .iter()
            .any(|m| model_skips_target(m, target));
        if !needs_filter {
            return std::borrow::Cow::Borrowed(schema);
        }
        let mut cloned = schema.clone();
        cloned
            .schema
            .models
            .retain(|m| !model_skips_target(m, target));
        // What belongs to hand-built models alone goes with them: their hooks and the enums
        // no generated model or shared type uses. The hand code already owns those.
        let hand_only = hand_built_only_enums(&schema.schema);
        let hand_models: std::collections::BTreeSet<&str> =
            schema.schema.models.iter().filter(|m| m.hand_built).map(|m| m.name.as_str()).collect();
        cloned.schema.enums.retain(|e| !hand_only.contains(&e.name));
        cloned.schema.hooks.retain(|h| !hand_models.contains(h.model_ref.as_str()));
        std::borrow::Cow::Owned(cloned)
    };

    // Define target batches to avoid race conditions with model resolution
    let batches = [
        // Batch 1: Data Layer - fundamental data structures
        vec![
            GenerationTarget::Proto,
            GenerationTarget::Rust,
            GenerationTarget::Sql,
            GenerationTarget::Repository,
            GenerationTarget::RepositoryTrait,
        ],
        // Batch 2: Business Logic Layer - services and business rules
        vec![
            GenerationTarget::Service,
            GenerationTarget::DomainService,
            GenerationTarget::Auth,
            GenerationTarget::Events,
            GenerationTarget::StateMachine,
            // TODO: GenerationTarget::Permission,
            GenerationTarget::Cqrs,
            GenerationTarget::Computed,
            GenerationTarget::BulkOperations,
        ],
        // Batch 3: API & Infrastructure Layer - external interfaces
        vec![
            GenerationTarget::Handler,
            GenerationTarget::Grpc,
            GenerationTarget::Graphql,
            GenerationTarget::OpenApi,
            GenerationTarget::Trigger,
            GenerationTarget::Flow,
            GenerationTarget::Module,
            GenerationTarget::Config,
            GenerationTarget::ValueObject,
            GenerationTarget::Projection,
            GenerationTarget::Export,
            GenerationTarget::Integration,
            GenerationTarget::Dto,
            GenerationTarget::Versioning,
            GenerationTarget::Seeder,
            GenerationTarget::IntegrationTest,
            GenerationTarget::AuditTriggers,
            GenerationTarget::DataChangeAudit,
            GenerationTarget::StateTransitionCheck,
            // Framework compliance generators
            GenerationTarget::AppState,
            GenerationTarget::RoutesComposer,
            GenerationTarget::HandlersModule,
        ],
    ];

    // Process targets in batches to avoid race conditions
    for batch_targets in batches.iter() {
        let mut batch_output = GeneratedOutput::new();

        for target in batch_targets {
            if targets.contains(target) {
                let view = schema_for(*target);
                let s = view.as_ref();
                let generator_output = match target {
                    GenerationTarget::Proto => ProtoGenerator::new().generate(s)?,
                    GenerationTarget::Rust => RustGenerator::new().generate(s)?,
                    GenerationTarget::Sql => SqlGenerator::new().generate(s)?,
                    GenerationTarget::Repository => RepositoryGenerator::new().generate(s)?,
                    GenerationTarget::RepositoryTrait => {
                        RepositoryTraitGenerator::new().generate(s)?
                    }
                    GenerationTarget::Service => ServiceGenerator::new().generate(s)?,
                    GenerationTarget::DomainService => DomainServiceGenerator::new().generate(s)?,
                    GenerationTarget::Auth => AuthGenerator::new().generate(s)?,
                    GenerationTarget::Events => EventsGenerator::new().generate(s)?,
                    GenerationTarget::StateMachine => StateMachineGenerator::new().generate(s)?,
                    // TODO: GenerationTarget::Permission => PermissionGenerator::new().generate(s)?,
                    GenerationTarget::Handler => HandlerGenerator::new().generate(s)?,
                    GenerationTarget::Grpc => GrpcGenerator::new().generate(s)?,
                    GenerationTarget::Graphql => GraphqlGenerator::new().generate(s)?,
                    GenerationTarget::OpenApi => OpenApiGenerator::new()
                        .with_split(options.split)
                        .generate(s)?,
                    GenerationTarget::Module => ModuleGenerator::new().generate(s)?,
                    GenerationTarget::Config => ConfigGenerator::new().generate(s)?,
                    GenerationTarget::ValueObject => ValueObjectGenerator::new().generate(s)?,
                    // Retired layers nothing called: a model's declared rules compile into its
                    // service's write guard. Their files retire on the next full generation.
                    GenerationTarget::UseCase
                    | GenerationTarget::Validator
                    | GenerationTarget::Specification => GeneratedOutput::new(),
                    // Retired: no write path ran a hook's trigger registry. A hook's
                    // triggers run through the generated write hooks (the `Service` target).
                    GenerationTarget::Trigger => GeneratedOutput::new(),
                    // A workflow with `config.executor: engine` is generated; one without
                    // documents the hand service that runs it, and emits nothing.
                    GenerationTarget::Flow => WorkflowsGenerator::new().generate(s)?,
                    GenerationTarget::Cqrs => CqrsGenerator::new().generate(s)?,
                    GenerationTarget::Computed => ComputedGenerator::new().generate(s)?,
                    GenerationTarget::Projection => ProjectionGenerator::new().generate(s)?,
                    GenerationTarget::Export => ExportGenerator::new().generate(s)?,
                    GenerationTarget::Integration => IntegrationGenerator::new().generate(s)?,
                    GenerationTarget::Dto => DtoGenerator::new().generate(s)?,
                    GenerationTarget::Versioning => VersioningGenerator::new().generate(s)?,
                    GenerationTarget::BulkOperations => {
                        BulkOperationsGenerator::new().generate(s)?
                    }
                    GenerationTarget::Seeder => SeederGenerator::new().with_output_dir(options.output_dir.clone()).generate(s)?,
                    GenerationTarget::IntegrationTest => {
                        IntegrationTestGenerator::new().generate(s)?
                    }
                    GenerationTarget::AuditTriggers => AuditTriggersGenerator::new().generate(s)?,
                    GenerationTarget::DataChangeAudit => {
                        DataChangeAuditGenerator::new().generate(s)?
                    }
                    GenerationTarget::StateTransitionCheck => {
                        StateTransitionCheckGenerator::new().generate(s)?
                    }
                    // Framework compliance generators
                    GenerationTarget::AppState => AppStateGenerator::new().generate(s)?,
                    GenerationTarget::RoutesComposer => {
                        RoutesComposerGenerator::new().generate(s)?
                    }
                    GenerationTarget::HandlersModule => {
                        HandlersModuleGenerator::new().generate(s)?
                    }
                };
                batch_output.merge(generator_output);
            }
        }

        // Merge batch output into final output
        output.merge(batch_output);
    }

    Ok(output)
}

/// The enums only hand-built models use: a field of a hand-built model names them, and no
/// field of a generated model or of a shared type does. A hand-built model's hand code owns
/// these types, so no target generates them.
pub(crate) fn hand_built_only_enums(schema: &crate::ast::ModuleSchema) -> std::collections::BTreeSet<String> {
    fn names(t: &crate::ast::TypeRef, out: &mut std::collections::BTreeSet<String>) {
        use crate::ast::TypeRef;
        match t {
            TypeRef::Custom(n) => {
                out.insert(n.clone());
            }
            TypeRef::Array(inner) | TypeRef::Optional(inner) => names(inner, out),
            TypeRef::Map { key, value } => {
                names(key, out);
                names(value, out);
            }
            TypeRef::Primitive(_) | TypeRef::ModuleRef { .. } => {}
        }
    }
    let mut hand = std::collections::BTreeSet::new();
    let mut generated = std::collections::BTreeSet::new();
    for model in &schema.models {
        let out = if model.hand_built { &mut hand } else { &mut generated };
        for field in &model.fields {
            names(&field.type_ref, out);
        }
    }
    for type_def in &schema.type_defs {
        for field in &type_def.fields {
            names(&field.type_ref, &mut generated);
        }
    }
    schema
        .enums
        .iter()
        .filter(|e| hand.contains(&e.name) && !generated.contains(&e.name))
        .map(|e| e.name.clone())
        .collect()
}

/// Generation targets
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationTarget {
    Proto,
    Rust,
    Sql,
    Repository,
    RepositoryTrait,
    Service,
    DomainService,
    UseCase,
    Auth,
    Events,
    StateMachine,
    Validator,
    // TODO: Permission,
    Handler,
    Grpc,
    Graphql,
    OpenApi,
    Trigger,
    Flow,
    Module,
    Config,
    ValueObject,
    Specification,
    Cqrs,
    Computed,
    Projection,
    Export,
    Integration,
    Dto,
    Versioning,
    BulkOperations,
    Seeder,
    IntegrationTest,
    AuditTriggers,
    DataChangeAudit,
    /// A shadow trigger per state machine checking each move against the declared transitions.
    StateTransitionCheck,
    // Framework compliance targets
    AppState,
    RoutesComposer,
    HandlersModule,
}

impl GenerationTarget {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "proto" | "protobuf" => Some(Self::Proto),
            "rust" => Some(Self::Rust),
            "sql" | "migration" | "migrations" => Some(Self::Sql),
            "repository" | "repo" => Some(Self::Repository),
            "repository-trait" | "repository_trait" | "repo-trait" => Some(Self::RepositoryTrait),
            "service" | "services" | "svc" => Some(Self::Service),
            "domain-service" | "domain_service" | "domain-svc" => Some(Self::DomainService),
            "usecase" | "usecases" | "use-case" | "use_case" | "interactor" | "interactors" => {
                Some(Self::UseCase)
            }
            "auth" | "authentication" | "authorization" => Some(Self::Auth),
            "events" | "domain-events" | "messaging" => Some(Self::Events),
            "state-machine" | "statemachine" | "sm" => Some(Self::StateMachine),
            "validator" | "validation" => Some(Self::Validator),
            // TODO: "permission" | "permissions" | "perm" => Some(Self::Permission),
            "handler" | "handlers" | "rest" => Some(Self::Handler),
            "grpc" | "tonic" => Some(Self::Grpc),
            "graphql" | "gql" => Some(Self::Graphql),
            "openapi" | "swagger" => Some(Self::OpenApi),
            "trigger" | "triggers" => Some(Self::Trigger),
            "workflow" | "workflows" | "flow" | "flows" | "saga" | "orchestration" => {
                Some(Self::Flow)
            }
            "module" | "mod" | "lib" => Some(Self::Module),
            "config" | "configuration" | "settings" => Some(Self::Config),
            "value-object" | "value_object" | "vo" => Some(Self::ValueObject),
            "specification" | "spec" | "specifications" => Some(Self::Specification),
            "cqrs" | "command" | "commands" | "query" | "queries" => Some(Self::Cqrs),
            "computed" | "computed-fields" | "computed_fields" | "virtual" => Some(Self::Computed),
            "projection" | "projections" | "read-model" | "read_model" => Some(Self::Projection),
            "export" | "exports" | "public-api" => Some(Self::Export),
            "integration" | "acl" | "anti-corruption" => Some(Self::Integration),
            "dto" | "dtos" | "data-transfer" | "transfer-objects" => Some(Self::Dto),
            "versioning" | "version" | "api-version" | "api-versioning" => Some(Self::Versioning),
            "bulk-operations" | "bulk_operations" | "bulk" | "batch" => Some(Self::BulkOperations),
            "seeder" | "seeders" | "seed" | "seeds" => Some(Self::Seeder),
            "integration-test" | "integration_test" | "test" | "tests" => {
                Some(Self::IntegrationTest)
            }
            "audit-triggers" | "audit_triggers" | "audit-trigger" | "audit_trigger" => {
                Some(Self::AuditTriggers)
            }
            "data-change-audit" | "data_change_audit" | "audited" | "data-audit" => {
                Some(Self::DataChangeAudit)
            }
            "state-transition-check" | "state_transition_check" => Some(Self::StateTransitionCheck),
            // Framework compliance generators
            "app-state" | "app_state" | "appstate" => Some(Self::AppState),
            "routes-composer" | "routes_composer" => Some(Self::RoutesComposer),
            "handlers-module" | "handlers_module" => Some(Self::HandlersModule),
            _ => None,
        }
    }

    pub fn all() -> Vec<Self> {
        vec![
            Self::Proto,
            Self::Rust,
            Self::Sql,
            Self::Repository,
            Self::RepositoryTrait,
            Self::Service,
            Self::DomainService,
            Self::UseCase,
            Self::Auth,
            Self::Events,
            Self::StateMachine,
            Self::Validator,
            // TODO: Self::Permission,
            Self::Handler,
            Self::Grpc,
            Self::Graphql,
            Self::OpenApi,
            Self::Trigger,
            Self::Flow,
            Self::Module,
            Self::Config,
            Self::ValueObject,
            Self::Specification,
            Self::Cqrs,
            Self::Computed,
            Self::Projection,
            Self::Export,
            Self::Integration,
            Self::Dto,
            Self::Versioning,
            Self::BulkOperations,
            Self::Seeder,
            Self::IntegrationTest,
            Self::AuditTriggers,
            Self::DataChangeAudit,
            Self::StateTransitionCheck,
            // Framework compliance generators
            Self::AppState,
            Self::RoutesComposer,
            Self::HandlersModule,
        ]
    }
}

/// Parse generation targets from comma-separated string
pub fn parse_targets(s: &str) -> Vec<GenerationTarget> {
    if s.to_lowercase() == "all" {
        return GenerationTarget::all();
    }

    s.split(',')
        .filter_map(|t| GenerationTarget::from_str(t.trim()))
        .collect()
}

/// True when a single model opts out of (or fails to opt in to) `target`
/// via its YAML `config.generators.enabled` / `config.generators.disabled`,
/// or is declared `hand_built: true`, which skips every target.
///
/// Matching is alias-aware: any string `from_str()` accepts (e.g. `handler`,
/// `handlers`, `rest`) resolves to the canonical [`GenerationTarget`] before
/// comparison.
pub(crate) fn model_skips_target(model: &crate::ast::Model, target: GenerationTarget) -> bool {
    // A hand-built model is a spec only: every target skips it, so no file, index line or
    // wiring line (lib.rs, app state, route composers, permission seed) names it.
    if model.hand_built {
        return true;
    }
    // Whitelist mode: if enabled is non-empty, only listed targets pass.
    if !model.enabled_generators.is_empty() {
        let allowed = model
            .enabled_generators
            .iter()
            .any(|s| GenerationTarget::from_str(s) == Some(target));
        return !allowed;
    }
    // Blacklist mode: skip iff target is listed.
    model
        .disabled_generators
        .iter()
        .any(|s| GenerationTarget::from_str(s) == Some(target))
}

/// Filter targets based on module-level generators config.
///
/// - If `enabled` is set, only those targets pass through (whitelist).
/// - If `disabled` is set, those targets are removed (blacklist).
/// - If neither is set, all targets pass through unchanged.
/// Targets nothing in a generated module or its host uses: specifications and API versioning nothing calls, and the gRPC, GraphQL and
/// protobuf layers no module serves. They are generated only for a module that names them
/// in `generators: opt_in:` (or lists them in `enabled:`). The seeder target is half of
/// this: see [`rust_seeders_opted_in`].
const OPT_IN_TARGETS: &[GenerationTarget] = &[
    GenerationTarget::Specification,
    GenerationTarget::Versioning,
    GenerationTarget::Graphql,
    GenerationTarget::Grpc,
    GenerationTarget::Proto,
];

/// Whether `target` is off by default and the module has not turned it on, through
/// `opt_in:` or the `enabled:` whitelist. Entries are compared by the target they name,
/// so any alias counts (`seeds` turns on `seeder`).
pub(crate) fn is_off_by_default(
    config: &Option<crate::parser::yaml_parser::GeneratorsConfig>,
    target: GenerationTarget,
) -> bool {
    if !OPT_IN_TARGETS.contains(&target) {
        return false;
    }
    !turned_on(config, target)
}

/// Whether the module names `target` in `opt_in:` or in the `enabled:` whitelist.
fn turned_on(
    config: &Option<crate::parser::yaml_parser::GeneratorsConfig>,
    target: GenerationTarget,
) -> bool {
    let names = |list: Option<&Vec<String>>| {
        list.is_some_and(|l| l.iter().any(|n| GenerationTarget::from_str(n.trim()) == Some(target)))
    };
    let cfg = config.as_ref();
    names(cfg.and_then(|c| c.opt_in.as_ref())) || names(cfg.and_then(|c| c.enabled.as_ref()))
}

/// Whether the seeder target also writes the Rust seeders (`src/seeders`, the seeder
/// binary). The SQL seeds it writes (`migrations/seeds`) are what `metaphor migration
/// seed` runs, so they are generated by default; the Rust seeders are only its fallback,
/// and are generated for a module that names `seeder` in `opt_in:` or `enabled:`.
pub(crate) fn rust_seeders_opted_in(
    config: &Option<crate::parser::yaml_parser::GeneratorsConfig>,
) -> bool {
    turned_on(config, GenerationTarget::Seeder)
}

pub(crate) fn filter_targets_by_config(
    targets: &[GenerationTarget],
    config: &Option<crate::parser::yaml_parser::GeneratorsConfig>,
) -> Vec<GenerationTarget> {
    // Whitelist mode: only keep explicitly listed targets — respects user's exact choice
    // (no implicit CQRS opt-in override — if user listed Cqrs, they want it)
    if let Some(enabled) = config.as_ref().and_then(|c| c.enabled.as_ref()) {
        let enabled_targets: Vec<GenerationTarget> = enabled
            .iter()
            .filter_map(|s| GenerationTarget::from_str(s.trim()))
            .collect();
        return targets
            .iter()
            .filter(|t| enabled_targets.contains(t))
            .cloned()
            .collect();
    }

    // Blacklist mode: remove explicitly disabled targets
    let mut filtered: Vec<GenerationTarget> =
        if let Some(disabled) = config.as_ref().and_then(|c| c.disabled.as_ref()) {
            let disabled_targets: Vec<GenerationTarget> = disabled
                .iter()
                .filter_map(|s| GenerationTarget::from_str(s.trim()))
                .collect();
            targets
                .iter()
                .filter(|t| !disabled_targets.contains(t))
                .cloned()
                .collect()
        } else {
            targets.to_vec()
        };

    // CQRS opt-in: skip Cqrs and Projection unless cqrs = true
    // Applies regardless of whether a config exists — default is opt-out
    let cqrs_enabled = config.as_ref().and_then(|c| c.cqrs) == Some(true);
    if !cqrs_enabled {
        filtered.retain(|t| !matches!(t, GenerationTarget::Cqrs | GenerationTarget::Projection));
    }

    // Opt-in targets: skipped unless the module names them in `opt_in:`.
    filtered.retain(|t| !is_off_by_default(config, *t));

    // Layers opt-in: skip Auth/BulkOperations/UseCase/RoutesComposer/HandlersModule
    // unless `layers = true`. Most modules wire only the service +
    // inline route composition (all_crud_routes), so emitting these by default
    // produces uncompiled orphan dirs. Modules that wire them set `layers: true`.
    let layers_enabled = config.as_ref().and_then(|c| c.layers) == Some(true);
    if !layers_enabled {
        filtered.retain(|t| {
            !matches!(
                t,
                GenerationTarget::Auth
                    | GenerationTarget::BulkOperations
                    | GenerationTarget::UseCase
                    | GenerationTarget::RoutesComposer
                    | GenerationTarget::HandlersModule
            )
        });
    }

    filtered
}

#[cfg(test)]
#[path = "hand_built_tests.rs"]
mod hand_built_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::yaml_parser::GeneratorsConfig;

    fn all_targets() -> Vec<GenerationTarget> {
        GenerationTarget::all()
    }

    fn make_config(
        enabled: Option<Vec<&str>>,
        disabled: Option<Vec<&str>>,
        cqrs: Option<bool>,
    ) -> Option<GeneratorsConfig> {
        Some(GeneratorsConfig {
            enabled: enabled.map(|v| v.iter().map(|s| s.to_string()).collect()),
            disabled: disabled.map(|v| v.iter().map(|s| s.to_string()).collect()),
            cqrs,
            rls_migration: None,
            layers: None,
            workflows: None,
            legacy_triggers: None,
            opt_in: None,
            extensions: None,
            reexport_entities: None,
        })
    }

    #[test]
    fn test_cqrs_skipped_by_default() {
        // Explicit config with cqrs: None → skip
        let result = filter_targets_by_config(&all_targets(), &make_config(None, None, None));
        assert!(!result.contains(&GenerationTarget::Cqrs));
        assert!(!result.contains(&GenerationTarget::Projection));
    }

    #[test]
    fn test_cqrs_skipped_when_no_config() {
        // No config at all → CQRS still skipped (opt-in applies universally)
        let result = filter_targets_by_config(&all_targets(), &None);
        assert!(!result.contains(&GenerationTarget::Cqrs));
        assert!(!result.contains(&GenerationTarget::Projection));
        // All other targets present
        assert!(result.contains(&GenerationTarget::Rust));
        assert!(result.contains(&GenerationTarget::Repository));
    }

    #[test]
    fn test_cqrs_skipped_when_false() {
        let result =
            filter_targets_by_config(&all_targets(), &make_config(None, None, Some(false)));
        assert!(!result.contains(&GenerationTarget::Cqrs));
        assert!(!result.contains(&GenerationTarget::Projection));
    }

    #[test]
    fn test_cqrs_included_when_true() {
        let result = filter_targets_by_config(&all_targets(), &make_config(None, None, Some(true)));
        assert!(result.contains(&GenerationTarget::Cqrs));
        assert!(result.contains(&GenerationTarget::Projection));
    }

    #[test]
    fn test_disabled_blacklist_still_applies_cqrs_opt_in() {
        // disabled: [handler] + no cqrs: true → handler gone, Cqrs/Projection also skipped
        let result = filter_targets_by_config(
            &all_targets(),
            &make_config(None, Some(vec!["handler"]), None),
        );
        assert!(!result.contains(&GenerationTarget::Handler));
        assert!(!result.contains(&GenerationTarget::Cqrs));
        assert!(!result.contains(&GenerationTarget::Projection));
    }

    #[test]
    fn test_disabled_blacklist_with_cqrs_true_includes_cqrs() {
        // disabled: [handler] + cqrs: true → handler gone, Cqrs/Projection kept
        let result = filter_targets_by_config(
            &all_targets(),
            &make_config(None, Some(vec!["handler"]), Some(true)),
        );
        assert!(!result.contains(&GenerationTarget::Handler));
        assert!(result.contains(&GenerationTarget::Cqrs));
        assert!(result.contains(&GenerationTarget::Projection));
    }

    fn layers_config(layers: Option<bool>) -> Option<GeneratorsConfig> {
        Some(GeneratorsConfig {
            enabled: None,
            disabled: None,
            cqrs: None,
            rls_migration: None,
            layers,
            workflows: None,
            legacy_triggers: None,
            opt_in: None,
            extensions: None,
            reexport_entities: None,
        })
    }

    #[test]
    fn targets_nothing_uses_are_generated_only_when_a_module_opts_in() {
        let off = [
            GenerationTarget::Specification,
            GenerationTarget::Versioning,
            GenerationTarget::Graphql,
            GenerationTarget::Grpc,
            GenerationTarget::Proto,
        ];
        for config in [None, make_config(None, None, None)] {
            let result = filter_targets_by_config(&all_targets(), &config);
            for t in &off {
                assert!(!result.contains(t), "{t:?} must be off by default");
            }
            assert!(result.contains(&GenerationTarget::Rust) && result.contains(&GenerationTarget::Service));
            assert!(result.contains(&GenerationTarget::Seeder), "SQL seeds are generated by default");
            assert!(!rust_seeders_opted_in(&config), "Rust seeders are not");
        }
        let mut config = make_config(None, None, None);
        config.as_mut().unwrap().opt_in = Some(vec!["seeds".into(), "specification".into()]);
        let result = filter_targets_by_config(&all_targets(), &config);
        assert!(rust_seeders_opted_in(&config), "an alias opts in");
        assert!(result.contains(&GenerationTarget::Specification));
        assert!(!result.contains(&GenerationTarget::Versioning), "only what is named");
        let whitelist = make_config(Some(vec!["rust", "versioning"]), None, None);
        assert!(filter_targets_by_config(&all_targets(), &whitelist).contains(&GenerationTarget::Versioning));
    }

    #[test]
    fn test_layers_skipped_by_default() {
        // No layers flag → the 5 optional targets are dropped (most modules don't wire them).
        let result = filter_targets_by_config(&all_targets(), &layers_config(None));
        assert!(!result.contains(&GenerationTarget::Auth));
        assert!(!result.contains(&GenerationTarget::BulkOperations));
        assert!(!result.contains(&GenerationTarget::UseCase));
        assert!(!result.contains(&GenerationTarget::RoutesComposer));
        assert!(!result.contains(&GenerationTarget::HandlersModule));
        // Core targets still present.
        assert!(result.contains(&GenerationTarget::Service));
        assert!(result.contains(&GenerationTarget::Handler));
        assert!(result.contains(&GenerationTarget::Rust));
    }

    #[test]
    fn test_layers_skipped_when_no_config() {
        // No config at all → layers opt-in still applies universally.
        let result = filter_targets_by_config(&all_targets(), &None);
        assert!(!result.contains(&GenerationTarget::Auth));
        assert!(!result.contains(&GenerationTarget::RoutesComposer));
        assert!(result.contains(&GenerationTarget::Service));
    }

    #[test]
    fn test_layers_included_when_true() {
        // layers: true → the 5 targets are kept (catalog-style modules that wire them).
        let result = filter_targets_by_config(&all_targets(), &layers_config(Some(true)));
        assert!(result.contains(&GenerationTarget::Auth));
        assert!(result.contains(&GenerationTarget::BulkOperations));
        assert!(result.contains(&GenerationTarget::UseCase));
        assert!(result.contains(&GenerationTarget::RoutesComposer));
        assert!(result.contains(&GenerationTarget::HandlersModule));
    }

    #[test]
    fn test_enabled_whitelist_respects_explicit_cqrs() {
        // enabled: [rust, cqrs] → only those two, no implicit filtering
        let result = filter_targets_by_config(
            &all_targets(),
            &make_config(Some(vec!["rust", "cqrs"]), None, None),
        );
        assert!(result.contains(&GenerationTarget::Rust));
        assert!(result.contains(&GenerationTarget::Cqrs));
        assert!(!result.contains(&GenerationTarget::Repository));
        assert!(!result.contains(&GenerationTarget::Projection));
    }
}
