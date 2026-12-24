//! Schema shapes that have to come out as Kotlin an app can build: declared types, wire names,
//! values that are not Kotlin names, and keys that are not text. Each starts from YAML, the way a
//! module is written.
//!
//! `scripts/check-generated-code.sh` in the mobile app skeleton compiles the same shapes.

use std::collections::HashMap;

use super::*;
use crate::kotlin::{module_config, parse_module_schema};
use pretty_assertions::assert_eq;

const MODEL: &str = r#"
types:
  - name: Heading
    fields:
      title: string
      sub_title: string?
  - name: Node
    fields:
      name: string
      children: Node[]
  - name: Line
    fields:
      heading: Heading
      marks: Mark[]?

enums:
  - name: Kind
    variants: ["plain", "two words", "with-dash", "Home", "home", "", "1", "say \"x\"", "$amount", "string", "Kind", "plain"]
  - name: Outcome
    variants: [unrecognized, done]

models:
  - name: Summary
    fields:
      heading: Heading?
      lines: Line[]
      more_lines: Line[]?
      tree: Node
      tags: string[]?
      first_entry: Entry?
      kinds: Kind[]
      starts_at: time
      wait: duration?
  - name: Entry
    fields:
      id: { type: int64, attributes: ["@id"] }
      name: string
"#;

/// A type declared beside another model file than the one that uses it.
const OTHER: &str = r"
types:
  - name: Mark
    fields:
      made_at: datetime?
";

fn module(config: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let write = |name: &str, content: &str| {
        std::fs::write(dir.path().join(name), content).expect("schema is writable");
    };
    write(
        "index.model.yaml",
        &format!("module: notes\nversion: 1\n{config}"),
    );
    write("summary.model.yaml", MODEL);
    write("mark.model.yaml", OTHER);
    dir
}

/// Every generated file of the module, by file name.
fn generate(config: &str, targets: &[GenerationTarget]) -> HashMap<String, String> {
    let schema_dir = module(config);
    let schema = parse_module_schema(schema_dir.path(), "notes").expect("schema parses");
    let mut generator = MobileGenerator::new("com.test").expect("templates are valid");
    generator.wire_names = module_config(schema_dir.path())
        .expect("config reads")
        .wire_names;
    let out = tempfile::tempdir().expect("temp dir");
    let result = generator
        .generate(&schema, targets, &out.path().join("commonMain"))
        .expect("generation succeeds");
    result
        .generated_files
        .iter()
        .map(|path| {
            let name = path.file_name().expect("a file").to_string_lossy();
            let content = std::fs::read_to_string(path).expect("generated file is readable");
            (name.into_owned(), content)
        })
        .collect()
}

const TYPED: &str = "config:\n  kotlin:\n    nested_types: true\n    wire_names: snake_case\n";
const SHAPES: &[GenerationTarget] = &[GenerationTarget::Entities, GenerationTarget::Enums];

fn assert_contains(content: &str, expected: &str) {
    assert!(
        content.contains(expected),
        "expected `{expected}` in:\n{content}"
    );
}

#[test]
fn declared_types_become_data_classes_however_they_are_nested() {
    let files = generate(TYPED, SHAPES);
    let summary = &files["Summary.kt"];
    assert_contains(summary, "val heading: Heading? = null,");
    assert_contains(summary, "val lines: List<Line>,");
    assert_contains(summary, "val moreLines: List<Line>? = null,");
    assert_contains(summary, "val tree: Node,");
    assert_contains(summary, "val tags: List<String>? = null,");
    assert!(!summary.contains("domain.enums.Heading"), "{summary}");
    assert_contains(&files["Node.kt"], "val children: List<Node>,");
    assert_contains(&files["Line.kt"], "val heading: Heading,");
    assert_contains(&files["Line.kt"], "val marks: List<Mark>? = null,");
    // Declared in another file, and reached only through `Line`.
    assert_contains(&files["Mark.kt"], "val madeAt: Instant? = null,");
}

#[test]
fn a_module_that_does_not_ask_for_nested_types_keeps_its_json_fields() {
    let files = generate("", SHAPES);
    let summary = &files["Summary.kt"];
    assert_contains(summary, "val heading: JsonElement? = null,");
    assert_contains(summary, "val lines: List<JsonElement>,");
    assert_contains(summary, "val tags: List<String>,");
    assert!(!summary.contains("@SerialName"), "{summary}");
    assert!(!files.contains_key("Heading.kt"), "{:?}", files.keys());
    // A model or a type of another file never was JSON, so it is a class either way.
    assert_contains(summary, "val firstEntry: Entry? = null,");
}

#[test]
fn json_types_are_imported_only_where_a_field_uses_them() {
    let plain = generate("", &[GenerationTarget::Entities]);
    let import = "import kotlinx.serialization.json.";
    assert_contains(
        &plain["Summary.kt"],
        "import kotlinx.serialization.json.JsonElement",
    );
    assert!(!plain["Entry.kt"].contains(import), "{}", plain["Entry.kt"]);
}

#[test]
fn snake_case_services_get_a_serial_name_where_the_key_differs() {
    let files = generate(TYPED, SHAPES);
    assert_contains(
        &files["Heading.kt"],
        "@SerialName(\"sub_title\")\n    val subTitle: String? = null,",
    );
    assert!(
        !files["Heading.kt"].contains("@SerialName(\"title\")"),
        "{}",
        files["Heading.kt"]
    );
}

#[test]
fn time_fields_are_imported() {
    let files = generate("", &[GenerationTarget::Entities, GenerationTarget::Mappers]);
    for file in ["Summary.kt", "SummaryDTO.kt"] {
        assert_contains(&files[file], "import kotlinx.datetime.LocalTime\n");
        assert_contains(&files[file], "import kotlin.time.Duration\n");
    }
    assert_contains(
        &files["SummaryDTO.kt"],
        "import com.test.generated.notes.domain.enums.Kind\n",
    );
    assert_contains(
        &files["SummaryDTO.kt"],
        "import com.test.generated.notes.domain.entity.Entry\n",
    );
}

#[test]
fn every_enum_value_gets_a_kotlin_name_and_keeps_its_wire_value() {
    let files = generate("", &[GenerationTarget::Enums]);
    let kind = &files["Kind.kt"];
    for (name, value) in [
        ("Plain", "plain"),
        ("TwoWords", "two words"),
        ("WithDash", "with-dash"),
        ("Home", "Home"),
        ("Home2", "home"),
        ("Empty", ""),
        ("Value1", "1"),
        ("SayX", "say \\\"x\\\""),
        ("Amount", "\\$amount"),
        ("String2", "string"),
        ("Kind2", "Kind"),
    ] {
        assert_contains(kind, &format!("            \"{value}\" -> {name}\n"));
        assert_contains(kind, &format!("        is {name} -> \"{value}\"\n"));
    }
    assert_eq!(kind.matches("object Plain :").count(), 1);
}

#[test]
fn an_unknown_enum_value_is_kept_and_is_no_known_variant() {
    let files = generate("", &[GenerationTarget::Enums]);
    let kind = &files["Kind.kt"];
    assert_contains(kind, "data class Unrecognized(val raw: String) : Kind(raw)");
    assert_contains(kind, "else -> Unrecognized(value)");
    assert_contains(kind, "is Unrecognized -> raw");
    // A schema value of that name keeps it.
    let outcome = &files["Outcome.kt"];
    assert_contains(outcome, "\"unrecognized\" -> Unrecognized\n");
    assert_contains(outcome, "else -> UnrecognizedValue(value)");
}

#[test]
fn a_numeric_key_is_read_as_text_where_text_is_taken() {
    let files = generate("", &[GenerationTarget::All]);
    assert_contains(&files["EntryCard.kt"], "text = item.id.toString(),");
    assert_contains(&files["EntryListViewModel.kt"], "= dto.id.toString()");
    assert_contains(&files["EntrySyncHandler.kt"], "serverId = it.id.toString()");
    assert_contains(&files["EntryMapper.kt"], "id = 0, // Assigned by backend");
    let test = &files["EntryListViewModelTest.kt"];
    assert_contains(test, "idExtractor = { it.id.toString() }");
    assert_contains(test, r#"sample("1")"#);
    assert_contains(&files["EntryApiClientTest.kt"], r#""""{"id":$id,"#);
}

#[test]
fn test_samples_fill_required_nested_shapes() {
    let files = generate(TYPED, &[GenerationTarget::All]);
    assert_contains(
        &files["SummaryApiClientTest.kt"],
        r#""tree":{"name":"sample","children":[]}"#,
    );
}

#[test]
fn an_unreadable_kotlin_config_stops_the_run() {
    let schema_dir = module("config:\n  kotlin:\n    wire_names: kebab\n");
    let error = parse_module_schema(schema_dir.path(), "notes").expect_err("refused");
    assert!(error.to_string().contains("index.model.yaml"), "{error}");
}

#[test]
fn one_type_name_with_two_shapes_is_refused() {
    let schema_dir = module(TYPED);
    std::fs::write(
        schema_dir.path().join("again.model.yaml"),
        "types:\n  - name: Heading\n    fields:\n      other: string\n",
    )
    .expect("schema is writable");
    let error = parse_module_schema(schema_dir.path(), "notes").expect_err("refused");
    assert!(error.to_string().contains("Heading"), "{error}");
}
