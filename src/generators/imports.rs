//! Dropping the imports a generated file does not use.
//!
//! A generator that starts every file from one import block would leave the names a particular
//! model does not need unused, and the generated `lib.rs` used to hide that behind a crate-wide
//! `#![allow(unused_imports)]`, which also hid real unused imports in hand code. A generator
//! whose block varies with the model passes its finished file through [`prune_unused_imports`]
//! instead.

use std::collections::HashSet;

/// Remove, from the top-level single-line `use` items of `src`, every imported name the rest of
/// the file never mentions; an item left with no name is removed with the `#[cfg(..)]` line
/// above it.
///
/// A name counts as used when it appears as a word, not as the tail of a path, outside the
/// top-level `use` lines and line comments (a mention in a string keeps it: the pass only drops
/// what is surely unused). A trait imported only
/// for its methods is never named, so a file that does that must not be pruned; `as _` imports,
/// globs and `self` are always kept.
pub(crate) fn prune_unused_imports(src: &str) -> String {
    let words: HashSet<&str> = src
        .lines()
        .filter(|l| !l.starts_with("use ") && !l.trim_start().starts_with("//"))
        .flat_map(unqualified_words)
        .collect();
    let mut out: Vec<String> = Vec::new();
    for line in src.lines() {
        let Some(pruned) = line
            .strip_prefix("use ")
            .and_then(|item| prune_item(item, &words))
        else {
            out.push(line.to_string());
            continue;
        };
        match pruned {
            Pruned::Kept(item) => out.push(format!("use {item}")),
            Pruned::Unused => {
                if out
                    .last()
                    .is_some_and(|l| l.trim_start().starts_with("#[cfg("))
                {
                    out.pop();
                }
            }
        }
    }
    let mut text = out.join("\n");
    if src.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// The identifiers of `line` that are not the tail of a path (`uuid::Uuid` names `uuid`, not
/// `Uuid`): only those can refer to an imported name.
fn unqualified_words(line: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in line
        .char_indices()
        .chain(std::iter::once((line.len(), ' ')))
    {
        let ident = c.is_alphanumeric() || c == '_';
        match (start, ident) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                if !line[..s].ends_with("::") {
                    words.push(&line[s..i]);
                }
                start = None;
            }
            _ => {}
        }
    }
    words
}

/// What is left of one `use` item.
enum Pruned {
    /// The item with only the names the file uses.
    Kept(String),
    /// No name of the item is used.
    Unused,
}

/// One `use` item without its `use `: `None` when it is not a form this pass rewrites (it is
/// kept as written).
fn prune_item(item: &str, words: &HashSet<&str>) -> Option<Pruned> {
    let body = item.trim_end().strip_suffix(';')?;
    let used = |name: &str| {
        let leaf = name.rsplit(" as ").next().unwrap_or(name).trim();
        let leaf = leaf.rsplit("::").next().unwrap_or(leaf);
        matches!(leaf, "_" | "*" | "self") || words.contains(leaf)
    };
    if let Some((prefix, group)) = body.split_once("::{") {
        let group = group.strip_suffix('}')?;
        if group.contains('{') {
            return None;
        }
        let names: Vec<&str> = group
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        let kept: Vec<&str> = names.iter().copied().filter(|n| used(n)).collect();
        return Some(match kept.as_slice() {
            [] => Pruned::Unused,
            // `use y::{self}` cannot lose its braces.
            [one] if !one.starts_with("self") => Pruned::Kept(format!("{prefix}::{one};")),
            _ => Pruned::Kept(format!("{prefix}::{{{}}};", kept.join(", "))),
        });
    }
    if body.contains('{') {
        return None;
    }
    Some(if used(body) {
        Pruned::Kept(format!("{body};"))
    } else {
        Pruned::Unused
    })
}

#[cfg(test)]
#[path = "imports_tests.rs"]
mod tests;
