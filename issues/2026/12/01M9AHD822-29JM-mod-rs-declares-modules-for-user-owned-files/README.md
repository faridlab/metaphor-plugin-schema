---
id: 01M9AHD82229JMQMNTF38C9TYV
number: 3
title: "Generated mod.rs files declare and re-export modules for user_owned files the generator did not write, causing duplicate modules and imports of items the hand files do not define"
type: bug
status: done
priority: p2
reporter: faridlab
labels: [schema-generator, rust, user-owned, mod-wiring]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

The per-layer index files (`mod.rs`) are written from the list of all models. A model whose per-model file is declared `user_owned` in `metaphor.codegen.yaml` is not written (the write phase skips it), but its line in the index is still generated. Two things then go wrong, as soon as the index is regenerated:

1. **Duplicate declarations.** The hand-written declaration of the same file already sits in the index (in a CUSTOM block, which the merge keeps). The result has `pub mod store_profile_repository;` twice, so `rustc` reports E0428 "defined multiple times".
2. **Imports of items the hand file never defines.** The generated re-export names items the generated file would have had: `<Model>PaginationParams`, `<Model>PaginatedResult` and `<Model>Filter` for repository traits, and `create_<model>_routes`, `create_<model>_read_routes`, `create_<model>_write_routes`, `<model>_permissions` for handlers. A hand-written port or handler does not define these, so `rustc` reports E0432 (unresolved import) or E0603 (private item).

## Reproduction

1. Have a module with a model `StoreProfile` and a hand-written port. In `metaphor.codegen.yaml` declare it user-owned:

   ```yaml
   user_owned:
     - "src/domain/repositories/store_profile_repository.rs"
     - "src/infrastructure/persistence/store_profile_repository.rs"
     - "src/presentation/http/store_profile_handler.rs"
   ```

2. In `src/domain/repositories/mod.rs`, keep the hand declaration inside a CUSTOM block: `pub mod store_profile_repository;`.
3. Run `metaphor-schema generate . --force` and `cargo check --lib`.

Observed in the real service (five models, 32 errors in total for the whole regeneration):

```
src/domain/repositories/mod.rs:31   pub mod store_profile_repository;        (generated)
src/domain/repositories/mod.rs:172  pub use store_profile_repository::{ StoreProfileRepository,
                                       StoreProfilePaginationParams, StoreProfilePaginatedResult, StoreProfileFilter };
src/domain/repositories/mod.rs:230  pub mod store_profile_repository;        (kept from the CUSTOM block)
src/presentation/http/mod.rs:130    pub use store_profile_handler::{create_store_profile_routes, ... };

error[E0428]: the name `store_profile_repository` is defined multiple times        (5 models)
error[E0432]: unresolved import `store_profile_repository::StoreProfilePaginationParams` (5 models)
```

## Where in v0.44.2

Every one of these loops runs over `schema.schema.models` and never consults the `user_owned` set:

- `src/generators/repository_trait.rs`, `generate`, flat layout: line 672 (`pub mod {}_repository;`) and lines 675-685 (the `pub use` of `Repository`, `PaginationParams`, `PaginatedResult` and the filter). The grouped layout does the same at lines 652-666.
- `src/generators/repository.rs`, `generate`, flat layout: line 798 (`mod {}_repository;`) and the matching `pub use` lines at 807-817.
- `src/generators/handler.rs`, `generate`, flat layout: line 1468 (`pub mod {}_handler;`) and lines 1477-1491 (the `create_*_routes` re-exports).
- `src/generators/service.rs`, `generate`, flat layout: line 315 (`pub mod {}_service;`).
- `src/generators/dto.rs`, `generate_mod_file`, lines 1026-1028 (`pub mod {}_dto;`).

The generator already has the building block for service files: `src/commands/schema/generate/load.rs` lines 44-53 fill `module_schema.hand_owned_services` from `src/application/service/<model>_service.rs` matches, and `src/generators/service.rs` reads it (lines 129, 221, 338). Nothing equivalent exists for repository traits, repository implementations, handlers or DTOs. The existing reachability pass in `src/commands/schema/generate/reach.rs` only handles the opposite case (a generated file nothing declares).

## Expected

A model whose file for a layer is `user_owned` gets no generated declaration and no generated re-export for that layer. The hand-written declaration (in a CUSTOM block or in `mod.ext.rs`) stays the only one. A regeneration never produces E0428 or E0432 from this.

## Suggested fix

- Generalise `hand_owned_services` into a set of user-owned files per layer (for example a map from layer to the set of model names whose file matches `user_owned`), computed once in `load.rs` for every path the generators write (`src/domain/repositories/<m>_repository.rs`, `src/infrastructure/persistence/<m>_repository.rs`, `src/presentation/http/<m>_handler.rs`, `src/presentation/dto/<m>_dto.rs`, `src/application/service/<m>_service.rs`).
- In each index generator, skip the `pub mod` and `pub use` lines for models in that layer's set.
- As a safety net, after merging a CUSTOM block into a generated index, drop an exact duplicate `pub mod <name>;` line, and print a warning for it.
- Add a test: a model with a user-owned repository file produces an index with no line naming that module.

## Resolution

Fixed in commit `23f0841`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- a_hand_owned_model_file_gets_no_line_in_the_index (repository_trait, repository, handler, dto)
- commands::schema::generate::write::tests::a_mod_declared_by_the_index_and_its_custom_block_is_written_once
- commands::schema::generate::load::tests::the_hand_owned_sets_are_filled_from_user_owned
