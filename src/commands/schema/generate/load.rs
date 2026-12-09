//! Phase 2: discover, load, filter, and resolve a module's schema.
//!
//! Encapsulates everything between "have a module name" and "have a
//! [`ResolvedSchema`] ready to feed into generators". Fans out into the
//! discovery and module-loader submodules; this layer just orchestrates
//! the calls, runs the user-requested model/hook/workflow filters, and
//! switches between strict and lenient resolver behaviour.

use anyhow::Result;
use colored::Colorize;
use std::path::PathBuf;

use crate::ast::{HandOwnedFiles, Model, ModuleSchema, TypeRef};
use crate::resolver::{declaration_warnings, resolve_schema, ResolvedSchema};

use super::super::discovery::{find_module_schema_path, find_schema_files};
use super::super::module_loader::build_module_schema;

/// Result of the discover+load+filter+resolve pipeline. `None` means no
/// schema files were found and the caller should bail out cleanly.
pub(super) struct LoadedSchema {
    pub schema_path: PathBuf,
    pub resolved: ResolvedSchema,
}

/// The models whose per-model file of each layer matches a `user_owned` glob. A layer's file
/// sits at `<dir>/<model><suffix>.rs`, or at `<dir>/<model>/<model><suffix>.rs` when the layer
/// groups each model in a folder of its own; either path makes the model hand-owned there.
fn hand_owned_files(
    models: &[Model],
    enums: &[crate::ast::EnumDef],
    user_owned: &globset::GlobSet,
) -> HandOwnedFiles {
    let owned = |dir: &str, suffix: &str| {
        models
            .iter()
            .filter(|m| {
                let snake = crate::utils::to_snake_case(&m.name);
                user_owned.is_match(format!("{dir}/{snake}{suffix}.rs"))
                    || user_owned.is_match(format!("{dir}/{snake}/{snake}{suffix}.rs"))
            })
            .map(|m| m.name.clone())
            .collect()
    };
    HandOwnedFiles {
        services: owned("src/application/service", "_service"),
        repository_traits: owned("src/domain/repositories", "_repository"),
        repositories: owned("src/infrastructure/persistence", "_repository"),
        handlers: owned("src/presentation/http", "_handler"),
        dtos: owned("src/presentation/dto", "_dto"),
        entities: models
            .iter()
            .map(|m| m.name.as_str())
            .chain(enums.iter().map(|e| e.name.as_str()))
            .filter(|name| {
                let snake = crate::utils::to_snake_case(name);
                user_owned.is_match(format!("src/domain/entity/{snake}.rs"))
            })
            .map(str::to_string)
            .collect(),
        entity_index: user_owned.is_match("src/domain/entity/mod.rs"),
        exports: ["types", "services", "events"]
            .into_iter()
            .filter(|stem| user_owned.is_match(format!("src/exports/{stem}.rs")))
            .map(str::to_string)
            .collect(),
    }
}

/// The models and enums a hand-owned `src/domain/entity/mod.rs` does not declare by their
/// generated file name. Their generated domain file is never compiled (a hand file under another
/// name stands in, with its own database mapping), so no row or enum mapping is generated for
/// them either: it would implement the same traits twice.
fn undeclared_entities(
    models: &[Model],
    enums: &[crate::ast::EnumDef],
    index: &str,
) -> Vec<String> {
    let declared: std::collections::HashSet<&str> = index
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("pub(crate) ")
                .or_else(|| line.strip_prefix("pub "))
                .unwrap_or(line);
            let name = rest
                .strip_prefix("mod ")?
                .trim_end()
                .strip_suffix(';')?
                .trim();
            Some(name.strip_prefix("r#").unwrap_or(name))
        })
        .collect();
    models
        .iter()
        .map(|m| m.name.as_str())
        .chain(enums.iter().map(|e| e.name.as_str()))
        .filter(|name| !declared.contains(crate::utils::to_snake_case(name).as_str()))
        .map(str::to_string)
        .collect()
}

pub(super) fn load_and_resolve(
    module: &str,
    models_filter: Option<&str>,
    hooks_filter: Option<&str>,
    workflows_filter: Option<&str>,
    lenient: bool,
) -> Result<Option<LoadedSchema>> {
    let schema_path = find_module_schema_path(module)?;
    let schema_files = find_schema_files(&schema_path)?;

    if schema_files.is_empty() {
        println!("{}", "No schema files found".yellow());
        return Ok(None);
    }

    let (mut module_schema, parse_errors) = build_module_schema(module, &schema_files)?;
    if let Some(root) = schema_path.parent() {
        module_schema.extension_files = crate::generators::extension_files_in(root);
        if let Ok(user_owned) = super::super::manifest::load_user_owned_globs(root) {
            module_schema.hand_owned =
                hand_owned_files(&module_schema.models, &module_schema.enums, &user_owned);
            if module_schema.hand_owned.entity_index {
                // No index file on disk declares nothing, so nothing is generated for it either.
                let index = match std::fs::read_to_string(root.join("src/domain/entity/mod.rs")) {
                    Ok(index) => index,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(e.into()),
                };
                let undeclared =
                    undeclared_entities(&module_schema.models, &module_schema.enums, &index);
                module_schema.hand_owned.entities.extend(undeclared);
            }
        }
        module_schema.crud_mount = super::super::manifest::load_crud_mount(root)?;
    }

    if !parse_errors.is_empty() {
        for error in &parse_errors {
            println!("  {} {}", "Parse error:".red().bold(), error);
        }
        anyhow::bail!("Parsing failed with {} error(s)", parse_errors.len());
    }

    if let Some(ref config) = module_schema.generators_config {
        if let Some(ref enabled) = config.enabled {
            println!("  Enabled generators: {}", enabled.join(", ").yellow());
        }
        if let Some(ref disabled) = config.disabled {
            println!("  Disabled generators: {}", disabled.join(", ").yellow());
        }
    }

    apply_filters(
        &mut module_schema,
        models_filter,
        hooks_filter,
        workflows_filter,
    );

    let is_filtered =
        models_filter.is_some() || hooks_filter.is_some() || workflows_filter.is_some();

    // Declaration warnings (ADR-0014) are advisory only — never a gate.
    for warning in declaration_warnings(&module_schema) {
        println!("  {} {}", "⚠".yellow(), warning);
    }

    let resolved = match resolve_schema(&module_schema) {
        Ok(resolved) => resolved,
        Err(errors) => {
            if lenient || is_filtered {
                println!(
                    "  {} {} validation warning(s) (lenient mode)",
                    "⚠".yellow(),
                    errors.len()
                );
                if !errors.is_empty() {
                    println!(
                        "    {} Use --lenient to suppress these warnings",
                        "Tip:".blue()
                    );
                }
                ResolvedSchema {
                    schema: module_schema.clone(),
                }
            } else {
                for err in &errors {
                    println!("  {} {}", "Error:".red().bold(), err);
                }
                anyhow::bail!("Schema validation failed with {} error(s)", errors.len());
            }
        }
    };

    Ok(Some(LoadedSchema {
        schema_path,
        resolved,
    }))
}

/// Apply user-supplied `--models` / `--hooks` / `--workflows` filters in
/// place. Each filter is a comma-separated list of names; matches are
/// case-insensitive substring (and exact case-insensitive name).
fn apply_filters(
    module_schema: &mut ModuleSchema,
    models_filter: Option<&str>,
    hooks_filter: Option<&str>,
    workflows_filter: Option<&str>,
) {
    if let Some(filter) = models_filter {
        let filter_names: Vec<&str> = filter.split(',').map(|s| s.trim()).collect();
        let original_count = module_schema.models.len();
        module_schema.models.retain(|model| {
            filter_names.iter().any(|f| {
                model.name.eq_ignore_ascii_case(f)
                    || model.name.to_lowercase().contains(&f.to_lowercase())
            })
        });
        let filtered_count = module_schema.models.len();
        println!(
            "  {} Filtered models: {} -> {} (filter: {})",
            "🔍".cyan(),
            original_count,
            filtered_count,
            filter.yellow()
        );

        retain_enums_of_models(module_schema);

        module_schema.entities.retain(|entity| {
            filter_names.iter().any(|f| {
                entity.name.eq_ignore_ascii_case(f)
                    || entity.name.to_lowercase().contains(&f.to_lowercase())
            })
        });
    }

    if let Some(filter) = hooks_filter {
        let filter_names: Vec<&str> = filter.split(',').map(|s| s.trim()).collect();
        let original_count = module_schema.hooks.len();
        module_schema.hooks.retain(|hook| {
            filter_names.iter().any(|f| {
                hook.name.eq_ignore_ascii_case(f)
                    || hook.name.to_lowercase().contains(&f.to_lowercase())
            })
        });
        let filtered_count = module_schema.hooks.len();
        println!(
            "  {} Filtered hooks: {} -> {} (filter: {})",
            "🔍".cyan(),
            original_count,
            filtered_count,
            filter.yellow()
        );
    }

    if let Some(filter) = workflows_filter {
        let filter_names: Vec<&str> = filter.split(',').map(|s| s.trim()).collect();
        let original_count = module_schema.workflows.len();
        module_schema.workflows.retain(|workflow| {
            filter_names.iter().any(|f| {
                workflow.name.eq_ignore_ascii_case(f)
                    || workflow.name.to_lowercase().contains(&f.to_lowercase())
            })
        });
        let filtered_count = module_schema.workflows.len();
        println!(
            "  {} Filtered workflows: {} -> {} (filter: {})",
            "🔍".cyan(),
            original_count,
            filtered_count,
            filter.yellow()
        );
    }
}

/// Keep only the enums the (already filtered) models use: those a field names, directly or
/// through a custom type, and those declared in one of the models' own schema files. An
/// enum declared beside an unselected model is still kept when a selected model uses it.
fn retain_enums_of_models(module_schema: &mut ModuleSchema) {
    use std::collections::BTreeSet;

    fn collect<'a>(type_ref: &'a TypeRef, names: &mut Vec<&'a str>) {
        match type_ref {
            TypeRef::Custom(name) => names.push(name),
            TypeRef::Array(inner) | TypeRef::Optional(inner) => collect(inner, names),
            TypeRef::Map { key, value } => {
                collect(key, names);
                collect(value, names);
            }
            TypeRef::Primitive(_) | TypeRef::ModuleRef { .. } => {}
        }
    }

    let files: BTreeSet<&str> = module_schema
        .models
        .iter()
        .filter_map(|m| m.span.file.as_deref())
        .collect();

    let mut pending = Vec::new();
    for field in module_schema.models.iter().flat_map(|m| &m.fields) {
        collect(&field.type_ref, &mut pending);
    }
    // Walk custom types transitively, so an enum used inside a type a model uses is kept.
    let mut used: BTreeSet<&str> = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !used.insert(name) {
            continue;
        }
        if let Some(type_def) = module_schema.type_defs.iter().find(|t| t.name == name) {
            for field in &type_def.fields {
                collect(&field.type_ref, &mut pending);
            }
        }
    }

    let keep: BTreeSet<String> = module_schema
        .enums
        .iter()
        .filter(|e| {
            used.contains(e.name.as_str())
                || e.span.file.as_deref().is_some_and(|f| files.contains(f))
        })
        .map(|e| e.name.clone())
        .collect();
    module_schema.enums.retain(|e| keep.contains(&e.name));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each layer's set holds the models whose file of that layer `metaphor.codegen.yaml`
    /// declares `user_owned`, in the flat or the per-model folder layout, and nothing else.
    #[test]
    fn the_hand_owned_sets_are_filled_from_user_owned() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("metaphor.codegen.yaml"),
            "user_owned:\n  - \"src/domain/repositories/store_profile_repository.rs\"\n  - \"src/infrastructure/persistence/store_profile/store_profile_repository.rs\"\n  - \"src/presentation/http/store_profile_handler.rs\"\n  - \"src/application/service/order_service.rs\"\n  - \"src/domain/entity/order.rs\"\n  - \"src/domain/entity/order_status.rs\"\n",
        )
        .unwrap();
        let user_owned = super::super::super::manifest::load_user_owned_globs(root.path()).unwrap();
        let models = [Model::new("StoreProfile"), Model::new("Order")];

        let enums = [
            crate::ast::EnumDef::new("OrderStatus"),
            crate::ast::EnumDef::new("Gender"),
        ];

        let owned = hand_owned_files(&models, &enums, &user_owned);

        let only = |name: &str| std::collections::BTreeSet::from([name.to_string()]);
        assert_eq!(owned.repository_traits, only("StoreProfile"));
        assert_eq!(owned.repositories, only("StoreProfile"));
        assert_eq!(owned.handlers, only("StoreProfile"));
        assert_eq!(owned.services, only("Order"));
        assert!(owned.dtos.is_empty());
        assert_eq!(
            owned.entities,
            std::collections::BTreeSet::from(["Order".to_string(), "OrderStatus".to_string()])
        );
    }

    /// Under a hand-owned entity index, a model or enum the index does not declare by its
    /// generated name is hand-owned: a hand file under another name (`oauth_provider_status.rs`
    /// for `OAuthProviderStatus`) stands in and keeps its own database mapping.
    #[test]
    fn a_hand_owned_entity_index_decides_which_types_are_generated() {
        let index = "pub mod user;\npub(crate) mod gender;\npub mod oauth_provider_status;\n";
        let models = [Model::new("User"), Model::new("Session")];
        let enums = [
            crate::ast::EnumDef::new("Gender"),
            crate::ast::EnumDef::new("OAuthProviderStatus"),
        ];
        assert_eq!(
            undeclared_entities(&models, &enums, index),
            vec!["Session".to_string(), "OAuthProviderStatus".to_string()]
        );
    }

    /// A `--models` run keeps the enums of the selected models' own files and the enums those
    /// models' fields use, wherever declared, and drops every other enum.
    #[test]
    fn a_models_filter_keeps_only_the_enums_the_selected_models_use() {
        let dir = tempfile::tempdir().unwrap();
        let alpha = dir.path().join("alpha.model.yaml");
        std::fs::write(
            &alpha,
            "models:\n  - name: Alpha\n    collection: alphas\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      status:\n        type: AlphaStatus\n      tags:\n        type: SharedTag[]\nenums:\n  - name: AlphaStatus\n    variants: [on, off]\n  - name: AlphaLocal\n    variants: [x, y]\n",
        )
        .unwrap();
        let beta = dir.path().join("beta.model.yaml");
        std::fs::write(
            &beta,
            "models:\n  - name: Beta\n    collection: betas\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      kind:\n        type: BetaOnly\nenums:\n  - name: SharedTag\n    variants: [a, b]\n  - name: BetaOnly\n    variants: [c, d]\n",
        )
        .unwrap();
        let (mut schema, errors) = build_module_schema("m", &[alpha, beta]).unwrap();
        assert!(errors.is_empty(), "{errors:?}");

        apply_filters(&mut schema, Some("Alpha"), None, None);

        let mut kept: Vec<&str> = schema.enums.iter().map(|e| e.name.as_str()).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["AlphaLocal", "AlphaStatus", "SharedTag"]);
    }
}
