//! YAML config merge: user values always win, and the user's text is kept.
//!
//! Used for `config/application*.yml`. The generator emits a default set of
//! keys; on regen the keys the on-disk file lacks are added to it so that
//! user-set values (most importantly `database.url`) are never overwritten,
//! while *new* keys added in newer generator versions still land.
//!
//! The merge works on text, not on a re-serialised document: `serde_yaml` has
//! no model of comments or quoting, so writing the merged value back would drop
//! every comment and the quotes around `${VAR}` placeholders (an unset variable
//! then expands to an empty plain scalar, which YAML reads as null). Both files
//! are parsed only to find which key paths are missing; each missing key is
//! then copied, as the generator's own lines, into the existing text. When a
//! key cannot be placed safely the file is left exactly as it is.

use anyhow::{Context, Result};
use serde_yaml::{Mapping, Value};
use std::fs;
use std::path::Path;

/// The result of merging a generated config into an existing one.
pub(in crate::commands::schema) struct YamlMerge {
    /// The text to write: the existing file with any missing keys added.
    pub content: String,
    /// Keys (dotted paths) the generator has that the file lacks but that could
    /// not be added safely; the file was left unchanged. Empty on success.
    pub unplaced: Vec<String>,
    /// Why `unplaced` could not be added.
    pub reason: &'static str,
}

/// Merge generated YAML config with the existing file, preserving user values.
///
/// - The existing file is kept byte for byte: comments, quoting, order.
/// - Keys from the generator that the file lacks are inserted as new lines.
/// - A key the file already has keeps the user's value, at any depth.
pub(in crate::commands::schema) fn merge_yaml_config(
    generated_content: &str,
    existing_path: &Path,
) -> Result<YamlMerge> {
    if !existing_path.exists() {
        return Ok(YamlMerge::unchanged(generated_content.to_string()));
    }

    let existing_content = fs::read_to_string(existing_path).with_context(|| {
        format!(
            "Failed to read existing config file: {}",
            existing_path.display()
        )
    })?;
    merge_yaml_text(generated_content, existing_content)
        .with_context(|| format!("Failed to merge config: {}", existing_path.display()))
}

impl YamlMerge {
    fn unchanged(content: String) -> Self {
        Self {
            content,
            unplaced: Vec::new(),
            reason: "",
        }
    }

    fn refused(content: String, missing: &[Vec<String>], reason: &'static str) -> Self {
        Self {
            content,
            unplaced: missing.iter().map(|p| p.join(".")).collect(),
            reason,
        }
    }
}

/// Text-level merge of `generated` into `existing`; see the module docs.
fn merge_yaml_text(generated: &str, existing: String) -> Result<YamlMerge> {
    let generated_value: Value =
        serde_yaml::from_str(generated).context("Failed to parse generated config")?;
    let Ok(existing_value) = serde_yaml::from_str::<Value>(&existing) else {
        let top_level = top_level_paths(&generated_value);
        return Ok(YamlMerge::refused(
            existing,
            &top_level,
            "the existing file is not valid YAML",
        ));
    };
    // An empty or comments-only file parses as null: every generated key is missing.
    let existing_value = match existing_value {
        Value::Null => Value::Mapping(Mapping::new()),
        other => other,
    };

    let mut missing = Vec::new();
    collect_missing(
        &existing_value,
        &generated_value,
        &mut Vec::new(),
        &mut missing,
    );
    if missing.is_empty() {
        return Ok(YamlMerge::unchanged(existing));
    }

    let Some(merged) = insert_missing(generated, &existing, &missing) else {
        return Ok(YamlMerge::refused(
            existing,
            &missing,
            "the file's layout is too complex to place them",
        ));
    };
    // The inserted text must mean exactly what the value-level merge means; a
    // layout the line scanner misread (block scalars, merge keys, aliases) fails here.
    let expected = deep_merge_yaml_preserve_user(existing_value, generated_value);
    match serde_yaml::from_str::<Value>(&merged) {
        Ok(actual) if actual == expected => Ok(YamlMerge::unchanged(merged)),
        _ => Ok(YamlMerge::refused(
            existing,
            &missing,
            "the file's layout is too complex to place them",
        )),
    }
}

/// Every top-level key of `generated`, as one-segment paths.
fn top_level_paths(generated: &Value) -> Vec<Vec<String>> {
    generated
        .as_mapping()
        .map(|m| {
            m.keys()
                .filter_map(Value::as_str)
                .map(|k| vec![k.to_string()])
                .collect()
        })
        .unwrap_or_default()
}

/// Push the path of every key `generated` has that `existing` lacks. A missing
/// key is reported once, with its whole subtree; recursion goes only through
/// keys that are mappings on both sides, since a user's non-mapping value wins.
fn collect_missing(
    existing: &Value,
    generated: &Value,
    path: &mut Vec<String>,
    missing: &mut Vec<Vec<String>>,
) {
    let (Value::Mapping(user), Value::Mapping(gen)) = (existing, generated) else {
        return;
    };
    for (key, gen_value) in gen {
        let Some(name) = key.as_str() else { continue };
        path.push(name.to_string());
        match user.get(key) {
            None => missing.push(path.clone()),
            Some(user_value) => collect_missing(user_value, gen_value, path, missing),
        }
        path.pop();
    }
}

/// One physical line of a block-style YAML file, newline included.
struct Line<'a> {
    text: &'a str,
    /// Leading spaces; `None` for a blank line.
    indent: Option<usize>,
    /// Whether the line is a comment, a document marker or blank.
    is_content: bool,
    /// The mapping key the line opens, if it is a `key:` line.
    key: Option<&'a str>,
    /// Whether a value follows the key on the same line (scalar, flow, anchor).
    inline_value: bool,
}

fn scan(text: &str) -> Vec<Line<'_>> {
    text.split_inclusive('\n').map(scan_line).collect()
}

fn scan_line(text: &str) -> Line<'_> {
    let body = text.trim_end_matches(['\n', '\r']);
    let rest = body.trim_start_matches(' ');
    let indent = body.len() - rest.len();
    if rest.is_empty() {
        return Line {
            text,
            indent: None,
            is_content: false,
            key: None,
            inline_value: false,
        };
    }
    let is_marker = rest.starts_with('#') || rest == "---" || rest == "...";
    let (key, after) = split_key(rest).map_or((None, ""), |(k, a)| (Some(k), a));
    let after = after.trim();
    Line {
        text,
        indent: Some(indent),
        is_content: !is_marker,
        key: if is_marker { None } else { key },
        inline_value: !after.is_empty() && !after.starts_with('#'),
    }
}

/// Split `key: value` into the key (quotes removed) and what follows the colon.
fn split_key(rest: &str) -> Option<(&str, &str)> {
    if rest.starts_with("- ") || rest == "-" || rest.starts_with('?') {
        return None;
    }
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
    let (key, after) = if let Some(q) = quote {
        let close = rest.get(1..)?.find(q)? + 1;
        let after = rest.get(close + 1..)?.strip_prefix(':')?;
        (rest.get(1..close)?, after)
    } else {
        let colon = rest
            .find(": ")
            .or_else(|| rest.strip_suffix(':').map(str::len))?;
        (rest.get(..colon)?, rest.get(colon + 1..)?)
    };
    (after.is_empty() || after.starts_with(' ')).then_some((key, after))
}

/// The index of the last content line of the block opened by the key at `start`.
fn block_end(lines: &[Line<'_>], start: usize) -> usize {
    let Some(own) = lines.get(start).and_then(|l| l.indent) else {
        return start;
    };
    let mut end = start;
    for (offset, line) in lines.iter().enumerate().skip(start + 1) {
        match line.indent {
            Some(i) if line.is_content && i <= own => break,
            Some(_) if line.is_content => end = offset,
            _ => {}
        }
    }
    end
}

/// The indent of the first content line in `lines[from..=to]`.
fn child_indent(lines: &[Line<'_>], from: usize, to: usize) -> Option<usize> {
    lines
        .get(from..=to)?
        .iter()
        .find(|l| l.is_content)
        .and_then(|l| l.indent)
}

/// The line index of the key at `path`, walking nested block mappings. `None`
/// when a step is missing, ambiguous, or written inline (flow, alias, anchor).
fn find_key(lines: &[Line<'_>], path: &[String]) -> Option<usize> {
    let (mut from, mut to) = (0, lines.len().checked_sub(1)?);
    let mut found: Option<usize> = None;
    for (depth, segment) in path.iter().enumerate() {
        if depth > 0 {
            let parent = found?;
            if lines.get(parent)?.inline_value {
                return None;
            }
            (from, to) = (parent + 1, block_end(lines, parent));
        }
        let indent = child_indent(lines, from, to)?;
        let mut hits = (from..=to).filter(|&i| {
            lines.get(i).is_some_and(|l| {
                l.is_content && l.indent == Some(indent) && l.key == Some(segment.as_str())
            })
        });
        found = hits.next();
        if hits.next().is_some() {
            return None;
        }
    }
    found
}

/// The generator's own lines for the key at `path`: comment lines directly
/// above it, the key line and its block. Re-indented to `indent`.
fn generated_block(lines: &[Line<'_>], path: &[String], indent: usize) -> Option<String> {
    let key = find_key(lines, path)?;
    let own = lines.get(key)?.indent?;
    let mut start = key;
    while let Some(prev) = start.checked_sub(1).and_then(|i| lines.get(i)) {
        if prev.is_content || prev.indent != Some(own) {
            break;
        }
        start -= 1;
    }
    let mut out = String::new();
    for line in lines.get(start..=block_end(lines, key))? {
        let body = line.text.trim_end_matches(['\n', '\r']);
        if let Some(i) = line.indent {
            let strip = i.min(own);
            out.push_str(&" ".repeat(indent));
            out.push_str(body.get(strip..)?);
        }
        out.push('\n');
    }
    Some(out)
}

/// The existing text with every `missing` key inserted, or `None` when a key
/// cannot be placed: a missing top-level key is appended at the end; a missing
/// nested key goes after the last line of its parent mapping, at that
/// mapping's child indentation.
fn insert_missing(generated: &str, existing: &str, missing: &[Vec<String>]) -> Option<String> {
    let gen_lines = scan(generated);
    let lines = scan(existing);
    // Insertions after a given existing line, in generator order.
    let mut after: Vec<Vec<String>> = vec![Vec::new(); lines.len()];
    let mut appended = Vec::new();
    for path in missing {
        let (parent, _) = path.split_last().map(|(k, p)| (p, k))?;
        if parent.is_empty() {
            appended.push(generated_block(&gen_lines, path, 0)?);
            continue;
        }
        let parent_line = find_key(&lines, parent)?;
        if lines.get(parent_line)?.inline_value {
            return None;
        }
        let end = block_end(&lines, parent_line);
        let indent = child_indent(&lines, parent_line + 1, end)?;
        after
            .get_mut(end)?
            .push(generated_block(&gen_lines, path, indent)?);
    }

    let mut out = String::with_capacity(existing.len() + generated.len());
    for (line, inserts) in lines.iter().zip(&after) {
        out.push_str(line.text);
        for block in inserts {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(block);
        }
    }
    for block in appended {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.trim().is_empty() {
            out.push('\n');
        }
        out.push_str(&block);
    }
    Some(out)
}

/// Deep merge two YAML values with `user` taking precedence over `generated`.
///
/// The value-level meaning of the merge; the text merge is checked against it.
fn deep_merge_yaml_preserve_user(user: Value, generated: Value) -> Value {
    match (user, generated) {
        (Value::Mapping(mut merged), Value::Mapping(generated_map)) => {
            for (key, generated_value) in generated_map {
                match merged.get_mut(&key) {
                    Some(user_value) if user_value.is_mapping() && generated_value.is_mapping() => {
                        let user_map = std::mem::take(user_value);
                        *user_value = deep_merge_yaml_preserve_user(user_map, generated_value);
                    }
                    // Non-mapping user value wins outright.
                    Some(_) => {}
                    None => {
                        merged.insert(key, generated_value);
                    }
                }
            }
            Value::Mapping(merged)
        }
        (user_value, _) => user_value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deep_merge_yaml_preserve_user_adds_new_keys() {
        let user = serde_yaml::from_str::<serde_yaml::Value>("a: 1").unwrap();
        let generated = serde_yaml::from_str::<serde_yaml::Value>("b: 2").unwrap();
        let result = deep_merge_yaml_preserve_user(user, generated);

        assert!(result.get("a").is_some());
        assert!(result.get("b").is_some());
    }

    #[test]
    fn test_deep_merge_yaml_user_takes_precedence() {
        let user = serde_yaml::from_str::<serde_yaml::Value>("a: 1\nb: 2").unwrap();
        let generated = serde_yaml::from_str::<serde_yaml::Value>("b: 999\nc: 3").unwrap();
        let result = deep_merge_yaml_preserve_user(user, generated);

        let b_value = result.get("b").unwrap().as_i64().unwrap();
        assert_eq!(b_value, 2);
        assert!(result.get("c").is_some());
    }

    #[test]
    fn test_deep_merge_yaml_database_url_never_overridden() {
        let user = serde_yaml::from_str::<serde_yaml::Value>(
            "database:\n  url: postgresql://user:pass@localhost/db\n  max_connections: 10",
        )
        .unwrap();
        let generated = serde_yaml::from_str::<serde_yaml::Value>(
            "database:\n  url: postgresql://default:123@host/defaultdb\n  pool_size: 5",
        )
        .unwrap();
        let result = deep_merge_yaml_preserve_user(user, generated);

        let db = result.get("database").unwrap().as_mapping().unwrap();
        assert_eq!(
            db.get(&serde_yaml::Value::String("url".to_string()))
                .unwrap()
                .as_str()
                .unwrap(),
            "postgresql://user:pass@localhost/db"
        );
        assert_eq!(
            db.get(&serde_yaml::Value::String("max_connections".to_string()))
                .unwrap()
                .as_i64()
                .unwrap(),
            10
        );
        assert!(db
            .get(&serde_yaml::Value::String("pool_size".to_string()))
            .is_some());
    }

    #[test]
    fn test_deep_merge_yaml_recursive_merge() {
        let user =
            serde_yaml::from_str::<serde_yaml::Value>("server:\n  host: localhost\n  port: 3000")
                .unwrap();
        let generated =
            serde_yaml::from_str::<serde_yaml::Value>("server:\n  port: 8080\n  ssl: true")
                .unwrap();
        let result = deep_merge_yaml_preserve_user(user, generated);

        let server = result.get("server").unwrap().as_mapping().unwrap();
        assert_eq!(
            server
                .get(&serde_yaml::Value::String("host".to_string()))
                .unwrap()
                .as_str()
                .unwrap(),
            "localhost"
        );
        // User's port (3000) wins over generated (8080).
        // YAML parses unquoted integers as Number, not String — compare numerically.
        assert_eq!(
            server
                .get(&serde_yaml::Value::String("port".to_string()))
                .unwrap()
                .as_i64()
                .unwrap(),
            3000
        );
        assert!(server
            .get(&serde_yaml::Value::String("ssl".to_string()))
            .is_some());
    }

    /// Runs the merge of `generated` into an on-disk file holding `existing`.
    fn merge(label: &str, generated: &str, existing: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "metaphor-schema-yaml-merge-{}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("application-prod.yml");
        std::fs::write(&path, existing).unwrap();
        let merged = merge_yaml_config(generated, &path).unwrap().content;
        std::fs::remove_dir_all(&dir).unwrap();
        merged
    }

    const HAND_EDITED: &str = "# The relay connects as the owner role.\ndatabase:\n  # Owner connection, not the app role.\n  url: \"${DATABASE_URL}\"\n  max_connections: 10   # keep small\n\nauth:\n  jwt_secret: '${JWT_SECRET}'\n";

    #[test]
    fn merge_without_new_keys_keeps_the_file_byte_for_byte() {
        let generated =
            "database:\n  url: \"${DATABASE_URL}\"\nauth:\n  jwt_secret: \"${JWT_SECRET}\"\n";
        assert_eq!(merge("same", generated, HAND_EDITED), HAND_EDITED);
    }

    #[test]
    fn merge_inserts_a_missing_nested_key_without_touching_existing_lines() {
        let generated = "database:\n  url: \"${DATABASE_URL}\"\n  # Pool floor.\n  min_connections: \"${DB_MIN:1}\"\nauth:\n  jwt_secret: x\n";
        let expected = "# The relay connects as the owner role.\ndatabase:\n  # Owner connection, not the app role.\n  url: \"${DATABASE_URL}\"\n  max_connections: 10   # keep small\n  # Pool floor.\n  min_connections: \"${DB_MIN:1}\"\n\nauth:\n  jwt_secret: '${JWT_SECRET}'\n";
        assert_eq!(merge("nested", generated, HAND_EDITED), expected);
    }

    #[test]
    fn merge_appends_a_missing_top_level_key_at_the_end() {
        let generated =
            "database:\n  url: x\nlogging:\n  level: \"${LOG_LEVEL:info}\"\n  format: json\n";
        let expected =
            format!("{HAND_EDITED}\nlogging:\n  level: \"${{LOG_LEVEL:info}}\"\n  format: json\n");
        assert_eq!(merge("top", generated, HAND_EDITED), expected);
    }

    #[test]
    fn merge_matches_the_child_indentation_of_the_existing_mapping() {
        let existing = "server:\n    host: 0.0.0.0\n";
        let generated = "server:\n  host: 1.2.3.4\n  port:\n    http: 3000\n";
        assert_eq!(
            merge("indent", generated, existing),
            "server:\n    host: 0.0.0.0\n    port:\n      http: 3000\n"
        );
    }

    #[test]
    fn merge_leaves_an_unparseable_file_unchanged() {
        let existing = "database:\n  url: [unclosed\n# comment\n";
        let generated = "database:\n  url: x\nlogging:\n  level: info\n";
        assert_eq!(merge("broken", generated, existing), existing);
    }

    #[test]
    fn merge_leaves_a_file_with_a_flow_mapping_unchanged() {
        let existing = "# keep\ndatabase: {url: \"${DATABASE_URL}\"}\n";
        let generated = "database:\n  url: x\n  max_connections: 5\n";
        assert_eq!(merge("flow", generated, existing), existing);
    }

    #[test]
    fn merge_refuses_a_placement_that_would_change_a_block_scalar() {
        // The last line of the block scalar looks like a comment to a line scanner; an
        // insertion before it would cut it off the string, so the file is left alone.
        let existing = "a:\n  script: |\n    echo hi\n    # part of the script\nb: 1\n";
        let generated = "a:\n  x: 1\n";
        let merge = merge_yaml_text(generated, existing.to_string()).unwrap();
        assert_eq!(merge.content, existing);
        assert_eq!(merge.unplaced, vec!["a.x".to_string()]);
    }

    #[test]
    fn merge_reports_the_keys_it_could_not_place() {
        let existing = "database: {url: x}\n";
        let generated = "database:\n  url: y\n  pool: 5\nlogging:\n  level: info\n";
        let merge = merge_yaml_text(generated, existing.to_string()).unwrap();
        assert_eq!(merge.content, existing);
        assert_eq!(
            merge.unplaced,
            vec!["database.pool".to_string(), "logging".to_string()]
        );
    }

    #[test]
    fn merge_into_a_comments_only_file_appends_every_key() {
        let existing = "# placeholder\n";
        let generated = "server:\n  port: 3000\n";
        let merge = merge_yaml_text(generated, existing.to_string()).unwrap();
        assert_eq!(merge.content, "# placeholder\n\nserver:\n  port: 3000\n");
    }
}
