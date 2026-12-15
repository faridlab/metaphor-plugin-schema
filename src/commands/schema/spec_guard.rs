//! `metaphor schema spec-guard`: hold a crate's tests to its hook files.
//!
//! `check` (the default) fails when a list of the spec drift ratchet gains an entry its baseline
//! does not hold; `--update` rewrites the baseline; `skeleton` prints test stubs; `report` counts
//! the gaps per hook file. The lists and their rules are in `crate::rules::spec_guard`; this is
//! the edge that reads the files, prints, and writes the baseline.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::rules::spec_guard::corpus::{is_test_file, Corpus};
use crate::rules::spec_guard::{
    findings, judge, lists, parse_baseline, raised, render_baseline, report, skeleton, Failure,
    Section, Spec,
};

use super::discovery::{find_module_schema_path, find_schema_files};
use super::module_loader::build_module_schema;

/// How the command names itself in what it prints.
const COMMAND: &str = "metaphor schema spec-guard";

/// What the guard does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum SpecGuardMode {
    /// Fail on an entry the baseline does not hold (with `--update`, rewrite the baseline).
    #[default]
    Check,
    /// Print test stubs for `--hook` files or `--rule` ids.
    Skeleton,
    /// Count the gaps per hook file.
    Report,
}

/// The command's arguments.
#[derive(Debug, Clone)]
pub struct SpecGuardArgs {
    /// Module name or path to the schema directory.
    pub module: String,
    /// What to do.
    pub mode: SpecGuardMode,
    /// Rewrite the baseline instead of checking against it.
    pub update: bool,
    /// Skeleton: hook file names.
    pub hooks: Vec<String>,
    /// Skeleton: rule ids.
    pub rules: Vec<String>,
    /// Skeleton: only what has no test yet.
    pub missing: bool,
    /// The baseline file, relative to the crate root.
    pub baseline: String,
    /// Update: refuse an entry new against this git ref's baseline.
    pub base: Option<String>,
    /// Skeleton: the function a machine stub calls to load the spec.
    pub loader: String,
}

/// Print a failure's `fix:` and `see:` lines.
fn fix_lines(failure: Failure) {
    eprintln!("  fix: {}", failure.fix());
    eprintln!("  see: {}", failure.see());
}

/// A file's text, invalid UTF-8 replaced; `None` when it cannot be read (it does not exist).
fn read_text(path: &Path) -> Option<String> {
    // A file that cannot be read counts as missing: the guard reports the pointer or skips the
    // test file, and never passes because of it.
    std::fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The tests under `root`, each as its path relative to the root and its text.
fn test_files(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for dir in ["tests", "src"] {
        for entry in walkdir::WalkDir::new(root.join(dir))
            .sort_by_file_name()
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(root) else {
                continue;
            };
            if !is_test_file(relative) {
                continue;
            }
            if let Some(text) = read_text(entry.path()) {
                out.push((relative.to_string_lossy().into_owned(), text));
            }
        }
    }
    out
}

/// The baseline at `base` (`git show <base>:./<file>` from the crate root); `None` when the ref
/// holds no such file.
fn baseline_at(root: &Path, base: &str, file: &str) -> Result<Option<String>> {
    let shown = Command::new("git")
        .arg("show")
        .arg(format!("{base}:./{file}"))
        .current_dir(root)
        .output()
        .context("running git show for the base's baseline")?;
    Ok(shown
        .status
        .success()
        .then(|| String::from_utf8_lossy(&shown.stdout).into_owned()))
}

/// Run the guard.
///
/// # Errors
///
/// When the schema cannot be read, a check finds an entry the baseline does not hold, an update
/// is refused, or a skeleton names nothing the spec declares.
pub fn execute_spec_guard(args: &SpecGuardArgs) -> Result<()> {
    let schema_path = find_module_schema_path(&args.module)?;
    let (schema, _) =
        match find_schema_files(&schema_path).and_then(|f| build_module_schema(&args.module, &f)) {
            Ok(read) => read,
            Err(e) => {
                eprintln!("spec-guard: the schema could not be read: {e:#}");
                fix_lines(Failure::SchemaFailed);
                bail!("spec guard: the schema could not be read");
            }
        };
    let root: PathBuf = super::doctor::locate_consumer_root(&schema_path).unwrap_or(schema_path);
    let spec = Spec::from_register(&schema.rule_register);
    let files = test_files(&root);
    let corpus = Corpus::from_files(files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let read = |p: &str| read_text(&root.join(p));
    match args.mode {
        SpecGuardMode::Skeleton => run_skeleton(args, &spec, &corpus),
        SpecGuardMode::Report => {
            print!("{}", report(&findings(&spec, &corpus, &read)));
            Ok(())
        }
        SpecGuardMode::Check if args.update => run_update(args, &root, &spec, &corpus, &read),
        SpecGuardMode::Check => run_check(args, &root, &spec, &corpus, &read),
    }
}

fn run_check(
    args: &SpecGuardArgs,
    root: &Path,
    spec: &Spec,
    corpus: &Corpus,
    read: &impl Fn(&str) -> Option<String>,
) -> Result<()> {
    let found = findings(spec, corpus, read);
    let baseline = parse_baseline(&read_text(&root.join(&args.baseline)).unwrap_or_default());
    let verdict = judge(&found, &baseline);
    for (section, entries) in &verdict.new {
        eprintln!(
            "FAIL spec guard: {} new in {}",
            entries.len(),
            section.as_str()
        );
        for (entry, place) in entries {
            eprintln!("  {entry}  ({place})");
        }
        if matches!(
            section,
            Section::CodesWithoutTest | Section::RulesWithoutTest
        ) {
            let mut ids: Vec<&str> = entries
                .iter()
                .filter_map(|(_, p)| p.rsplit(", ").next())
                .collect();
            ids.sort_by(|a, b| crate::rules::spec_guard::natural_cmp(a, b));
            ids.dedup();
            let flags: Vec<String> = ids.iter().take(6).map(|i| format!("--rule {i}")).collect();
            eprintln!(
                "  stubs to start from: {COMMAND} skeleton {}",
                flags.join(" ")
            );
        }
        fix_lines(Failure::New(*section));
    }
    if corpus.stub_count() > 0 {
        let files: Vec<String> = corpus
            .stubs
            .iter()
            .map(|(p, n)| format!("{p} ({n})"))
            .collect();
        println!(
            "note spec guard: {} unwritten skeleton stub(s), not counted as tests: {}",
            corpus.stub_count(),
            files.join(", ")
        );
    }
    if !verdict.passes() {
        bail!("spec guard: the tests no longer cover what the hook files declare");
    }
    let counts: Vec<String> = Section::ALL
        .iter()
        .map(|s| format!("{} {}", s.as_str(), found.get(s).map_or(0, BTreeMap::len)))
        .collect();
    println!(
        "ok   spec guard: {} rules, {} machines; {}",
        spec.rules.len(),
        spec.machines.len(),
        counts.join(", ")
    );
    if !verdict.covered.is_empty() {
        let shrunk: Vec<String> = verdict
            .covered
            .iter()
            .map(|(s, n)| format!("{} -{n}", s.as_str()))
            .collect();
        println!(
            "note spec guard: covered since the baseline ({}); run `{COMMAND} --update` and commit {}",
            shrunk.join(", "),
            args.baseline
        );
    }
    Ok(())
}

fn run_update(
    args: &SpecGuardArgs,
    root: &Path,
    spec: &Spec,
    corpus: &Corpus,
    read: &impl Fn(&str) -> Option<String>,
) -> Result<()> {
    let now = lists(&findings(spec, corpus, read));
    if let Some(base) = &args.base {
        match baseline_at(root, base, &args.baseline)? {
            Some(text) => {
                let added = raised(&now, &parse_baseline(&text));
                let reason = std::env::var("BASELINE_RAISE_REASON").unwrap_or_default();
                if !added.is_empty() && reason.trim().is_empty() {
                    eprintln!(
                        "spec-guard: --update REFUSED: {} entry(ies) new against {base}:",
                        added.len()
                    );
                    for (section, entry) in &added {
                        eprintln!("  {}: {entry}", section.as_str());
                    }
                    eprintln!("  {} is unchanged", args.baseline);
                    fix_lines(Failure::UpdateRefused);
                    bail!("spec guard: the update would raise the baseline");
                }
            }
            None => println!(
                "note spec guard: {base} holds no {}; nothing to compare with",
                args.baseline
            ),
        }
    }
    let path = root.join(&args.baseline);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&path, render_baseline(&now, COMMAND))
        .with_context(|| format!("writing {}", path.display()))?;
    let counts: Vec<String> = Section::ALL
        .iter()
        .map(|s| format!("{} {}", s.as_str(), now.get(s).map_or(0, BTreeSet::len)))
        .collect();
    println!(
        "spec-guard: {} written ({})",
        args.baseline,
        counts.join(", ")
    );
    Ok(())
}

fn run_skeleton(args: &SpecGuardArgs, spec: &Spec, corpus: &Corpus) -> Result<()> {
    let hook_names: Vec<String> = args
        .hooks
        .iter()
        .map(|h| {
            Path::new(h)
                .file_name()
                .map_or_else(|| h.clone(), |n| n.to_string_lossy().into_owned())
        })
        .collect();
    let mut unknown: Vec<&str> = args
        .rules
        .iter()
        .filter(|id| !spec.rules.iter().any(|r| &r.id == *id))
        .map(String::as_str)
        .collect();
    unknown.extend(
        hook_names
            .iter()
            .filter(|h| {
                !spec.rules.iter().any(|r| &r.hook == *h)
                    && !spec.machines.iter().any(|m| &m.hook == *h)
            })
            .map(String::as_str),
    );
    if !unknown.is_empty() {
        eprintln!(
            "spec-guard: no such rule or hook file: {}",
            unknown.join(", ")
        );
        fix_lines(Failure::UnknownTarget);
        bail!("spec guard: nothing declared by that name");
    }
    if args.rules.is_empty() && hook_names.is_empty() {
        eprintln!("spec-guard: name what to write stubs for: --hook <file> or --rule <id>");
        fix_lines(Failure::NoTarget);
        bail!("spec guard: no hook file or rule named");
    }
    let uncovered = |r: &&crate::rules::spec_guard::SpecRule| {
        !corpus.names(&r.id) || (r.has_code() && !corpus.names(&r.code))
    };
    let mut rules: Vec<_> = spec
        .rules
        .iter()
        .filter(|r| args.rules.contains(&r.id) || hook_names.contains(&r.hook))
        .collect();
    let mut machines: Vec<_> = spec
        .machines
        .iter()
        .filter(|m| hook_names.contains(&m.hook))
        .collect();
    if args.missing {
        rules.retain(uncovered);
        machines.retain(|m| !corpus.loads.contains(&m.key()));
    }
    println!("{}", skeleton::render(&rules, &machines, &args.loader));
    Ok(())
}
