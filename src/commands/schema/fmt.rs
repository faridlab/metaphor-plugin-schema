//! `metaphor schema fmt` — format a module's existing generated Rust files in place.
//!
//! A tree generated before the generator formatted its output holds unformatted files, and
//! regenerating them all to pick up formatting would also pull in every unrelated template
//! change since. This command runs only the formatter over the files already on disk.
//!
//! It touches a file only when the generator owns it, decided the way `schema undeclared` (and
//! the consumer's gate) decide it: a generator banner in its first lines, or a path a generation
//! emits. A file `user_owned` claims (every `*.ext.rs` included) is never touched, banner or not,
//! and neither is any other hand-written file. CUSTOM blocks are kept in place: a formatting
//! that would move code across a marker is refused ([`RustFormatter::format`]).
//!
//! `--check` writes nothing and exits non-zero when a file would change, like `cargo fmt
//! --check`. Exits non-zero, in either mode, when a generated file cannot be formatted.

use anyhow::{Context, Result};
use colored::Colorize;
use globset::GlobSet;
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use super::manifest::load_user_owned_globs;
use super::rustfmt::RustFormatter;
use super::undeclared::{banner_regex, has_generated_banner, module_claims, ModuleClaims};

/// The folders whose `.rs` files may be generated, as the consumer's gate scans them.
const SCANNED_ROOTS: &[&str] = &["src", "tests"];

pub(super) fn execute_fmt(module: &str, check: bool) -> Result<()> {
    println!("{} module: {}", "Format".green().bold(), module.cyan());
    let Some(ModuleClaims {
        consumer_root,
        generator_paths,
    }) = module_claims(module)?
    else {
        anyhow::bail!("no schema files found for {module}: nothing tells generated files apart");
    };
    let user_owned = load_user_owned_globs(&consumer_root)?;
    let formatter = RustFormatter::for_root(&consumer_root);
    if !formatter.is_available() {
        anyhow::bail!(
            "rustfmt is not available in {} (rustup component add rustfmt)",
            consumer_root.display()
        );
    }

    let banner = banner_regex()?;
    let selection = select_generated(&consumer_root, &generator_paths, &user_owned, &banner);
    println!(
        "  {} generated .rs file(s), rustfmt edition {}; {} hand-written or user_owned file(s) left alone",
        selection.generated.len(),
        formatter.edition(),
        selection.left_alone
    );
    let report = format_files(&consumer_root, &selection.generated, &formatter, check)?;

    let verb = if check {
        "would reformat"
    } else {
        "reformatted"
    };
    for rel in &report.changed {
        println!("  {} {}", format!("{verb}:").yellow(), rel.display());
    }
    for (rel, why) in &report.failed {
        println!("  {} {}: {why}", "not formatted:".red(), rel.display());
    }
    println!(
        "{} {} {verb}, {} already formatted, {} not formatted",
        "Complete:".green().bold(),
        report.changed.len(),
        report.clean,
        report.failed.len()
    );
    if !report.failed.is_empty() {
        anyhow::bail!(
            "{} generated file(s) could not be formatted",
            report.failed.len()
        );
    }
    if check && !report.changed.is_empty() {
        anyhow::bail!(
            "{} generated file(s) are not rustfmt-clean; run `metaphor schema fmt` to format them",
            report.changed.len()
        );
    }
    Ok(())
}

/// The generated files of a consumer tree, and how many other `.rs` files were left alone.
struct Selection {
    /// Paths relative to the root, sorted.
    generated: Vec<PathBuf>,
    left_alone: usize,
}

/// Every `.rs` file under [`SCANNED_ROOTS`] the generator owns: not `user_owned`, and carrying
/// the banner or sitting at a path the generator emits.
fn select_generated(
    root: &Path,
    generator_paths: &HashSet<PathBuf>,
    user_owned: &GlobSet,
    banner: &Regex,
) -> Selection {
    let mut generated = Vec::new();
    let mut left_alone = 0;
    for top in SCANNED_ROOTS {
        for entry in WalkDir::new(root.join(top))
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if !entry.file_type().is_file()
                || path.extension().and_then(|e| e.to_str()) != Some("rs")
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let owned_by_generator = !user_owned.is_match(rel)
                && (generator_paths.contains(rel)
                    || fs::read_to_string(path).is_ok_and(|t| has_generated_banner(&t, banner)));
            if owned_by_generator {
                generated.push(rel.to_path_buf());
            } else {
                left_alone += 1;
            }
        }
    }
    generated.sort();
    Selection {
        generated,
        left_alone,
    }
}

/// What a formatting pass found.
#[derive(Debug, Default)]
struct FmtReport {
    /// Files that were (or, under `--check`, would be) rewritten.
    changed: Vec<PathBuf>,
    /// Files already formatted.
    clean: usize,
    /// Files rustfmt refused, with the reason.
    failed: Vec<(PathBuf, String)>,
}

/// Format each of `files` (relative to `root`) in place, or only compare under `check`.
fn format_files(
    root: &Path,
    files: &[PathBuf],
    formatter: &RustFormatter,
    check: bool,
) -> Result<FmtReport> {
    let mut report = FmtReport::default();
    for rel in files {
        let path = root.join(rel);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        match formatter.format(&text) {
            Ok(pretty) if pretty == text => report.clean += 1,
            Ok(pretty) => {
                if !check {
                    fs::write(&path, pretty)
                        .with_context(|| format!("write {}", path.display()))?;
                }
                report.changed.push(rel.clone());
            }
            Err(err) => report.failed.push((rel.clone(), err.to_string())),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use globset::{Glob, GlobSetBuilder};

    const UNFORMATTED: &str = "fn  a( )->u8{1}\n";
    const FORMATTED: &str = "fn a() -> u8 {\n    1\n}\n";

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/domain/entity")).unwrap();
        fs::create_dir_all(root.join("src/application")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        let banner = "//! Generated by metaphor-schema. Do not edit manually.\n";
        // Generated: one by banner, one by path (no banner, like an entity struct).
        fs::write(
            root.join("src/domain/mod.rs"),
            format!("{banner}{UNFORMATTED}"),
        )
        .unwrap();
        fs::write(root.join("src/domain/entity/order.rs"), UNFORMATTED).unwrap();
        // Hand-written: user_owned with a stale banner, an extension file, an unclaimed file.
        fs::write(
            root.join("src/application/flow.rs"),
            format!("{banner}{UNFORMATTED}"),
        )
        .unwrap();
        fs::write(root.join("src/domain/entity/order.ext.rs"), UNFORMATTED).unwrap();
        fs::write(root.join("tests/hand.rs"), UNFORMATTED).unwrap();
        // Generated with a CUSTOM block holding unformatted hand code.
        fs::write(
            root.join("src/application/mod.rs"),
            format!(
                "{banner}pub mod b;\n// <<< CUSTOM\npub mod a;\nfn  hand( ){{}}\n// END CUSTOM\n"
            ),
        )
        .unwrap();
        dir
    }

    fn select(root: &Path) -> Selection {
        let mut owned = GlobSetBuilder::new();
        owned.add(Glob::new("src/application/flow.rs").unwrap());
        owned.add(Glob::new("src/**/*.ext.rs").unwrap());
        let claimed: HashSet<PathBuf> = [PathBuf::from("src/domain/entity/order.rs")].into();
        select_generated(
            root,
            &claimed,
            &owned.build().unwrap(),
            &banner_regex().unwrap(),
        )
    }

    #[test]
    fn selects_only_generated_files_and_never_user_owned_ones() {
        let dir = tree();
        let selection = select(dir.path());
        assert_eq!(
            selection.generated,
            vec![
                PathBuf::from("src/application/mod.rs"),
                PathBuf::from("src/domain/entity/order.rs"),
                PathBuf::from("src/domain/mod.rs"),
            ]
        );
        assert_eq!(selection.left_alone, 3);
    }

    #[test]
    fn check_reports_without_writing_and_fmt_leaves_hand_files_byte_identical() {
        let dir = tree();
        let root = dir.path();
        let formatter = RustFormatter::for_root(root);
        let files = select(root).generated;
        let snapshot = |p: &str| fs::read(root.join(p)).unwrap();
        let hand = [
            "src/application/flow.rs",
            "src/domain/entity/order.ext.rs",
            "tests/hand.rs",
        ];
        let hand_before: Vec<_> = hand.iter().map(|p| snapshot(p)).collect();
        let generated_before: Vec<_> = files
            .iter()
            .map(|p| fs::read(root.join(p)).unwrap())
            .collect();

        let checked = format_files(root, &files, &formatter, true).unwrap();
        assert_eq!(checked.changed.len(), 3, "{checked:?}");
        let generated_after_check: Vec<_> = files
            .iter()
            .map(|p| fs::read(root.join(p)).unwrap())
            .collect();
        assert_eq!(
            generated_before, generated_after_check,
            "--check must not write"
        );

        let written = format_files(root, &files, &formatter, false).unwrap();
        assert_eq!(written.changed.len(), 3);
        assert_eq!(snapshot("src/domain/entity/order.rs"), FORMATTED.as_bytes());
        let index = String::from_utf8(snapshot("src/application/mod.rs")).unwrap();
        assert!(
            index.ends_with("pub mod b;\n// <<< CUSTOM\npub mod a;\nfn hand() {}\n// END CUSTOM\n"),
            "{index}"
        );
        let hand_after: Vec<_> = hand.iter().map(|p| snapshot(p)).collect();
        assert_eq!(
            hand_before, hand_after,
            "hand-written and user_owned files must not change"
        );

        let again = format_files(root, &files, &formatter, true).unwrap();
        assert!(
            again.changed.is_empty() && again.failed.is_empty(),
            "{again:?}"
        );
        assert_eq!(again.clean, 3);
    }
}
