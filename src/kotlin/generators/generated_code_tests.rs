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
fn offline_repository_sends_creates_updates_and_filtered_reads() {
    let repository = generate(
        GenerationTarget::OfflineRepositories,
        "OfflineTaskRepository.kt",
    );
    assert_contains(
        &repository,
        "override suspend fun createInApi(entity: Task, idempotencyKey: String?): Result<Task> =\n        api.create(entity, idempotencyKey)",
    );
    assert_contains(
        &repository,
        "override suspend fun updateInApi(id: String, entity: Task): Result<Task> =\n        api.update(id, entity)",
    );
    assert_contains(
        &repository,
        "override suspend fun fetchFilteredListFromApi(",
    );
    assert_contains(&repository, "filters = filters)");
}

#[test]
fn sync_handler_sends_every_queued_write_with_its_idempotency_key() {
    let handler = generate(GenerationTarget::Sync, "TaskSyncHandler.kt");
    assert_contains(
        &handler,
        "apiClient.create(decode(payload), idempotencyKey).map { PushResult(serverId = it.id) }",
    );
    assert_contains(
        &handler,
        "apiClient.update(entityId, decode(payload), idempotencyKey).map { PushResult() }",
    );
    assert_contains(
        &handler,
        "apiClient.delete(entityId, idempotencyKey).map { PushResult() }",
    );
    // The overload the sync engine calls.
    assert_contains(
        &handler,
        "        idempotencyKey: String,\n    ): Result<PushResult> = send(operation, entityId, payload, idempotencyKey)",
    );
    assert_contains(&handler, "explicitNulls = false");
}

#[test]
fn sync_handler_reports_an_operation_it_cannot_send() {
    let handler = generate(GenerationTarget::Sync, "TaskSyncHandler.kt");
    assert_contains(&handler, "else -> Result.Error(");
    assert!(
        !handler.contains("Result.Success(PushResult())"),
        "no operation may succeed without a request:\n{handler}"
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

#[test]
fn generated_tests_import_the_framework_from_the_apps_own_package() {
    for suffix in ["TaskListViewModelTest.kt", "TaskApiClientTest.kt"] {
        let test = generate(GenerationTarget::Tests, suffix);
        assert!(!test.contains("com.bersihir"), "{suffix}:\n{test}");
        assert_contains(&test, "import com.test.domain.types.");
    }
}

#[test]
fn api_client_test_answers_with_what_the_server_sends() {
    let test = generate(GenerationTarget::Tests, "TaskApiClientTest.kt");
    // A service may camelCase its responses, and its app then reads the other spelling.
    assert_contains(&test, r#""total_pages":1,"totalPages":1"#);
    // Required fields hold a value of their own type, optional ones are null.
    assert_contains(
        &test,
        r#""""{"id":"$id","title":"sample","status":"in_progress","dueDate":"2024-01-15","notes":null,"createdAt":"2024-01-15T10:30:00Z","updatedAt":"2024-01-15T10:30:00Z","deletedAt":null,"metadata":{}}""""#,
    );
}

#[test]
fn view_model_test_waits_for_the_outcome_before_it_asserts() {
    let test = generate(GenerationTarget::Tests, "TaskListViewModelTest.kt");
    assert_contains(
        &test,
        "viewModel.onIntent(CrudListIntent.Load)\n        awaitLoad()\n",
    );
    assert_contains(
        &test,
        "assertEquals(CrudListEffect.DeleteSuccess, awaitEffect())",
    );
    assert!(!test.contains("assertTrue(true)"), "{test}");
}

#[test]
fn validator_test_fills_in_the_required_fields_of_the_form() {
    let test = generate(GenerationTarget::Tests, "TaskValidatorTest.kt");
    assert_contains(&test, r#"assertEquals(setOf("title"), result.errors.keys)"#);
    assert_contains(&test, r#"TaskFormData(title = "sample")"#);
}

#[test]
fn form_leaves_out_what_the_server_sets() {
    let dto = generate(GenerationTarget::Mappers, "TaskDTO.kt");
    let (_, form) = dto
        .split_once("data class TaskFormData(")
        .expect("the form is generated");
    assert_eq!(
        form,
        "\n    val title: String = \"\",\n    val status: TaskStatus? = null,\n    val dueDate: LocalDate? = null,\n    val notes: String? = null,\n)\n"
    );

    let mapper = generate(GenerationTarget::Mappers, "TaskMapper.kt");
    assert_contains(
        &mapper,
        "createdAt = kotlinx.datetime.Instant.fromEpochMilliseconds(0), // Assigned by backend",
    );
    assert_contains(&mapper, "deletedAt = null, // Assigned by backend");
    assert_contains(&mapper, "metadata = emptyMap(), // Assigned by backend");
    // What the user must enter is still checked.
    assert_contains(&mapper, r#"dueDate = formData.dueDate.required("dueDate")"#);
}

#[test]
fn a_server_set_text_field_is_not_validated_on_the_form() {
    let mut schema = schema();
    schema.models[0].fields = vec![field("created_at", PrimitiveType::String)];
    let dir = tempfile::tempdir().expect("temp dir");
    let generator = MobileGenerator::new("com.test").expect("templates are valid");
    let result = generator
        .generate(&schema, &[GenerationTarget::Validators], dir.path())
        .expect("generation succeeds");
    let validator = std::fs::read_to_string(&result.generated_files[0]).expect("readable");
    assert!(!validator.contains("formData.createdAt"), "{validator}");
}
