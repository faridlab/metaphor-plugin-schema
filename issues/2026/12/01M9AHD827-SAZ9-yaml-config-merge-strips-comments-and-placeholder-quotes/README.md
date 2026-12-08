---
id: 01M9AHD827SAZ9SY6PWJTVWMAB
number: 8
title: "The config YAML merge strips comments and the quotes around ${...} placeholders, so an unset variable becomes YAML null, and it adds settings the app never reads"
type: bug
status: done
priority: p2
reporter: faridlab
labels: [schema-generator, config, merge]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

`config/application*.yml` files are merged with `serde_yaml`: both files are parsed into values, merged, and written back with `serde_yaml::to_string`. That round trip has three bad effects on a hand-maintained file.

1. **All comments are lost.** The comments that explain the relay role, the owner connection, the outbox schema list and why one key is not overlaid are all removed.
2. **Quotes around placeholders are dropped.** A file that has `url: "${DATABASE_URL}"` comes back as `url: ${DATABASE_URL}`. The service expands `${VAR}` textually before it parses the YAML, using an empty string when the variable is unset. Quoted, an unset variable is `""`. Unquoted, it is an empty plain scalar, which YAML reads as null, and a `String` field refuses null. The same unquoted form also lets a value that contains ` #`, `: `, or starts with `*`, `&`, `!`, `%`, `@`, or is all digits, change meaning after expansion.
3. **New keys nobody reads are added.** The production template adds `server.grpc_port: ${GRPC_PORT:50051}`, `tracing.enabled` and `tracing.endpoint: ${OTEL_EXPORTER_OTLP_ENDPOINT}` (no default), and `metrics.enabled: true`. A service whose config struct has no `grpc_port`, `tracing` or `metrics` field ignores them, but the new variables are now referenced and are not in the project's `.env` templates, which breaks a "every runtime variable is declared" rule.

## Reproduction

1. A production overlay with comments and quoted placeholders:

   ```yaml
   # The relay connects as the owner role.
   database:
     url: "${DATABASE_URL}"
   auth:
     jwt_secret: "${JWT_SECRET}"
   ```

2. Run `metaphor-schema generate . --force -t config`.
3. Result: the comment is gone, the quotes are gone, and `server.grpc_port`, `tracing`, `metrics` have appeared. With all variables unset, the application's own test that loads the production overlay fails: `prod config deserialises: Error("invalid type: unit value, expected a string")`.

## Where in v0.44.2

- `src/commands/schema/merge/yaml_config.rs`, `merge_yaml_config` (lines 17-40): `serde_yaml::from_str` on both sides, `deep_merge_yaml_preserve_user`, and `serde_yaml::to_string(&merged)` at line 38. `serde_yaml` has no comment or quote-style model, so both are lost by construction.
- `src/commands/schema/generate/write.rs`, `route_merge`, lines 322-327: every `config/application*.yml` goes through that merge, with no opt-out.
- `src/generators/config.rs`, `generate_prod_yml` (lines 182-236): the template writes the unquoted placeholders itself (`url: ${DATABASE_URL}`, line 217) and the added keys at line 213 (`grpc_port`), lines 227-230 (`tracing`) and lines 232-233 (`metrics`). `generate_dev_yml` (lines 138-180) and `generate_application_yml` (line 27, `grpc_port` at line 53; `tracing` at line 122, `metrics` at line 129) emit the same sections.

## Expected

A merge of a hand-edited config file never removes comments, never changes how a value is quoted, and adds only keys the project asked for. A placeholder with no default does not turn into null when unset.

## Suggested fix

- Do a text-level merge that keeps the existing file byte for byte and only appends missing top-level or nested keys (as new lines with their own comments) at the right place, instead of re-serialising the whole document. If that is too much, at least refuse to rewrite a file that contains comments and print the keys that would have been added.
- Emit placeholders quoted in the templates (`"${DATABASE_URL}"`), so a freshly generated file is also safe when a variable is unset.
- Make the extra sections (`grpc_port`, `tracing`, `metrics`) opt-in: only emit them when the schema's generator config enables them, and give `OTEL_EXPORTER_OTLP_ENDPOINT` a default (`${OTEL_EXPORTER_OTLP_ENDPOINT:}`) wherever it is emitted.
- Tests: a file with comments and quoted placeholders round-trips unchanged when the generated template has no new keys; a new key is appended without touching existing lines.

## Resolution

Fixed in commit `b8882e8`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- merge::yaml_config tests: merge_without_new_keys_keeps_the_file_byte_for_byte, merge_inserts_a_missing_nested_key_without_touching_existing_lines, merge_appends_a_missing_top_level_key_at_the_end, merge_matches_the_child_indentation_of_the_existing_mapping, merge_leaves_an_unparseable_file_unchanged, merge_leaves_a_file_with_a_flow_mapping_unchanged
- generators::config tests: config_templates_quote_placeholders_and_emit_no_unread_sections, grpc_port_is_emitted_when_the_module_opts_into_grpc
