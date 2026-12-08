//! Detect lines in an existing file that would be silently dropped on
//! regeneration because they sit outside `// <<< CUSTOM` markers.
//!
//! Used by the write loop to warn the user *before* a merge overwrites
//! their hand-edits — every unprotected line gets reported so the user
//! can wrap it in a CUSTOM block before the next regen.
//!
//! A line is **unprotected custom code** when ALL of these hold:
//!
//! - The merge does not carry it as part of a CUSTOM region (see
//!   [`protected_line_mask`]).
//! - It does NOT appear (trimmed) in the text that will be written.
//! - It does NOT match a boilerplate prefix (`pub fn`, `impl`, `//`, …)
//!   that varies cosmetically between regens. Module declarations and
//!   imports (`mod`, `pub mod`, `use`, `pub use`) are deliberately NOT
//!   boilerplate: a missing one breaks the build, and a reflowed one already
//!   matches the written text on its trimmed form.
//! - It is at least 3 chars long (filters out lone braces, semis, etc.).

use std::collections::HashSet;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::Path;

use super::single_marker::protected_line_mask;

/// The lines of the file at `existing_path` that will not survive when
/// `written_content` replaces it. Callers pass the final merged text so a
/// line the merge keeps (a CUSTOM region, a carried declaration) is not
/// reported.
#[cfg(test)]
fn detect_unprotected_custom_code(written_content: &str, existing_path: &Path) -> Vec<String> {
    if !existing_path.exists() {
        return Vec::new();
    }

    let existing_content = match fs::read_to_string(existing_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    unprotected_lines(written_content, &existing_content)
}

/// [`detect_unprotected_custom_code`] over the existing file's text, already in memory.
pub(in crate::commands::schema) fn unprotected_lines(
    written_content: &str,
    existing_content: &str,
) -> Vec<String> {
    let written_lines: HashSet<&str> = written_content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let boilerplate_prefixes = [
        "#[",
        "//",
        "}",
        "{",
        "pub struct ",
        "pub enum ",
        "pub trait ",
        "pub fn ",
        "pub async fn ",
        "impl ",
        "fn ",
        "async fn ",
        "struct ",
        "enum ",
        "trait ",
        "pub type ",
        "type ",
        "pub const ",
        "const ",
        "pub static ",
        "static ",
        "super::",
        "self::",
        "crate::",
        "extern ",
        "where ",
    ];

    let lines: Vec<&str> = existing_content.lines().collect();
    let protected = protected_line_mask(&lines);

    lines
        .iter()
        .zip(protected)
        .filter(|(line, is_protected)| {
            let trimmed = line.trim();
            !is_protected
                && trimmed.len() > 2
                && !written_lines.contains(trimmed)
                && !boilerplate_prefixes.iter().any(|p| trimmed.starts_with(p))
        })
        .map(|(line, _)| (*line).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(existing: &str, generated: &str, file_name: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file_name);
        std::fs::write(&path, existing).unwrap();
        detect_unprotected_custom_code(generated, &path)
    }

    #[test]
    fn reports_hand_pub_mod_line_missing_from_generated_text() {
        let existing =
            "pub mod order;\n// <<< CUSTOM\npub mod kept;\n// END CUSTOM\npub mod hand_added;\n";
        let generated = "pub mod order;\n// <<< CUSTOM\n// END CUSTOM\n";
        let found = detect(existing, generated, "mod.rs");
        assert_eq!(found, vec!["pub mod hand_added;".to_string()]);
    }

    #[test]
    fn reports_hand_use_line_in_a_non_mod_file() {
        let existing = "use crate::a::A;\nuse crate::extra::Extra;\nfn f() {}\n";
        let generated = "use crate::a::A;\nfn f() {}\n";
        let found = detect(existing, generated, "service.rs");
        assert_eq!(found, vec!["use crate::extra::Extra;".to_string()]);
    }
}
