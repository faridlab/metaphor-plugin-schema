//! `metaphor schema generate` — the schema command's main orchestrator.
//!
//! The body lives in phase-specific submodules. This file is purely the
//! pipeline:
//!
//! 1. [`change_detect`] — `--changed` short-circuit when nothing has moved.
//! 2. [`announce`] — print the run banner.
//! 3. [`load`] — discover, parse, filter, resolve the schema.
//! 4. `generate_all_with_options` — produce in-memory file contents.
//! 5. [`write`] — write each file to disk, gated by `user_owned`, the merge
//!    strategies, and the immutable-migration rule (migrations are never
//!    overwritten or deleted, even under `--force`).
//! 6. summary print.
//! 7. [`post_check`] — optional `cargo check` on the result.

pub(in crate::commands::schema) mod extensions;
mod announce;
mod change_detect;
mod load;
mod post_check;
mod reach;
mod stabilize;
mod write;

use anyhow::Result;
use colored::Colorize;
use indicatif::{ProgressBar, ProgressStyle};
use std::path::PathBuf;
use std::time::Duration;

use crate::generators::{generate_all_with_options, parse_targets, GenerationOptions};

use super::manifest::load_user_owned_globs;

use announce::announce_run;
use change_detect::should_generate;
use load::{load_and_resolve, LoadedSchema};
use post_check::run_cargo_check;
use stabilize::stabilize_migration_timestamps;
use write::{write_generated_files, WriteStats};

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_generate(
    module: &str,
    target: &str,
    output: Option<PathBuf>,
    dry_run: bool,
    force: bool,
    split: bool,
    changed: bool,
    base: &str,
    validate: bool,
    models_filter: Option<&str>,
    hooks_filter: Option<&str>,
    workflows_filter: Option<&str>,
    lenient: bool,
) -> Result<()> {
    if changed && !should_generate(module, base)? {
        return Ok(());
    }

    let targets = parse_targets(target);
    announce_run(module, &targets, dry_run, force, changed);

    let loaded = match load_and_resolve(
        module,
        models_filter,
        hooks_filter,
        workflows_filter,
        lenient,
    )? {
        Some(s) => s,
        None => return Ok(()),
    };
    let LoadedSchema {
        schema_path,
        resolved,
    } = loaded;

    let output_dir =
        output.unwrap_or_else(|| schema_path.parent().unwrap_or(&schema_path).to_path_buf());

    let mut generated = run_generators(&resolved, &targets, split, &output_dir)?;

    let user_owned = load_user_owned_globs(&output_dir)?;
    let layout = resolved.schema.generators_config.as_ref().and_then(|c| c.extensions) == Some(true);
    if layout {
        // Nothing hand-written may be overwritten: refuse while a generated file still holds
        // hand code in a CUSTOM zone (it belongs in an extension file).
        let hand = extensions::files_with_hand_code(&generated, &output_dir, &user_owned);
        if !hand.is_empty() {
            for f in &hand {
                println!("  {} {} still holds hand code in a CUSTOM zone", "✗".red().bold(), f);
            }
            anyhow::bail!(
                "{} generated file(s) still hold hand code: move it into extension files (ADR-0031) before regenerating",
                hand.len()
            );
        }
        extensions::weave_extensions(&mut generated, &output_dir, &user_owned);
        extensions::strip_custom_markers(&mut generated);
    }
    for guard in extensions::unattached_guards(&generated, &output_dir, &user_owned) {
        println!(
            "  {} the hand-owned src/lib.rs never attaches {guard}: add `.with_guard(Arc::new({guard}))` where it builds the service, or the entity's rules check nothing",
            "⚠".yellow().bold()
        );
    }

    // A generated file no declaration chain reaches from the crate root is never compiled:
    // it is not written, and a copy an earlier run left is then retired output.
    for rel in reach::unreachable_generated(&generated, &output_dir, &user_owned, !layout) {
        println!(
            "  {} not written: {} — nothing in the module tree declares it",
            "⚠".yellow().bold(),
            rel.display()
        );
        generated.files.remove(&rel);
    }

    // Stabilize migration filenames against on-disk state so existing
    // migrations keep their timestamp and new ones get a fresh, collision-free
    // later timestamp — under both plain generate and --force. Must run before
    // write. (Migrations are immutable: the write phase never overwrites or
    // deletes an existing migration, even under --force. Council 2026-07-28.)
    stabilize_migration_timestamps(&mut generated, &output_dir)?;

    // The orphan report only makes sense on a full run: any filter (targets,
    // models, hooks, workflows) or a split layout emits a partial file set and
    // every untouched file would look orphaned.
    let full_run = target.eq_ignore_ascii_case("all")
        && models_filter.is_none()
        && hooks_filter.is_none()
        && workflows_filter.is_none()
        && !split;

    let stats = write_generated_files(
        &generated,
        &output_dir,
        &user_owned,
        force,
        dry_run,
        full_run,
        !layout,
    )?;

    print_summary(&stats, generated.files.len(), dry_run);

    if validate && !dry_run && stats.created > 0 {
        run_cargo_check(module)?;
    }

    Ok(())
}

/// The files a full generation of `module` would write, as the generate command renders them,
/// for a module on the extension layout (ADR-0031); `None` for any other module. With the
/// module root and its `user_owned` set, so a caller can compare them with what is on disk.
pub(in crate::commands::schema) fn render_layout_module(
    module: &str,
) -> Result<Option<(crate::generators::GeneratedOutput, PathBuf, globset::GlobSet, Vec<String>)>> {
    let Some(LoadedSchema { schema_path, resolved }) = load_and_resolve(module, None, None, None, false)? else {
        return Ok(None);
    };
    if resolved.schema.generators_config.as_ref().and_then(|c| c.extensions) != Some(true) {
        return Ok(None);
    }
    let output_dir = schema_path.parent().unwrap_or(&schema_path).to_path_buf();
    let targets = parse_targets("all");
    let options = GenerationOptions { split: false, group_by_domain: true, output_dir: Some(output_dir.clone()) };
    let mut generated = generate_all_with_options(&resolved, &targets, &options)?;
    let user_owned = load_user_owned_globs(&output_dir)?;
    let hand = extensions::files_with_hand_code(&generated, &output_dir, &user_owned);
    extensions::weave_extensions(&mut generated, &output_dir, &user_owned);
    extensions::strip_custom_markers(&mut generated);
    for rel in reach::unreachable_generated(&generated, &output_dir, &user_owned, false) {
        generated.files.remove(&rel);
    }
    Ok(Some((generated, output_dir, user_owned, hand)))
}

/// Phase 3: run every selected generator and collect the produced files
/// into a single in-memory map. A spinner advertises the work but the
/// generators themselves are synchronous.
fn run_generators(
    resolved: &crate::resolver::ResolvedSchema,
    targets: &[crate::generators::GenerationTarget],
    split: bool,
    output_dir: &std::path::Path,
) -> Result<crate::generators::GeneratedOutput> {
    let spinner = ProgressBar::new_spinner();
    spinner.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.green} {msg}")
            .unwrap(),
    );
    spinner.set_message("Generating code...");
    spinner.enable_steady_tick(Duration::from_millis(100));

    let options = GenerationOptions {
        split,
        group_by_domain: true,
        output_dir: Some(output_dir.to_path_buf()),
    };
    let generated = generate_all_with_options(resolved, targets, &options)?;

    spinner.finish_and_clear();
    Ok(generated)
}

/// Phase 7: print the post-run summary line using the write-loop counters.
fn print_summary(stats: &WriteStats, total_files: usize, dry_run: bool) {
    println!();
    if dry_run {
        println!(
            "{} {} file(s) would be created",
            "Dry run:".blue().bold(),
            total_files
        );
        return;
    }

    let user_owned_part = if stats.user_owned_skipped > 0 {
        format!(
            ", {} user-owned preserved",
            stats.user_owned_skipped.to_string().cyan()
        )
    } else {
        String::new()
    };
    let warnings_part = if stats.custom_warnings > 0 {
        format!(
            ", {} custom code warning(s)",
            stats.custom_warnings.to_string().yellow()
        )
    } else {
        String::new()
    };

    let orphans_part = if stats.orphans > 0 {
        format!(
            ", {} orphaned source file(s)",
            stats.orphans.to_string().yellow().bold()
        )
    } else {
        String::new()
    };

    let retired_part = if stats.retired > 0 {
        format!(", {} retired generated file(s) removed", stats.retired)
    } else {
        String::new()
    };

    let unformatted_part = if stats.unformatted > 0 {
        format!(", {} written unformatted", stats.unformatted.to_string().yellow())
    } else {
        String::new()
    };

    println!(
        "{} {} created, {} skipped{}{}{}{}{}",
        "Complete:".green().bold(),
        stats.created.to_string().green(),
        stats.skipped.to_string().yellow(),
        user_owned_part,
        warnings_part,
        orphans_part,
        retired_part,
        unformatted_part,
    );
}
