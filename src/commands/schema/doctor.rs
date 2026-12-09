//! `metaphor schema doctor` — find drift between hand-written aggregator
//! files and the current generator output.
//!
//! Why this exists: consumers often keep hand-written composition files
//! (e.g. `bersihir_core.rs`, `bersihir_module.rs`) that explicitly list
//! `create_<model>_routes(...)` for every model with a handler. When a
//! model later toggles `config.generators.disabled: [handler, ...]` (or a
//! new model is added without handler), the generated handler vanishes
//! but those hand-written imports stay — and `cargo check` only surfaces
//! the breakage at the very end of a regen cycle.
//!
//! The doctor runs the same gating logic the generator does, then scans
//! each `user_owned` `.rs` file in `metaphor.codegen.yaml` for symbols
//! that reference handlers the schema says aren't being emitted. Output
//! is actionable: file + line + suggested remediation.
//!
//! Pure read-only — never writes.
//!
//! Exit codes:
//!   0  — no drift
//!   1  — drift found (the report is printed to stdout)
//!   2  — schema load/parse failure

use anyhow::{Context, Result};
use colored::Colorize;
use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::generators::{model_skips_target, GenerationTarget};
use crate::resolver::resolve_schema;

use super::discovery::{find_module_schema_path, find_schema_files};
use super::module_loader::build_module_schema;

/// The subset of `metaphor.codegen.yaml` both `doctor` and `undeclared` care
/// about: the hand-written files the generator promises never to touch.
#[derive(Debug, Default, Deserialize)]
pub(super) struct CodegenManifest {
    #[serde(default)]
    pub(super) user_owned: Vec<String>,
}

pub(super) fn execute_doctor(module: &str) -> Result<()> {
    println!("{} module: {}", "Doctor".green().bold(), module.cyan());

    let schema_path = find_module_schema_path(module)?;
    let schema_files = find_schema_files(&schema_path)?;

    if schema_files.is_empty() {
        println!("{}", "  No schema files found".yellow());
        return Ok(());
    }

    let (module_schema, parse_errors) = build_module_schema(module, &schema_files)?;
    if !parse_errors.is_empty() {
        for e in &parse_errors {
            eprintln!("  {} {}", "Parse error:".red().bold(), e);
        }
        anyhow::bail!("schema failed to parse — fix YAML errors before running doctor");
    }
    let resolved = resolve_schema(&module_schema).map_err(|errs| {
        let joined = errs
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n  ");
        anyhow::anyhow!("schema validation failed:\n  {}", joined)
    })?;

    // The consumer root is the parent of `schema/` (the model-yaml dir).
    // `find_module_schema_path` returns either `<root>/schema/models/` or
    // `<root>` depending on layout; walk up until we find `metaphor.codegen.yaml`
    // or hit the workspace root.
    let consumer_root = locate_consumer_root(&schema_path).unwrap_or_else(|| schema_path.clone());

    let manifest_path = consumer_root.join("metaphor.codegen.yaml");
    let manifest: CodegenManifest = if manifest_path.exists() {
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read {}", manifest_path.display()))?;
        serde_yaml::from_str(&raw).with_context(|| format!("parse {}", manifest_path.display()))?
    } else {
        CodegenManifest::default()
    };

    // Compile the user_owned globs so each finding can be tagged as "in a
    // hand-written file (your job)" vs "in a generator-emitted file (will
    // self-heal on next regen, but breaks `cargo check` right now)". This
    // makes the report actionable instead of just noisy.
    let user_owned_globs = compile_globs(&manifest.user_owned)?;

    // Build the forbidden-names map: for every model whose Handler is
    // disabled, enumerate the exact symbol names that the handler/auth/
    // state-machine generators would have emitted. Anything matching one of
    // these names in a hand-written or stale generator file is drift.
    //
    // This is the inverse of the "extract-then-classify" approach — there
    // are many `create_<thing>_routes` forms in the codebase (transition,
    // protected, stateless, ...) and only some of them are model-scoped, so
    // searching for known-bad names is strictly less noisy than parsing
    // every reference and trying to filter.
    let forbidden = forbidden_route_names(&resolved.schema.models);

    // Compile a single regex with alternation over the forbidden names.
    // Cheap to search per line; avoids re-scanning every line for every name.
    let route_re = if forbidden.is_empty() {
        None
    } else {
        let alternation = forbidden
            .keys()
            .map(|k| regex::escape(k))
            .collect::<Vec<_>>()
            .join("|");
        Some(
            Regex::new(&format!(r"\b({})\b", alternation))
                .context("compile forbidden-names regex")?,
        )
    };

    let mut findings: Vec<Finding> = Vec::new();
    let mut audited_files = 0usize;

    // Walk every .rs file under src/ and tests/. Catches both files declared
    // in user_owned and ones a developer hand-edited without declaring them
    // (a recurring pain — they look generated, until the user touches them).
    if let Some(re) = route_re.as_ref() {
        let scan_roots = ["src", "tests"];
        for root_name in &scan_roots {
            let root = consumer_root.join(root_name);
            if !root.exists() {
                continue;
            }
            for entry in WalkDir::new(&root)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                let path = entry.path();
                if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                audited_files += 1;
                let rel = path.strip_prefix(&consumer_root).unwrap_or(path);
                let content = match fs::read_to_string(path) {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                let is_user_owned = user_owned_globs.is_match(rel);
                for (lineno, line) in content.lines().enumerate() {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("//") {
                        continue;
                    }
                    for cap in re.captures_iter(line) {
                        let name = &cap[1];
                        let model = forbidden.get(name).cloned().unwrap_or_default();
                        findings.push(Finding {
                            file: rel.display().to_string(),
                            line: lineno + 1,
                            snippet: line.trim_end().to_string(),
                            model,
                            reason: DriftReason::HandlerDisabled,
                            owned_by_user: is_user_owned,
                        });
                    }
                }
            }
        }
    }

    println!("  audited {} .rs file(s)", audited_files);

    // Where each service-only rule is walked past; the ratchet below counts them.
    for (rule, past) in crate::rules::writers::bypassable_rules(&module_schema, &consumer_root) {
        println!(
            "  {} {rule} is held only by the service, and raw SQL writes its table at {}",
            "!".yellow().bold(),
            past.join(", ")
        );
    }

    // The rule ratchet: what the hook files leave unenforced may only go down.
    let ratchet = rule_ratchet(&module_schema, &consumer_root)?;
    for r in &ratchet {
        println!("  {} {r}", "✗".red().bold());
    }
    if !ratchet.is_empty() && findings.is_empty() {
        anyhow::bail!(
            "the rule ratchet failed ({} problem(s)); enforce the rule, or accept the numbers with `metaphor schema rules . --update-baseline`",
            ratchet.len()
        );
    }

    // Declarations nothing generated runs (hook events, workflows): advisory, never a gate.
    for warning in crate::resolver::validator::declaration_only_warnings(&module_schema) {
        println!("  {} {warning}", "!".yellow().bold());
    }
    // Declared events no hand-written source names: advisory, never a gate.
    let staged: std::collections::BTreeSet<String> = module_schema
        .rule_register
        .events
        .iter()
        .filter(|e| e.status() == crate::rules::events::EventStatus::Staged)
        .map(|e| e.name.clone())
        .chain(crate::generators::triggers::emitted_events(&module_schema).into_keys())
        .collect();
    for warning in super::events_check::unpublished_events(&consumer_root, &staged) {
        println!("  {} {warning}", "!".yellow().bold());
    }
    // Declared event keys nothing enforces, and payload fields of no known type: advisory.
    for event in &module_schema.rule_register.events {
        if !event.not_enforced.is_empty() {
            println!(
                "  {} {}: event `{}` declares {}: kept as documentation, not enforced",
                "!".yellow().bold(),
                event.source,
                event.name,
                event.not_enforced.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ")
            );
        }
    }
    for warning in crate::generators::declared_events::untyped_payload_fields(&module_schema) {
        println!("  {} {warning}", "!".yellow().bold());
    }
    // A service of a model with staged events, built without its write hooks: a gate, since the
    // events it declares are then never sent.
    let hooked: std::collections::BTreeSet<String> = module_schema
        .models
        .iter()
        .filter(|m| crate::generators::declared_events::model_has_write_hooks(&module_schema, m))
        .map(|m| m.name.clone())
        .collect();
    let unhooked = super::events_check::services_built_without_write_hooks(&consumer_root, &hooked);
    for line in &unhooked {
        println!("  {} {line}", "✗".red().bold());
    }
    if !unhooked.is_empty() && findings.is_empty() {
        anyhow::bail!("{} service(s) with staged events are built without their write hooks", unhooked.len());
    }
    // Declared fields no migration gives a column: advisory, never a gate.
    for warning in super::events_check::fields_without_columns(&module_schema, &consumer_root) {
        println!("  {} {warning}", "!".yellow().bold());
    }
    // A crate-wide decimal serialization switch changes every module's wire shape: a gate.
    let switches = super::events_check::global_decimal_switches(&consumer_root);
    for warning in &switches {
        println!("  {} {warning}", "✗".red().bold());
    }
    if !switches.is_empty() {
        anyhow::bail!("{} crate-wide decimal serialization switch(es)", switches.len());
    }
    // A route in the other axum version's parameter syntax never matches, or panics at startup.
    let routes = super::events_check::route_param_syntax(&consumer_root);
    for r in &routes {
        println!("  {} {r}", "✗".red().bold());
    }
    if !routes.is_empty() && findings.is_empty() {
        anyhow::bail!("{} route(s) name their parameters in the wrong axum syntax", routes.len());
    }

    // Permissions: what the schema declares, and where hand-written code lets a request reach a
    // handler with no check. Nothing is allowed by default in either mode.
    let permission_failures = permission_report(&module_schema, &consumer_root);
    if !permission_failures.is_empty() && findings.is_empty() {
        anyhow::bail!("{} permission problem(s)", permission_failures.len());
    }

    // Hook triggers: what hand code owes the generated trait, and what it must not call inside a
    // transaction.
    let trigger_failures = trigger_report(&module_schema, &consumer_root);
    if !trigger_failures.is_empty() && findings.is_empty() {
        anyhow::bail!("{} trigger problem(s)", trigger_failures.len());
    }

    // Workflows: what hand code owes the generated Actions traits, and the saga functions a
    // workflow says carry it out.
    let workflow_failures = workflow_report(&module_schema, &consumer_root);
    if !workflow_failures.is_empty() && findings.is_empty() {
        anyhow::bail!("{} workflow problem(s)", workflow_failures.len());
    }

    // A raw write of a literal an enum column's type lacks fails at run time: a gate.
    let literals = crate::rules::writers::enum_literal_mismatches(&module_schema, &consumer_root);
    for l in &literals {
        println!("  {} {l}", "✗".red().bold());
    }
    if !literals.is_empty() && findings.is_empty() {
        anyhow::bail!("{} raw SQL write(s) use a value their enum column does not have", literals.len());
    }

    // An index whose module name and schema disagree: advisory, since routes and generated
    // clients both mount under the schema, but anything built on the module name misses them.
    if let Some(warning) = index_name_mismatch(&schema_path) {
        println!("  {} {warning}", "!".yellow().bold());
    }

    // Writes that bind an optional acting unit and lean on the fill trigger: advisory.
    for warning in super::events_check::optional_unit_binds(&consumer_root) {
        println!("  {} {warning}", "!".yellow().bold());
    }

    // Generated services built without their guard: a gate when the entity has one, since its
    // rules then check nothing on that service's writes; advisory otherwise.
    let unguarded = super::events_check::services_built_by_hand(&consumer_root);
    for (line, guarded) in &unguarded {
        if *guarded {
            println!("  {} {line}", "✗".red().bold());
        } else {
            println!("  {} {line}", "!".yellow().bold());
        }
    }
    let bypassed = unguarded.iter().filter(|(_, g)| *g).count();
    if bypassed > 0 && findings.is_empty() {
        anyhow::bail!("{bypassed} service(s) with a generated guard are built without it");
    }

    // A module on the extension layout keeps no hand code in a generated file (ADR-0031):
    // every generated `src/**/*.rs` file must equal what a generation writes now.
    let (edited, missing, unattached) = generated_file_drift(module)?;
    for guard in &unattached {
        println!(
            "  {} the hand-owned src/lib.rs never attaches {guard}: the entity's declared rules check nothing",
            "✗".red().bold()
        );
    }
    if !unattached.is_empty() && findings.is_empty() {
        anyhow::bail!("{} generated rule guard(s) are not attached to their service", unattached.len());
    }
    for rel in &edited {
        println!(
            "  {} {} differs from the generator's output: move the hand code into an extension file, or regenerate if the schema changed",
            "✗".red().bold(),
            rel
        );
    }
    for rel in &missing {
        println!(
            "  {} {} is generated and missing on disk: the next regeneration brings it back; regenerate, or declare it user_owned if it was removed on purpose",
            "✗".red().bold(),
            rel
        );
    }
    if !(edited.is_empty() && missing.is_empty()) && findings.is_empty() {
        anyhow::bail!(
            "{} generated file(s) differ from the generator's output, {} missing",
            edited.len(),
            missing.len()
        );
    }

    if findings.is_empty() {
        println!("  {} no drift detected", "✓".green().bold());
        return Ok(());
    }

    println!();
    println!(
        "{} {} reference(s) to handlers that won't be generated:",
        "Drift:".red().bold(),
        findings.len()
    );
    for f in &findings {
        let owner_tag = if f.owned_by_user {
            "user-owned".bold()
        } else {
            "generator-managed (re-emit will overwrite)".dimmed()
        };
        println!("  {}:{} [{}]", f.file.bold(), f.line, owner_tag);
        println!("    {}", f.snippet.dimmed());
        println!("    → model `{}` opts out of handler generation", f.model);
    }

    let user_owned_drift = findings.iter().filter(|f| f.owned_by_user).count();
    let unowned_drift = findings.len() - user_owned_drift;
    println!();
    if user_owned_drift > 0 {
        println!(
            "{} {} reference(s) in user-owned files — delete the imports and `.merge(...)` calls above.",
            "Fix (you):".cyan().bold(),
            user_owned_drift,
        );
    }
    if unowned_drift > 0 {
        println!(
            "{} {} reference(s) in generator-managed files — likely stale from a pre-fix regen. \
             Run `metaphor schema generate -f` to refresh.",
            "Fix (regen):".cyan().bold(),
            unowned_drift,
        );
    }

    anyhow::bail!("found {} drift reference(s)", findings.len())
}

/// Print the trigger section of the report and return the failures (each already printed).
fn trigger_report(schema: &crate::ast::ModuleSchema, root: &Path) -> Vec<String> {
    let register = &schema.rule_register;
    if register.triggers.is_empty() {
        return Vec::new();
    }
    if !crate::generators::triggers::active(schema) {
        println!(
            "  triggers: {} declared, none generated (`generators: legacy_triggers: true`); drop the flag to have the write hooks run them",
            register.triggers.len()
        );
        return Vec::new();
    }
    let report = super::triggers_check::scan(schema, root);
    println!(
        "  triggers: {} entr{} on {} model(s) run in the write's transaction; {} hand method(s) of the generated `<Model>Triggers` traits to implement in src/application/triggers/*.ext.rs",
        report.entries,
        if report.entries == 1 { "y" } else { "ies" },
        report.models,
        report.hand_methods
    );
    for warning in crate::resolver::validator::trigger_warnings(schema) {
        println!("  {} {warning}", "!".yellow().bold());
    }
    for w in &report.warnings {
        println!("  {} {w}", "!".yellow().bold());
    }
    for f in &report.failures {
        println!("  {} {f}", "✗".red().bold());
    }
    report.failures
}

/// Print the workflow section of the report and return the failures (each already printed).
fn workflow_report(schema: &crate::ast::ModuleSchema, root: &Path) -> Vec<String> {
    if schema.workflows.is_empty() {
        return Vec::new();
    }
    let report = super::workflows_check::scan(schema, root);
    println!(
        "  workflows: {} run on the engine ({} hand method(s) of the generated `<Name>Actions` traits to implement in src/application/workflows/*.ext.rs), {} documented sagas name the function that runs them, {} documentation only",
        report.engine, report.hand_methods, report.documents, report.documentation_only
    );
    for note in &report.notes {
        println!("    {note}");
    }
    for w in &report.warnings {
        println!("  {} {w}", "!".yellow().bold());
    }
    for f in &report.failures {
        println!("  {} {f}", "✗".red().bold());
    }
    report.failures
}

/// Print the permission section of the report and return the failures (each already printed).
fn permission_report(schema: &crate::ast::ModuleSchema, root: &Path) -> Vec<String> {
    use super::permissions_check as pc;
    let rbac = crate::rbac::Rbac::new(schema);
    let source = pc::scan(root);
    let mode = source.mode.unwrap_or(pc::Mode::AuthContext);
    let required = rbac.required();
    let distinct: std::collections::BTreeSet<&str> = required.iter().map(|r| r.permission.as_str()).collect();
    println!(
        "  permissions: mode {}; {} permission(s) required by {} generated route group(s)",
        mode.label(),
        distinct.len(),
        required.len()
    );
    println!(
        "    the seed migration writes them into the identity module's tables, so its migrations run first (a database without them skips the seed with a notice)"
    );

    let mut failures: Vec<String> = Vec::new();
    for p in rbac.problems() {
        failures.push(p.message);
    }
    for w in rbac.public_warnings() {
        println!("  {} {w}", "!".yellow().bold());
    }
    for p in rbac.public() {
        println!(
            "  {} {} is public ({}): served without a permission where its `public_routes()` are mounted outside the auth layer{}",
            "!".yellow().bold(),
            p.model,
            p.actions(),
            if p.scoped { " (fenced; `public_scoped: true`)" } else { "" }
        );
    }
    for r in source.routes.iter().filter(|r| !r.guarded) {
        match &r.acknowledged {
            Some(why) => println!("  {} {}:{} route `{}` is deliberately unguarded: {why}", "!".yellow().bold(), r.file, r.line, r.what),
            None => failures.push(format!(
                "{}:{} route `{}` has no permission guard: wrap it in `guarded(route, \"<entity>:<verb>\")` (backbone_core::http::guarded), or say why with `// unguarded: <reason>`",
                r.file, r.line, r.what
            )),
        }
    }
    let vocabulary = rbac.vocabulary();
    for n in pc::undeclared(&source, &rbac, &vocabulary) {
        failures.push(format!(
            "{}:{} guards with `{}`, which the permission vocabulary does not hold: declare it under `authorization: permissions:` (or fix the name)",
            n.file, n.line, n.permission
        ));
    }
    for (place, written, canonical) in rbac.legacy_spellings() {
        println!("  {} {place} spells a permission `{written}`: write `{canonical}` (the older spelling is read for one release)", "!".yellow().bold());
    }
    let named: std::collections::BTreeSet<String> = source
        .named
        .iter()
        .filter_map(|n| rbac.canonical(&n.permission).map(|c| c.permission))
        .collect();
    for d in rbac.unused_declared() {
        if !named.contains(&d) {
            println!("  {} `{d}` is declared but no generated route, system role or hand-written guard uses it", "!".yellow().bold());
        }
    }
    for f in &failures {
        println!("  {} {f}", "✗".red().bold());
    }
    failures
}

#[derive(Debug)]
struct Finding {
    file: String,
    line: usize,
    snippet: String,
    model: String,
    reason: DriftReason,
    owned_by_user: bool,
}

/// Compile the `user_owned:` glob list from a `metaphor.codegen.yaml` into a
/// matchable set. Shared with `schema undeclared`, which tests hand-written
/// files against the very same globs.
/// What breaks the module's rule ratchet: a count above its committed baseline, a new unenforced
/// rule, or no baseline at all for a module whose hooks declare rules or machines.
pub(super) fn rule_ratchet(schema: &crate::ast::ModuleSchema, root: &Path) -> Result<Vec<String>> {
    let register = &schema.rule_register;
    if register.rules.is_empty() && register.machines.is_empty() {
        return Ok(Vec::new());
    }
    let now = crate::rules::baseline::measure_module(schema, root);
    Ok(match crate::rules::baseline::read(root)? {
        Some(was) => crate::rules::baseline::regressions(&was, &now),
        None => vec![format!(
            "no rule ratchet: {} is missing; write it with `metaphor schema rules . --update-baseline`",
            crate::rules::baseline::FILE
        )],
    })
}

/// The generated `src/**/*.rs` files of a layout module whose content on disk differs from what
/// a generation writes now, then those a generation would add because they are not on disk, as
/// paths relative to the module root, and the unattached guards. Empty for a module that is not
/// on the extension layout.
fn generated_file_drift(module: &str) -> Result<(Vec<String>, Vec<String>, Vec<String>)> {
    let Some((generated, root, user_owned, hand)) = super::generate::render_layout_module(module)? else {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    };
    let unattached = super::generate::extensions::unattached_guards(&generated, &root, &user_owned);
    for f in &hand {
        println!("  {} {} still holds hand code in a CUSTOM zone: move it into an extension file", "✗".red().bold(), f);
    }
    let (mut edited, mut missing) = (Vec::new(), Vec::new());
    // Generation writes Rust rustfmt-formatted; a tree written before it did holds the raw text.
    // Either is unedited generated output.
    let formatter = super::rustfmt::RustFormatter::for_root(&root);
    let differs = |disk: &str, content: &str| {
        disk != content && formatter.format(content).map_or(true, |formatted| disk != formatted)
    };
    for (path, content) in &generated.files {
        let rel = path.to_string_lossy().replace('\\', "/");
        if !rel.starts_with("src/") || !rel.ends_with(".rs") || user_owned.is_match(&rel) {
            continue;
        }
        match fs::read_to_string(root.join(path)) {
            Ok(disk) if differs(&disk, content) => edited.push(rel),
            Ok(_) => {}
            Err(_) => missing.push(rel),
        }
    }
    edited.sort();
    missing.sort();
    Ok((edited, missing, unattached))
}

pub(super) fn compile_globs(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern)
            .with_context(|| format!("Invalid glob in user_owned: {}", pattern))?;
        builder.add(glob);
    }
    builder.build().context("compile user_owned glob set")
}

/// A schema index whose `module:` and `schema:` name different route segments. The service
/// mounts a module's routes under its Postgres schema, so the module name is not a path: a
/// client, script or document that builds one from it calls a route nothing serves.
fn index_name_mismatch(schema_path: &Path) -> Option<String> {
    let candidates = [
        Some(schema_path.to_path_buf()),
        schema_path.parent().map(Path::to_path_buf),
        Some(schema_path.join("schema")),
    ];
    let dir = candidates
        .into_iter()
        .flatten()
        .find(|d| d.join("models/index.model.yaml").is_file())?;
    let (module, schema) = crate::webgen::config::read_index_names(&dir)?;
    let module = module?.trim().to_string();
    let segment = crate::generators::openapi::mount_segment(schema.as_deref())?;
    (module != segment).then(|| {
        format!(
            "models/index.model.yaml declares module `{module}` but schema `{segment}`: routes mount at /api/v1/{segment}, not /api/v1/{module}; align the two names, or never build a path from the module name"
        )
    })
}

#[derive(Debug, Clone, Copy)]
enum DriftReason {
    HandlerDisabled,
}

/// Walk upward from the schema dir until we find a `metaphor.codegen.yaml`
/// (the canonical signal that we've reached the consumer's root) or a
/// `metaphor.yaml` (the workspace root — stop there, manifest is missing).
pub(super) fn locate_consumer_root(start: &Path) -> Option<PathBuf> {
    let mut cur = start.canonicalize().ok()?;
    if cur.is_file() {
        cur.pop();
    }
    loop {
        if cur.join("metaphor.codegen.yaml").exists() {
            return Some(cur);
        }
        if cur.join("metaphor.yaml").exists() {
            // Workspace root — no consumer manifest above this.
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// The route-function names a model that emits no handler would have had, each mapped to
/// its model: a reference to one in the code is drift. A hand-built model's routes are its
/// hand code's own names, so it contributes none.
fn forbidden_route_names(models: &[crate::ast::Model]) -> std::collections::HashMap<String, String> {
    let route_names = |snake: &str| {
        [
            format!("create_{}_routes", snake),
            format!("create_{}_read_routes", snake),
            format!("create_{}_write_routes", snake),
            format!("create_protected_{}_routes", snake),
            format!("create_{}_transition_routes", snake),
        ]
    };
    let mut forbidden: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut emitted: HashSet<String> = HashSet::new();
    for model in models {
        // A hand-built model's routes are the hand code's own names, never drift.
        if model.hand_built {
            continue;
        }
        let snake = crate::utils::to_snake_case(&model.name);
        if !model_skips_target(model, GenerationTarget::Handler) {
            emitted.extend(route_names(&snake));
            continue;
        }
        for name in route_names(&snake) {
            forbidden.insert(name, snake.clone());
        }
    }
    // A name a handler-generating model emits is no drift, even when it also spells a skipped
    // model's routes: `Announcement`'s read half is `create_announcement_read_routes`, which is
    // also the plain routes name of a model `AnnouncementRead`.
    forbidden.retain(|name, _| !emitted.contains(name));
    forbidden
}

#[cfg(test)]
mod index_name_tests {
    use super::*;

    fn index(body: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("models")).unwrap();
        fs::write(dir.path().join("models/index.model.yaml"), body).unwrap();
        dir
    }

    #[test]
    fn an_index_whose_names_change_the_path_is_flagged() {
        let dir = index("module: assets\nschema: asset\n");
        let warning = index_name_mismatch(dir.path()).expect("flagged");
        assert!(warning.contains("/api/v1/asset"), "{warning}");
        let dir = index("module: payment-gateway\nschema: payment_gateway\n");
        assert!(index_name_mismatch(&dir.path().join("models")).is_some(), "found from the models dir too");
    }

    #[test]
    fn agreeing_names_or_no_schema_are_not_flagged() {
        assert!(index_name_mismatch(index("module: sapiens\nschema: sapiens\n").path()).is_none());
        assert!(index_name_mismatch(index("module: orders\nschema: \"\"\n").path()).is_none());
        assert!(index_name_mismatch(index("schema: bucket\n").path()).is_none());
    }

    #[test]
    fn a_hand_built_models_routes_are_never_drift() {
        let mut skipped = crate::ast::Model::new("Ledger");
        skipped.disabled_generators = vec!["handler".into()];
        let mut hand = crate::ast::Model::new("StoreFollow");
        hand.hand_built = true;
        let forbidden = forbidden_route_names(&[skipped, hand]);
        assert_eq!(forbidden.get("create_ledger_routes").map(String::as_str), Some("ledger"));
        assert!(!forbidden.contains_key("create_store_follow_routes"), "{forbidden:?}");
    }
}
