//! What the tests of a crate name: the words they use and the state machines they load, with the
//! unwritten skeleton stubs left out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// The mark every skeleton stub carries until its test is written.
pub const SKELETON_MARK: &str = "spec-skeleton";

/// A word as the guard counts it: a code, a rule id or an identifier.
#[allow(
    clippy::expect_used,
    reason = "a constant pattern, checked by the tests; never built from input"
)]
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").expect("a valid pattern"));

/// `Machine::load("tawar.hook.yaml", "Tawar", "state")`, or the same three strings as a tuple of
/// a table a test loads in a loop.
#[allow(
    clippy::expect_used,
    reason = "a constant pattern, checked by the tests; never built from input"
)]
static MACHINE_LOAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""([\w.-]+\.hook\.yaml)"\s*,\s*"(\w+)"\s*,\s*"(\w+)""#).expect("a valid pattern")
});

/// Whether `relative`, a path under the crate root, is a test: a `.rs` or `.sql` file under
/// `tests/`, or a test file under `src/` (`*_tests.rs`, `tests.rs`, or any `.rs` in a `tests`
/// folder).
#[must_use]
pub fn is_test_file(relative: &Path) -> bool {
    let ext = relative.extension().and_then(|e| e.to_str());
    let mut parts = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy());
    match parts.next().as_deref() {
        Some("tests") => matches!(ext, Some("rs" | "sql")),
        Some("src") if ext == Some("rs") => {
            let name = relative
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            let in_tests_folder = relative
                .parent()
                .is_some_and(|p| p.components().any(|c| c.as_os_str() == "tests"));
            name.ends_with("_tests.rs") || name == "tests.rs" || in_tests_folder
        }
        _ => false,
    }
}

/// The text of a test file without its unwritten stubs: from a line that starts with the mark
/// (`// spec-skeleton ` or `#[ignore = "spec-skeleton`) to the next line that is a lone `}` at
/// that line's indent. Answers the rest and how many stubs were dropped.
#[must_use]
pub fn without_skeletons(text: &str) -> (String, usize) {
    let comment_mark = format!("// {SKELETON_MARK} ");
    let ignore_mark = format!("#[ignore = \"{SKELETON_MARK}");
    let mut kept = Vec::new();
    let mut stubs = 0;
    let mut closing: Option<String> = None;
    for line in text.lines() {
        if let Some(end) = &closing {
            if line.trim_end() == end {
                closing = None;
            }
            continue;
        }
        let bare = line.trim_start();
        if bare.starts_with(&comment_mark) || bare.starts_with(&ignore_mark) {
            stubs += 1;
            let indent = line.len() - bare.len();
            closing = Some(format!("{}}}", line.get(..indent).unwrap_or_default()));
            continue;
        }
        kept.push(line);
    }
    (kept.join("\n"), stubs)
}

/// What the tests name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Corpus {
    /// Every word of every test, skeletons left out.
    pub words: BTreeSet<String>,
    /// Every machine a test loads, as `<hook file> <Entity>.<field>`.
    pub loads: BTreeSet<String>,
    /// Per test file, the unwritten stubs it still holds.
    pub stubs: BTreeMap<String, usize>,
}

impl Corpus {
    /// The corpus of the given test files, each as its path (for the stub note) and its text.
    #[must_use]
    pub fn from_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut corpus = Self::default();
        for (path, raw) in files {
            let (text, dropped) = without_skeletons(raw);
            if dropped > 0 {
                corpus.stubs.insert(path.to_string(), dropped);
            }
            corpus
                .words
                .extend(WORD.find_iter(&text).map(|m| m.as_str().to_string()));
            corpus.loads.extend(
                MACHINE_LOAD
                    .captures_iter(&text)
                    .map(|c| format!("{} {}.{}", &c[1], &c[2], &c[3])),
            );
        }
        corpus
    }

    /// Whether a test names `word` as a whole word.
    #[must_use]
    pub fn names(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    /// How many unwritten stubs the tests hold in all.
    #[must_use]
    pub fn stub_count(&self) -> usize {
        self.stubs.values().sum()
    }
}

#[cfg(test)]
#[path = "corpus_tests.rs"]
mod tests;
