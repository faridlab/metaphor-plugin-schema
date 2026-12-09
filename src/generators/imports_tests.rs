use super::*;

#[test]
fn an_unused_name_is_dropped_and_a_used_one_kept() {
    let src = "use std::collections::HashMap;\nuse std::sync::Arc;\nuse serde::{Deserialize, Serialize};\n\nfn f(_: Arc<u8>) {}\n#[derive(Serialize)]\nstruct S;\n";
    let out = prune_unused_imports(src);
    assert_eq!(out, "use std::sync::Arc;\nuse serde::Serialize;\n\nfn f(_: Arc<u8>) {}\n#[derive(Serialize)]\nstruct S;\n");
}

#[test]
fn an_item_left_empty_takes_its_cfg_line_with_it() {
    let src = "#[cfg(feature = \"auth\")]\nuse backbone_auth::AuthMiddleware;\nuse axum::Router;\nfn r() -> Router { Router::new() }\n";
    assert_eq!(
        prune_unused_imports(src),
        "use axum::Router;\nfn r() -> Router { Router::new() }\n"
    );
}

#[test]
fn renames_globs_and_anonymous_imports_are_judged_by_what_the_file_names() {
    let src = "use sqlx::Row as _;\nuse a::b::*;\nuse x::Long as Short;\nuse y::{self, Z};\nfn f(_: Short) {}\n";
    assert_eq!(prune_unused_imports(src), "use sqlx::Row as _;\nuse a::b::*;\nuse x::Long as Short;\nuse y::{self};\nfn f(_: Short) {}\n");
}

#[test]
fn a_qualified_path_or_a_comment_does_not_use_an_import() {
    let src = "use uuid::Uuid;\nuse chrono::{DateTime, Utc};\n// takes a Uuid\nfn f(_: uuid::Uuid, _: DateTime<chrono::Utc>) {}\n";
    assert_eq!(prune_unused_imports(src), "use chrono::DateTime;\n// takes a Uuid\nfn f(_: uuid::Uuid, _: DateTime<chrono::Utc>) {}\n");
}
