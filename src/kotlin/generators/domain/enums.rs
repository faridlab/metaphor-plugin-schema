//! Enum (sealed class) generator

use crate::ast::{EnumDef, ModuleSchema};
use crate::kotlin::error::{MobileGenError, Result};
use crate::kotlin::generators::write_generated_file;
use crate::kotlin::generators::GenerationResult;
use crate::kotlin::generators::MobileGenerator;
use crate::kotlin::lang::KotlinTypeMapper;
use std::collections::HashSet;

/// Generate sealed class enums for all enum definitions in a schema
pub fn generate_enums(
    generator: &MobileGenerator,
    schema: &ModuleSchema,
    output_dir: &std::path::Path,
) -> Result<GenerationResult> {
    let mut result = GenerationResult::default();

    for enum_def in &schema.enums {
        match generate_enum(generator, enum_def, &schema.name, output_dir) {
            Ok(Some(path)) => {
                result.generated_files.push(path);
                result.enums_count += 1;
            }
            Ok(None) => {
                result.skipped_files.push(enum_def.name.clone().into());
            }
            Err(e) => return Err(e),
        }
    }

    // Emit the `Metadata` typealias helper into the module's enums package.
    // Entities and mappers reference a `metadata: Metadata` field and import it
    // from `<base>.<module>.domain.enums.Metadata`, so the generated tree must
    // be self-contained and provide it (it is not a schema enum).
    if let Some(path) = generate_metadata_typealias(generator, &schema.name, output_dir)? {
        result.generated_files.push(path);
    }

    Ok(result)
}

/// Generate the `Metadata` typealias (`Map<String, JsonElement?>`) used by every
/// entity's audit `metadata` field. One per module, in the enums package.
fn generate_metadata_typealias(
    generator: &MobileGenerator,
    module_name: &str,
    output_dir: &std::path::Path,
) -> Result<Option<std::path::PathBuf>> {
    let module_lower = module_name.to_lowercase();
    let package_name = format!("{}.{}.domain.enums", generator.package_name, module_lower);
    let content = format!(
        "package {package}\n\nimport kotlinx.serialization.json.JsonElement\n\n\
/**\n * Metadata type for entity audit fields (created_at, updated_at, deleted_at, ...).\n \
* Typealias over Map to support bracket-access notation.\n *\n * Generated from Backbone schema\n */\n\
typealias Metadata = Map<String, JsonElement?>\n",
        package = package_name
    );
    let relative_path = format!("{}/domain/enums/Metadata.kt", module_name);
    match write_generated_file(
        output_dir,
        &generator.package_name,
        &relative_path,
        &content,
        generator.skip_existing,
    )? {
        crate::kotlin::generators::WriteOutcome::Written(path) => Ok(Some(path)),
        crate::kotlin::generators::WriteOutcome::Skipped(_) => Ok(None),
    }
}

/// Generate a single sealed class enum
fn generate_enum(
    generator: &MobileGenerator,
    enum_def: &EnumDef,
    module_name: &str,
    output_dir: &std::path::Path,
) -> Result<Option<std::path::PathBuf>> {
    // Get package from generator and format for enum layer
    // Format: {base_package}.domain.{module}.enums
    let module_lower = module_name.to_lowercase();
    let package_name = format!("{}.{}.domain.enums", generator.package_name, module_lower);

    // A value listed twice is one variant.
    let mut listed = HashSet::new();
    let declared: Vec<_> = enum_def
        .variants
        .iter()
        .filter(|v| listed.insert(v.name.as_str()))
        .collect();
    let (names, unrecognized) = identifiers(
        &enum_def.name,
        &declared.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
        &generator.type_mapper,
    );

    let variants: Vec<EnumVariantData> = declared
        .iter()
        .zip(names)
        .map(|(v, name)| {
            // Convert snake_case to Title Case for display name
            let display_name = v
                .name
                .split('_')
                .map(|s| {
                    let mut chars = s.chars();
                    match chars.next() {
                        None => String::new(),
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");

            EnumVariantData {
                name,
                original_name: kotlin_literal(&v.name),
                doc: kdoc_text(&display_name),
                display_name: kotlin_literal(&display_name),
                value: v.value.map(|i| i.to_string()),
            }
        })
        .collect();

    let enum_data = EnumData {
        base_package: generator.package_name.clone(),
        package: package_name,
        name: enum_def.name.clone(),
        variants,
        unrecognized,
    };

    // Render the template
    let content = generator
        .handlebars
        .render("enum", &enum_data)
        .map_err(|e| MobileGenError::template(format!("Enum template error: {}", e)))?;

    // Create output path: domain/{module}/enums/{EnumName}.kt
    let relative_path = format!("{}/domain/enums/{}.kt", module_name, enum_def.name);

    match write_generated_file(
        output_dir,
        &generator.package_name,
        &relative_path,
        &content,
        generator.skip_existing,
    )? {
        crate::kotlin::generators::WriteOutcome::Written(path) => Ok(Some(path)),
        crate::kotlin::generators::WriteOutcome::Skipped(_) => Ok(None),
    }
}

#[derive(Debug, Clone, serde::Serialize)]
struct EnumData {
    base_package: String,
    package: String,
    name: String,
    variants: Vec<EnumVariantData>,
    /// Class name of the variant holding a value this build does not know
    unrecognized: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct EnumVariantData {
    name: String,
    /// Escaped for a Kotlin string literal, as `display_name` is
    original_name: String,
    display_name: String,
    doc: String,
    value: Option<String>,
}

/// One class name per value, and the name of the variant for unknown values.
///
/// A value keeps its `PascalCase` form when that is a free Kotlin identifier. The others are
/// rebuilt from their letters and digits, and numbered when two arrive at the same name.
fn identifiers(
    enum_name: &str,
    values: &[&str],
    types: &KotlinTypeMapper,
) -> (Vec<String>, String) {
    // Names the sealed class already uses inside its own body.
    let mut taken: HashSet<String> = [enum_name, "Companion", "String"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut names: Vec<Option<String>> = values
        .iter()
        .map(|value| {
            let name = types.to_kotlin_class_name(value);
            (is_identifier(&name) && taken.insert(name.clone())).then_some(name)
        })
        .collect();
    for (value, slot) in values.iter().zip(&mut names) {
        if slot.is_none() {
            *slot = Some(free_name(&rebuilt_name(value), &mut taken));
        }
    }
    let fallback = if taken.contains("Unrecognized") {
        "UnrecognizedValue"
    } else {
        "Unrecognized"
    };
    let fallback = free_name(fallback, &mut taken);
    (names.into_iter().flatten().collect(), fallback)
}

fn free_name(base: &str, taken: &mut HashSet<String>) -> String {
    let mut name = base.to_string();
    let mut number = 1;
    while !taken.insert(name.clone()) {
        number += 1;
        name = format!("{base}{number}");
    }
    name
}

fn is_identifier(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_alphabetic)
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn rebuilt_name(value: &str) -> String {
    let name: String = value
        .split(|c: char| !c.is_alphanumeric())
        .flat_map(|word| {
            let mut chars = word.chars();
            let first = chars.next().into_iter().flat_map(char::to_uppercase);
            first.chain(chars)
        })
        .collect();
    match name.chars().next() {
        None => "Empty".to_string(),
        Some(first) if !first.is_alphabetic() => format!("Value{name}"),
        Some(_) => name,
    }
}

/// `value` as it is written between the quotes of a Kotlin string.
fn kotlin_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            // Only a `$` that would start a template has to be escaped.
            '$' if chars
                .peek()
                .is_some_and(|next| next.is_alphabetic() || *next == '_' || *next == '{') =>
            {
                out.push_str("\\$");
            }
            other => out.push(other),
        }
    }
    out
}

/// Kotlin comments nest, so a value may neither open nor close one.
fn kdoc_text(value: &str) -> String {
    value
        .replace("/*", "/ *")
        .replace("*/", "* /")
        .replace(['\n', '\r'], " ")
}
