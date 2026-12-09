//! Abstract Syntax Tree definitions for schema files
//!
//! This module defines the AST nodes that represent parsed schema files.
//! The AST is the intermediate representation between parsing and code generation.

pub mod authorization;
pub mod expressions;
pub mod hook;
pub mod model;
pub mod types;
pub mod workflow;

// Re-export main types
pub use authorization::{
    AbacAttributes, AbacPolicy, AuthorizationConfig, PolicyDefinition, PolicyRule, PolicyType,
    ResourcePolicy, ResourcePolicyRule, RoleDefinition,
};
pub use hook::{
    Action, ActionType, CommitPolicy, ComputedField, Enforcement, Hook, JobPosture, NULL_STATE,
    Permission, PermissionAction, Rule, ScheduledJob, State, StateMachine, Transition, Trigger,
    TriggerEvent,
};
pub use model::{
    // Application Service types
    AppService,
    AppServiceMethod,
    Attribute,
    AttributeValue,
    CompanyFence,
    ComputedDtoField,
    // Domain Event types
    DomainEvent,
    // Domain Service types
    DomainService,
    // DTO types
    Dto,
    DtoField,
    Endpoint,
    // DDD Entity & Value Object types
    Entity,
    EntityMethod,
    EnumDef,
    EnumVariant,
    EventField,
    // Event Sourcing types
    EventSourcedConfig,
    EventStorage,
    Field,
    ForeignKeyAction,
    GrpcConfig,
    GrpcMethod,
    GrpcService,
    // Event Handler types
    Handler,
    HandlerRetryPolicy,
    HttpConfig,
    Index,
    IndexType,
    // Integration/ACL types
    Integration,
    IntegrationMethod,
    Lifecycle,
    LifecycleShape,
    Model,
    OrgFence,
    // Presentation layer types
    Presentation,
    // CQRS Projection types
    Projection,
    ProjectionField,
    ProjectionIndex,
    ProjectionStorage,
    Relation,
    RelationType,
    // Repository Trait types
    RepositoryTrait,
    RouteGroup,
    ServiceDependency,
    ServiceMethod,
    SnapshotConfig,
    SourceEvent,
    Subscription,
    TraitMethod,
    TypeDef,
    TypeDefField,
    // Use Case types
    UseCase,
    ValueObject,
    ValueObjectMethod,
    // Versioning types
    Versioning,
};
pub use types::{PrimitiveType, TypeRef};
pub use workflow::{
    ActionStep, BackoffStrategy, CompensationStep, ConditionStep, HumanTaskStep, LoopStep,
    ParallelStep, RetryPolicy, Step, StepType, SubprocessStep, TerminalStep, TransactionMode,
    TransitionStep, WaitStep, Workflow, WorkflowConfig, WorkflowHandler, WorkflowTrigger,
};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::parser::YamlField;

/// Source location information for error reporting
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// Start line (1-indexed)
    pub start_line: usize,
    /// Start column (1-indexed)
    pub start_col: usize,
    /// End line (1-indexed)
    pub end_line: usize,
    /// End column (1-indexed)
    pub end_col: usize,
    /// Source file path
    pub file: Option<String>,
}

impl Span {
    pub fn new(start_line: usize, start_col: usize, end_line: usize, end_col: usize) -> Self {
        Self {
            start_line,
            start_col,
            end_line,
            end_col,
            file: None,
        }
    }

    pub fn with_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }
}

/// A complete schema file (model, hook, or workflow)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SchemaFile {
    Model(ModelFile),
    Hook(HookFile),
    Workflow(WorkflowFile),
}

/// Contents of a *.model.schema file
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelFile {
    /// File path
    pub path: Option<String>,
    /// Type definitions (shared types)
    pub type_defs: Vec<TypeDef>,
    /// Enum definitions
    pub enums: Vec<EnumDef>,
    /// Model definitions
    pub models: Vec<Model>,
}

/// Contents of a *.hook.yaml file (entity lifecycle behaviors)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookFile {
    /// File path
    pub path: Option<String>,
    /// Hook definitions
    pub hooks: Vec<Hook>,
}

/// Contents of a *.workflow.yaml file (multi-step business processes)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowFile {
    /// File path
    pub path: Option<String>,
    /// Workflow definitions
    pub workflows: Vec<Workflow>,
}

/// The models whose per-model file of a layer the module declares hand-owned (`user_owned:` in
/// `metaphor.codegen.yaml`), one set of model names per layer. The generator never writes such
/// a file, so the layer's index declares and re-exports nothing for the model either: the hand
/// declaration (in a CUSTOM block or `mod.ext.rs`) is the only one, and the index never names
/// items the hand file does not define.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandOwnedFiles {
    /// `src/application/service/<model>_service.rs`. The service index still declares these:
    /// the hand file stands in for the generated service, and the model's write guard goes
    /// into a file of its own.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub services: BTreeSet<String>,
    /// `src/domain/repositories/<model>_repository.rs`
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub repository_traits: BTreeSet<String>,
    /// `src/infrastructure/persistence/<model>_repository.rs`
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub repositories: BTreeSet<String>,
    /// `src/presentation/http/<model>_handler.rs`
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub handlers: BTreeSet<String>,
    /// `src/presentation/dto/<model>_dto.rs`
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dtos: BTreeSet<String>,
    /// `src/domain/entity/<model or enum>.rs`, by the model's or the enum's schema name. The
    /// hand file keeps its own database mapping (a `FromRow` or `sqlx::Type` derive), so the
    /// generated mapping in `src/infrastructure/persistence/entity_io/` skips it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub entities: BTreeSet<String>,
    /// `src/domain/entity/mod.rs`, whose `AuditMetadata` the hand then owns: the generated
    /// clock-reading stamps for it are not emitted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub entity_index: bool,
    /// The files of `src/exports/` (`types`, `services`, `events`, by stem) the module owns by
    /// hand. The generated `src/exports/mod.rs` still re-exports each: its public items are the
    /// module's API even when the generator writes none of them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exports: BTreeSet<String>,
}

impl HandOwnedFiles {
    /// Whether no layer has a hand-owned model file.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
            && self.repository_traits.is_empty()
            && self.repositories.is_empty()
            && self.handlers.is_empty()
            && self.dtos.is_empty()
            && self.entities.is_empty()
            && !self.entity_index
            && self.exports.is_empty()
    }
}

/// A complete module schema (all files combined)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModuleSchema {
    /// Module name
    pub name: String,
    /// Generator configuration from index.model.yaml config.generators
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generators_config: Option<crate::parser::yaml_parser::GeneratorsConfig>,
    /// The extension files (`*.ext.rs`, ADR-0031) present in the module, as paths relative to
    /// the module root (`src/lib.ext.rs`). Read from disk by the loader, so a generator stays a
    /// function of what it is given.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub extension_files: std::collections::BTreeSet<String>,
    /// The models whose per-model file of a layer the module declares hand-owned. Read by the
    /// loader from `metaphor.codegen.yaml`.
    #[serde(default, skip_serializing_if = "HandOwnedFiles::is_empty")]
    pub hand_owned: HandOwnedFiles,
    /// The path prefix the app nests this module's generated CRUD routes under (`crud_mount:`
    /// in `metaphor.codegen.yaml`, `""` for the root). `None` means the generated routes
    /// composer's own mount, `/api/v1/<schema segment>`. Read by the loader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crud_mount: Option<String>,
    /// All type definitions
    pub type_defs: Vec<TypeDef>,
    /// All enum definitions
    pub enums: Vec<EnumDef>,
    /// All model definitions
    pub models: Vec<Model>,
    /// All hook definitions (entity lifecycle behaviors)
    pub hooks: Vec<Hook>,
    /// All workflow definitions (multi-step business processes)
    pub workflows: Vec<Workflow>,
    /// Resolved shared types from index.model.yaml
    /// Maps type name -> fields (with compositions already resolved)
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub shared_types: IndexMap<String, IndexMap<String, YamlField>>,

    // ==========================================================================
    // DDD & AUTHORIZATION EXTENSIONS
    // ==========================================================================
    /// DDD Entity definitions (enhanced models with behavior)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<Entity>,
    /// DDD Value Object definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_objects: Vec<ValueObject>,
    /// DDD Domain Service definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_services: Vec<DomainService>,
    /// Event Sourcing configurations
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_sourced: Vec<EventSourcedConfig>,
    /// Authorization configuration (RBAC/ABAC)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<AuthorizationConfig>,
    /// DDD Use Case definitions (Application layer operations)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usecases: Vec<UseCase>,
    /// DDD Domain Event definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<DomainEvent>,

    // ==========================================================================
    // CQRS, APPLICATION LAYER & PRESENTATION EXTENSIONS
    // ==========================================================================
    /// CQRS Projection definitions (read models)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projections: Vec<Projection>,
    /// Application Service definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<AppService>,
    /// Event Handler definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handlers: Vec<Handler>,
    /// Event Subscription definitions (cross-module)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<Subscription>,
    /// Integration/ACL adapter definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub integrations: Vec<Integration>,
    /// Presentation layer configuration (HTTP/gRPC)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Presentation>,
    /// DTO definitions (request/response)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dtos: Vec<Dto>,
    /// API Versioning configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versioning: Option<Versioning>,
    /// Repository trait definitions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<RepositoryTrait>,
    /// Scheduled (cron/interval) jobs declared in `index.hook.yaml`.
    ///
    /// Jobs are module-level, not per-entity; until ADR-0020 tooling they were
    /// parsed and dropped at load time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheduled_jobs: Vec<ScheduledJob>,
    /// The events the module's hook files declare under `events:`, as `(file, event)`. Nothing
    /// is generated from them; the loader keeps them so generation can say so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_events: Vec<(String, String)>,
    /// Every rule and state machine the module's hook files declare, read
    /// from their raw YAML and bound to models ([`crate::rules`]). Reported by
    /// `schema validate` and `schema rules`; not read by any generator yet,
    /// and never serialized, so it changes no output.
    #[serde(skip)]
    pub rule_register: crate::rules::RuleRegister,
    /// Module-level company fence declaration (ADR-0014). `None` = undeclared
    /// (legacy module → per-model inference); `Some(CompanyFence::None)` =
    /// explicit "no company dimension" (emits nothing, validated against
    /// stray `company_id` columns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_fence: Option<CompanyFence>,
    /// Module-level org fence declaration (ADR-0028). `None` = undeclared
    /// (valid only while no model carries `org_unit_id`); `Some(OrgFence::Strict)`
    /// fences every org-scoped model with the entitlement-union policy and the
    /// write-path kind guard. Coexists with `company_fence` during the re-key
    /// sweep — each governs its own column set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_fence: Option<OrgFence>,
}

impl ModuleSchema {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Merge a model file into this schema
    pub fn merge_model_file(&mut self, file: ModelFile) {
        self.type_defs.extend(file.type_defs);
        self.enums.extend(file.enums);
        self.models.extend(file.models);
    }

    /// Merge a hook file into this schema.
    ///
    /// A model's hook may be split across files — its machine in one, its rules in another —
    /// and every consumer looks a model's hook up once (`hooks.iter().find(..)`), so the parts
    /// are joined here into the one hook those lookups find. See [`Hook::absorb`].
    pub fn merge_hook_file(&mut self, file: HookFile) {
        for hook in file.hooks {
            self.merge_hook(hook);
        }
    }

    /// The hook declared for `model`: its machine, rules, permissions and computed fields,
    /// joined across the files that declare them ([`Self::merge_hook`]). Every generator looks
    /// a model's hook up through this, so they agree on which hook that is.
    pub fn hook_for(&self, model: &str) -> Option<&Hook> {
        self.hooks.iter().find(|h| h.model_ref == model || h.name == model)
    }

    /// Add `hook`, joined into the hook already declared for the same model when the two can
    /// be one: at most one of them carries a state machine. Two machines on one model (one per
    /// state field) stay two hooks.
    pub fn merge_hook(&mut self, hook: Hook) {
        let joinable = |h: &Hook| {
            !hook.model_ref.is_empty()
                && h.model_ref == hook.model_ref
                && !(h.state_machine.is_some() && hook.state_machine.is_some())
        };
        match self.hooks.iter_mut().find(|h| joinable(h)) {
            Some(existing) => existing.absorb(hook),
            None => self.hooks.push(hook),
        }
    }

    /// Merge a workflow file into this schema
    pub fn merge_workflow_file(&mut self, file: WorkflowFile) {
        self.workflows.extend(file.workflows);
    }

    /// Merge DDD extensions from parsed YAML schema
    ///
    /// This method adds DDD-specific data (entities, value objects, domain services,
    /// event sourcing configs, authorization, use cases, and domain events) to the module schema.
    pub fn merge_ddd_extensions(
        &mut self,
        entities: Vec<Entity>,
        value_objects: Vec<ValueObject>,
        domain_services: Vec<DomainService>,
        event_sourced: Vec<EventSourcedConfig>,
        authorization: Option<AuthorizationConfig>,
        usecases: Vec<UseCase>,
        events: Vec<DomainEvent>,
    ) {
        self.entities.extend(entities);
        self.value_objects.extend(value_objects);
        self.domain_services.extend(domain_services);
        self.event_sourced.extend(event_sourced);
        // For authorization, merge or replace (latest wins)
        if authorization.is_some() {
            self.authorization = authorization;
        }
        self.usecases.extend(usecases);
        self.events.extend(events);
    }

    /// Merge CQRS, Application Layer & Presentation extensions from parsed YAML schema
    ///
    /// This method adds projections, services, handlers, subscriptions, integrations,
    /// presentation config, DTOs, versioning, and repository traits to the module schema.
    pub fn merge_cqrs_extensions(
        &mut self,
        projections: Vec<Projection>,
        services: Vec<AppService>,
        handlers: Vec<Handler>,
        subscriptions: Vec<Subscription>,
        integrations: Vec<Integration>,
        presentation: Option<Presentation>,
        dtos: Vec<Dto>,
        versioning: Option<Versioning>,
        traits: Vec<RepositoryTrait>,
    ) {
        self.projections.extend(projections);
        self.services.extend(services);
        self.handlers.extend(handlers);
        self.subscriptions.extend(subscriptions);
        self.integrations.extend(integrations);
        // For presentation, merge or replace (latest wins)
        if presentation.is_some() {
            self.presentation = presentation;
        }
        self.dtos.extend(dtos);
        // For versioning, merge or replace (latest wins)
        if versioning.is_some() {
            self.versioning = versioning;
        }
        self.traits.extend(traits);
    }
}
