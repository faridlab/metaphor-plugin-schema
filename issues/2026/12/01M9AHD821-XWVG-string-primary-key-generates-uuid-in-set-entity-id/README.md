---
id: 01M9AHD821XWVG5AYMXRQR8HGP
number: 2
title: "A model with a string primary key gets a Uuid assigned in set_entity_id, and its entity and summary DTO mix Uuid and String, so the generated code does not compile"
type: bug
status: done
priority: p2
reporter: faridlab
labels: [schema-generator, rust, dto]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

A model whose `@id` field is a `string` (a version label, a token hash, a template name) generates Rust that does not compile. The entity struct and the `id()` accessor use `String`, but two other places still assume a `Uuid` key:

1. `PersistentEntity::set_entity_id` parses the incoming text as a `Uuid` and assigns it to the key field.
2. The `<Model>SummaryDto` declares `pub id: Uuid` and fills it from `*entity.id()`, which is a `String`.

## Reproduction

Model (taken from a real service):

```yaml
- name: ConsentText
  collection: consent_texts
  fields:
    version_id:
      type: string
      attributes: ["@id", "@max(64)"]
    body:
      type: string
      attributes: ["@required", "@max(2000)"]
```

Run `metaphor-schema generate . --force` and then `cargo check`. Three models with a string key fail the same way (a consent text keyed by `version_id`, an unsubscribe token keyed by its hash, a message template keyed by its name). Output:

```
src/domain/entity/consent_text.rs:112:31: error[E0308]: expected `String`, found `Uuid`
src/presentation/dto/consent_text_dto.rs:222:17: error[E0308]: expected `Uuid`, found `String`
```

Generated entity (`consent_text.rs`):

```rust
pub struct ConsentText { pub version_id: String, /* ... */ }

fn set_entity_id(&mut self, id: String) {
    if let Ok(uuid) = uuid::Uuid::parse_str(&id) {
        self.version_id = uuid;          // E0308
    }
}
```

Generated DTO (`consent_text_dto.rs`):

```rust
pub struct ConsentTextSummaryDto { pub id: Uuid, pub version_id: String, /* ... */ }
// From<ConsentText>:
id: *entity.id(),                         // E0308: id() returns &String
```

## Where in v0.44.2

- `src/generators/rust.rs`, `generate_persistent_entity_impl`, lines 1451-1461: the comment says "entity_id - always Uuid-based" and `set_entity_id` is written unconditionally with `uuid::Uuid::parse_str`. The same file already knows the real key type (`get_pk_type`, line 167, used by the `id()` accessor at line 437 and by `typed_id` at line 455, which is correctly limited to `Uuid` keys).
- `src/generators/dto.rs`, line 545: `writeln!(output, "    pub id: Uuid,")` for the summary DTO, and lines 617-624: `id: *entity.id()` (or `entity.id` when a field is literally named `id`). The summary struct hard-codes `Uuid` regardless of the key's type. A Create DTO conversion at line 666 (`id: Uuid::new_v4()`) assumes a field named `id` is a `Uuid` in the same way.

## Expected

A model keyed by a string compiles. The key is handled by its declared type everywhere: the entity, `set_entity_id`, the summary DTO, the id types and the repository and service layers that take the key.

## Suggested fix

- In `generate_persistent_entity_impl`, branch on `get_pk_type`. For `Uuid`, keep the current code. For `String`, write `self.<pk> = id;`. For `Option<Uuid>`, write `self.<pk> = Some(uuid)`. For any other type, parse with `FromStr` or skip with a clear generated comment.
- In the summary DTO, write `pub id: <pk type>` and fill it with `entity.id().clone()` (or `entity.<pk>` by value) for non-Copy keys.
- Add a generator test with a string-keyed model that runs the generated Rust through `cargo check` (or at least asserts there is no `Uuid` anywhere in that model's output). Also check the repository, service and handler generators for the same assumption: after this change they should be run against the same model.

## Resolution

Fixed in commit `74eeacc`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- generators::rust::tests::a_string_primary_key_is_set_without_a_uuid_parse
- generators::dto::tests::a_string_primary_key_types_the_summary_id_as_a_string
- generators::handler::tests::a_string_keyed_audited_model_reads_its_history_key_as_text
