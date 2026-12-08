//! Carry hand-written module declarations and re-exports across a `mod.rs`
//! regeneration.
//!
//! A generated `mod.rs` is rebuilt whole and only its CUSTOM regions are
//! re-inserted, yet in a `mod.rs` the `mod` / `use` lines are the whole
//! content: a hand line added outside the markers would vanish without a
//! word and break the build later with an unresolved import. Every such
//! top-level declaration that the regenerated text does not already declare
//! is moved into the file's trailing CUSTOM block, so it survives this run
//! and is protected on the next.

use std::collections::HashSet;

use super::markers::{is_custom_end_marker, is_custom_start_marker, strip_line_comment};
use super::single_marker::protected_line_mask;

/// One top-level `mod` or `use` declaration, possibly spanning several lines
/// (`pub use a::{` … `};`).
struct Declaration {
    /// Index of the declaration's first line.
    start: usize,
    /// Index one past its last line.
    end: usize,
    /// Identities used to spot a duplicate: `mod <name>;` for a module (any
    /// visibility declares the same module), and `use <path>;` for each path
    /// an import brings in, so `use a::{B, C};` has the two keys `use a::B;`
    /// and `use a::C;` and is covered by two single-path lines, and the
    /// reverse. Visibility and trailing comments are not part of a key.
    keys: Vec<String>,
    /// The visibility the declaration was written with (`pub `, `pub(crate) `
    /// or empty), to rebuild an import of only some of its paths.
    visibility: String,
}

/// The lines of `existing` to carry into the regenerated `mod.rs`: each
/// top-level `mod` / `use` declaration outside every CUSTOM region that
/// declares something neither `generated` nor a CUSTOM region of `existing`
/// already declares, with its attached `#[...]` attribute and `///` doc
/// lines, in file order. A declaration is carried verbatim when none of it is
/// declared elsewhere; an import of which only some paths are (an old
/// generated `pub use a::{B, C};` the generator now writes as `pub use a::B;`
/// beside a hand-added `C`) is rewritten to import only the rest, since
/// carrying it whole would import the others twice.
pub(super) fn carried_declarations(existing: &str, generated: &str) -> Vec<String> {
    let existing_lines: Vec<&str> = existing.lines().collect();
    let protected = protected_line_mask(&existing_lines);
    let generated_lines: Vec<&str> = generated.lines().collect();

    let mut declared: HashSet<String> = declarations(&generated_lines)
        .into_iter()
        .flat_map(|d| d.keys)
        .collect();
    let existing_decls = declarations(&existing_lines);
    let is_protected = |d: &Declaration| {
        protected
            .get(d.start..d.end)
            .is_some_and(|m| m.iter().any(|p| *p))
    };
    declared.extend(
        existing_decls
            .iter()
            .filter(|d| is_protected(d))
            .flat_map(|d| d.keys.iter().cloned()),
    );

    let mut carried = Vec::new();
    for decl in existing_decls {
        if is_protected(&decl) {
            continue;
        }
        let total = decl.keys.len();
        let fresh: Vec<String> = decl
            .keys
            .into_iter()
            .filter(|k| declared.insert(k.clone()))
            .collect();
        if fresh.is_empty() {
            continue;
        }
        let first = attached_prefix_start(&existing_lines, &protected, decl.start);
        if fresh.len() == total {
            if let Some(span) = existing_lines.get(first..decl.end) {
                carried.extend(span.iter().map(|l| (*l).to_string()));
            }
        } else {
            if let Some(prefix) = existing_lines.get(first..decl.start) {
                carried.extend(prefix.iter().map(|l| (*l).to_string()));
            }
            carried.push(import_of(&decl.visibility, &fresh));
        }
    }
    carried
}

/// One `use` line importing exactly the paths of `keys` (each `use <path>;`).
fn import_of(visibility: &str, keys: &[String]) -> String {
    let paths: Vec<&str> = keys
        .iter()
        .filter_map(|k| k.strip_prefix("use ").and_then(|k| k.strip_suffix(';')))
        .collect();
    match paths.as_slice() {
        [one] => format!("{visibility}use {one};"),
        many => format!("{visibility}use {{{}}};", many.join(", ")),
    }
}

/// Insert `carried` lines into `merged`: before the END marker of the
/// trailing CUSTOM block when the file ends with one, otherwise in a new
/// `// <<< CUSTOM` … `// END CUSTOM` block appended at the end. Either way
/// the lines sit in a region the next merge keeps.
pub(super) fn insert_into_trailing_block(merged: &str, carried: &[String]) -> String {
    if carried.is_empty() {
        return merged.to_string();
    }
    let mut lines: Vec<String> = merged.lines().map(str::to_string).collect();
    let last_code = lines.iter().rposition(|l| !l.trim().is_empty());
    let trailing_end = last_code.filter(|&i| {
        lines.get(i).is_some_and(|l| is_custom_end_marker(l))
            && lines
                .get(..i)
                .is_some_and(|before| before.iter().any(|l| is_custom_start_marker(l)))
    });
    if let Some(end) = trailing_end {
        lines.splice(end..end, carried.iter().cloned());
    } else {
        // Trailing blank lines are dropped and none is added before the
        // block: the next merge re-places the block right after its anchor
        // line, and matching that layout now keeps regeneration byte-stable.
        lines.truncate(last_code.map_or(0, |i| i + 1));
        lines.push("// <<< CUSTOM - declarations kept from outside the CUSTOM markers".to_string());
        lines.extend(carried.iter().cloned());
        lines.push("// END CUSTOM".to_string());
    }
    let mut out = lines.join("\n");
    if merged.ends_with('\n') || merged.is_empty() {
        out.push('\n');
    }
    out
}

/// Every complete top-level `mod` / `use` declaration in `lines`. A
/// declaration must start at column 0 (an indented one belongs to an inline
/// module or a function body and cannot be moved to the top level), and an
/// inline module (`mod x { … }`) is not a declaration.
fn declarations(lines: &[&str]) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        let Some(mut key) = declaration_head(line) else {
            i += 1;
            continue;
        };
        let mut text = strip_line_comment(line).trim().to_string();
        let mut end = i + 1;
        // Multi-line import: gather lines until the closing `;`, stopping at
        // a CUSTOM marker so a declaration never straddles a region.
        while !key.ends_with(';') {
            match lines.get(end) {
                Some(next) if !is_custom_start_marker(next) && !is_custom_end_marker(next) => {
                    key.push_str(&compact(strip_line_comment(next)));
                    text.push(' ');
                    text.push_str(strip_line_comment(next).trim());
                    end += 1;
                }
                _ => break,
            }
        }
        if key.ends_with(';') {
            let code = strip_visibility(&text);
            let visibility = match text.get(..text.len() - code.len()).map(str::trim_end) {
                Some(v) if !v.is_empty() => format!("{v} "),
                _ => String::new(),
            };
            let keys = match code.strip_prefix("use ") {
                Some(tree) => {
                    let tree = normalize_use_tree(tree.trim_end().trim_end_matches(';'));
                    let mut paths = Vec::new();
                    expand_use_tree("", &tree, &mut paths);
                    paths.into_iter().map(|p| format!("use {p};")).collect()
                }
                None => vec![key],
            };
            out.push(Declaration {
                start: i,
                end,
                keys,
                visibility,
            });
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// The key prefix of a top-level declaration line, or `None` when the line
/// is not one. See [`Declaration::key`].
fn declaration_head(line: &str) -> Option<String> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let code = strip_line_comment(line).trim();
    let code = strip_visibility(code);
    if let Some(rest) = code.strip_prefix("mod ") {
        let name = rest.trim().strip_suffix(';')?.trim();
        if name.is_empty() || name.contains(|c: char| !(c.is_alphanumeric() || c == '_')) {
            return None;
        }
        return Some(format!("mod {name};"));
    }
    code.strip_prefix("use ")
        .map(|rest| format!("use {}", compact(rest)))
}

/// `code` without a leading `pub` / `pub(...)` visibility.
fn strip_visibility(code: &str) -> &str {
    if let Some(rest) = code.strip_prefix("pub(") {
        return rest
            .split_once(')')
            .map_or(code, |(_, after)| after.trim_start());
    }
    code.strip_prefix("pub ").map_or(code, str::trim_start)
}

/// `tree` with its whitespace collapsed: none around `::`, braces and commas,
/// one space elsewhere (`A as B` keeps its spaces).
fn normalize_use_tree(tree: &str) -> String {
    let collapsed = tree.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    let mut chars = collapsed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' {
            let next_tight = chars
                .peek()
                .is_some_and(|n| matches!(n, ':' | '{' | '}' | ','));
            let prev_tight = out.ends_with([':', '{', '}', ',']);
            if next_tight || prev_tight {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Every path a normalized use tree imports, prefixed with `prefix`:
/// `a::{b, c::{d, self}}` gives `a::b`, `a::c::d` and `a::c`.
fn expand_use_tree(prefix: &str, tree: &str, out: &mut Vec<String>) {
    let Some(open) = tree.find('{').filter(|_| tree.ends_with('}')) else {
        if !tree.is_empty() {
            out.push(format!("{prefix}{tree}"));
        }
        return;
    };
    let head = format!("{prefix}{}", tree.get(..open).unwrap_or_default());
    let inner = tree.get(open + 1..tree.len() - 1).unwrap_or_default();
    let mut depth = 0usize;
    let mut item_start = 0;
    let mut items = Vec::new();
    for (idx, c) in inner.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(inner.get(item_start..idx).unwrap_or_default());
                item_start = idx + 1;
            }
            _ => {}
        }
    }
    items.push(inner.get(item_start..).unwrap_or_default());
    for item in items {
        if item == "self" {
            out.push(head.trim_end_matches("::").to_string());
        } else {
            expand_use_tree(&head, item, out);
        }
    }
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Index of the first line of the single-line `#[...]` attributes and `///`
/// doc comments directly above `start` that belong to the declaration there.
fn attached_prefix_start(lines: &[&str], protected: &[bool], start: usize) -> usize {
    let mut first = start;
    while let Some(prev) = first.checked_sub(1) {
        let attached = lines.get(prev).is_some_and(|l| {
            let t = l.trim_end();
            !l.starts_with(char::is_whitespace)
                && ((t.starts_with("#[") && t.ends_with(']')) || t.starts_with("///"))
        });
        if !attached || protected.get(prev).copied().unwrap_or(true) {
            break;
        }
        first = prev;
    }
    first
}
