//! The spec drift guard: what the hook files declare that no test covers, and `enforced_by`
//! pointers that point at nothing.
//!
//! Four lists, kept in a committed baseline that may only shrink:
//!
//! - `codes_without_test`: an error code no test names;
//! - `rules_without_test`: a rule id (`R330`) no test names;
//! - `machines_without_test`: a state machine no test loads with
//!   `Machine::load("<file>", "<Entity>", "<field>")` (or names the same three strings as a tuple);
//! - `broken_pointers`: an `enforced_by` entry whose file is gone, or whose symbol the file no
//!   longer defines.
//!
//! A test is a file under `tests/` (`.rs`, `.sql`) or a test file under `src/` (`*_tests.rs`,
//! `tests.rs`); "names" means the code or the id appears as a whole word. An unwritten skeleton
//! stub is never counted. Everything here is pure: the command reads the files and passes them in.

pub mod corpus;
pub mod pointer;
pub mod skeleton;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::{DeclaredMachine, DeclaredRule, RuleBody, RuleRegister};
pub use corpus::Corpus;

/// A rule's `error_code` that names no refusal.
const NO_CODE: [&str; 2] = ["", "none"];

/// The page every `see:` line points at.
const DOCS: &str =
    "https://github.com/faridlab/metaphor-plugin-schema/blob/main/docs/spec-guard.md";

/// One list of the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Error codes no test names.
    CodesWithoutTest,
    /// Rule ids no test names.
    RulesWithoutTest,
    /// State machines no test loads.
    MachinesWithoutTest,
    /// `enforced_by` pointers that point at nothing.
    BrokenPointers,
}

impl Section {
    /// The four lists, in the baseline's order.
    pub const ALL: [Self; 4] = [
        Self::CodesWithoutTest,
        Self::RulesWithoutTest,
        Self::MachinesWithoutTest,
        Self::BrokenPointers,
    ];

    /// The list's name in the baseline file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CodesWithoutTest => "codes_without_test",
            Self::RulesWithoutTest => "rules_without_test",
            Self::MachinesWithoutTest => "machines_without_test",
            Self::BrokenPointers => "broken_pointers",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == name)
    }
}

/// Every way the guard can fail, each with the change that fixes it and the page that explains
/// the rule. Every failure the command prints goes through this table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// A list gained an entry the baseline does not hold.
    New(Section),
    /// `--update` would add an entry that is new against the base's baseline.
    UpdateRefused,
    /// The schema could not be read.
    SchemaFailed,
    /// `skeleton` was asked for a rule or hook file the spec does not declare.
    UnknownTarget,
    /// `skeleton` was given nothing to write stubs for.
    NoTarget,
}

impl Failure {
    /// Every failure, for the test that walks the table.
    pub const ALL: [Self; 8] = [
        Self::New(Section::CodesWithoutTest),
        Self::New(Section::RulesWithoutTest),
        Self::New(Section::MachinesWithoutTest),
        Self::New(Section::BrokenPointers),
        Self::UpdateRefused,
        Self::SchemaFailed,
        Self::UnknownTarget,
        Self::NoTarget,
    ];

    /// The concrete change that fixes it.
    #[must_use]
    pub fn fix(self) -> &'static str {
        match self {
            Self::New(Section::CodesWithoutTest) => {
                "add a test of the refusal that names the code (assert the response's or the error's `code()` equals it); `metaphor schema spec-guard skeleton --rule <id>` writes the stub, and the baseline is not the fix"
            }
            Self::New(Section::RulesWithoutTest) => {
                "add a test that names the rule id (`R330`) in its name or in a comment beside the assertion; `metaphor schema spec-guard skeleton --rule <id>` writes the stub"
            }
            Self::New(Section::MachinesWithoutTest) => {
                "add a test that loads the machine with `Machine::load(file, entity, field)` and compares it with the code's states and moves; `metaphor schema spec-guard skeleton --hook <file>` writes the stub"
            }
            Self::New(Section::BrokenPointers) => {
                "point `enforced_by` in the hook file at the file and symbol that enforce the rule now (`path/to/file.rs::symbol`), or restore the symbol the pointer names"
            }
            Self::UpdateRefused => {
                "cover the new entry with a test or repair its pointer instead of adding it; the baseline only shrinks, and a raise is accepted only with BASELINE_RAISE_REASON set and stated in review"
            }
            Self::SchemaFailed => {
                "run `metaphor schema doctor .` to see what is wrong with the schema, fix it, then run the guard again"
            }
            Self::UnknownTarget => {
                "name a rule id or hook file that `metaphor schema spec-guard report` lists (a rule id such as R330, a hook file name such as <name>.hook.yaml)"
            }
            Self::NoTarget => {
                "pass the hook file or rule to write stubs for, for example `metaphor schema spec-guard skeleton --hook <name>.hook.yaml --missing`"
            }
        }
    }

    /// The page that explains the rule.
    #[must_use]
    pub fn see(self) -> String {
        let anchor = match self {
            Self::New(_) => "the-four-lists",
            Self::UpdateRefused => "the-baseline",
            Self::SchemaFailed => "how-the-spec-is-read",
            Self::UnknownTarget | Self::NoTarget => "skeleton",
        };
        format!("{DOCS}#{anchor}")
    }
}

/// A rule as the guard reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecRule {
    /// The rule id (`R330`), or empty.
    pub id: String,
    /// The rule's name.
    pub name: String,
    /// The error code, or empty / `none` when it names no refusal.
    pub code: String,
    /// The hook file that declares it.
    pub hook: String,
    /// The model it governs.
    pub entity: String,
    /// When it applies (`create or update`), or empty.
    pub when: String,
    /// The assertion or condition in words.
    pub text: String,
    /// Its `enforced_by` entries.
    pub pointers: Vec<String>,
}

impl SpecRule {
    fn from_declared(rule: &DeclaredRule) -> Self {
        let text = match &rule.body {
            RuleBody::Condition(t) | RuleBody::Assertion(t) => t.clone(),
            _ => String::new(),
        };
        let entity = if rule.target.is_empty() {
            rule.bound_model.clone().unwrap_or_default()
        } else {
            rule.target.clone()
        };
        Self {
            id: rule.id.clone().unwrap_or_default(),
            name: rule.name.clone(),
            code: rule.code.as_deref().unwrap_or_default().trim().to_string(),
            hook: rule.source.file.clone(),
            entity,
            when: rule.when.join(" or "),
            text,
            pointers: rule
                .enforced_by
                .as_deref()
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }

    /// Whether the rule names a refusal code.
    #[must_use]
    pub fn has_code(&self) -> bool {
        !NO_CODE.contains(&self.code.as_str())
    }
}

/// One move of a state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The state it leaves.
    pub from: String,
    /// The state it reaches.
    pub to: String,
    /// The verb that makes it.
    pub verb: String,
    /// Who may make it; empty when the spec names no roles.
    pub roles: Vec<String>,
}

/// A state machine as the guard reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecMachine {
    /// The hook file that declares it.
    pub hook: String,
    /// The model it belongs to.
    pub entity: String,
    /// The field it governs.
    pub field: String,
    /// Its moves, one per `from` state.
    pub moves: Vec<Move>,
}

impl SpecMachine {
    fn from_declared(machine: &DeclaredMachine) -> Self {
        Self {
            hook: machine.source.file.clone(),
            entity: machine.target.clone(),
            field: machine.field.clone(),
            moves: machine
                .transitions
                .iter()
                .flat_map(|t| {
                    t.from.iter().map(|from| Move {
                        from: from.clone(),
                        to: t.to.clone(),
                        verb: t.verb.clone().unwrap_or_default(),
                        roles: t.roles.clone(),
                    })
                })
                .collect(),
        }
    }

    /// How a test that loads it names it: `<hook file> <Entity>.<field>`.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{} {}.{}", self.hook, self.entity, self.field)
    }
}

/// The rules and machines of a module's hook files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    /// Every declared rule.
    pub rules: Vec<SpecRule>,
    /// Every declared state machine.
    pub machines: Vec<SpecMachine>,
}

impl Spec {
    /// The spec of a module's rule register.
    #[must_use]
    pub fn from_register(register: &RuleRegister) -> Self {
        Self {
            rules: register.rules.iter().map(SpecRule::from_declared).collect(),
            machines: register
                .machines
                .iter()
                .map(SpecMachine::from_declared)
                .collect(),
        }
    }
}

/// Each list's entries, entry to a line saying where it comes from.
pub type Findings = BTreeMap<Section, BTreeMap<String, String>>;

/// What the hook files declare that the tests do not cover, reading pointed-at files through
/// `read` (`None` for a file that does not exist).
#[must_use]
pub fn findings(spec: &Spec, corpus: &Corpus, read: &impl Fn(&str) -> Option<String>) -> Findings {
    let mut out: Findings = Section::ALL
        .into_iter()
        .map(|s| (s, BTreeMap::new()))
        .collect();
    let mut add = |section: Section, entry: String, place: String| {
        out.entry(section)
            .or_default()
            .entry(entry)
            .or_insert(place);
    };
    for rule in &spec.rules {
        let place = format!("{}, {}", rule.hook, rule.id);
        if rule.has_code() && !corpus.names(&rule.code) {
            add(Section::CodesWithoutTest, rule.code.clone(), place.clone());
        }
        if !rule.id.is_empty() && !corpus.names(&rule.id) {
            add(Section::RulesWithoutTest, rule.id.clone(), place);
        }
    }
    for machine in &spec.machines {
        if !corpus.loads.contains(&machine.key()) {
            add(
                Section::MachinesWithoutTest,
                machine.key(),
                machine.hook.clone(),
            );
        }
    }
    for rule in &spec.rules {
        for pointer in &rule.pointers {
            if let Some(problem) = pointer::problem(pointer, read) {
                add(
                    Section::BrokenPointers,
                    format!("{} {pointer}", rule.id),
                    format!("{}: {}", rule.hook, problem.describe()),
                );
            }
        }
    }
    out
}

/// The baseline's lists.
pub type Lists = BTreeMap<Section, BTreeSet<String>>;

/// The lists of the findings.
#[must_use]
pub fn lists(found: &Findings) -> Lists {
    Section::ALL
        .into_iter()
        .map(|s| {
            (
                s,
                found
                    .get(&s)
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

/// Read a baseline file: a `<section>:` line (or `<section>: []`) then `  - <entry>` lines.
/// Comments, blank lines and unknown sections are skipped; a missing file is empty lists.
#[must_use]
pub fn parse_baseline(text: &str) -> Lists {
    let mut out: Lists = Section::ALL
        .into_iter()
        .map(|s| (s, BTreeSet::new()))
        .collect();
    let mut current = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            if let Some(section) = current {
                let entry = item.trim().trim_matches(|c| c == '\'' || c == '"');
                out.entry(section).or_default().insert(entry.to_string());
            }
        } else if let Some((head, rest)) = raw.split_once(':') {
            if !raw.starts_with(' ') && matches!(rest.trim(), "" | "[]") {
                current = Section::parse(head.trim());
            }
        }
    }
    out
}

/// Write the lists as a baseline file, each sorted naturally (`R9` before `R10`).
#[must_use]
pub fn render_baseline(lists: &Lists, command: &str) -> String {
    let mut lines = vec![
        format!("# The spec drift ratchet ({command}): what the hook files declare that no test"),
        "# covers, and enforced_by pointers that point at nothing. Every list may only shrink."
            .to_string(),
        format!("# Rewrite with `{command} --update`."),
    ];
    for section in Section::ALL {
        let mut items: Vec<&String> = lists
            .get(&section)
            .map(|s| s.iter().collect())
            .unwrap_or_default();
        items.sort_by(|a, b| natural_cmp(a, b));
        if items.is_empty() {
            lines.push(format!("{}: []", section.as_str()));
        } else {
            lines.push(format!("{}:", section.as_str()));
            lines.extend(items.into_iter().map(|item| format!("  - {item}")));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Compare as people read numbers in text: `R9` before `R10`.
#[must_use]
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_parts(a).cmp(&natural_parts(b))
}

/// A text split into runs of digits (compared as numbers) and the rest (compared as text).
fn natural_parts(text: &str) -> Vec<(u8, u128, String)> {
    let mut parts = Vec::new();
    let mut run = String::new();
    let mut digits = false;
    for c in text.chars() {
        if c.is_ascii_digit() != digits && !run.is_empty() {
            parts.push(natural_part(&run, digits));
            run.clear();
        }
        digits = c.is_ascii_digit();
        run.push(c);
    }
    if !run.is_empty() {
        parts.push(natural_part(&run, digits));
    }
    parts
}

fn natural_part(run: &str, digits: bool) -> (u8, u128, String) {
    match run.parse::<u128>() {
        Ok(n) if digits => (0, n, String::new()),
        _ => (1, 0, run.to_string()),
    }
}

/// What a check found against the baseline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Per list, the entries the baseline does not hold, naturally sorted, each with its place.
    pub new: BTreeMap<Section, Vec<(String, String)>>,
    /// Per list, how many baseline entries are now covered.
    pub covered: BTreeMap<Section, usize>,
}

impl Verdict {
    /// Whether the check passes: nothing new.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.new.values().all(Vec::is_empty)
    }
}

/// Compare the findings with the baseline.
#[must_use]
pub fn judge(found: &Findings, baseline: &Lists) -> Verdict {
    let mut verdict = Verdict::default();
    for section in Section::ALL {
        let now = found.get(&section).cloned().unwrap_or_default();
        let was = baseline.get(&section).cloned().unwrap_or_default();
        let mut new: Vec<(String, String)> = now
            .iter()
            .filter(|(e, _)| !was.contains(*e))
            .map(|(e, p)| (e.clone(), p.clone()))
            .collect();
        new.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        let gone = was.iter().filter(|e| !now.contains_key(*e)).count();
        if !new.is_empty() {
            verdict.new.insert(section, new);
        }
        if gone > 0 {
            verdict.covered.insert(section, gone);
        }
    }
    verdict
}

/// The entries `now` holds that `base` does not: what an `--update` would add.
#[must_use]
pub fn raised(now: &Lists, base: &Lists) -> Vec<(Section, String)> {
    let mut out = Vec::new();
    for section in Section::ALL {
        let was = base.get(&section);
        for entry in now.get(&section).into_iter().flatten() {
            if !was.is_some_and(|w| w.contains(entry)) {
                out.push((section, entry.clone()));
            }
        }
    }
    out
}

/// The four counts per hook file, most uncovered first, as a table.
#[must_use]
pub fn report(found: &Findings) -> String {
    let mut per: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    for (column, section) in Section::ALL.into_iter().enumerate() {
        for place in found.get(&section).into_iter().flat_map(BTreeMap::values) {
            let hook = place
                .split([',', ':'])
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            if let Some(cell) = per.entry(hook).or_default().get_mut(column) {
                *cell += 1;
            }
        }
    }
    let mut rows: Vec<(String, [usize; 4])> = per.into_iter().collect();
    rows.sort_by(|a, b| {
        b.1.iter()
            .sum::<usize>()
            .cmp(&a.1.iter().sum::<usize>())
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut lines = vec![format!(
        "{:44} codes  rules  machines  pointers",
        "hook file"
    )];
    lines.extend(
        rows.into_iter()
            .map(|(hook, [codes, rules, machines, pointers])| {
                format!("{hook:44} {codes:5}  {rules:5}  {machines:8}  {pointers:8}")
            }),
    );
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
