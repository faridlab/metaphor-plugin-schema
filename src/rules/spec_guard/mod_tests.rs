use std::collections::BTreeMap;

use super::*;

fn rule(id: &str, code: &str, pointers: &[&str]) -> SpecRule {
    SpecRule {
        id: id.into(),
        name: "a_rule".into(),
        code: code.into(),
        hook: "orders.hook.yaml".into(),
        entity: "Order".into(),
        when: "update".into(),
        text: "the order moves only forward".into(),
        pointers: pointers.iter().map(|p| (*p).to_string()).collect(),
    }
}

fn spec() -> Spec {
    Spec {
        rules: vec![
            rule("R1", "order_state_changed", &["src/a.rs::settle"]),
            rule("R2", "none", &["src/gone.rs::x"]),
        ],
        machines: vec![SpecMachine {
            hook: "orders.hook.yaml".into(),
            entity: "Order".into(),
            field: "state".into(),
            moves: vec![Move {
                from: "open".into(),
                to: "paid".into(),
                verb: "pay".into(),
                roles: vec![],
            }],
        }],
    }
}

fn read(path: &str) -> Option<String> {
    (path == "src/a.rs").then(|| "fn settle() {}".to_string())
}

fn entries(found: &Findings, section: Section) -> Vec<String> {
    found
        .get(&section)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn with_no_tests_every_code_rule_and_machine_is_listed_and_a_code_of_none_is_not() {
    let found = findings(&spec(), &Corpus::default(), &read);
    assert_eq!(
        entries(&found, Section::CodesWithoutTest),
        ["order_state_changed"]
    );
    assert_eq!(entries(&found, Section::RulesWithoutTest), ["R1", "R2"]);
    assert_eq!(
        entries(&found, Section::MachinesWithoutTest),
        ["orders.hook.yaml Order.state"]
    );
    assert_eq!(
        entries(&found, Section::BrokenPointers),
        ["R2 src/gone.rs::x"]
    );
    assert_eq!(
        found[&Section::BrokenPointers]["R2 src/gone.rs::x"],
        "orders.hook.yaml: names a file that does not exist"
    );
}

#[test]
fn a_test_that_names_the_code_and_ids_and_loads_the_machine_covers_them() {
    let corpus = Corpus::from_files([(
        "tests/a.rs",
        r#"// R1 R2
        assert_eq!(e.code(), "order_state_changed");
        Machine::load("orders.hook.yaml", "Order", "state");"#,
    )]);
    let found = findings(&spec(), &corpus, &read);
    for section in [
        Section::CodesWithoutTest,
        Section::RulesWithoutTest,
        Section::MachinesWithoutTest,
    ] {
        assert!(entries(&found, section).is_empty(), "{section:?}");
    }
}

#[test]
fn the_baseline_round_trips_and_sorts_naturally() {
    let mut lists = lists(&findings(&spec(), &Corpus::default(), &read));
    lists
        .get_mut(&Section::RulesWithoutTest)
        .map(|s| s.insert("R10".into()));
    let text = render_baseline(&lists, "metaphor schema spec-guard");
    assert_eq!(parse_baseline(&text), lists);
    let r2 = text.find("  - R2\n").unwrap();
    let r10 = text.find("  - R10\n").unwrap();
    assert!(r2 < r10, "R2 before R10:\n{text}");
    assert!(
        text.contains("machines_without_test:\n  - orders.hook.yaml Order.state\n"),
        "{text}"
    );
    let empty = render_baseline(&Lists::new(), "x");
    assert!(empty.contains("broken_pointers: []\n"), "{empty}");
    assert_eq!(
        parse_baseline(&empty)
            .values()
            .map(BTreeSet::len)
            .sum::<usize>(),
        0
    );
}

#[test]
fn a_baseline_written_by_the_old_script_reads_the_same() {
    let text = "# The spec drift ratchet (scripts/spec-guard.py)\ncodes_without_test:\n  - order_state_changed\nrules_without_test: []\nmachines_without_test:\n  - 'orders.hook.yaml Order.state'\nbroken_pointers: []\n";
    let lists = parse_baseline(text);
    assert!(lists[&Section::CodesWithoutTest].contains("order_state_changed"));
    assert!(lists[&Section::MachinesWithoutTest].contains("orders.hook.yaml Order.state"));
    assert!(lists[&Section::RulesWithoutTest].is_empty());
}

#[test]
fn a_new_entry_fails_and_a_covered_one_passes_and_is_counted() {
    let found = findings(&spec(), &Corpus::default(), &read);
    let mut baseline = lists(&found);
    assert!(judge(&found, &baseline).passes(), "the current lists pass");
    baseline
        .get_mut(&Section::RulesWithoutTest)
        .map(|s| s.remove("R2"));
    baseline
        .get_mut(&Section::CodesWithoutTest)
        .map(|s| s.insert("gone_code".into()));
    let verdict = judge(&found, &baseline);
    assert!(!verdict.passes());
    assert_eq!(
        verdict.new[&Section::RulesWithoutTest],
        [("R2".to_string(), "orders.hook.yaml, R2".to_string())]
    );
    assert_eq!(verdict.covered.get(&Section::CodesWithoutTest), Some(&1));
}

#[test]
fn an_update_names_only_what_is_new_against_the_base() {
    let now = lists(&findings(&spec(), &Corpus::default(), &read));
    let mut base = now.clone();
    assert_eq!(raised(&now, &base), []);
    base.get_mut(&Section::RulesWithoutTest)
        .map(|s| s.remove("R1"));
    assert_eq!(
        raised(&now, &base),
        [(Section::RulesWithoutTest, "R1".to_string())]
    );
}

#[test]
fn natural_order_reads_numbers_as_numbers() {
    let mut ids = vec!["R10", "R9", "R100", "R1a", "A2"];
    ids.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(ids, ["A2", "R1a", "R9", "R10", "R100"]);
}

#[test]
fn the_report_counts_per_hook_file_most_uncovered_first() {
    let mut found: Findings = BTreeMap::new();
    found
        .entry(Section::RulesWithoutTest)
        .or_default()
        .insert("R1".into(), "a.hook.yaml, R1".into());
    found
        .entry(Section::RulesWithoutTest)
        .or_default()
        .insert("R2".into(), "b.hook.yaml, R2".into());
    found
        .entry(Section::BrokenPointers)
        .or_default()
        .insert("R2 x".into(), "b.hook.yaml: gone".into());
    let table = report(&found);
    let a = table.find("a.hook.yaml").unwrap();
    let b = table.find("b.hook.yaml").unwrap();
    assert!(b < a, "{table}");
}

/// The page every `see:` line points at, and the headings it must have.
const DOCS_PAGE: &str = include_str!("../../../docs/spec-guard.md");

#[test]
fn every_failure_has_a_fix_and_a_see_that_names_a_heading_of_the_page() {
    let anchors: Vec<String> = DOCS_PAGE
        .lines()
        .filter_map(|l| l.strip_prefix("## ").or_else(|| l.strip_prefix("### ")))
        .map(|h| {
            h.to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-')
                .collect::<String>()
                .replace(' ', "-")
        })
        .collect();
    for failure in Failure::ALL {
        assert!(failure.fix().len() > 40, "{failure:?} says what to change");
        let see = failure.see();
        let anchor = see.rsplit('#').next().unwrap();
        assert!(see.starts_with(DOCS), "{see}");
        assert!(
            anchors.iter().any(|a| a == anchor),
            "{failure:?}: no heading for #{anchor} in {anchors:?}"
        );
    }
}
