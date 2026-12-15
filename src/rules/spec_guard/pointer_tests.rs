use std::collections::BTreeMap;

use super::*;

fn files() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("src/a.rs", "pub(crate) fn settle_or_fail() {}\npub struct Order;\nfn caller() { helper(); }\n"),
        ("migrations/1.up.sql", "CREATE OR REPLACE FUNCTION reelay.order_cancel() ...\nCREATE TABLE IF NOT EXISTS reelay.orders (\n"),
        ("docs/x.md", "the rule holds"),
    ])
}

fn check(pointer: &str) -> Option<PointerProblem> {
    let files = files();
    problem(pointer, &|p: &str| files.get(p).map(|t| (*t).to_string()))
}

#[test]
fn a_pointer_at_a_defined_symbol_or_a_bare_file_is_sound() {
    for good in [
        "src/a.rs::settle_or_fail",
        "src/a.rs::Order",
        "src/a.rs::module::settle_or_fail",
        "migrations/1.up.sql::order_cancel",
        "migrations/1.up.sql::ORDERS",
        "docs/x.md::rule",
        "src/a.rs",
    ] {
        assert_eq!(check(good), None, "{good}");
    }
}

#[test]
fn each_kind_of_broken_pointer_is_named() {
    assert_eq!(check("the order service"), Some(PointerProblem::NotAPath));
    assert_eq!(check("src/gone.rs::x"), Some(PointerProblem::NoSuchFile));
    assert_eq!(
        check("src/a.rs::missing"),
        Some(PointerProblem::NoSuchSymbol)
    );
}

#[test]
fn a_call_is_not_a_definition() {
    assert_eq!(
        check("src/a.rs::helper"),
        Some(PointerProblem::NoSuchSymbol)
    );
}
