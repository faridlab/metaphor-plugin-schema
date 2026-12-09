//! A `hand_built: true` model is a spec only: no target writes a file, an index line or a
//! wiring line for it, and its own enums go with it.

use super::*;
use crate::ast::ModuleSchema;
use crate::resolver::resolve_schema;

const SCHEMA: &str = r#"
schema: shop
enums:
  - name: NoteKind
    variants:
      - name: plain
        default: true
      - name: pinned
  - name: FollowState
    variants:
      - name: following
        default: true
      - name: paused
  - name: Visibility
    variants:
      - name: open
        default: true
      - name: hidden
models:
  - name: Note
    collection: notes
    fields:
      id: { type: uuid, attributes: ["@id", "@default(uuid)"] }
      body: { type: string, attributes: ["@required"] }
      kind: { type: NoteKind, attributes: ["@default(plain)"] }
      visibility: { type: Visibility, attributes: ["@default(open)"] }
  - name: StoreFollow
    collection: store_follows
    hand_built: true
    fields:
      id: { type: uuid, attributes: ["@id", "@default(uuid)"] }
      store_id: { type: uuid, attributes: ["@required", "@exclude_from_foreign_key_check"] }
      state: { type: FollowState, attributes: ["@default(following)"] }
      visibility: { type: Visibility, attributes: ["@default(open)"] }
"#;

fn schema(yaml: &str) -> ModuleSchema {
    let file = crate::parser::parse_yaml_model(yaml).expect("the test schema parses");
    let mut schema = ModuleSchema::new("shop");
    schema.merge_model_file(file);
    schema
}

#[test]
fn the_yaml_key_marks_the_model_hand_built() {
    let s = schema(SCHEMA);
    let flag = |name: &str| {
        s.models
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.hand_built)
    };
    assert_eq!(flag("StoreFollow"), Some(true));
    assert_eq!(flag("Note"), Some(false));
}

#[test]
fn a_hand_built_model_skips_every_target() {
    let s = schema(SCHEMA);
    let follow = s
        .models
        .iter()
        .find(|m| m.name == "StoreFollow")
        .expect("declared");
    for target in GenerationTarget::all() {
        assert!(
            model_skips_target(follow, target),
            "{target:?} must skip a hand-built model"
        );
    }
}

#[test]
fn only_the_enums_hand_built_models_alone_use_are_theirs() {
    let only = hand_built_only_enums(&schema(SCHEMA));
    assert!(only.contains("FollowState"));
    assert!(
        !only.contains("Visibility"),
        "a generated model uses it too"
    );
    assert!(!only.contains("NoteKind"));
}

#[test]
fn no_generated_file_names_a_hand_built_model_or_its_enum() {
    let resolved = resolve_schema(&schema(SCHEMA)).expect("the test schema resolves");
    let mut resolved = resolved;
    resolved.schema.generators_config = Some(crate::parser::yaml_parser::GeneratorsConfig {
        layers: Some(true),
        ..Default::default()
    });
    let out = generate_all(&resolved, &GenerationTarget::all()).expect("generates");

    let mut note_service_wired = false;
    for (path, content) in &out.files {
        let p = path.to_string_lossy();
        for needle in ["store_follow", "StoreFollow", "FollowState", "follow_state"] {
            assert!(
                !p.contains(needle),
                "{p} is generated for the hand-built model"
            );
            assert!(!content.contains(needle), "{p} names {needle}:\n{content}");
        }
        if p.ends_with("lib.rs") && content.contains("note_service") {
            note_service_wired = true;
        }
    }
    assert!(note_service_wired, "the generated model is still wired");
    assert!(
        out.files
            .keys()
            .any(|p| p.to_string_lossy().ends_with("visibility.rs")),
        "an enum a generated model uses is still generated"
    );
}

#[test]
fn a_generated_model_may_not_name_a_hand_built_one() {
    let yaml = SCHEMA.replace(
        "      body: { type: string, attributes: [\"@required\"] }",
        "      body: { type: string, attributes: [\"@required\"] }\n      follow: { type: StoreFollow? }",
    );
    let errors =
        resolve_schema(&schema(&yaml)).expect_err("a generated model names a hand-built one");
    assert!(
        errors.iter().any(|e| e
            .to_string()
            .contains("names the hand-built model 'StoreFollow'")),
        "{errors:?}"
    );
}

#[test]
fn a_hand_built_model_takes_no_generator_lists() {
    let yaml = SCHEMA.replace(
        "    hand_built: true\n",
        "    hand_built: true\n    generators:\n      disabled: [handler]\n",
    );
    let errors = resolve_schema(&schema(&yaml)).expect_err("generator lists on a hand-built model");
    assert!(
        errors
            .iter()
            .any(|e| e.to_string().contains("already turns every generator off")),
        "{errors:?}"
    );
}
