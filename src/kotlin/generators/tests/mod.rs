//! Test generators (3B ValidatorTest, 3B ViewModelTest, 3C ApiClientTest)

use crate::ast::{EnumDef, Model, ModuleSchema};
use crate::kotlin::config::GenerationTarget;
use crate::kotlin::error::{MobileGenError, Result};
use crate::kotlin::generators::application::server_value;
use crate::kotlin::generators::{write_generated_file, GenerationResult, MobileGenerator};
use std::path::{Path, PathBuf};

// ─────────────────────────────────────────────────────────────────────────────
// Public entry points
// ─────────────────────────────────────────────────────────────────────────────

/// Generate all three test kinds for every model in the schema.
pub fn generate_tests(
    generator: &MobileGenerator,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<GenerationResult> {
    let mut result = GenerationResult::default();

    for model in &schema.models {
        if generator.is_disabled_for_model(model, GenerationTarget::Tests) {
            continue;
        }

        // 3B — validator test
        if let Some(path) = generate_validator_test(generator, model, schema, output_dir)? {
            result.generated_files.push(path);
        }

        // 3B — ViewModel test
        if let Some(path) = generate_viewmodel_test(generator, model, schema, output_dir)? {
            result.generated_files.push(path);
        }

        // 3C — API client mock test
        if let Some(path) = generate_api_client_test(generator, model, schema, output_dir)? {
            result.generated_files.push(path);
        }
    }

    Ok(result)
}

// ─────────────────────────────────────────────────────────────────────────────
// Validator test (3B)
// ─────────────────────────────────────────────────────────────────────────────

fn generate_validator_test(
    generator: &MobileGenerator,
    model: &Model,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<Option<PathBuf>> {
    let module_name = &schema.name;
    let base_package = &generator.package_name;
    let module_lower = module_name.to_lowercase();
    let entity_name = model.name.clone();

    let package = format!("{}.{}.application.validators", base_package, module_lower);

    let data = ValidatorTestData {
        base_package: base_package.clone(),
        package,
        module_lower: module_lower.clone(),
        entity_name: entity_name.clone(),
        required_strings: required_strings(generator, model),
    };

    let content = generator
        .handlebars
        .render("validator_test", &data)
        .map_err(|e| MobileGenError::template(format!("ValidatorTest template error: {}", e)))?;

    let relative_path = format!(
        "{}/application/validators/{}ValidatorTest.kt",
        module_name, entity_name
    );

    write_test_file(
        generator,
        output_dir,
        base_package,
        &relative_path,
        &content,
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// ViewModel test (3B)
// ─────────────────────────────────────────────────────────────────────────────

fn generate_viewmodel_test(
    generator: &MobileGenerator,
    model: &Model,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<Option<PathBuf>> {
    let module_name = &schema.name;
    let base_package = &generator.package_name;
    let module_lower = module_name.to_lowercase();
    let entity_name = model.name.clone();

    let package = format!("{}.{}.presentation.state", base_package, module_lower);

    let data = ViewModelTestData {
        base_package: base_package.clone(),
        package,
        module_lower: module_lower.clone(),
        entity_name: entity_name.clone(),
        primary_key_field: generator.primary_key_property(model),
        sample_json: sample_json(generator, schema, model),
    };

    let content = generator
        .handlebars
        .render("viewmodel_test", &data)
        .map_err(|e| MobileGenError::template(format!("ViewModelTest template error: {}", e)))?;

    let relative_path = format!(
        "{}/presentation/state/{}ListViewModelTest.kt",
        module_name, entity_name
    );

    write_test_file(
        generator,
        output_dir,
        base_package,
        &relative_path,
        &content,
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// API client mock test (3C)
// ─────────────────────────────────────────────────────────────────────────────

fn generate_api_client_test(
    generator: &MobileGenerator,
    model: &Model,
    schema: &ModuleSchema,
    output_dir: &Path,
) -> Result<Option<PathBuf>> {
    let module_name = &schema.name;
    let base_package = &generator.package_name;
    let module_lower = module_name.to_lowercase();
    let entity_name = model.name.clone();

    let package = format!("{}.{}.infrastructure.api", base_package, module_lower);

    let data = ApiClientTestData {
        base_package: base_package.clone(),
        package,
        module_lower: module_lower.clone(),
        entity_name: entity_name.clone(),
        sample_json: sample_json(generator, schema, model),
    };

    let content = generator
        .handlebars
        .render("api_client_test", &data)
        .map_err(|e| MobileGenError::template(format!("ApiClientTest template error: {}", e)))?;

    let relative_path = format!(
        "{}/infrastructure/api/{}ApiClientTest.kt",
        module_name, entity_name
    );

    write_test_file(
        generator,
        output_dir,
        base_package,
        &relative_path,
        &content,
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Write a test file into the `commonTest` source set beside the `commonMain` that
/// `output_dir` points into.
fn write_test_file(
    generator: &MobileGenerator,
    output_dir: &Path,
    package_name: &str,
    relative_path: &str,
    content: &str,
) -> Result<Option<PathBuf>> {
    let test_output_dir = test_output_dir(output_dir);

    match write_generated_file(
        &test_output_dir,
        package_name,
        relative_path,
        content,
        generator.skip_existing,
    )? {
        crate::kotlin::generators::WriteOutcome::Written(p) => Ok(Some(p)),
        crate::kotlin::generators::WriteOutcome::Skipped(_) => Ok(None),
    }
}

/// The `commonTest` counterpart of `output_dir`: the same path with `commonMain` replaced, so
/// that `commonMain`, `commonMain/kotlin` and a package folder below it all land in the source
/// set Gradle compiles. An output outside a `commonMain` gets a `commonTest` beside it.
fn test_output_dir(output_dir: &Path) -> PathBuf {
    let source_set = output_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "commonMain"));
    match source_set.and_then(|dir| Some((dir, output_dir.strip_prefix(dir).ok()?))) {
        // Joining an empty rest would leave a trailing separator in the recorded paths.
        Some((dir, rest)) if rest.as_os_str().is_empty() => dir.with_file_name("commonTest"),
        Some((dir, rest)) => dir.with_file_name("commonTest").join(rest),
        None => output_dir.with_file_name("commonTest"),
    }
}

/// Kotlin names of the form fields the generated validator refuses when blank.
fn required_strings(generator: &MobileGenerator, model: &Model) -> Vec<String> {
    let types = &generator.type_mapper;
    model
        .fields
        .iter()
        .filter(|f| {
            let kotlin_type = types.to_kotlin_field_type_non_nullable(f);
            kotlin_type == "String"
                && !f.type_ref.is_optional()
                && server_value(f, &kotlin_type).is_none()
        })
        .map(|f| types.to_kotlin_property_name(&f.name))
        .collect()
}

/// The JSON object the server would send for `model`: a value in every required field, null in
/// the optional ones, and `$id` (a Kotlin string template) as the key.
fn sample_json(generator: &MobileGenerator, schema: &ModuleSchema, model: &Model) -> String {
    let types = &generator.type_mapper;
    let members: Vec<String> = model
        .fields
        .iter()
        .map(|f| {
            let value = if f.is_primary_key() {
                r#""$id""#.to_string()
            } else if f.type_ref.is_optional() {
                "null".to_string()
            } else {
                sample_value(&types.to_kotlin_field_type_non_nullable(f), &schema.enums)
            };
            format!(r#""{}":{value}"#, types.to_kotlin_property_name(&f.name))
        })
        .collect();
    format!("{{{}}}", members.join(","))
}

/// A JSON value that decodes into the given non-null Kotlin type.
fn sample_value(kotlin_type: &str, enums: &[EnumDef]) -> String {
    let text = match kotlin_type {
        "Int" | "Long" => return "1".to_string(),
        "Double" => return "1.5".to_string(),
        "Boolean" => return "true".to_string(),
        "Metadata" | "JsonElement" => return "{}".to_string(),
        "ByteArray" => return "[]".to_string(),
        t if t.starts_with("List<") => return "[]".to_string(),
        t if t.starts_with("Map<") => return "{}".to_string(),
        "Instant" => "2024-01-15T10:30:00Z",
        "LocalDate" => "2024-01-15",
        "LocalTime" => "10:30:00",
        "Duration" => "PT1M",
        other => enums
            .iter()
            .find(|e| e.name == other)
            .and_then(|e| e.variants.first())
            .map_or("sample", |v| v.name.as_str()),
    };
    format!(r#""{text}""#)
}

// ─────────────────────────────────────────────────────────────────────────────
// Template data structs
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
struct ValidatorTestData {
    base_package: String,
    package: String,
    module_lower: String,
    entity_name: String,
    required_strings: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct ViewModelTestData {
    base_package: String,
    package: String,
    module_lower: String,
    entity_name: String,
    primary_key_field: String,
    /// The entity as the server sends it, with `$id` as its key
    sample_json: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct ApiClientTestData {
    base_package: String,
    package: String,
    module_lower: String,
    entity_name: String,
    /// The entity as the server sends it, with `$id` as its key
    sample_json: String,
}

#[cfg(test)]
#[path = "source_set_tests.rs"]
mod source_set_tests;
