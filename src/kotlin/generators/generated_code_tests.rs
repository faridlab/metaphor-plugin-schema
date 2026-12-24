//! What a generated app must do at run time, checked on the Kotlin the generator writes: send
//! queued writes, call the paths the backend serves, and come with tests that can pass.

use super::*;
use crate::ast::{Attribute, EnumDef, EnumVariant, Field, Model, PrimitiveType, TypeRef};
use pretty_assertions::assert_eq;

fn field(name: &str, kind: PrimitiveType) -> Field {
    Field::new(name, TypeRef::Primitive(kind))
}

fn optional(name: &str, kind: PrimitiveType) -> Field {
    Field::new(name, TypeRef::Optional(Box::new(TypeRef::Primitive(kind))))
}

/// A `tasks` module with one model holding each kind of field that matters here.
fn schema() -> ModuleSchema {
    let mut id = field("id", PrimitiveType::Uuid);
    id.attributes.push(Attribute::new("id"));
    let mut metadata = field("metadata", PrimitiveType::Json);
    metadata.attributes.push(Attribute::new("audit_metadata"));

    let mut task = Model::new("Task");
    task.fields = vec![
        id,
        field("title", PrimitiveType::String),
        Field::new("status", TypeRef::Custom("TaskStatus".to_string())),
        field("due_date", PrimitiveType::Date),
        optional("notes", PrimitiveType::String),
        field("created_at", PrimitiveType::DateTime),
        field("updated_at", PrimitiveType::DateTime),
        optional("deleted_at", PrimitiveType::DateTime),
        metadata,
    ];
    let mut status = EnumDef::new("TaskStatus");
    status.variants = vec![EnumVariant {
        name: "in_progress".to_string(),
        ..Default::default()
    }];

    let mut schema = ModuleSchema::new("tasks");
    schema.models = vec![task];
    schema.enums = vec![status];
    schema
}

/// Generate `target` with `generator` and return the file whose path ends in `suffix`.
fn generate_with(generator: &MobileGenerator, target: GenerationTarget, suffix: &str) -> String {
    let dir = tempfile::tempdir().expect("temp dir");
    let result = generator
        .generate(&schema(), &[target], &dir.path().join("commonMain"))
        .expect("generation succeeds");
    let path = result
        .generated_files
        .iter()
        .find(|p| p.ends_with(suffix))
        .unwrap_or_else(|| panic!("{suffix} not in {:?}", result.generated_files));
    std::fs::read_to_string(path).expect("generated file is readable")
}

fn generate(target: GenerationTarget, suffix: &str) -> String {
    let generator = MobileGenerator::new("com.test").expect("templates are valid");
    generate_with(&generator, target, suffix)
}

fn assert_contains(content: &str, expected: &str) {
    assert!(
        content.contains(expected),
        "expected `{expected}` in:\n{content}"
    );
}

#[test]
fn api_path_names_the_module() {
    let client = generate(GenerationTarget::ApiClients, "TaskApiClient.kt");
    assert_contains(&client, r#"basePath = "$baseUrl/api/v1/tasks/tasks""#);
}

#[test]
fn api_path_uses_the_configured_segment_and_none_for_the_product_module() {
    for (segment, path) in [("work", "/api/v1/work/tasks"), ("", "/api/v1/tasks")] {
        let mut generator = MobileGenerator::new("com.test").expect("templates are valid");
        generator.api_segment = Some(segment.to_string());
        let client = generate_with(&generator, GenerationTarget::ApiClients, "TaskApiClient.kt");
        assert_contains(&client, &format!(r#"basePath = "$baseUrl{path}""#));
    }
}
