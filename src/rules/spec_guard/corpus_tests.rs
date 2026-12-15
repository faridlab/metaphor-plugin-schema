use std::path::Path;

use super::*;

#[test]
fn test_files_are_tests_and_test_named_sources_but_never_production_code() {
    for yes in [
        "tests/a_db.rs",
        "tests/sql/proof.sql",
        "src/x/y_tests.rs",
        "src/x/tests.rs",
        "src/x/tests/case.rs",
    ] {
        assert!(is_test_file(Path::new(yes)), "{yes}");
    }
    for no in [
        "src/x/y.rs",
        "tests/readme.md",
        "src/x/tests.sql",
        "migrations/a.sql",
        "src/tests_helper.rs",
    ] {
        assert!(!is_test_file(Path::new(no)), "{no}");
    }
}

#[test]
fn a_word_counts_only_whole() {
    let corpus = Corpus::from_files([(
        "tests/a.rs",
        "assert_eq!(code, \"order_state_changed\"); // R330",
    )]);
    assert!(corpus.names("order_state_changed"));
    assert!(corpus.names("R330"));
    assert!(
        !corpus.names("R33"),
        "a part of a longer word does not count"
    );
    assert!(!corpus.names("order_state"));
}

#[test]
fn a_machine_is_loaded_by_a_call_or_by_a_table_tuple() {
    let corpus = Corpus::from_files([
        (
            "tests/a.rs",
            r#"let spec = Machine::load("tawar.hook.yaml", "Tawar", "state");"#,
        ),
        (
            "src/b_tests.rs",
            r#"for (file, entity, field) in [("reelay.hook.yaml", "Payout", "status")] {}"#,
        ),
    ]);
    assert!(corpus.loads.contains("tawar.hook.yaml Tawar.state"));
    assert!(corpus.loads.contains("reelay.hook.yaml Payout.status"));
}

const STUB: &str = r#"// spec-skeleton R330
#[test]
#[ignore = "spec-skeleton: not written yet"]
fn r330_a_rule() {
    // R330 (error code order_state_changed)
}

#[test]
fn after() { let _ = "R331"; }
"#;

#[test]
fn a_pasted_stub_is_not_a_test_but_the_text_after_it_is() {
    let corpus = Corpus::from_files([("src/a_tests.rs", STUB)]);
    assert!(!corpus.names("R330"));
    assert!(!corpus.names("order_state_changed"));
    assert!(corpus.names("R331"), "the test after the stub still counts");
    assert_eq!(corpus.stubs.get("src/a_tests.rs"), Some(&1));
    assert_eq!(corpus.stub_count(), 1);
}

#[test]
fn a_stub_whose_ignore_is_kept_still_does_not_count_and_one_with_both_gone_does() {
    let ignore_kept = STUB.replacen("// spec-skeleton R330\n", "", 1);
    assert!(!Corpus::from_files([("src/a_tests.rs", ignore_kept.as_str())]).names("R330"));
    let written = ignore_kept.replacen("#[ignore = \"spec-skeleton: not written yet\"]\n", "", 1);
    let corpus = Corpus::from_files([("src/a_tests.rs", written.as_str())]);
    assert!(corpus.names("R330"));
    assert!(corpus.stubs.is_empty());
}

#[test]
fn an_indented_stub_ends_at_its_own_indent() {
    let text = "mod m {\n    // spec-skeleton R1\n    #[test]\n    fn r1() {\n        x();\n    }\n    fn kept() { R2(); }\n}\n";
    let (rest, stubs) = without_skeletons(text);
    assert_eq!(stubs, 1);
    assert!(!rest.contains("R1"));
    assert!(rest.contains("R2"));
}
