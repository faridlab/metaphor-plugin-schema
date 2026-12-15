use super::super::{Move, SpecMachine, SpecRule};
use super::*;

fn rule() -> SpecRule {
    SpecRule {
        id: "R330".into(),
        name: "a paid order is final".into(),
        code: "order_state_changed".into(),
        hook: "orders.hook.yaml".into(),
        entity: "Order".into(),
        when: "update".into(),
        text: "a paid order never moves back to open".into(),
        pointers: vec!["src/a.rs::settle".into()],
    }
}

fn machine() -> SpecMachine {
    SpecMachine {
        hook: "orders.hook.yaml".into(),
        entity: "Order".into(),
        field: "state".into(),
        moves: vec![
            Move {
                from: "open".into(),
                to: "paid".into(),
                verb: "pay".into(),
                roles: vec!["buyer".into()],
            },
            Move {
                from: "open".into(),
                to: "cancelled".into(),
                verb: "cancel".into(),
                roles: vec![],
            },
        ],
    }
}

#[test]
fn a_rule_stub_names_the_rule_its_code_its_text_and_its_pointers_and_is_ignored() {
    let text = rule_stub(&rule()).join("\n");
    assert!(text.starts_with("// spec-skeleton R330\n#[test]\n#[ignore = \"spec-skeleton: not written yet\"]\nfn r330_a_paid_order_is_final() {"), "{text}");
    for part in [
        "R330 (error code order_state_changed), update of Order:",
        "never moves back",
        "// - src/a.rs::settle",
        "\"order_state_changed\"",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
}

#[test]
fn a_machine_gets_a_load_stub_and_one_stub_per_move_with_who_may_make_it() {
    let text = machine_stubs(&machine(), "my::Machine::load").join("\n");
    assert!(text.contains("let _spec = my::Machine::load(\n        \"orders.hook.yaml\",\n        \"Order\",\n        \"state\",\n    );"), "{text}");
    assert!(
        text.contains("fn order_state_open_to_paid_on_pay()"),
        "{text}"
    );
    assert!(text.contains("open -> paid on `pay`, by buyer."), "{text}");
    assert!(
        text.contains("fn order_state_open_to_cancelled_on_cancel()"),
        "{text}"
    );
    assert_eq!(text.matches("// spec-skeleton ").count(), 3);
}

#[test]
fn the_header_names_no_rule_or_code_so_pasting_it_covers_nothing() {
    let r = rule();
    let text = render(&[&r], &[], DEFAULT_LOADER);
    let header: String = text.lines().take(3).collect();
    assert!(
        !header.contains("R330") && !header.contains("order_state_changed"),
        "{header}"
    );
    let pasted = super::super::Corpus::from_files([("src/a_tests.rs", text.as_str())]);
    assert!(!pasted.names("R330"), "a pasted stub is no test");
}

#[test]
fn nothing_selected_says_so() {
    assert!(render(&[], &[], DEFAULT_LOADER)
        .ends_with("// Nothing to write: every selected rule and machine has a test."));
}

#[test]
fn long_assertions_wrap_and_names_become_identifiers() {
    let mut long = rule();
    long.text = "word ".repeat(60);
    let lines = rule_stub(&long);
    assert!(
        lines.iter().all(|l| l.len() <= 92 + 7),
        "wrapped at 92 plus the comment prefix"
    );
    assert_eq!(ident("Order.state -- open/paid!"), "order_state_open_paid");
}
