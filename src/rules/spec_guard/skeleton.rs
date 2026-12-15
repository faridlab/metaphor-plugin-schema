//! Test stubs from the hook files: one per rule and, per state machine, one that loads the spec
//! plus one per move. Each stub carries the skeleton mark and an `#[ignore]`, and the guard does
//! not count it as a test until both are gone, so a pasted stub never passes for a test.

use super::corpus::SKELETON_MARK;
use super::{SpecMachine, SpecRule};

/// The width comments are wrapped at.
const WRAP: usize = 92;

/// The loader a machine stub calls when the caller names none: the convention the guard counts.
pub const DEFAULT_LOADER: &str = "crate::shared::state_spec_test_support::Machine::load";

/// `text` as a snake-case identifier.
fn ident(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut out = String::new();
    for c in lower.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// `text` as comment lines, wrapped at [`WRAP`].
fn comment(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.len() + 1 + word.len() > WRAP {
            lines.push(format!("    // {line}"));
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(format!("    // {line}").trim_end().to_string());
    }
    lines
}

/// One stub: the mark, the test attributes and the body.
fn stub(mark: &str, name: &str, body: Vec<String>) -> Vec<String> {
    let mut out = vec![
        format!("// {SKELETON_MARK} {mark}"),
        "#[test]".to_string(),
        format!("#[ignore = \"{SKELETON_MARK}: not written yet\"]"),
        format!("fn {name}() {{"),
    ];
    out.extend(body);
    out.push("}".to_string());
    out.push(String::new());
    out
}

/// The stub of one rule: its code, when it applies, its assertion and its pointers.
#[must_use]
pub fn rule_stub(rule: &SpecRule) -> Vec<String> {
    let code = if rule.has_code() {
        format!("error code {}", rule.code)
    } else {
        "no error code".to_string()
    };
    let when = if rule.when.is_empty() {
        "any write"
    } else {
        rule.when.as_str()
    };
    let entity = if rule.entity.is_empty() {
        "its subject"
    } else {
        rule.entity.as_str()
    };
    let mut body = comment(&format!("{} ({code}), {when} of {entity}:", rule.id));
    body.extend(comment(&rule.text));
    body.push("    // Enforced by:".to_string());
    body.extend(rule.pointers.iter().map(|p| format!("    // - {p}")));
    if rule.has_code() {
        body.extend(comment(&format!(
            "Assert the refusal's code is \"{}\".",
            rule.code
        )));
    }
    let mut name = ident(&format!("{}_{}", rule.id, rule.name));
    if name.is_empty() {
        name = ident(&rule.id);
    }
    stub(&rule.id, &name, body)
}

/// The stubs of one machine: one that loads it through `loader`, then one per move.
#[must_use]
pub fn machine_stubs(machine: &SpecMachine, loader: &str) -> Vec<String> {
    let base = ident(&format!("{}_{}", machine.entity, machine.field));
    let mut body = vec![
        format!("    let _spec = {loader}("),
        format!("        \"{}\",", machine.hook),
        format!("        \"{}\",", machine.entity),
        format!("        \"{}\",", machine.field),
        "    );".to_string(),
    ];
    body.extend(comment(
        "Compare _spec.state_names() with the code's state names, and _spec.pairs() with the moves \
         the code allows (or with the pairs a database trigger allows, where one decides).",
    ));
    let mut out = stub(
        &format!("{}.{}", machine.entity, machine.field),
        &format!("{base}_machine_is_the_specs"),
        body,
    );
    for m in &machine.moves {
        let who = if m.roles.is_empty() {
            String::new()
        } else {
            format!(", by {}", m.roles.join(", "))
        };
        out.extend(stub(
            &format!("{}.{} {} -> {} on {}", machine.entity, machine.field, m.from, m.to, m.verb),
            &ident(&format!("{base}_{}_to_{}_on_{}", m.from, m.to, m.verb)),
            comment(&format!(
                "{}.{}: {} -> {} on `{}`{who}. Prove the code makes this move, and refuses `{}` from a \
                 state the spec gives no such move.",
                machine.entity, machine.field, m.from, m.to, m.verb, m.verb
            )),
        ));
    }
    out
}

/// The stub file for `rules` and `machines`, with a header that names no rule or code (pasted
/// with the stubs, it would count as naming them).
#[must_use]
pub fn render(rules: &[&SpecRule], machines: &[&SpecMachine], loader: &str) -> String {
    let mut lines = vec![
        "// Test stubs from schema/hooks, written by `metaphor schema spec-guard skeleton`. Write"
            .to_string(),
        "// each test, then delete the mark line above it and its #[ignore]; until both are gone"
            .to_string(),
        "// the spec guard does not count it as a test.".to_string(),
        String::new(),
    ];
    for rule in rules {
        lines.extend(rule_stub(rule));
    }
    for machine in machines {
        lines.extend(machine_stubs(machine, loader));
    }
    if rules.is_empty() && machines.is_empty() {
        lines.push("// Nothing to write: every selected rule and machine has a test.".to_string());
    }
    lines.join("\n").trim_end().to_string()
}

#[cfg(test)]
#[path = "skeleton_tests.rs"]
mod tests;
