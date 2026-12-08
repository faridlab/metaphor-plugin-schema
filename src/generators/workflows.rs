//! Workflows that run on the engine (`config.executor: engine`): what is generated for them.
//!
//! Per workflow, `src/application/workflows/<name>_workflow.rs` holds
//!
//! - the workflow as data (`<NAME>_SPEC`, JSON in the shape of `backbone_core::workflow::WorkflowSpec`:
//!   steps, outcomes, waits, conditions and templates already compiled and checked);
//! - the trait `<Name>Actions`, one **required** method per bespoke verb and per declared function,
//!   no default body, so the compiler makes the declaration and the code agree. Its implementation
//!   is `<Name>ActionsImpl` in `<name>_workflow.ext.rs` (ADR-0031), built with `Default`; a
//!   workflow whose steps all have an engine meaning gets an empty implementation and needs no file;
//! - `<Name>Workflow`, the `WorkflowDefinition` the engine runs: typed dispatch from a step to the
//!   entity's generated service (create, update, delete, query, fetch), to the state machine's
//!   verb (the same checks as the generated route), or to the `Actions` method.
//!
//! `src/application/workflows/mod.rs` gathers the services the dispatch writes through
//! (`WorkflowServices`), builds the engine (`build_background_tasks`) and creates the outbox and
//! inbox tables of the workflow schema. A migration creates the instance and step tables.
//! A workflow with `executor: hand` generates nothing; the module's builder exposes the engine as
//! `background_tasks()` only when it has an engine workflow.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::PathBuf;

use crate::ast::{Model, ModuleSchema};
use crate::generators::{GenerateError, GeneratedOutput, Generator};
use crate::resolver::ResolvedSchema;
use crate::rules::workflows::{self as wf, Arm, Compiled};
use crate::utils::{to_pascal_case, to_snake_case};

/// The generator of the `Flow` target.
#[derive(Default)]
pub struct WorkflowsGenerator;

impl WorkflowsGenerator {
    /// A new generator.
    pub fn new() -> Self {
        Self
    }
}

impl Generator for WorkflowsGenerator {
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        let mut out = GeneratedOutput::new();
        let s = &schema.schema;
        if !wf::has_engine_workflows(s) {
            return Ok(out);
        }
        for w in wf::engine_workflows(s) {
            let compiled = wf::compile(s, w);
            if !compiled.problems.is_empty() {
                // Validation reports these; nothing is generated for a workflow that cannot run.
                continue;
            }
            let snake = to_snake_case(&w.name);
            out.add_file(
                PathBuf::from(format!("src/application/workflows/{snake}_workflow.rs")),
                workflow_file(s, &w.name, &compiled),
            );
        }
        if let Some(m) = mod_file(s) {
            out.add_file(PathBuf::from("src/application/workflows/mod.rs"), m);
        }
        Ok(out)
    }

    fn name(&self) -> &'static str {
        "workflows"
    }
}

/// The compiled workflows that can run (no problems), by name.
pub fn runnable(schema: &ModuleSchema) -> Vec<(String, Compiled)> {
    wf::engine_workflows(schema)
        .map(|w| (w.name.clone(), wf::compile(schema, w)))
        .filter(|(_, c)| c.problems.is_empty())
        .collect()
}

/// The Postgres schema the engine's tables live in: the schema of the module's models (the most
/// common one), else the module's name.
pub fn workflow_schema(schema: &ModuleSchema) -> String {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for m in &schema.models {
        if let Some(s) = m.schema.as_ref().filter(|s| !s.is_empty()) {
            *counts.entry(s.clone()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(name, n)| (*n, std::cmp::Reverse(name.clone())))
        .map(|(name, _)| name)
        .unwrap_or_else(|| to_snake_case(&schema.name))
}

/// The entities any runnable workflow writes through.
pub fn entities(schema: &ModuleSchema) -> BTreeSet<String> {
    runnable(schema)
        .into_iter()
        .flat_map(|(_, c)| c.entities)
        .collect()
}

/// Whether the module fences its tables by org unit (it declares an `org_fence`, ADR-0028/0029), and so
/// the engine's tables are fenced the same way instead of by company.
pub fn org_fenced(schema: &ModuleSchema) -> bool {
    schema
        .org_fence
        .as_ref()
        .is_some_and(|f| !matches!(f, crate::ast::OrgFence::None))
}

/// The statements of the migration that creates the engine's tables in `schema`: fenced by company, or
/// by org unit when `org_fenced` (the policy then admits the org unit's rows, a trigger fills a NULL
/// unit from the acting one, and the kind guard of every org-scoped table checks the unit names a node).
/// Either way the instance remembers the org unit of the event that started it, so a step run from a
/// delivered event can act under it.
pub fn migration_up(schema: &str, org_fenced: bool) -> String {
    let mut up = String::new();
    writeln!(up, "-- Workflow engine tables for the {schema} schema: an instance per started workflow and its step log,").unwrap();
    if org_fenced {
        writeln!(up, "-- fenced by org unit like every org-scoped table of the module (ADR-0028). The outbox and inbox tables").unwrap();
    } else {
        writeln!(up, "-- fenced by company like every tenant table. The outbox and inbox tables").unwrap();
    }
    writeln!(up, "-- the engine stages events in and dedups resumes with are created by `migrate_outbox`, as for every module").unwrap();
    writeln!(up, "-- that stages events.").unwrap();
    writeln!(up, "-- Generated by metaphor-schema").unwrap();
    writeln!(up).unwrap();
    up.push_str(&TABLES_TEMPLATE.replace("{schema}", schema));
    if org_fenced {
        for table in ["bb_workflow_instances", "bb_workflow_steps"] {
            let qualified = format!("{schema}.{table}");
            let sweep = if table == "bb_workflow_instances" {
                "\n                OR current_setting('app.workflow_sweep', true) = 'on'"
            } else {
                ""
            };
            up.push_str(&format!(
                "DROP POLICY IF EXISTS {table}_org_unit_isolation ON {qualified};\n\
                 CREATE POLICY {table}_org_unit_isolation ON {qualified} FOR ALL\n    \
                 USING      ({ORG_PREDICATE}{sweep})\n    \
                 WITH CHECK ({ORG_PREDICATE});\n\n"
            ));
            up.push_str(&super::sql::org_unit_fill_sql(&qualified).0);
            up.push('\n');
            up.push_str(&super::sql::org_kind_guard_sql(&qualified, false).0);
            up.push('\n');
        }
    } else {
        up.push_str(&COMPANY_POLICIES_TEMPLATE.replace("{schema}", schema));
    }
    up
}

const ORG_PREDICATE: &str = super::sql::ORG_SCOPE_PREDICATE_SQL;

/// The statements that undo [`migration_up`].
pub fn migration_down(schema: &str) -> String {
    format!(
        "-- Down: drop the workflow engine tables of the {schema} schema\n\
         DROP TABLE IF EXISTS {schema}.bb_workflow_steps;\n\
         DROP TABLE IF EXISTS {schema}.bb_workflow_instances;\n"
    )
}

const TABLES_TEMPLATE: &str = r#"CREATE SCHEMA IF NOT EXISTS {schema};

CREATE TABLE IF NOT EXISTS {schema}.bb_workflow_instances (
    id               uuid PRIMARY KEY,
    workflow         text NOT NULL,
    version          int  NOT NULL,
    company_id       uuid NOT NULL,
    org_unit_id      uuid,
    status           text NOT NULL CHECK (status IN ('running', 'waiting', 'completed', 'failed', 'expired', 'compensating', 'compensated', 'cancelled')),
    current_step     text,
    context          jsonb NOT NULL DEFAULT '{}'::jsonb,
    trigger_event_id uuid NOT NULL,
    correlation_id   text,
    deadline_at      timestamptz,
    wait_event       text,
    wait_key         text,
    wait_due_at      timestamptz,
    attempts         int  NOT NULL DEFAULT 0,
    last_error       text,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT uq_bb_workflow_instances_trigger UNIQUE (workflow, trigger_event_id)
);

CREATE INDEX IF NOT EXISTS idx_bb_workflow_instances_due
    ON {schema}.bb_workflow_instances (wait_due_at)
    WHERE status IN ('waiting', 'running') AND wait_due_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_bb_workflow_instances_wait
    ON {schema}.bb_workflow_instances (wait_event, wait_key)
    WHERE status = 'waiting';
CREATE INDEX IF NOT EXISTS idx_bb_workflow_instances_unfinished
    ON {schema}.bb_workflow_instances (status, updated_at)
    WHERE status IN ('running', 'compensating');

CREATE TABLE IF NOT EXISTS {schema}.bb_workflow_steps (
    instance_id uuid NOT NULL REFERENCES {schema}.bb_workflow_instances (id) ON DELETE CASCADE,
    company_id  uuid NOT NULL,
    org_unit_id uuid,
    seq         int  NOT NULL,
    step        text NOT NULL,
    outcome     text NOT NULL,
    error       text,
    started_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (instance_id, seq)
);

ALTER TABLE {schema}.bb_workflow_instances ENABLE ROW LEVEL SECURITY;
ALTER TABLE {schema}.bb_workflow_instances FORCE ROW LEVEL SECURITY;
ALTER TABLE {schema}.bb_workflow_steps ENABLE ROW LEVEL SECURITY;
ALTER TABLE {schema}.bb_workflow_steps FORCE ROW LEVEL SECURITY;

"#;

const COMPANY_POLICIES_TEMPLATE: &str = r#"DROP POLICY IF EXISTS bb_workflow_instances_company_isolation ON {schema}.bb_workflow_instances;
CREATE POLICY bb_workflow_instances_company_isolation ON {schema}.bb_workflow_instances FOR ALL
    USING      (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid
                OR current_setting('app.workflow_sweep', true) = 'on')
    WITH CHECK (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid);
DROP POLICY IF EXISTS bb_workflow_steps_company_isolation ON {schema}.bb_workflow_steps;
CREATE POLICY bb_workflow_steps_company_isolation ON {schema}.bb_workflow_steps FOR ALL
    USING      (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid)
    WITH CHECK (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid);
"#;

/// `src/application/workflows/mod.rs`, or `None` when no workflow can run.
pub fn mod_file(schema: &ModuleSchema) -> Option<String> {
    let flows = runnable(schema);
    if flows.is_empty() {
        return None;
    }
    let entities = entities(schema);
    let mut out = String::new();
    writeln!(
        out,
        "//! Workflows that run on the engine (`config.executor: engine`)."
    )
    .unwrap();
    writeln!(out, "//!").unwrap();
    writeln!(
        out,
        "//! Generated by metaphor-schema. Do not edit manually."
    )
    .unwrap();
    writeln!(out, "//!").unwrap();
    writeln!(out, "//! Each workflow is a generated spec and definition over `backbone_core::workflow`; what the").unwrap();
    writeln!(
        out,
        "//! schema cannot say is a required method of its `Actions` trait, implemented in its"
    )
    .unwrap();
    writeln!(out, "//! `<name>_workflow.ext.rs`. The module's `background_tasks()` hands the engine to the composing").unwrap();
    writeln!(
        out,
        "//! service, which wires the relay's sink and the scheduled sweep."
    )
    .unwrap();
    writeln!(out).unwrap();
    writeln!(out, "use std::sync::Arc;").unwrap();
    writeln!(out).unwrap();
    for (name, _) in &flows {
        writeln!(out, "pub mod {}_workflow;", to_snake_case(name)).unwrap();
    }
    writeln!(out).unwrap();
    for (name, _) in &flows {
        writeln!(out, "pub use {}_workflow::*;", to_snake_case(name)).unwrap();
    }
    writeln!(out).unwrap();
    writeln!(
        out,
        "/// The Postgres schema of the engine's tables and of the events its steps stage."
    )
    .unwrap();
    writeln!(
        out,
        "pub const WORKFLOW_SCHEMA: &str = {:?};",
        workflow_schema(schema)
    )
    .unwrap();
    writeln!(out).unwrap();
    writeln!(out, "/// Create the outbox and inbox tables of [`WORKFLOW_SCHEMA`] (idempotent), where the events a").unwrap();
    writeln!(out, "/// workflow stages are written and its resumes are deduplicated. The composing service runs it at").unwrap();
    writeln!(
        out,
        "/// startup, with a role that may create tables, beside its relay."
    )
    .unwrap();
    writeln!(
        out,
        "pub async fn migrate_outbox(pool: &backbone_orm::PgPool) -> anyhow::Result<()> {{"
    )
    .unwrap();
    writeln!(
        out,
        "    backbone_core::write_hooks::migrate_outbox(pool, WORKFLOW_SCHEMA).await"
    )
    .unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(
        out,
        "/// The generated services the workflows write through."
    )
    .unwrap();
    writeln!(out, "pub struct WorkflowServices {{").unwrap();
    for e in &entities {
        writeln!(
            out,
            "    pub {}: Arc<crate::application::service::{}>,",
            to_snake_case(e),
            wf::service_type(schema, e)
        )
        .unwrap();
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "/// The engine over the module's workflows, as the module hands it to its composing service.").unwrap();
    writeln!(out, "pub fn build_background_tasks(pool: backbone_orm::PgPool, services: WorkflowServices) -> backbone_core::workflow::BackgroundTasks {{").unwrap();
    writeln!(out, "    let services = Arc::new(services);").unwrap();
    writeln!(
        out,
        "    let definitions: Vec<Arc<dyn backbone_core::workflow::WorkflowDefinition>> = vec!["
    )
    .unwrap();
    for (name, _) in &flows {
        let pascal = to_pascal_case(name);
        writeln!(
            out,
            "        Arc::new({pascal}Workflow::new(services.clone(), Arc::new({pascal}ActionsImpl::default()))),"
        )
        .unwrap();
    }
    writeln!(out, "    ];").unwrap();
    writeln!(
        out,
        "    backbone_core::workflow::BackgroundTasks::new(Arc::new(backbone_core::workflow::WorkflowEngine::new(pool, WORKFLOW_SCHEMA, definitions)))"
    )
    .unwrap();
    writeln!(out, "}}").unwrap();
    Some(out)
}

/// `<name>_workflow.rs`.
fn workflow_file(schema: &ModuleSchema, raw_name: &str, c: &Compiled) -> String {
    let name = to_pascal_case(raw_name);
    let snake = to_snake_case(raw_name);
    let upper = snake.to_uppercase();
    let mut out = String::new();
    writeln!(
        out,
        "//! The `{name}` workflow, run by the engine of `backbone_core::workflow`."
    )
    .unwrap();
    writeln!(out, "//!").unwrap();
    writeln!(
        out,
        "//! Generated by metaphor-schema. Do not edit manually."
    )
    .unwrap();
    writeln!(out, "//!").unwrap();
    writeln!(out, "//! `{upper}_SPEC` is the workflow's steps, checked and compiled. `{name}Workflow` performs the").unwrap();
    writeln!(out, "//! steps that need typed code: an entity action goes through the entity's generated service (its").unwrap();
    writeln!(out, "//! guard, hooks, triggers and declared events all apply), a transition through the state machine's").unwrap();
    writeln!(
        out,
        "//! checks, and anything else through `{name}Actions`."
    )
    .unwrap();
    if c.required_methods() == 0 {
        writeln!(out, "//!").unwrap();
        writeln!(out, "//! Every step of `{name}` has a meaning to the engine, so nothing is left for hand code: `{name}ActionsImpl` is empty.").unwrap();
    } else {
        writeln!(out, "//!").unwrap();
        writeln!(out, "//! Implement `{name}Actions` as `{name}ActionsImpl` in `{snake}_workflow.ext.rs`, beside this file; the").unwrap();
        writeln!(
            out,
            "//! module declares it when it exists. The module builds it with `Default`:"
        )
        .unwrap();
        writeln!(out, "//!").unwrap();
        writeln!(out, "//! ```ignore").unwrap();
        writeln!(out, "//! use super::*;").unwrap();
        writeln!(out, "//!").unwrap();
        writeln!(out, "//! #[derive(Default)]").unwrap();
        writeln!(out, "//! pub struct {name}ActionsImpl;").unwrap();
        writeln!(out, "//!").unwrap();
        writeln!(out, "//! #[async_trait]").unwrap();
        writeln!(out, "//! impl {name}Actions for {name}ActionsImpl {{").unwrap();
        for h in &c.hand {
            writeln!(out, "//!     async fn {}(&self, ctx: &WriteCtx, params: &Value, wf: &Value) -> ServiceResult<Value> {{ todo!() }}", h.method).unwrap();
        }
        for f in &c.functions {
            writeln!(out, "//!     async fn {}(&self, ctx: &WriteCtx, args: &[Value]) -> ServiceResult<Value> {{ todo!() }}", wf::function_method(f)).unwrap();
        }
        writeln!(out, "//! }}").unwrap();
        writeln!(out, "//! ```").unwrap();
    }
    writeln!(out).unwrap();
    out.push_str("#[allow(unused_imports, reason = \"a workflow module starts from one import block, and not every workflow uses all of it\")]\n");
    writeln!(out, "use std::collections::HashMap;").unwrap();
    writeln!(out, "use std::sync::{{Arc, OnceLock}};").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "use async_trait::async_trait;").unwrap();
    writeln!(
        out,
        "use backbone_core::service::{{ServiceError, ServiceResult}};"
    )
    .unwrap();
    writeln!(
        out,
        "use backbone_core::workflow::{{Call, WorkflowDefinition, WorkflowSpec}};"
    )
    .unwrap();
    writeln!(out, "use backbone_core::write_hooks::WriteCtx;").unwrap();
    writeln!(out, "use serde_json::Value;").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "use super::WorkflowServices;").unwrap();
    writeln!(out).unwrap();

    let spec = serde_json::to_string_pretty(&c.spec).expect("a spec is JSON");
    assert!(
        !spec.contains("\"####"),
        "a spec holds the raw string terminator"
    );
    writeln!(
        out,
        "/// The workflow as data: `backbone_core::workflow::WorkflowSpec` in JSON."
    )
    .unwrap();
    writeln!(out, "pub const {upper}_SPEC: &str = r####\"{spec}\"####;").unwrap();
    writeln!(out).unwrap();

    writeln!(out, "/// What only Rust can perform for `{name}`: one required method per bespoke verb and per function its").unwrap();
    writeln!(
        out,
        "/// expressions call, no default body, so a missing one is a build error that names it."
    )
    .unwrap();
    writeln!(out, "#[async_trait]").unwrap();
    writeln!(out, "pub trait {name}Actions: Send + Sync {{").unwrap();
    let mut first = true;
    for h in &c.hand {
        if !first {
            writeln!(out).unwrap();
        }
        first = false;
        writeln!(out, "    /// The verb `{}`, called by step{} `{}`. `params` are the step's parameters, rendered;", h.verb, if h.steps.len() > 1 { "s" } else { "" }, h.steps.iter().map(|s| format!("`{}`", s.trim_start_matches("compensate:"))).collect::<Vec<_>>().join(", ")).unwrap();
        writeln!(out, "    /// `wf` is the instance's context. The answer is the step's `result`. A refusal the caller can fix").unwrap();
        writeln!(
            out,
            "    /// (`Validation`, `NotFound`, `Violations`) is not retried; any other error is."
        )
        .unwrap();
        writeln!(out, "    async fn {}(&self, ctx: &WriteCtx, params: &Value, wf: &Value) -> ServiceResult<Value>;", h.method).unwrap();
    }
    for f in &c.functions {
        if !first {
            writeln!(out).unwrap();
        }
        first = false;
        writeln!(
            out,
            "    /// The function `{f}(..)` an expression of the workflow calls."
        )
        .unwrap();
        writeln!(
            out,
            "    async fn {}(&self, ctx: &WriteCtx, args: &[Value]) -> ServiceResult<Value>;",
            wf::function_method(f)
        )
        .unwrap();
    }
    writeln!(out, "}}").unwrap();
    if c.required_methods() == 0 {
        writeln!(out).unwrap();
        writeln!(out, "/// `{name}` needs no hand code.").unwrap();
        writeln!(out, "#[derive(Default)]").unwrap();
        writeln!(out, "pub struct {name}ActionsImpl;").unwrap();
        writeln!(out).unwrap();
        writeln!(out, "#[async_trait]").unwrap();
        writeln!(out, "impl {name}Actions for {name}ActionsImpl {{}}").unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "/// The definition the engine runs.").unwrap();
    writeln!(out, "pub struct {name}Workflow {{").unwrap();
    out.push_str("    #[allow(dead_code, reason = \"only the steps that call a service read this field\")]\n");
    writeln!(out, "    services: Arc<WorkflowServices>,").unwrap();
    out.push_str("    #[allow(dead_code, reason = \"only the steps that call a hand-written action read this field\")]\n");
    writeln!(out, "    actions: Arc<dyn {name}Actions>,").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "impl {name}Workflow {{").unwrap();
    writeln!(out, "    /// A definition writing through `services` and calling `actions` for what the schema cannot say.").unwrap();
    writeln!(out, "    pub fn new(services: Arc<WorkflowServices>, actions: Arc<dyn {name}Actions>) -> Self {{").unwrap();
    writeln!(out, "        Self {{ services, actions }}").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(
        out,
        "fn to_json<T: serde::Serialize>(value: &T) -> ServiceResult<Value> {{"
    )
    .unwrap();
    writeln!(
        out,
        "    serde_json::to_value(value).map_err(|e| ServiceError::Internal(e.to_string()))"
    )
    .unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    out.push_str("#[allow(dead_code, reason = \"only the steps that name a record call this helper\")]\n");
    writeln!(
        out,
        "fn record_id(call: &Call<'_>) -> ServiceResult<String> {{"
    )
    .unwrap();
    writeln!(out, "    call.id.clone().ok_or_else(|| ServiceError::Validation(format!(\"step `{{}}` names no record\", call.step)))").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(
        out,
        "/// The parameters of a step as fields to write: everything but the record's `id`."
    )
    .unwrap();
    out.push_str("#[allow(dead_code, reason = \"only the steps that write fields call this helper\")]\n");
    writeln!(
        out,
        "fn fields_of(params: &Value) -> HashMap<String, Value> {{"
    )
    .unwrap();
    writeln!(out, "    params.as_object().cloned().unwrap_or_default().into_iter().filter(|(k, _)| k != \"id\").collect()").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
    writeln!(
        out,
        "/// The parameters of a `query` or `fetch` as equality filters, a page size and a sort."
    )
    .unwrap();
    out.push_str("#[allow(dead_code, reason = \"only the steps that query records call this helper\")]\n");
    writeln!(
        out,
        "fn filters_of(params: &Value, default_limit: u32) -> (HashMap<String, String>, u32) {{"
    )
    .unwrap();
    writeln!(out, "    let mut filters = HashMap::new();").unwrap();
    writeln!(out, "    let mut limit = default_limit;").unwrap();
    writeln!(
        out,
        "    for (k, v) in params.as_object().into_iter().flatten() {{"
    )
    .unwrap();
    writeln!(out, "        match k.as_str() {{").unwrap();
    writeln!(
        out,
        "            \"_limit\" => limit = v.as_u64().map(|n| n as u32).unwrap_or(default_limit),"
    )
    .unwrap();
    writeln!(out, "            \"_order\" => {{").unwrap();
    writeln!(
        out,
        "                // `created_at DESC` is the filter map's `sort=-created_at`."
    )
    .unwrap();
    writeln!(
        out,
        "                let text = v.as_str().unwrap_or_default();"
    )
    .unwrap();
    writeln!(
        out,
        "                let mut parts = text.split_whitespace();"
    )
    .unwrap();
    writeln!(out, "                if let Some(field) = parts.next() {{").unwrap();
    writeln!(out, "                    let desc = parts.next().is_some_and(|d| d.eq_ignore_ascii_case(\"desc\"));").unwrap();
    writeln!(out, "                    filters.insert(\"sort\".to_string(), format!(\"{{}}{{field}}\", if desc {{ \"-\" }} else {{ \"\" }}));").unwrap();
    writeln!(out, "                }}").unwrap();
    writeln!(out, "            }}").unwrap();
    writeln!(out, "            _ => {{").unwrap();
    writeln!(out, "                let text = match v {{ Value::String(s) => s.clone(), other => other.to_string() }};").unwrap();
    writeln!(out, "                filters.insert(k.clone(), text);").unwrap();
    writeln!(out, "            }}").unwrap();
    writeln!(out, "        }}").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out, "    (filters, limit)").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();

    writeln!(out, "#[async_trait]").unwrap();
    writeln!(out, "impl WorkflowDefinition for {name}Workflow {{").unwrap();
    writeln!(out, "    fn spec(&self) -> &WorkflowSpec {{").unwrap();
    writeln!(
        out,
        "        static SPEC: OnceLock<WorkflowSpec> = OnceLock::new();"
    )
    .unwrap();
    writeln!(
        out,
        "        SPEC.get_or_init(|| WorkflowSpec::from_json({upper}_SPEC))"
    )
    .unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out).unwrap();
    out.push_str("    #[allow(unused_variables, reason = \"a step that reads no write context leaves it unused\")]\n");
    writeln!(
        out,
        "    async fn perform(&self, ctx: &WriteCtx, call: &Call<'_>) -> ServiceResult<Value> {{"
    )
    .unwrap();
    writeln!(out, "        match call.step {{").unwrap();
    for arm in &c.arms {
        out.push_str(&arm_code(schema, arm));
    }
    writeln!(out, "            other => Err(ServiceError::Internal(format!(\"step `{{other}}` has no action in {name}\"))),").unwrap();
    writeln!(out, "        }}").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out).unwrap();
    out.push_str("    #[allow(unused_variables, reason = \"a workflow with no functions leaves these arguments unused\")]\n");
    writeln!(out, "    async fn function(&self, ctx: &WriteCtx, name: &str, args: &[Value]) -> ServiceResult<Value> {{").unwrap();
    writeln!(out, "        match name {{").unwrap();
    for f in &c.functions {
        writeln!(
            out,
            "            {f:?} => self.actions.{}(ctx, args).await,",
            wf::function_method(f)
        )
        .unwrap();
    }
    writeln!(out, "            other => Err(ServiceError::Internal(format!(\"function `{{other}}` is not declared by {name}\"))),").unwrap();
    writeln!(out, "        }}").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out, "}}").unwrap();
    out
}

fn model<'a>(schema: &'a ModuleSchema, name: &str) -> Option<&'a Model> {
    schema.models.iter().find(|m| m.name == name)
}

fn arm_code(schema: &ModuleSchema, arm: &Arm) -> String {
    let mut out = String::new();
    let step = arm.step();
    let sf = |e: &str| format!("self.services.{}", to_snake_case(e));
    match arm {
        Arm::Create { entity, .. } => {
            writeln!(out, "            {step:?} => {{").unwrap();
            writeln!(out, "                let dto: crate::presentation::dto::Create{entity}Dto = serde_json::from_value(call.params.clone())").unwrap();
            writeln!(out, "                    .map_err(|e| ServiceError::Validation(format!(\"step `{{}}`: the parameters do not make a Create{entity}Dto: {{e}}\", call.step)))?;").unwrap();
            writeln!(
                out,
                "                let saved = {}.create(dto).await?;",
                sf(entity)
            )
            .unwrap();
            writeln!(out, "                to_json(&saved)").unwrap();
            writeln!(out, "            }}").unwrap();
        }
        Arm::Update { entity, .. } => {
            writeln!(out, "            {step:?} => {{").unwrap();
            writeln!(out, "                let id = record_id(call)?;").unwrap();
            writeln!(
                out,
                "                match {}.partial_update(&id, fields_of(call.params)).await? {{",
                sf(entity)
            )
            .unwrap();
            writeln!(out, "                    Some(saved) => to_json(&saved),").unwrap();
            writeln!(
                out,
                "                    None => Err(ServiceError::NotFound),"
            )
            .unwrap();
            writeln!(out, "                }}").unwrap();
            writeln!(out, "            }}").unwrap();
        }
        Arm::Delete { entity, .. } => {
            writeln!(out, "            {step:?} => {{").unwrap();
            writeln!(out, "                let id = record_id(call)?;").unwrap();
            writeln!(
                out,
                "                if {}.soft_delete(&id).await? {{",
                sf(entity)
            )
            .unwrap();
            writeln!(
                out,
                "                    Ok(serde_json::json!({{ \"deleted\": true, \"id\": id }}))"
            )
            .unwrap();
            writeln!(out, "                }} else {{").unwrap();
            writeln!(out, "                    Err(ServiceError::NotFound)").unwrap();
            writeln!(out, "                }}").unwrap();
            writeln!(out, "            }}").unwrap();
        }
        Arm::FindById { entity, .. } => {
            writeln!(out, "            {step:?} => {{").unwrap();
            writeln!(out, "                let id = record_id(call)?;").unwrap();
            writeln!(
                out,
                "                match {}.get_by_id(&id).await? {{",
                sf(entity)
            )
            .unwrap();
            writeln!(out, "                    Some(found) => to_json(&found),").unwrap();
            writeln!(
                out,
                "                    None => Err(ServiceError::NotFound),"
            )
            .unwrap();
            writeln!(out, "                }}").unwrap();
            writeln!(out, "            }}").unwrap();
        }
        Arm::Query { entity, many, .. } => {
            writeln!(out, "            {step:?} => {{").unwrap();
            writeln!(
                out,
                "                let (filters, limit) = filters_of(call.params, {});",
                if *many { 100 } else { 1 }
            )
            .unwrap();
            writeln!(
                out,
                "                let (rows, _) = {}.list(1, limit, filters).await?;",
                sf(entity)
            )
            .unwrap();
            if *many {
                writeln!(
                    out,
                    "                if rows.is_empty() {{ return Err(ServiceError::NotFound); }}"
                )
                .unwrap();
                writeln!(out, "                to_json(&rows)").unwrap();
            } else {
                writeln!(out, "                match rows.into_iter().next() {{").unwrap();
                writeln!(out, "                    Some(found) => to_json(&found),").unwrap();
                writeln!(
                    out,
                    "                    None => Err(ServiceError::NotFound),"
                )
                .unwrap();
                writeln!(out, "                }}").unwrap();
            }
            writeln!(out, "            }}").unwrap();
        }
        Arm::Hand { method, .. } => {
            writeln!(out, "            {step:?} => self.actions.{method}(ctx, call.params, call.context).await,").unwrap();
        }
        Arm::Transition { entity, verb, .. } => {
            out.push_str(&transition_code(schema, entity, verb, step));
        }
    }
    out
}

/// A transition: the checks the generated route makes (the machine allows the verb from the current
/// state, the verb's compiled guards hold), then the write as the verb.
fn transition_code(schema: &ModuleSchema, entity: &str, verb: &str, step: &str) -> String {
    let mut out = String::new();
    let (Some(m), Some((field, to, prefix))) = (
        model(schema, entity),
        wf::transition_target(schema, entity, verb),
    ) else {
        writeln!(out, "            {step:?} => Err(ServiceError::Internal(\"`{entity}` has no transition `{verb}`\".into())),").unwrap();
        return out;
    };
    let hook = schema.hook_for(entity).filter(|h| h.state_machine.is_some());
    let nullable = hook
        .and_then(|h| h.state_machine.as_ref())
        .is_some_and(|sm| sm.is_nullable());
    let svc = format!("self.services.{}", to_snake_case(entity));
    let pascal = to_pascal_case(verb);
    writeln!(out, "            {step:?} => {{").unwrap();
    writeln!(out, "                let id = record_id(call)?;").unwrap();
    writeln!(
        out,
        "                let entity = {svc}.get_by_id(&id).await?.ok_or(ServiceError::NotFound)?;"
    )
    .unwrap();
    if nullable {
        writeln!(out, "                let current: Option<crate::domain::state_machine::{prefix}State> = match &entity.{field} {{").unwrap();
        writeln!(out, "                    Some(v) => Some(v.to_string().parse().map_err(|_| ServiceError::Validation(\"the stored state is not a state of this machine\".into()))?),").unwrap();
        writeln!(out, "                    None => None,").unwrap();
        writeln!(out, "                }};").unwrap();
        writeln!(out, "                let sm = crate::domain::state_machine::{prefix}StateMachine::from_opt_state(current);").unwrap();
    } else {
        writeln!(out, "                let current: crate::domain::state_machine::{prefix}State = entity.{field}.to_string().parse()").unwrap();
        writeln!(out, "                    .map_err(|_| ServiceError::Validation(\"the stored state is not a state of this machine\".into()))?;").unwrap();
        writeln!(out, "                let sm = crate::domain::state_machine::{prefix}StateMachine::from_state(current);").unwrap();
    }
    let to_param = match &to {
        Some(label) => format!("{label:?}"),
        None => "null".to_string(),
    };
    writeln!(out, "                if !sm.can_transition(crate::domain::state_machine::{prefix}Transition::{pascal}) {{").unwrap();
    writeln!(out, "                    return Err(ServiceError::Violations(vec![backbone_core::Violation::new({field:?}, \"transition_not_allowed\", {:?})", format!("{verb} is not allowed from the current state")).unwrap();
    writeln!(
        out,
        "                        .with_param(\"transition\", {verb:?})"
    )
    .unwrap();
    writeln!(out, "                        .with_param(\"from\", serde_json::to_value(&entity.{field}).unwrap_or_default())").unwrap();
    if to.is_some() {
        writeln!(
            out,
            "                        .with_param(\"to\", {to_param})]));"
        )
        .unwrap();
    } else {
        writeln!(
            out,
            "                        .with_param(\"to\", serde_json::Value::Null)]));"
        )
        .unwrap();
    }
    writeln!(out, "                }}").unwrap();
    let guards = crate::rules::compile::transition_guards(schema, m, verb);
    let compiled: Vec<_> = guards
        .iter()
        .filter_map(|g| g.rust.as_ref().ok().map(|r| (g, r)))
        .collect();
    if !compiled.is_empty() {
        writeln!(out, "                {{").unwrap();
        writeln!(out, "                    use backbone_core::row_rule as r;").unwrap();
        writeln!(
            out,
            "                    let row = &serde_json::to_value(&entity).unwrap_or_default();"
        )
        .unwrap();
        writeln!(out, "                    let state = row.get({field:?}).and_then(|v| v.as_str()).unwrap_or_default();").unwrap();
        for (g, rust) in compiled {
            let applies = if g.from.is_empty() || g.from.iter().any(|f| f == "*") {
                "true".to_string()
            } else {
                let states: Vec<String> = g
                    .from
                    .iter()
                    .map(|f| format!("{:?}", to_snake_case(&to_pascal_case(f))))
                    .collect();
                format!("[{}].contains(&state)", states.join(", "))
            };
            let text = g.text.replace('\n', " ");
            writeln!(out, "                    // Guard: {text}").unwrap();
            writeln!(
                out,
                "                    if {applies} && !r::holds(&{rust}) {{"
            )
            .unwrap();
            writeln!(out, "                        return Err(ServiceError::Violations(vec![backbone_core::Violation::new({field:?}, \"transition_guard_failed\", {:?})", format!("The {verb} transition's guard does not hold: {text}")).unwrap();
            writeln!(
                out,
                "                            .with_param(\"transition\", {verb:?})"
            )
            .unwrap();
            writeln!(
                out,
                "                            .with_param(\"guard\", {text:?})]));"
            )
            .unwrap();
            writeln!(out, "                    }}").unwrap();
        }
        writeln!(out, "                }}").unwrap();
    }
    writeln!(
        out,
        "                let mut fields = fields_of(call.params);"
    )
    .unwrap();
    if to.is_some() {
        writeln!(out, "                fields.insert({field:?}.to_string(), Value::String({to_param}.to_string()));").unwrap();
    } else {
        writeln!(
            out,
            "                fields.insert({field:?}.to_string(), Value::Null);"
        )
        .unwrap();
    }
    writeln!(out, "                match backbone_core::write_guard::as_transition({verb:?}, {svc}.partial_update(&id, fields)).await? {{").unwrap();
    writeln!(out, "                    Some(moved) => to_json(&moved),").unwrap();
    writeln!(
        out,
        "                    None => Err(ServiceError::NotFound),"
    )
    .unwrap();
    writeln!(out, "                }}").unwrap();
    writeln!(out, "            }}").unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::workflows::test_support::{schema_with, BASE};

    fn engine_schema() -> ModuleSchema {
        let mut s = schema_with(BASE);
        s.generators_config = Some(crate::parser::yaml_parser::GeneratorsConfig {
            extensions: Some(true),
            ..Default::default()
        });
        s
    }

    fn generated(s: &ModuleSchema) -> GeneratedOutput {
        let resolved = ResolvedSchema { schema: s.clone() };
        WorkflowsGenerator::new().generate(&resolved).unwrap()
    }

    fn file<'a>(out: &'a GeneratedOutput, path: &str) -> &'a str {
        out.files
            .get(&PathBuf::from(path))
            .unwrap_or_else(|| panic!("{path} not generated: {:?}", out.files.keys()))
            .as_str()
    }

    #[test]
    fn every_allow_a_workflow_file_emits_says_why() {
        let out = generated(&engine_schema());
        let mut seen = 0;
        for (path, text) in &out.files {
            for line in text.lines().filter(|l| l.contains("allow(")) {
                seen += 1;
                assert!(line.contains("reason = "), "{}: an allow without a reason: {line}", path.display());
            }
        }
        assert!(seen > 0, "the workflow files carry allows to check");
    }

    #[test]
    fn a_workflow_on_the_engine_generates_its_spec_trait_definition_and_module() {
        let out = generated(&engine_schema());
        let f = file(&out, "src/application/workflows/escalation_workflow.rs");
        // The spec is data in the shape the framework reads.
        assert!(
            f.contains("pub const ESCALATION_SPEC: &str = r####\""),
            "{f}"
        );
        assert!(f.contains("\"trigger_event\": \"TicketRaised\""));
        // A bespoke verb is a required method with no default body.
        assert!(f.contains("pub trait EscalationActions: Send + Sync {"));
        assert!(f.contains("    async fn notify_on_call(&self, ctx: &WriteCtx, params: &Value, wf: &Value) -> ServiceResult<Value>;"), "{f}");
        assert!(
            !f.lines().any(|l| l == "pub struct EscalationActionsImpl;"),
            "a workflow with hand verbs leaves the implementation to its extension file"
        );
        // The dispatch writes through the entity's generated service, and a transition makes the route's checks.
        assert!(f.contains("\"note\" => {"));
        assert!(f.contains("let dto: crate::presentation::dto::CreateAccountDto = serde_json::from_value(call.params.clone())"));
        assert!(f.contains("self.services.account.create(dto)"));
        assert!(f.contains("\"close\" => {"));
        assert!(
            f.contains("crate::domain::state_machine::TicketStateMachine::from_state(current)"),
            "{f}"
        );
        assert!(
            f.contains("sm.can_transition(crate::domain::state_machine::TicketTransition::Close)")
        );
        assert!(f.contains("backbone_core::write_guard::as_transition(\"close\", self.services.ticket.partial_update(&id, fields))"));
        assert!(f.contains(
            "\"page\" => self.actions.notify_on_call(ctx, call.params, call.context).await,"
        ));
        // The module gathers the services, builds the engine, and creates the event tables.
        let m = file(&out, "src/application/workflows/mod.rs");
        assert!(m.contains("pub mod escalation_workflow;"));
        assert!(
            m.contains("pub const WORKFLOW_SCHEMA: &str = \"hr\";"),
            "{m}"
        );
        assert!(m.contains("pub account: Arc<crate::application::service::AccountService>,"));
        assert!(m.contains("pub ticket: Arc<crate::application::service::TicketService>,"));
        assert!(m.contains("Arc::new(EscalationWorkflow::new(services.clone(), Arc::new(EscalationActionsImpl::default()))),"));
        assert!(m.contains("pub async fn migrate_outbox("));
    }

    #[test]
    fn a_workflow_whose_steps_all_have_an_engine_meaning_gets_an_empty_implementation() {
        let yaml = r#"
name: Quiet
trigger: { event: Ping, extract: { id: "event.id" } }
config: { executor: engine }
steps:
  - name: log
    type: action
    action: audit_log
    params: { action: pinged }
    on_success: { next: done }
  - name: done
    type: terminal
    status: completed
"#;
        let mut s = schema_with(yaml);
        s.generators_config = Some(crate::parser::yaml_parser::GeneratorsConfig {
            extensions: Some(true),
            ..Default::default()
        });
        let out = generated(&s);
        let f = file(&out, "src/application/workflows/quiet_workflow.rs");
        assert!(f.contains("pub struct QuietActionsImpl;"), "{f}");
        assert!(f.contains("impl QuietActions for QuietActionsImpl {}"));
        assert!(f.contains("nothing is left for hand code"));
    }

    #[test]
    fn nothing_is_generated_for_a_hand_workflow_or_one_that_cannot_run() {
        let hand = schema_with(&BASE.replace("executor: engine", "executor: hand"));
        assert!(generated(&hand).files.is_empty());
        let broken = schema_with(&BASE.replace("entity: Account", "entity: Stranger"));
        assert!(
            generated(&broken).files.is_empty(),
            "validation reports it; nothing half-generated is written"
        );
    }

    #[test]
    fn the_migration_creates_the_tables_fenced_by_company_with_a_sweep_that_can_only_read() {
        let up = migration_up("hr", false);
        for needle in [
            "CREATE TABLE IF NOT EXISTS hr.bb_workflow_instances",
            "CREATE TABLE IF NOT EXISTS hr.bb_workflow_steps",
            "CONSTRAINT uq_bb_workflow_instances_trigger UNIQUE (workflow, trigger_event_id)",
            "FORCE ROW LEVEL SECURITY",
            "OR current_setting('app.workflow_sweep', true) = 'on')\n    WITH CHECK (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid);",
        ] {
            assert!(up.contains(needle), "{needle}");
        }
        assert!(migration_down("hr").contains("DROP TABLE IF EXISTS hr.bb_workflow_instances;"));
        assert!(up.contains("org_unit_id      uuid,"), "the instance remembers the org unit of its event");
        assert!(!up.contains("org_unit_isolation"), "a module with no org fence gets the company fence only");
    }

    #[test]
    fn a_module_with_an_org_fence_gets_the_workflow_tables_fenced_by_org_unit() {
        let up = migration_up("hr", true);
        for needle in [
            "CREATE POLICY bb_workflow_instances_org_unit_isolation ON hr.bb_workflow_instances FOR ALL",
            "CREATE POLICY bb_workflow_steps_org_unit_isolation ON hr.bb_workflow_steps FOR ALL",
            "org_unit_id = ANY(string_to_array(current_setting('app.scope_unit_ids', true), ',')::uuid[])\n                OR current_setting('app.workflow_sweep', true) = 'on')",
            "CREATE TRIGGER bb_workflow_instances_org_unit_fill",
            "CREATE TRIGGER bb_workflow_steps_org_unit_kind_guard",
            "FORCE ROW LEVEL SECURITY",
        ] {
            assert!(up.contains(needle), "{needle}\n{up}");
        }
        assert!(!up.contains("company_isolation"), "the company policy is not created beside the org one");
        // The sweep clause is only in the USING half: the check clause stays the unit.
        assert_eq!(up.matches("app.workflow_sweep").count(), 1);
        assert_eq!(workflow_schema(&engine_schema()), "hr");
    }

    #[test]
    fn the_migration_and_the_sql_generator_emit_it_only_for_an_engine_module() {
        use crate::generators::SqlGenerator;
        let engine = engine_schema();
        let names = |s: &ModuleSchema| -> Vec<String> {
            SqlGenerator::new()
                .generate(&ResolvedSchema { schema: s.clone() })
                .unwrap()
                .files
                .keys()
                .map(|p| p.to_string_lossy().to_string())
                .collect()
        };
        assert!(
            names(&engine)
                .iter()
                .any(|n| n.ends_with("_create_workflow_tables.up.sql")),
            "{:?}",
            names(&engine)
        );
        assert!(names(&engine)
            .iter()
            .any(|n| n.ends_with("_create_workflow_tables.down.sql")));
        let hand = schema_with(&BASE.replace("executor: engine", "executor: hand"));
        assert!(
            !names(&hand).iter().any(|n| n.contains("workflow")),
            "a module with no engine workflow gets no migration"
        );
    }

    #[test]
    fn a_module_that_declares_an_org_fence_gets_the_org_fenced_workflow_migration() {
        use crate::generators::SqlGenerator;
        let mut s = engine_schema();
        s.org_fence = Some(crate::ast::OrgFence::Strict);
        let out = SqlGenerator::new().generate(&ResolvedSchema { schema: s }).unwrap();
        let (_, up) = out
            .files
            .iter()
            .find(|(p, _)| p.to_string_lossy().ends_with("_create_workflow_tables.up.sql"))
            .expect("the workflow migration is generated");
        assert!(up.contains("bb_workflow_instances_org_unit_isolation") && !up.contains("company_isolation"), "{up}");
    }

    #[test]
    fn the_module_hands_over_the_engine_only_when_it_has_one() {
        use crate::generators::ModuleGenerator;
        let build = |s: &ModuleSchema| -> String {
            let out = ModuleGenerator::new()
                .generate(&ResolvedSchema { schema: s.clone() })
                .unwrap();
            let lib = out.files.get(&PathBuf::from("src/lib.rs")).unwrap().clone();
            let app = out
                .files
                .get(&PathBuf::from("src/application/mod.rs"))
                .unwrap()
                .clone();
            format!("{lib}\n----\n{app}")
        };
        let engine = build(&engine_schema());
        assert!(
            engine.contains(
                "pub fn background_tasks(&self) -> &backbone_core::workflow::BackgroundTasks"
            ),
            "{engine}"
        );
        assert!(engine.contains(
            "let workflow_tasks = crate::application::workflows::build_background_tasks("
        ));
        assert!(engine.contains("account: account_service.clone(),"));
        assert!(engine.contains("ticket: ticket_service.clone(),"));
        assert!(engine.contains("pub mod workflows;"));
        let hand = build(&schema_with(
            &BASE.replace("executor: engine", "executor: hand"),
        ));
        for gone in ["background_tasks", "workflow_tasks", "pub mod workflows;"] {
            assert!(
                !hand.contains(gone),
                "a module without an engine workflow mentions no `{gone}`"
            );
        }
    }
}
