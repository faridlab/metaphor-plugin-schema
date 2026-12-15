//! Whether an `enforced_by` pointer still points at something: a file that exists and, when the
//! pointer names one, a symbol that file defines.

use regex::{Regex, RegexBuilder};

/// What is wrong with a pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerProblem {
    /// The part before `::` is not a file path.
    NotAPath,
    /// The file does not exist.
    NoSuchFile,
    /// The file does not define the symbol after `::`.
    NoSuchSymbol,
}

impl PointerProblem {
    /// The problem in words, for the guard's report.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::NotAPath => "is not a file path",
            Self::NoSuchFile => "names a file that does not exist",
            Self::NoSuchSymbol => "names a symbol the file does not define",
        }
    }
}

/// Whether `path` looks like a file path: word characters, `.`, `/` and `-`, ending in an
/// extension.
fn is_path(path: &str) -> bool {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
    let Some((stem, ext)) = path.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && path.chars().all(allowed)
        && ext.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The pattern that finds a definition of `symbol` in a file with this extension: a Rust item,
/// an SQL object (case ignored), or for any other file the symbol as a word.
fn definition(path: &str, symbol: &str) -> Option<Regex> {
    let name = regex::escape(symbol);
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str());
    let (pattern, sql) = if ext == Some("rs") {
        (
            format!(r"\b(?:fn|struct|enum|trait|type|const|static|mod)\s+{name}\b"),
            false,
        )
    } else if ext == Some("sql") {
        (
            format!(
                r#"\b(?:function|procedure|table|trigger|view|index|policy|type|schema|constraint|sequence)\s+(?:if\s+not\s+exists\s+)?(?:[\w"]+\.)?"?{name}\b"#
            ),
            true,
        )
    } else {
        (format!(r"\b{name}\b"), false)
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(sql)
        .build()
        .ok()
}

/// What is wrong with `pointer` (`path/to/file.rs::symbol`, or a bare path), reading files
/// through `read`, which answers `None` for a file that does not exist. `None` when it is sound.
pub fn problem(pointer: &str, read: &impl Fn(&str) -> Option<String>) -> Option<PointerProblem> {
    let (path, symbol) = pointer.split_once("::").unwrap_or((pointer, ""));
    if !is_path(path) {
        return Some(PointerProblem::NotAPath);
    }
    let Some(text) = read(path) else {
        return Some(PointerProblem::NoSuchFile);
    };
    let last = symbol.rsplit("::").next().unwrap_or_default().trim();
    if last.is_empty() {
        return None;
    }
    let found = definition(path, last).is_some_and(|re| re.is_match(&text));
    (!found).then_some(PointerProblem::NoSuchSymbol)
}

#[cfg(test)]
#[path = "pointer_tests.rs"]
mod tests;
