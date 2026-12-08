//! Phase 5: write the in-memory generated files to disk.
//!
//! For each generated file, in order:
//!
//! 1. **`user_owned` gate** — files matching the manifest are skipped
//!    wholesale (neither read, merged, nor written).
//! 2. **Dry-run branch** — print what would be written and continue.
//! 3. **`exists()` gate** — skip if the file is on disk. Non-migration files
//!    are overwritten only under `--force`; **migration files are immutable
//!    history** and are never overwritten, even under `--force` (a schema
//!    change to an existing table lands as a NEW forward migration via
//!    `migration generate`, not by rewriting its applied CREATE — rewriting
//!    applied bytes would brick any DB that already applied them, sqlx
//!    `ChecksumMismatch`). Timestamp stability is handled once, upstream, by
//!    `stabilize_migration_timestamps` — this phase is a dumb writer.
//! 4. **Strategy routing** — route to [`super::super::merge`] when the path
//!    is a YAML config, a seed file, a `seed_order.yml`, or any `.rs`
//!    file; otherwise write the generated content as-is.
//! 5. **Formatting** — every `.rs` file is written rustfmt-clean
//!    ([`RustFormatter`]): the generated text is formatted BEFORE the merge,
//!    and so is the file on disk it merges with, so the merge pairs CUSTOM
//!    slots and compares lines between two texts in the same layout. When the
//!    merge changed the text (hand code carried in), the merged result is
//!    formatted once more. A formatting that would move code across a CUSTOM
//!    marker is refused and the text is written as merged.
//!
//! Returns a [`WriteStats`] summary the caller uses to print the run
//! result and to decide whether to run post-generation validation.

use anyhow::{Context, Result};
use colored::Colorize;
use globset::GlobSet;
use indicatif::{ProgressBar, ProgressStyle};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

use crate::generators::GeneratedOutput;

use super::super::merge::{
    drop_duplicate_mod_declarations, merge_rust_text, merge_seed_file, merge_seed_order,
    merge_yaml_config, unprotected_lines, RustMerge,
};
use super::super::rustfmt::RustFormatter;

/// Counters reported after the write loop completes.
pub(super) struct WriteStats {
    pub created: usize,
    pub skipped: usize,
    pub custom_warnings: usize,
    pub user_owned_skipped: usize,
    pub orphans: usize,
    /// Retired generated files removed this run (see [`is_retired_generated`]).
    pub retired: usize,
    /// `.rs` files written without formatting: rustfmt is missing, refused the text, or would
    /// have moved code across a CUSTOM marker.
    pub unformatted: usize,
}

pub(super) fn write_generated_files(
    generated: &GeneratedOutput,
    output_dir: &Path,
    user_owned: &GlobSet,
    force: bool,
    dry_run: bool,
    full_run: bool,
    merge_custom: bool,
) -> Result<WriteStats> {
    println!();
    println!(
        "{} {} file(s) to generate",
        "Generated".green().bold(),
        generated.files.len()
    );

    let pb = ProgressBar::new(generated.files.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} {msg}")
            .unwrap()
            .progress_chars("█▓░"),
    );

    let mut stats = WriteStats {
        created: 0,
        skipped: 0,
        custom_warnings: 0,
        user_owned_skipped: 0,
        orphans: 0,
        retired: 0,
        unformatted: 0,
    };

    let formatter = RustFormatter::for_root(output_dir);
    if !dry_run && !formatter.is_available() {
        println!(
            "  {} rustfmt is not available here: generated Rust is written unformatted; install it (rustup component add rustfmt) and run `metaphor schema fmt`",
            "⚠".yellow()
        );
    }

    for (path, content) in &generated.files {
        let full_path = output_dir.join(path);
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        pb.set_message(file_name.to_string());

        // (1) user_owned gate — match the *relative* path the manifest declared.
        if user_owned.is_match(path) {
            if dry_run {
                pb.println(format!(
                    "  {} {} (user-owned, would skip)",
                    "•".cyan(),
                    full_path.display()
                ));
            } else {
                pb.println(format!(
                    "  {} {} (user-owned, preserved)",
                    "•".cyan(),
                    full_path.display()
                ));
            }
            stats.user_owned_skipped += 1;
            pb.inc(1);
            continue;
        }

        if dry_run {
            pb.println(format!(
                "  {} {} ({} bytes)",
                "Would create:".blue(),
                full_path.display(),
                content.len()
            ));
        } else {
            // (3) exists() gate. An existing file is skipped unless `--force`
            // asks to overwrite it — EXCEPT migrations, which are immutable
            // history and are never overwritten, even under `--force`. A schema
            // change to an existing table lands as a NEW forward migration
            // (`migration generate`), not by rewriting its applied CREATE;
            // overwriting applied bytes would brick any DB that already applied
            // them (sqlx ChecksumMismatch). Council 2026-07-28.
            let path_str = path.to_string_lossy();
            let is_migration = path_str.starts_with("migrations/") && path_str.ends_with(".sql");
            if full_path.exists() && (!force || is_migration) {
                let hint = if is_migration {
                    "(migration — immutable history, not overwritten even with --force)"
                } else {
                    "(use --force to overwrite)"
                };
                pb.println(format!(
                    "  {} {} {}",
                    "Skipping:".yellow(),
                    full_path.display(),
                    hint,
                ));
                stats.skipped += 1;
                pb.inc(1);
                continue;
            }

            if let Some(parent) = full_path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("Failed to create directory {}", parent.display()))?;
            }

            // (5) Strategy routing.
            // A module on the extension layout keeps no hand code in a generated Rust file, so
            // that file is written whole: there is nothing to merge back (ADR-0031). Its YAML
            // config and seed files still merge as before.
            let is_rs = full_path.extension().and_then(|s| s.to_str()) == Some("rs");
            let final_content = if is_rs {
                let mut fmt = FormatPass {
                    formatter: &formatter,
                    pb: &pb,
                    path: &full_path,
                    unformatted: false,
                };
                let generated_text = fmt.format(content);
                let written = if merge_custom {
                    let merged = merge_rust(&full_path, &generated_text, &fmt, &mut stats.custom_warnings)?;
                    if merged == generated_text {
                        merged
                    } else {
                        fmt.format(&merged)
                    }
                } else {
                    generated_text
                };
                if fmt.unformatted {
                    stats.unformatted += 1;
                }
                written
            } else {
                route_merge(&full_path, content, &pb)?
            };

            fs::write(&full_path, final_content)
                .with_context(|| format!("Failed to write {}", full_path.display()))?;

            pb.println(format!("  {} {}", "✓".green(), full_path.display()));
            stats.created += 1;
        }

        pb.inc(1);
    }

    pb.finish_and_clear();

    // Orphan report — only on a full run (all targets, no model/hook/workflow
    // filters, no split). A filtered run emits a partial file set, and every
    // file outside the filter would look orphaned.
    if !dry_run && full_run {
        let found = find_orphan_source_files(generated, output_dir, user_owned);
        // Output a generator emitted earlier and no longer does (a disabled target, a
        // retired model) is removed when it is provably untouched generated code that
        // git can restore; everything else stays and is reported below.
        let mut orphans = Vec::new();
        for rel in found {
            if is_retired_generated(output_dir, &rel) && fs::remove_file(output_dir.join(&rel)).is_ok() {
                println!("  {} removed retired generated file {}", "-".dimmed(), rel);
                stats.retired += 1;
            } else {
                orphans.push(rel);
            }
        }
        if !orphans.is_empty() {
            stats.orphans = orphans.len();
            println!();
            println!(
                "{} {} orphaned source file(s) — on disk, neither generated nor declared user_owned:",
                "!".yellow().bold(),
                orphans.len()
            );
            for rel in &orphans {
                println!("  {} {}", "•".yellow(), rel);
            }
            println!(
                "  {} these never regenerate and are never wiped; retire them, or declare them user_owned in metaphor.codegen.yaml",
                "Tip:".cyan()
            );
        }
    }

    Ok(stats)
}

/// Directories whole generator targets wrote and no longer do: hook trigger registries
/// and workflow executors. Their older files carry looser headers, or none on an index.
const RETIRED_TARGET_DIRS: &[&str] = &["src/application/triggers/", "src/application/workflows/"];

/// An orphan is retired generated output, safe to remove, only when all of these
/// hold: it carries the generator's do-not-edit header (a "Safe to edit" scaffold
/// does not qualify), it holds no CUSTOM block with code in it, and git tracks it
/// unchanged against HEAD, so removing it loses nothing git does not keep. Inside a
/// retired target's directory the header may be an older generator's, and a module
/// index of only `mod` and `use` lines needs none.
fn is_retired_generated(output_dir: &Path, rel: &str) -> bool {
    let Ok(text) = fs::read_to_string(output_dir.join(rel)) else {
        return false;
    };
    let head = || text.lines().take(12);
    let header = head().any(|l| l.contains("by metaphor-schema. Do not edit manually."))
        || (RETIRED_TARGET_DIRS.iter().any(|d| rel.starts_with(d))
            && !head().any(|l| l.contains("Safe to edit"))
            && (head().any(|l| l.contains("Generated by metaphor-schema") || l.contains("Auto-generated by backbone-cli"))
                || is_module_index(&text)));
    if !header {
        return false;
    }
    if holds_custom_code(&text) {
        return false;
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(output_dir)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    };
    git(&["ls-files", "--error-unmatch", "--", rel]) && git(&["diff", "--quiet", "HEAD", "--", rel])
}

/// Whether `text` only declares and re-exports modules: every line is blank, a comment,
/// or a `mod` / `pub mod` / `use` / `pub use` item.
fn is_module_index(text: &str) -> bool {
    let mut items = text.split(';').map(str::trim).filter(|i| !i.is_empty()).peekable();
    items.peek().is_some()
        && items.all(|item| {
            let code: Vec<&str> = item.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//")).collect();
            let joined = code.join(" ");
            joined.is_empty()
                || ["mod ", "pub mod ", "use ", "pub use "].iter().any(|k| joined.starts_with(k))
        })
}

/// Whether a CUSTOM zone of `text` holds code. Only a marker line opens or closes a zone: a
/// doc comment that names the marker ("extend in the `// <<< CUSTOM` zone") is prose.
fn holds_custom_code(text: &str) -> bool {
    let mut in_custom = false;
    for line in text.lines() {
        let t = line.trim();
        let marker = t.starts_with("// <<< CUSTOM") || t.starts_with("// END CUSTOM");
        if marker && t.starts_with("// <<< CUSTOM") && !t.contains("END") {
            in_custom = true;
        } else if marker {
            in_custom = false;
        } else if in_custom && !t.is_empty() && !t.starts_with("//") {
            return true;
        }
    }
    false
}

/// Walk `src/` and `tests/` for `.rs` files that no generator emits and the
/// manifest does not declare user-owned: the silently-immortal class (dropped
/// emitters, retired models, scaffold leftovers). Relative forward-slash
/// paths, sorted for stable output.
fn find_orphan_source_files(
    generated: &GeneratedOutput,
    output_dir: &Path,
    user_owned: &GlobSet,
) -> Vec<String> {
    let mut orphans = Vec::new();
    for root in ["src", "tests"] {
        let root_path = output_dir.join(root);
        if !root_path.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&root_path).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("rs") {
                continue;
            }
            let Ok(rel) = path.strip_prefix(output_dir) else {
                continue;
            };
            if generated.files.contains_key(rel) || user_owned.is_match(rel) {
                continue;
            }
            orphans.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    orphans.sort();
    orphans
}

/// Route a generated file's content through the appropriate [`super::super::merge`]
/// strategy based on its path. Bumps `custom_warnings` when an `.rs` file
/// has unprotected custom code outside `// <<< CUSTOM` markers.
fn route_merge(full_path: &Path, content: &str, pb: &ProgressBar) -> Result<String> {
    let path_str = full_path.to_string_lossy();

    if path_str.contains("config/application")
        && full_path.extension().and_then(|s| s.to_str()) == Some("yml")
    {
        let merge = merge_yaml_config(content, full_path)?;
        if !merge.unplaced.is_empty() {
            pb.println(format!(
                "  {} {} left unchanged: {}. Add these keys by hand if you need them: {}",
                "⚠".yellow(),
                full_path.display(),
                merge.reason,
                merge.unplaced.join(", ")
            ));
        }
        return Ok(merge.content);
    }

    if path_str.contains("migrations/seeds/seed_order.yml") {
        return merge_seed_order(content, full_path);
    }

    if path_str.contains("migrations/seeds/")
        && full_path.extension().and_then(|s| s.to_str()) == Some("sql")
    {
        return merge_seed_file(content, full_path);
    }

    // Default: write generated content as-is.
    Ok(content.to_string())
}

/// Formats the texts of one `.rs` file for the write loop and reports each refusal once.
struct FormatPass<'a> {
    formatter: &'a RustFormatter,
    pb: &'a ProgressBar,
    path: &'a Path,
    /// Set when any text of this file was left unformatted.
    unformatted: bool,
}

impl FormatPass<'_> {
    /// `text` formatted, or `text` unchanged when rustfmt is missing or refuses it. A refusal
    /// other than a missing rustfmt (announced once for the run) is printed.
    fn format(&mut self, text: &str) -> String {
        match self.formatter.format(text) {
            Ok(formatted) => formatted,
            Err(err) => {
                if self.formatter.is_available() && !self.unformatted {
                    self.pb.println(format!(
                        "  {} {} written unformatted: {err}",
                        "⚠".yellow(),
                        self.path.display()
                    ));
                }
                self.unformatted = true;
                text.to_string()
            }
        }
    }
}

/// Merge a formatted regeneration of a Rust file with the file on disk, keeping its CUSTOM
/// blocks and hand declarations. The file on disk is formatted first (a file an older generator
/// wrote unformatted then lines up with the new text); when that formatting is refused, the
/// file is merged as it is. Bumps `custom_warnings` for hand lines outside the markers.
fn merge_rust(
    full_path: &Path,
    content: &str,
    pass: &FormatPass<'_>,
    custom_warnings: &mut usize,
) -> Result<String> {
    let pb = pass.pb;
    let existing = match fs::read_to_string(full_path) {
        Ok(text) => Some(pass.formatter.format(&text).unwrap_or(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(e)
                .with_context(|| format!("Failed to read existing file {}", full_path.display()))
        }
    };
    let merged = match &existing {
        None => content.to_string(),
        Some(existing) => {
            let is_mod_rs = full_path.file_name().is_some_and(|n| n == "mod.rs");
            let merged = merge_rust_text(content, existing, is_mod_rs);
            report_carried_and_unprotected(full_path, &merged, existing, pb, custom_warnings);
            merged.content
        }
    };
    let (merged, dropped) = drop_duplicate_mod_declarations(&merged);
    for decl in &dropped {
        pb.println(format!(
            "  {} {} declared `{}` twice; kept one copy, the CUSTOM block's when there is one. Declare the file `user_owned` so the index leaves it to you.",
            "⚠".yellow(),
            full_path.display(),
            decl
        ));
    }
    Ok(merged)
}

/// Print the hand lines the merge moved into the trailing CUSTOM block, and warn about hand
/// lines outside the markers that the written text will lose.
fn report_carried_and_unprotected(
    full_path: &Path,
    merged: &RustMerge,
    existing: &str,
    pb: &ProgressBar,
    custom_warnings: &mut usize,
) {
    if !merged.carried.is_empty() {
        pb.println(format!(
            "  {} {}: kept {} hand-written line(s) found outside the CUSTOM markers by moving them into its trailing CUSTOM block:",
            "ℹ".cyan(),
            full_path.display(),
            merged.carried.len()
        ));
        for line in &merged.carried {
            pb.println(format!("    {}", line.trim()));
        }
    }
    // Checked against the merged text, so only lines that will really
    // disappear are reported.
    let warnings = unprotected_lines(&merged.content, existing);
    if !warnings.is_empty() {
        *custom_warnings += warnings.len();
        pb.println(format!(
            "  {} {} has {} unprotected custom line(s) that will be lost:",
            "⚠".yellow(),
            full_path.display(),
            warnings.len()
        ));
        for (idx, line) in warnings.iter().take(5).enumerate() {
            pb.println(format!("    {}. {}", idx + 1, line.trim()));
        }
        if warnings.len() > 5 {
            pb.println(format!("    ... and {} more", warnings.len() - 5));
        }
        pb.println(format!(
            "    {} Keep hand-written code between a `// <<< CUSTOM` line and a `// END CUSTOM` line",
            "Tip:".cyan()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::GeneratedOutput;
    use globset::GlobSetBuilder;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "metaphor-schema-write-test-{}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("migrations")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    fn empty_user_owned() -> GlobSet {
        GlobSetBuilder::new().build().unwrap()
    }

    /// A module the regenerated index declares and the file's CUSTOM block declares too is
    /// written once: the pair is E0428 "defined multiple times".
    #[test]
    fn a_mod_declared_by_the_index_and_its_custom_block_is_written_once() {
        let dir = scratch_dir("doubled-mod");
        let index = PathBuf::from("src/repositories_mod.rs");
        std::fs::write(
            dir.join(&index),
            "pub mod user_repository;\n\n// <<< CUSTOM\npub mod store_profile_repository;\n// END CUSTOM\n",
        )
        .unwrap();
        let regenerated = "pub mod store_profile_repository;\npub mod user_repository;\n\n// <<< CUSTOM\n// END CUSTOM\n";
        let generated = GeneratedOutput {
            files: HashMap::from([(index.clone(), regenerated.to_string())]),
        };

        write_generated_files(
            &generated,
            &dir,
            &empty_user_owned(),
            true,
            false,
            true,
            true,
        )
        .unwrap();

        let written = std::fs::read_to_string(dir.join(&index)).unwrap();
        assert_eq!(
            written.matches("pub mod store_profile_repository;").count(),
            1,
            "{written}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn write_one(dir: &Path, rel: &Path, content: &str, merge_custom: bool) -> Result<WriteStats> {
        let mut files = HashMap::new();
        files.insert(rel.to_path_buf(), content.to_string());
        let generated = GeneratedOutput { files };
        write_generated_files(&generated, dir, &empty_user_owned(), true, false, false, merge_custom)
    }

    /// Generated Rust is written as rustfmt writes it, with and without the CUSTOM merge, and a
    /// second generation writes the same bytes.
    #[test]
    fn generated_rust_is_written_rustfmt_clean_and_stable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        let formatter = RustFormatter::for_root(dir);
        assert!(formatter.is_available(), "this test needs rustfmt on PATH");
        let generated = "//! Generated by metaphor-schema. Do not edit manually.\nuse std::fmt;use std::collections::HashMap;\npub struct A{pub x:u8,pub y:HashMap<String,u8>}\nimpl A{pub fn new(x:u8)->Self{Self{x,y:HashMap::new()}}}\n";
        for (merge_custom, name) in [(false, "src/whole.rs"), (true, "src/merged.rs")] {
            let rel = PathBuf::from(name);
            let stats = write_one(dir, &rel, generated, merge_custom)?;
            assert_eq!(stats.unformatted, 0);
            let first = std::fs::read_to_string(dir.join(&rel))?;
            assert_eq!(formatter.format(&first), Ok(first.clone()), "not rustfmt-clean:\n{first}");
            assert!(first.contains("    pub fn new(x: u8) -> Self {\n"), "{first}");
            write_one(dir, &rel, generated, merge_custom)?;
            let second = std::fs::read_to_string(dir.join(&rel))?;
            assert_eq!(first, second, "a second generation must write the same bytes");
        }
        Ok(())
    }

    /// Hand code in a CUSTOM block survives a formatted regeneration over a file an older
    /// generator wrote unformatted: it stays between its markers, nothing is reported as about
    /// to be lost, the result is rustfmt-clean, and regenerating again changes nothing.
    #[test]
    fn custom_blocks_survive_formatting_and_the_merge() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("src"))?;
        let formatter = RustFormatter::for_root(dir);
        let rel = PathBuf::from("src/service.rs");
        let on_disk = "//! Generated by metaphor-schema. Do not edit manually.\nuse crate::a::{B,C};\npub struct Svc{pub repo:B,\n    // <<< CUSTOM FIELDS\n    pub  extra:C,\n    // END CUSTOM\n}\nimpl Svc{pub fn get(&self)->u8{1}\n    // <<< CUSTOM METHODS START >>>\n    pub fn hand( &self )->u8{ self.get()+1 }\n    // <<< CUSTOM METHODS END >>>\n}\n";
        std::fs::write(dir.join(&rel), on_disk)?;
        let generated = "//! Generated by metaphor-schema. Do not edit manually.\nuse crate::a::{B,C};\npub struct Svc{pub repo:B,\n    // <<< CUSTOM FIELDS\n    // END CUSTOM\n}\nimpl Svc{pub fn get(&self)->u8{2}\n    // <<< CUSTOM METHODS START >>>\n    // <<< CUSTOM METHODS END >>>\n}\n";

        let stats = write_one(dir, &rel, generated, true)?;
        let first = std::fs::read_to_string(dir.join(&rel))?;
        assert_eq!(stats.custom_warnings, 0, "{first}");
        assert_eq!(stats.unformatted, 0, "{first}");
        assert!(
            first.contains("    // <<< CUSTOM FIELDS\n    pub extra: C,\n    // END CUSTOM\n"),
            "{first}"
        );
        assert!(
            first.contains("    // <<< CUSTOM METHODS START >>>\n    pub fn hand(&self) -> u8 {\n        self.get() + 1\n    }\n    // <<< CUSTOM METHODS END >>>\n"),
            "{first}"
        );
        assert!(first.contains("        2\n"), "the regenerated body is written: {first}");
        assert_eq!(formatter.format(&first), Ok(first.clone()), "not rustfmt-clean:\n{first}");

        write_one(dir, &rel, generated, true)?;
        assert_eq!(std::fs::read_to_string(dir.join(&rel))?, first);
        Ok(())
    }

    /// Council 2026-07-28 (regression): a migration already on disk must NEVER be
    /// overwritten — not even under `--force`. Rewriting an applied CREATE would
    /// brick any DB that already applied the original bytes (sqlx ChecksumMismatch);
    /// a schema change to an existing table lands as a NEW forward migration.
    #[test]
    fn force_does_not_overwrite_existing_migration() {
        let dir = scratch_dir("force-mig-immutable");
        let mig = PathBuf::from("migrations/20260101000000_create_foo.up.sql");
        let applied = "-- Generated by metaphor-schema\n-- APPLIED bytes\nCREATE TABLE buying.foo (id uuid);\n";
        std::fs::write(dir.join(&mig), applied).unwrap();

        // The generator now emits DIFFERENT bytes for the same path (a fold).
        let folded = "-- Generated by metaphor-schema\n-- FOLDED bytes\nCREATE TABLE buying.foo (id uuid, company_id uuid NOT NULL);\n".to_string();
        // A non-migration file that SHOULD still be overwritten under --force.
        let code = PathBuf::from("src/notes.txt");
        std::fs::write(dir.join(&code), "old").unwrap();

        let mut files = HashMap::new();
        files.insert(mig.clone(), folded);
        files.insert(code.clone(), "new".to_string());
        let generated = GeneratedOutput { files };

        let _ = write_generated_files(&generated, &dir, &empty_user_owned(), true, false, true, true)
            .unwrap();

        // Migration kept its applied bytes (immutable).
        let on_disk = std::fs::read_to_string(dir.join(&mig)).unwrap();
        assert!(
            on_disk.contains("APPLIED bytes") && !on_disk.contains("FOLDED"),
            "--force must not overwrite an existing migration; got:\n{on_disk}"
        );
        // Non-migration file WAS overwritten (control).
        assert_eq!(
            std::fs::read_to_string(dir.join(&code)).unwrap(),
            "new",
            "--force should still overwrite non-migration files"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A migration NOT yet on disk (brand-new module / new table) is still written,
    /// so initial generation and new-forward-migration generation keep working.
    #[test]
    fn force_writes_brand_new_migration() {
        let dir = scratch_dir("force-mig-new");
        let mig = PathBuf::from("migrations/20260101000000_create_bar.up.sql");
        let bytes =
            "-- Generated by metaphor-schema\nCREATE TABLE buying.bar (id uuid);\n".to_string();
        let mut files = HashMap::new();
        files.insert(mig.clone(), bytes.clone());
        let generated = GeneratedOutput { files };

        let _ = write_generated_files(&generated, &dir, &empty_user_owned(), true, false, true, true)
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.join(&mig)).unwrap(),
            bytes,
            "a migration not yet on disk should be written"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The orphan report: a `.rs` file on disk that no generator emits and the
    /// manifest does not declare user-owned is reported; generated and
    /// user-owned files are not.
    #[test]
    fn full_run_reports_orphaned_source_files() {
        let dir = scratch_dir("orphan-report");
        std::fs::create_dir_all(dir.join("src/application/subscriptions")).unwrap();

        let generated_rs = PathBuf::from("src/lib.rs");
        std::fs::write(dir.join(&generated_rs), "generated").unwrap();
        let orphan = PathBuf::from("src/application/subscriptions/mod.rs");
        std::fs::write(dir.join(&orphan), "stale").unwrap();
        let owned = PathBuf::from("src/application/service/hand_written.rs");
        std::fs::create_dir_all(dir.join(&owned).parent().unwrap()).unwrap();
        std::fs::write(dir.join(&owned), "hand").unwrap();

        let mut files = HashMap::new();
        files.insert(generated_rs, "// emitted".to_string());
        let generated = GeneratedOutput { files };

        let mut user_owned = GlobSetBuilder::new();
        user_owned.add(globset::Glob::new("src/application/service/**").unwrap());
        let user_owned = user_owned.build().unwrap();

        let stats =
            write_generated_files(&generated, &dir, &user_owned, true, false, true, true).unwrap();

        assert_eq!(
            stats.orphans, 1,
            "exactly the stale subscriptions file should be reported"
        );

        // A non-full run (filtered) never reports: the partial emission would
        // flag everything outside the filter.
        let stats_filtered =
            write_generated_files(&generated, &dir, &user_owned, true, false, false, true).unwrap();
        assert_eq!(stats_filtered.orphans, 0, "filtered runs skip the report");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Retired generated output is removed: an orphan that carries the generator's
    /// do-not-edit header, holds no CUSTOM content and is committed unchanged in git.
    /// Anything else stays and is reported, since deleting it could lose work.
    #[test]
    fn full_run_removes_only_retired_generated_files_git_can_restore() {
        let dir = scratch_dir("retired-removal");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        let write = |rel: &str, body: &str| {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        let header = "//! Old handlers\n//!\n//! Generated by metaphor-schema. Do not edit manually.\n";
        write("src/presentation/http/old_handler.rs", &format!("{header}pub fn old() {{}}\n"));
        write("src/presentation/http/scaffold.rs", "//! Generated by metaphor-schema. Safe to edit.\npub fn s() {}\n");
        write("src/presentation/http/kept_custom.rs", &format!("{header}// <<< CUSTOM\npub fn hand() {{}}\n// END CUSTOM\n"));
        write("src/presentation/http/edited.rs", &format!("{header}pub fn e() {{}}\n"));
        // A retired target's directory: an older header and a bare module index retire too,
        // a scaffold and a hand file there do not.
        write("src/application/workflows/onboarding_workflow.rs", "//! Onboarding flow\n//!\n//! Generated by metaphor-schema\npub struct Flow;\n");
        write("src/application/workflows/mod.rs", "mod onboarding_workflow;\n\npub use onboarding_workflow::{Flow};\n");
        write("src/application/triggers/order_triggers.rs", "//! Auto-generated by backbone-cli. Do not edit manually.\npub struct T;\n");
        write("src/application/triggers/hand.rs", "pub fn hand() {}\n");
        write("src/application/triggers/scaffold.rs", "//! Generated by metaphor-schema. Safe to edit.\npub fn s() {}\n");
        git(&["add", "-A"]);
        git(&["commit", "-qm", "seed"]);
        write("src/presentation/http/edited.rs", &format!("{header}pub fn e() {{ /* local edit */ }}\n"));
        write("src/presentation/http/untracked.rs", &format!("{header}pub fn u() {{}}\n"));

        let mut files = HashMap::new();
        files.insert(PathBuf::from("src/lib.rs"), "// emitted".to_string());
        let generated = GeneratedOutput { files };
        let stats = write_generated_files(&generated, &dir, &empty_user_owned(), true, false, true, true).unwrap();

        assert!(!dir.join("src/presentation/http/old_handler.rs").exists(), "retired output is removed");
        for kept in ["scaffold.rs", "kept_custom.rs", "edited.rs", "untracked.rs"] {
            assert!(dir.join("src/presentation/http").join(kept).exists(), "{kept} must stay");
        }
        for gone in ["src/application/workflows/onboarding_workflow.rs", "src/application/workflows/mod.rs", "src/application/triggers/order_triggers.rs"] {
            assert!(!dir.join(gone).exists(), "{gone} is retired target output");
        }
        for kept in ["hand.rs", "scaffold.rs"] {
            assert!(dir.join("src/application/triggers").join(kept).exists(), "{kept} must stay");
        }
        assert_eq!(stats.retired, 4);
        assert_eq!(stats.orphans, 6, "what stays is still reported");
        let _ = std::fs::remove_dir_all(&dir);
    }

}

#[cfg(test)]
mod custom_code_tests {
    use super::holds_custom_code;

    #[test]
    fn a_doc_comment_naming_the_marker_opens_no_zone() {
        let text = "//! Extend in the `// <<< CUSTOM` zone.\n\nuse a::b;\npub fn f() {}\n// <<< CUSTOM\n// END CUSTOM\n";
        assert!(!holds_custom_code(text));
    }

    #[test]
    fn code_inside_a_zone_is_hand_code() {
        assert!(holds_custom_code("// <<< CUSTOM\nfn mine() {}\n// END CUSTOM\n"));
        assert!(!holds_custom_code("// <<< CUSTOM\n// a note\n// END CUSTOM\n"));
    }
}
