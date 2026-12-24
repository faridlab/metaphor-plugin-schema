# Changelog

All notable changes to `metaphor-plugin-schema` are documented here.

The format is loosely based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this crate adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `config.kotlin` in a module's index file: `wire_names: snake_case` emits `@SerialName`, and `nested_types: true`
  generates data classes for fields typed by a `types:` entry.

### Changed

- **Generated Kotlin enums gain an `Unrecognized(raw)` class** for unknown values, which used to decode as the first
  value and could be written back as it. An exhaustive `when` over a generated enum needs a branch for it.
- Optional entity properties default to `null`, so an absent key decodes.
- **Offline repositories override `createInApi(entity, idempotencyKey)`**; an app needs that hook on its base class.

### Fixed

- Generated entities import JSON types only when a field uses them, so static analysis of an app finds no unused imports.
- Generated Kotlin did not compile for enum values that are no Kotlin name, integer primary keys, `time` and
  `duration` fields, fields typed by another model or by a type from another file, and lists of enums in DTOs.

## [0.48.0] - 2026-12-24

### Changed

- **Generated Kotlin API clients call `/api/v1/{module}/{collection}`**, as the backend mounts them and the web
  client already did; they used to leave the module out. The product's own module (the primary module of the run,
  owned by a project that is not `type: module`) stays at `/api/v1/{collection}`.
- **Generated Kotlin forms leave out what the server sets** (`created_at`, `updated_at`, `deleted_at`, audit
  `metadata`). They were required, so a normal create was refused. `<Entity>FormData` loses these parameters.

### Fixed

- **Generated Kotlin sync handlers send queued creates and updates.** They reported success without a request, so
  changes made offline were lost. A create returns the server's id, every write carries the queue entry's
  idempotency key, and an unknown operation is an error. Needs `create`, `update` and `delete` with an
  `idempotencyKey` on the app's `BaseCrudApiClient`, and the matching `push` overload on `SyncEntityHandler`; an
  app with older base classes keeps `sync` and `offlinerepositories` in `disabled_targets`.
- **Generated Kotlin offline repositories support create, update and filtered lists**, through the `createInApi`,
  `updateInApi` and `fetchFilteredListFromApi` hooks of `OfflineFirstRepository`.
- **Generated Kotlin tests are compiled, and pass.** With an output of `commonMain/kotlin` they were written to
  `commonMain/commonTest`, which nothing compiles; they now go to `src/commonTest/kotlin`, and the next run removes
  the old copies. They import the framework from the app's own package, answer with the JSON the backend sends, and
  wait for the ViewModel before asserting.

## [0.47.0] - 2026-12-17

### Changed

- **Generated HTTP integration tests have no default target.** The suites create, update and delete rows over
  HTTP, and they used to fall back to `http://127.0.0.1:3000` when `API_BASE_URL` was unset, which is the port a
  local dev service commonly listens on: a module whose routes that service mounts would have written test rows
  into it. The harness now reads `API_BASE_URL` through `framework::api_base_url()` with no fallback, and an
  unset or blank variable fails the run in the preflight with a message saying to point it at a throwaway stack;
  no request is sent. It is a failure, not an ignored test or a skip: it holds with or without `--ignored`, it
  is not turned green by `ALLOW_SKIP=1`, and it matches how an unreachable server already reported. A 404 on
  the preflight (routes not mounted at the server that answered) was already a failure since 0.44.3; a test now
  pins it. Regenerate a module's suites to pick this up, and set `API_BASE_URL` wherever they run.

## [0.46.0] - 2026-12-16

### Added

- **`schema spec-guard` holds a crate's tests to its hook files.** Four lists may only shrink: error codes no
  test names, rule ids no test names, state machines no test loads with `Machine::load(file, entity, field)`,
  and `enforced_by` pointers whose file is gone or whose symbol the file no longer defines. `check` (the
  default) fails on an entry the committed baseline (`schema/spec-guard.baseline`, or `--baseline`) does not
  hold, with a `fix:` and a `see:` line per failure; `--update` rewrites the baseline, and with `--base <ref>`
  refuses an entry new against that ref unless `BASELINE_RAISE_REASON` is set; `skeleton --hook/--rule
  [--missing]` prints ignored test stubs that never count as tests until written; `report` counts the gaps per
  hook file. It reads the hook files with the same parser as `schema rules`, and reads baselines written by
  the script it replaces. See `docs/spec-guard.md`.

## [0.45.1] - 2026-12-09

### Added

- **`hand_built: true` marks a model as a spec only.** The model is still parsed, validated and read by
  `schema rules` and `schema doctor`, but no generation target writes a file, an index line or a wiring line
  for it: no entity, repository, service, handler, DTO, event, test suite, migration or seed, and no service
  or route in `lib.rs`, the app state, the route composers or the permission seed. Its hooks and the enums
  only hand-built models use go with it. Use it for a model whose code and migrations are hand-written: before,
  a full generation wired a service for such a model that its hand files never provide. Validation refuses
  `generators:` lists on a hand-built model and a generated model whose field or relation names one. The
  Kotlin generator skips it too; the webapp generator does not read per-model gating yet.

### Changed

- **A generated repository's `offset()` uses `saturating_mul`**, so a consumer that denies
  `clippy::arithmetic_side_effects` sees no hit in it (the product of two `u32` widened to `u64` cannot overflow;
  the value is unchanged).

### Fixed

- **The exports index keeps re-exporting a hand-owned or extended exports file.** `src/exports/mod.rs` wrote
  `pub use services::*;` only when the generated `services.rs` declared a public item, so a module that owns
  `src/exports/services.rs` (`user_owned`) or extends it with `services.ext.rs` lost its public query services
  or failed to compile. The same holds for `types` and `events`.
- **An impl-only extension file gets no glob re-export.** An item file's `<name>.ext.rs` holding only `impl`
  blocks was attached with `pub use <name>_ext::*;`, an unused import; the glob is now written only when the
  extension declares a public item.

## [0.45.0] - 2026-12-09

### Changed

- **Generated domain code does no IO.** Entities no longer derive `sqlx::FromRow` and enums no longer derive
  `sqlx::Type`: the row mapping, each enum's PostgreSQL type (`Type`, `PgHasArrayType`, `Decode`, `Encode`) and
  the clock-reading convenience methods are written to `src/infrastructure/persistence/entity_io/`, declared by
  the generated persistence index (`mod entity_io;`). They are trait and inherent impls on the same domain
  types, so `GenericCrudRepository<Entity>` and hand-written `query_as::<_, Entity>` keep working. A
  hand-owned entity, enum or `src/domain/entity/mod.rs` keeps its own mapping and gets none generated. A
  module whose `src/infrastructure/persistence/mod.rs` is hand-owned must add `mod entity_io;` to it.
- **The domain takes the time instead of reading the clock.** `Entity::new(..)` of an entity with
  `created_at`/`updated_at` columns takes `now` as its last argument; a builder with a time default builds
  with `build_at(now)` (its `build()` now lives at the edge and passes `Utc::now()`); `AuditMetadata` gains
  `new_at`, `with_creator_at`, `touch_at`, `touch_by_at`, `soft_delete_at` and `soft_delete_by_at` (the old
  names stay, at the edge); value-object builders with a `now` default build with `build_at(now)`, and the
  `Metadata` value object's `new_record`, `mark_updated` and `mark_deleted` take `now`.
- **No crate-wide `#![allow(unused_imports)]` in the generated `lib.rs`**, which now opens with
  `#![forbid(unsafe_code)]`. The integration-test harness carries its `dead_code` allow on each item instead
  of the whole file.
- **Swallowed results are handled.** The write guard refuses a row it cannot serialise (`row_unreadable`)
  instead of allowing the write; trigger and event hooks fail with a typed `ServiceError::Internal` when a row
  cannot be read, instead of `.ok()` / `unwrap_or(Null)`; the bearer-token middleware matches a non-ASCII
  `Authorization` header explicitly; the test harness reports a failed seed on stderr; a projection traces
  whether a stored event applied instead of `let _ =`; the `let _ = ..` lines that silenced unused bindings
  are gone (the hooks already carry a reasoned allow).
- **Test values take their random suffix from `Uuid::as_fields`**, not `split('-').next().unwrap()`.

### Fixed

- **No orphan `src/handlers/custom.rs`.** The `handlers-module` target wrote a custom-handlers stub that the
  `src/handlers/mod.rs` from `app-state` never declared, so no build compiled it. The target now writes no file
  (the name is still accepted). A `custom.rs` an earlier run left is marked "Safe to edit", so it stays on disk.
- **Generated GraphQL code imports by name.** The per-entity resolver files and both `server.rs` compositions
  (the `graphql` and `module` targets) imported `async_graphql::*` and `crate::domain::entity::*`, which
  `clippy::wildcard_imports` flags. They now name each item they use; `server.rs` also drops its unused `Arc`
  and service imports, and the `#[allow(unused_imports)]` that covered them.
- **Regression test for a model turning `@audited`.** Its handler re-export gains `create_<m>_history_route`;
  the merge must not carry the old group into the CUSTOM block (E0252). Fixed in 0.44.5 by per-path import keys;
  this test pins it.

## [0.44.5] - 2026-12-09

### Added

- **`crud_mount` in `metaphor.codegen.yaml`** says where the app mounts its generated CRUD routes, so the
  generated integration-test suites (and their parent-seeding calls) call the real path. Absent, the default
  stays `/api/v1/<schema segment>/<collection>`; `""` means the router's root; any other value is a prefix
  such as `/api`. A value that is not empty and lacks a leading `/`, or ends with `/`, is rejected.

### Fixed

- **`generate --models` writes only the selected models' enums.** Before, every enum in the module was
  written, with its `pub mod`/`pub use` lines, even for models outside the filter. An enum is kept when a
  selected model's field (or a custom type it uses) names it, or when it is declared in a selected model's file.
- **Regenerating a `mod.rs` no longer duplicates imports.** An old grouped `pub use a::{B, C};` whose paths
  the new one-per-line output covers is no longer carried into the CUSTOM block; a partly covered group keeps
  only its hand-added paths.
- **Long write guards carry a reasoned allow.** A generated guard `check` with more than five checks gets
  `#[allow(clippy::too_many_lines, reason = "...")]`, so it passes `clippy::pedantic`.

## [0.44.4] - 2026-12-08

### Added

- **Generated Rust is written rustfmt-clean.** `schema generate` formats every `.rs` file it writes
  with the consumer's rustfmt, run from the output root with its `Cargo.toml` edition, as `cargo fmt`
  runs it. Formatting happens before the CUSTOM merge (on both the new text and the file on disk) so
  hand code keeps its place, and a formatting that would move code across a marker is refused.
  `schema doctor` and `schema diff` accept a formatted file as unedited generated output.
- **`metaphor schema fmt [MODULE] [--check]`** formats a tree's existing generated files in place
  without regenerating them, so a consumer can format files an older generator wrote without picking
  up template drift. It never touches `user_owned` or other hand-written files. `--check` writes
  nothing and exits non-zero when a file would change.

### Changed

- **Generated Rust passes `cargo clippy -- -W clippy::pedantic`.** The entity, enum, typed id, builder,
  DTO, handler, route, app-state, versioning, repository, repository-trait, service, event, export,
  module and integration-test generators no longer emit pedantic findings (reelay-service's generated
  code went from about 1,560 findings to none). Behaviour, serde names, SQL, routes, signatures and the
  error envelope are unchanged.
- **Every `#[allow]` the generator emits carries `reason = "..."`.**

### Fixed

- A module name with a hyphen produced a routes function name that did not compile; it is now a valid
  identifier.
- Pagination offsets are computed in `u64`, so a huge page number no longer overflows.

## [0.44.3] - 2026-12-08

### Fixed

- **A model keyed by a string compiles.** `set_entity_id`, the summary DTO's `id`, the Create DTO's
  default `id` and the `@audited` history route now use the key's declared type. Before, they assumed
  a `Uuid` key, so a model whose `@id` field is a `string` generated code that did not compile.
- **A user-owned file gets no line in its layer's `mod.rs`.** When a model's repository trait,
  repository, handler or DTO file is declared `user_owned` in `metaphor.codegen.yaml`, the generated
  index no longer writes a `pub mod` or `pub use` line for it. This ends the doubled declarations
  (E0428) and the re-exports of items the hand file does not define (E0432). If a module is still
  declared twice after the CUSTOM block merge, one copy is dropped with a warning. A project that
  relied on the generated declaration for a user-owned file now declares it itself, in a CUSTOM
  block or `mod.ext.rs`.
- **Regenerating a `mod.rs` keeps hand-written `mod`, `pub mod`, `use` and `pub use` lines outside the
  CUSTOM markers.** They move into the file's trailing CUSTOM block, with their attributes and doc
  comments, and the run names each line it kept. Before, they were deleted without a warning. For
  any other Rust file, the unprotected-code warning now also lists `use` and `mod` lines that would
  be lost. It checks against the final merged text, and its hint shows the full `// <<< CUSTOM` …
  `// END CUSTOM` pair.
- **Each new migration gets its own version after a hand-numbered one.** When the newest version on
  disk is not a real clock time (for example `20261210500100`, hour 50), new migrations count up
  from it (`...500101`, `...500102`). Before, every one reused the existing version. When no larger
  14-digit version exists, `generate` stops with an error instead of reusing a version.
- **A generated down migration removes only what its own up added.** The guarded ups for declared
  and deferred foreign keys, declared checks and their unique indexes, and data-change audit
  triggers now mark each object they create with a `metaphor-schema:<migration>` comment. Their
  downs drop, or rename back, only objects that carry that mark, so an object that an older
  migration or a hand-written one created survives a rollback. Migration file names are unchanged.
  Down files generated by earlier versions stay on disk as they were.
- **The generator no longer replaces a hand-written audit trigger.** When a hand-written migration
  already defines `<table>_data_change_audit` on the table, the `add_data_change_audit_<table>`
  migration is skipped, with a notice. The generated audit up now creates the trigger only when it
  is missing, and no longer drops and re-creates an existing one.
- **Regenerating `config/application*.yml` keeps the file as written.** Comments, quoting and order
  are kept byte for byte, and only keys the file lacks are added, as new lines. A file that is not
  valid YAML, or whose layout cannot be extended safely, is left unchanged, with a warning listing
  the keys to add by hand.
- **The config templates quote string `${VAR}` placeholders**, so an unset variable expands to `""`
  instead of null. They no longer emit `tracing:` or `metrics:`. `server.grpc_port` appears only for
  a module that opts into gRPC. The generated config struct defaults all three when they are absent.
- **Generated integration tests no longer pass when they test nothing.** An unreachable server, or a
  404 on the model's collection, fails the run with the reason. A skipped case fails the test unless
  `ALLOW_SKIP=1` is set. The suites call `/api/v1/<schema>/<collection>`, the path the routes and the
  OpenAPI document use, also when seeding parent rows. The harness sends
  `Authorization: Bearer $API_TOKEN` when `API_TOKEN` is set, and a 401 fails with a hint to set it.
  Custom test code that read `TestResult.success` reads `TestResult::passed()` instead.

## [0.44.2] - 2026-12-08

### Fixed

- **A generated handler's error enum no longer echoes database or internal error text, and answers
  a database outage 503.** The `IntoResponse` of `<Model>Error` put `self.to_string()` (the
  repository's sentence: SQL, table names, driver text) in the body of its `Database` and
  `Internal` variants and answered both 500. Those two now log the detail and answer a JSON 500
  `{"success": false, "error": {"code": "internal", "message": "the request could not be completed"}}`.
  A new `Unavailable` variant, built from `RepositoryError::Unavailable`, answers a JSON 503
  `{"success": false, "error": {"code": "unavailable", "message": "please try again in a moment"}}`
  so a client retries. The `<MODEL>_DATABASE_ERROR` and `<MODEL>_INTERNAL_ERROR` codes are gone.
  The nested history route of an `@audited` model now answers every database outage 503 (it
  answered only a pool timeout or close). Needs backbone-core 3.21.0 or later, which adds
  `RepositoryError::Unavailable`; a consumer regenerates its handlers after updating it.

### Changed

- **Every variant of a generated `<Model>Error` answers `error: {code, message}`.** `error` used to be
  the bare code string (`"PAYOUT_NOT_FOUND"`) with the message beside it; it is now an object, so a
  client reads `error.code` for every answer. The body shape of `NotFound`, `Validation` and the
  hook-rule variants therefore changes: `{"success": false, "error": "<MODEL>_NOT_FOUND", "message": "Not found: ..."}`
  becomes `{"success": false, "error": {"code": "<MODEL>_NOT_FOUND", "message": "..."}}`. Each variant
  keeps its code. The message of a client fault is the variant's own sentence, without the
  `Not found: ` or `Validation error: ` prefix the enum's `Display` adds.

## [0.44.1] - 2026-12-05

### Fixed

- **A webapp client of a module that owns no Postgres schema calls the path the service mounts**:
  such a module's index names only `module:` (a service's own schema, `module: serpa-service`), and
  the client used that name as written, so it called `/api/v1/serpa-service/...` while the service
  nests the module under an identifier, `/api/v1/serpa_service`. The fallback is now spelled with
  underscores. With it, a consumer regenerating its clients needs no script that rewrites module
  names afterwards.

## [0.44.0] - 2026-11-25

### Added

- **A model may list the fields its list filters on (`filters:`)**: for a service that applies a
  filter on an allow list only and ignores any other (laravel-search-query's `$filters`), the
  webapp's `<Entity>ListFilterSchema` now holds exactly those fields. Without the key it holds every
  simple field, as before. Validation refuses a name listed twice, one that is no field, and a secret.

### Fixed

- **A webapp generated from part of a schema compiles when a relation points outside it**: the
  relations view (`<Entity>WithRelations`) no longer imports a `.schema` file for a target this run
  does not generate (a service exporting fifty models, a webapp generating three); such a relation
  reads as `unknown`, like a cross-module one. A relation named like one of the entity's own fields
  (an `address` relation beside an `address` JSON column) is left out of that view, since it would
  contradict the field's type.

- **An enum value that is not a TypeScript identifier no longer breaks the webapp build**: a variant
  such as `ready-onstore` or `2fa` is now a quoted member (`'ready-onstore' = 'ready-onstore'`) and is
  read by index (`Status['ready-onstore']`) in the label map and in factory defaults, where it used to
  be written bare and failed to compile.

## [0.43.1] - 2026-10-27

### Fixed

- **`schema doctor`'s permission audit no longer reads test files as hand-written routes**: the
  scan cut a file at a literal `#[cfg(test)]` only, so a test module kept in its own file (declared
  `#[cfg(test)] mod name;` from its parent, with or without a `#[path]`, carrying `#![cfg(test)]`,
  or declared by such a file) was scanned whole, and its fixture routes and permission names failed
  the gate with a route that is never mounted. Those files now count as test code, like the
  `#[cfg(test)]` block inside a file already did.

## [0.43.0] - 2026-10-21

### Added

- **Schema-declared search fields**: a model may declare the whole `?search=` field list with
  `search: [employee_number, first_name, last_name, email]`, and a field may join the default set
  with `@searchable` — the way an *optional* text field becomes searchable, since the derived
  default (required `string`/`email`/`slug` fields only) never matched optional types. The list
  replaces the derived set, in the written order; both spellings feed one single source
  (`Model::search_fields()`) that emits the entity's `EntityRepoMeta::search_fields()`, so a module
  whose entity file was user-owned only to widen search can return the file to generated and gain
  `field_permissions()` with it. The webapp needs nothing: it sends free-text `?search=` and the
  service applies its own field list. Validation refuses a declared name that is no field, no text
  kind, a secret (`@sensitive`/`@hashed`) or listed twice. `schema rules` labels a declared set
  `SEARCH <fields> declared` (text and `-f json`); no doctor check is added, because once the set is
  declared it cannot drift from the code that emits it.

### Security

- **A permission-gated field never lands in the search set**: a field carrying `requires:` is
  excluded from the derived `search_fields()` at emission, and declaring one — `@searchable` beside
  `requires:`, or a `search:` list naming the field — is a validation error. `?search=` is a
  substring match served to any caller holding the route's read, so a searchable gated field would
  let a non-holder probe the value one character at a time through plain `?search=`: the exact leak
  class the field gate closes. A grants-aware search path does not exist, so the combination is
  refused rather than narrowed; when one appears, the refusal is the place to relax.

## [0.42.0] - 2026-10-20

### Added

- **`requires:` on a field** (field-level permissions, ADR-0033 second amendment): a field may name the
  permission a caller must hold to see and set it (`base_salary: { type: decimal?, requires:
  "employee:read_confidential" }`), the same spelling `requires:` already uses on models and transitions.
  One spelling; there is no per-model block form. The generator emits the gate as the entity's
  `EntityRepoMeta::field_permissions()` (camelCase response key, canonical permission) from the same
  source as everything else, and the webapp entity schema exports the same pairs as
  `<Entity>FieldPermissions` (`export const employeeFieldPermissions = { baseSalary:
  "employee:read_confidential" } as const;`) so a screen hides the column and disables the input on the
  permission. `schema rules` labels each gated field `FIELD REQUIRES <permission>` (text and `-f json`).
  `schema doctor` fails on a field whose `requires:` names a permission the vocabulary does not declare,
  and on a field that is both `@sensitive`/`@hashed` and gated (a secret is served to no caller, so no
  permission could widen it); a permission a field requires counts as used vocabulary, and the permission
  seed writes it like any other.

## [0.41.0] - 2026-10-19

### Added

- The webapp entity schema (`<Entity>.schema.ts`) exports `<entity>IncludableRelations`: the names the
  service expands for `?include=<name>`, as `export const <entity>IncludableRelations = ["project",
  "manager"] as const;`, spelled exactly as the service reads them (camelCase). The service refuses any other
  name with a `400 invalid_query` (reason `unknown_relation`), so a screen that configures its includes by
  hand drifts out of step; it can read this list instead. The list comes from the same function that builds
  the Rust entity's `relations()` (`generators::includable_relations`), so the two cannot disagree. An entity
  with no includable relation exports `[]`, which tells it apart from a schema generated before this release
  (no export at all). A to-one relation is includable when its target is a model of the module and it names
  its key (a same-module `@foreign_key(Entity.id)` field derives one, named after the field without `_id`,
  or `<field>_<entity>` when the field has no `_id`); a key into another module is includable only when the
  field says `@include("name", "schema.table")`.
- Conformance area A probes the order of a list (11 probes, 569 PASS / 0 FAIL / 0 UNSUPPORTED in all): an
  unsorted list is ordered by `id`; offset paging and a keyset walk return every row once, unsorted and
  sorted by a key that ties, filtered, and (offset only) over the trash; updating every row between page
  fetches neither repeats nor skips a row. They need backbone-orm with the total order and the enum-cursor
  fix, released after 3.17. The trash route offers offset paging only: it hands out no cursor.

### Changed

- A same-module relation that names no `@foreign_key` no longer contributes a `relation_secret_fields` arm:
  it was never in `relations()`, so the arm could not be reached. The generated entity otherwise reads the
  same.

## [0.40.0] - 2026-10-18

### Fixed

- The nested history route of an `audited: true` model (`create_<model>_history_route`, ADR-0025) read the
  trail on a connection it opened itself and bound the org scope there with `bind_org_scope_on`, which
  binds transaction-locally: on a connection in no transaction the binding was gone before the query, so a
  trail fenced by org unit (the composition ADR-0029 describes) answered an empty history, and an `as_of`
  answered `history_before_subject`, for every caller. The route now reads through
  `fetch_all_rows_scoped`, on the request's own connection, as the auditlog module's history provider does,
  and a failed read answers `history_pool_unavailable` (503) or `history_read` (500) without the database's
  sentence. The route is generated code: a module regenerated with this release is fixed, one generated
  before it is not. Found by the audited-history conformance probes below.

### Changed

- The conformance fixture composes `backbone-auditlog` (`METAPHOR_AUDITLOG_PATH`, default
  `../modules/backbone-auditlog`): its migrations run before the module's, the tenancy decorator's org
  policy is installed on the trail as a stand-in, its history provider is mounted, and a new `Ledger` model
  (`audited: true`, org-fenced, one write-guard rule) is driven over HTTP. The one `UNSUPPORTED` row of the
  matrix is now proven: a create, update, soft delete and purge each record a trail row with the actor, the
  correlation id and the row's org unit; both history surfaces list them newest first; `as_of`
  reconstruction answers the earlier and later state, `history_before_subject` and
  `subject_deleted_before_as_of`; another company's token reads nothing; and a write refused by the guard, a
  field rule, the permission guard or the fence, or rolled back, leaves no trail row.
- The conformance run proves that every kind of bad list parameter is refused naming it (filter columns,
  operators, values, sorts, paging, cursors, `fields`, `include`, aggregates, the trash and the count), and
  that the `NotificationRequested` rows a trigger stages reach a registered delivery once each, are deduped
  on replay, die after the retry limit on `Retry` and at once on `Reject` (needs a backbone-core with
  `notification` and `QueryParamError`).


## [0.39.0] - 2026-10-18

### Added

- Workflows run on `backbone-core`'s engine when the file says `config.executor: engine` (`hand` is the
  default and keeps today's behaviour, ADR-0035). The generator reads the file as written, checks every step,
  `next`, entity, state-machine verb, event, wait and expression, and generates
  `src/application/workflows/<name>_workflow.rs` (the compiled spec as data, the trait `<Name>Actions` with
  one **required** method per bespoke verb and per function listed under `functions:` and no default body,
  and `<Name>Workflow`, the definition with typed dispatch: an entity action through the entity's generated
  service, a `transition` through the generated machine's checks, a bespoke verb to the trait),
  `src/application/workflows/mod.rs` (the services the dispatch writes through, `build_background_tasks`,
  `migrate_outbox`), a new migration `<ts>_create_workflow_tables` (the instance and step tables, fenced by
  company; stamped after the module's latest migration) and, on the module, `background_tasks()`. The
  implementation is `<Name>ActionsImpl` in `<name>_workflow.ext.rs`, built with `Default`; a workflow whose
  steps all have an engine meaning gets an empty one. Requires a backbone-core with `workflow`.
- Expressions of an engine workflow are a closed set, compiled when the module is generated: paths into
  `context`, `event`, `result`, `error`, `config` and `steps.<name>.completed`, literals and durations, the
  comparison, logic and arithmetic operators, `??`, `?:`, `in`, `.length`, `.contains()`, `.includes()`,
  `.starts_with()`, `.ends_with()`, indexing, `now()`, `new_uuid()`, `coalesce()` and `len()`. A call of any
  other function fails generation unless the file lists it under `functions:`. A bare name reads the context
  key of that name when the workflow writes it. `rules::expr::parse_dynamic` is the rule language's parser in
  this dialect (`??`, `x[0]`, `24h`, `IN`).
- A wait's `condition:` must be equalities `event.<field> == <context expression>` joined by `&&`; the
  generator reads them into the key an instance is resumed by, and refuses any other shape.
- `implemented_by: "<file>::<fn>"` on a workflow names the hand function that runs a saga the engine does
  not; `schema doctor` fails when it does not exist.
- `schema rules` labels a workflow `WORKFLOW RUNS (on <Event>, persisted | one transaction, executor=engine)`,
  `WORKFLOW DOCUMENTS (<file>::<fn>)` or `WORKFLOW DOCUMENTED`, with a `WORKFLOW HAND (<method>)` line per
  required method (all in `-f json`, under `workflows`). `schema doctor` counts the workflows, fails on a
  missing extension file or method and on an `implemented_by` naming a function that does not exist, warns on
  a client called inside a step, and prints the query for a stuck instance and the dead-event count.
- The conformance module runs two engine workflows (a replayed start, a wait that resumes on the real staged
  event and expires through the sweep, atomic steps, retries and compensation through the services, a cut run
  that resumes, instances fenced by company) and its variants prove the refusals, the doctor's findings and
  that an absent `executor` generates nothing.

- The workflow tables carry a nullable `org_unit_id` (the org unit of the event that started the instance),
  and in a module that declares an `org_fence` the migration fences both by org unit (the sweep-aware policy,
  the acting-unit fill trigger and the kind guard) instead of by company, so the engine can act under the
  unit on an outbox fenced by it.
- A compensation step's `params` may hold any YAML value (an `emit_event` compensation carries a nested
  `data:` map); the typed parser used to refuse the file.

### Changed

- The `flow` (`workflow`) target is no longer retired: it generates for a workflow with `executor: engine` and
  emits nothing otherwise. The documentation-only warning of `schema validate` and `schema doctor` says what
  would run the workflow (`executor: engine`, or `implemented_by`) and is no longer given for a workflow that
  names its hand function.
- `Workflow` (the AST) keeps `executor`, `implemented_by`, `functions` and the file as read; the typed tree
  still drops what it has no field for, the engine compiler reads the file instead.

### Breaking changes

None for a module that sets no `config.executor`: the generated tree of accounting, buying and selling (the
modules with a saga) is identical file for file to 0.38.0's. A file that sets `config.executor` to anything
but `engine` or `hand`, that sets `implemented_by` beside `engine`, or that sets `engine` in a module whose
`generators:` exclude the workflow target (sapiens lists `workflow` under `disabled:`) now fails validation.
A module that opts in and owns its `lib.rs` or `application/mod.rs` declares `pub mod workflows;` and builds
the engine itself; one without the extension layout cannot carry the hand methods an engine workflow needs.

## [0.38.0] - 2026-10-18

### Added

- Hook `triggers:` and a state's `on_enter` / `on_exit` lists are generated and run in the write's
  transaction through the model's write hooks (ADR-0034). A key is read against the model: `before_` or
  `after_` with `create`, `update`, `delete`; `after_update_<field>[_<value>]` and
  `before_update_<field>` (the field changed, to that value when one is named); `after_<verb>` of a state
  machine; a free key with `timing:`; `entity:` to bind an entry to another model of the file; `if:` or
  `condition:` to guard it. What compiles runs: `emit: Event(a: expr)` builds and stages the declared
  event, `log(name, { k: expr })` writes a line carrying the correlation id, `set:` and `increment:`
  fill the row before the write, `send_email` and `notify` stage a `NotificationRequested`, and
  `if: cond { action }` guards one. Everything else, and an action whose arguments the rule language
  cannot say (`$context`, a relation, a function), becomes a required method of the generated
  `<Model>Triggers` trait (`src/application/triggers/<model>_triggers.rs`, no default bodies), implemented
  as `<Model>TriggersImpl` in `<model>_triggers.ext.rs`. A trigger keyed on a hand verb gets
  `fire_<key>(ctx, &row)` on the write hooks; a `schedule:` entry becomes a scheduled job with
  `<MODEL>_SCHEDULED` and `run_<model>_scheduled`, and takes the optional `posture:`, `commit_policy:`
  and `pickup_lock:` of ADR-0020. Requires backbone-core with the trigger support of `write_hooks`.
- `public:` on a model declares generic actions served without a permission (`public: true` for the
  reads, or a list), and `public_scoped: true` for a fenced model. The handler marks the gates public
  (`.public(Gate::Read)`) and the module gets `public_routes()` for a host to mount outside its
  authentication layer. Generation fails on a `public:` that is no generic action, beside a `requires:` of
  the same action, a write action on a read-only model, or a company- or org-fenced model without
  `public_scoped: true`; `schema doctor` warns on a public write.
- `schema rules` labels triggers `TRIGGER RUNS (<when>, in tx)`, `TRIGGER HAND (<method>)` and
  `TRIGGER SCHEDULED (<schedule>)`, a public group `PERMISSION PUBLIC (read)`, and an event a trigger
  emits `EVENT STAGED (by trigger <Model>.<key>, in tx)` (all in `-f json`, under `triggers`,
  `permissions.public` and `events`). `schema doctor` counts the triggers and the hand methods they owe,
  fails on a missing extension file or method, warns on a mail, HTTP or socket client called inside the
  transaction, on an `on_enter` of an initial state, on a verb trigger of a machine with `verbs: hand`,
  and on a hand-fired entry. `schema validate` says what became a hand method or was left out of a log.

### Changed

- A module that does not set `generators: legacy_triggers: true` no longer fails validation on any
  trigger: its triggers are generated, and it fails on what cannot be honoured (a key naming no field, verb
  or state, an entry's own `if:` that cannot compile, an `emit:` of an event no file declares, a `set:` that
  cannot compile, hand methods in a module without the extension layout). A module on `legacy_triggers`
  generates exactly what it did.
- Trigger entries that schedule add jobs to the module's scheduled-job list, so one without a `posture:`
  raises the ADR-0020 warning.
- **Breaking:** `<Model>WriteHooks` of a model with triggers carries its hand half:
  `<Model>WriteHooks::new(Arc<dyn <Model>Triggers>)` replaces the unit struct, and the generated
  `build_<entity>_service` makes `<Model>TriggersImpl::default()`. Hand code that built such a hooks value as
  a unit struct must build it through the service builder or pass an implementation. A model with only
  declared events keeps the unit struct.
- **Breaking:** a public action requires no permission, so it is no longer in the permission vocabulary,
  the seed migration or the web client's `permissions.ts` (a model that declares no `public:` is
  unchanged).
- A module that owns `src/application/mod.rs` or `src/application/service/mod.rs` must declare the new
  `triggers` module and the write hooks it now needs; the generator says
  `not written: nothing in the module tree declares it` for each file it could not place.

## [0.37.0] - 2026-10-18

### Added

- Declared events can be staged by the generated code. An `events:` entry (in a hook file, the
  model index or a module config file) takes an optional `on:` (`create`, `update`,
  `update(<field>)`, `delete`, `transition(<verb>)`, `enter(<state>)`, one or a list) and an
  optional `if:` in the rule expression language. The generator checks every name they use against
  the aggregate's fields, state machines and states, and fails validation naming each one it cannot
  honour (`schema validate` and `generate`).
- Every module that declares events gets `src/domain/event/declared.rs`: a typed payload struct per
  declaration (all the declaration shapes in use are read: prose with a payload list, typed `fields:`
  as a map or a list, and the full form), namespaced under `declared::` so it cannot collide with a
  hand-written type, each implementing `backbone_core::write_hooks::DeclaredEvent`, plus
  `OUTBOX_SCHEMAS` and `migrate_outbox(pool)` for the composing service to create the outbox tables
  with at startup. A model with an `on:` event also gets `<entity>_write_hooks.rs`, a `WriteHooks`
  implementation that stages its events in the write's transaction, which `build_<entity>_service`
  attaches. Requires backbone-core with `write_hooks`.
- `schema rules` labels each declared event `EVENT STAGED (on <trigger>, in tx)` or
  `EVENT HAND-STAGED` (also in `-f json` under `events`). `schema doctor` stops asking for hand code
  behind an event that has `on:`, reports `storage:` and `retention:` on an event as documentation
  that nothing enforces, warns about a hand-staged payload field of no known type (carried as a JSON
  value), and fails on a hand-built service of a model with staged events that attaches no write
  hooks.
- The generated transition routes carry `backbone_core::http::correlation_middleware`, so a verb's
  events carry the request's correlation id like a generic write's.
- Permissions are declared in the schema and enforced by the generated routes (hybrid role-based
  access control; the grants themselves stay data in the identity module's tables). The canonical name
  is `<resource>:<action>`, the resource an entity in snake_case. `requires:` on a model (keyed by
  `read`, `create`, `update`, `delete`, `restore`, `purge`) or on a transition renames the permission a
  route needs; the default is `<entity>:<action>` and `<entity>:<verb>`, so most modules declare
  nothing. The module index's `authorization:` block declares the vocabulary beyond the defaults
  (custom verbs) and the system roles with baseline grants; the older `resource.action` spelling and a
  plural collection name (`buckets`) are normalised, and a role may inherit. The block is read from the
  module index, where bucket has always written it (it was parsed and dropped before). Generation
  fails on a malformed permission, a role inheriting a role that is not declared, a `requires:` key
  that is no generic action, and a `requires:` naming a permission the vocabulary does not declare.
- Every generated generic route checks its permission: `create_<entity>_routes`, `_read_routes` and
  `_write_routes` call `BackboneCrudHandler::routes_guarded` (and `read_routes_guarded`,
  `write_routes_guarded`) with the new `<entity>_permissions()` (exported from `presentation::http`),
  and the audited history route is guarded with `<entity>:read`. A request with no `AuthContext` is
  `401 authentication_required`; a caller without the permission is `403 permission_required` with
  `params.permission`, before the body is read or the record is looked up. Requires backbone-core and
  backbone-auth with `permission` and `grants`.
- A generated transition checks `<model>:<verb>` (or its `requires:`) through `AuthContext::require_with`
  before it reads the record, so a caller without the permission learns nothing about an id (it was
  404 versus 403); a listed `roles:` still admits, a `PermissionWaiver` on the request passes the check,
  and a request with no caller is `401`. The refusal is the `permission_required` violation.
- A seed migration, `migrations/<ts>_seed_<module>_permissions_<digest>.up.sql`, named by a digest of
  its content: it inserts the permissions the module's routes require and its vocabulary declares, and
  the declared system roles with their baseline grants, into the identity module's tables
  (`public.permissions`, `public.roles`, `public.role_permissions`). It inserts what is missing,
  refreshes a permission's description, and never deletes or revokes, so a tenant's edits survive a
  re-run; a database without the identity tables skips it with a notice.
- `schema rules` labels each route group `PERMISSION REQUIRED <permission>` (also under `permissions`
  in `-f json`, with the vocabulary and system roles) under the mode: `RESOLVER` when the consumer's
  source installs a grant resolver, `AUTHCONTEXT` when the routes read the permissions already on
  `AuthContext`. `schema doctor` says the mode and fails on a hand-written `.route(..)` not wrapped in
  `guarded` (a line says `// unguarded: <reason>` to be accepted and listed), on a direct call of
  `BackboneCrudHandler::routes`, `read_routes` or `write_routes`, on a `guarded` or `.require` permission
  the vocabulary lacks, and on a malformed declaration; it warns on legacy spellings and on declared
  names nothing uses.
- The web client generator emits `domain/permissions.ts` per module (`Permissions.ticket.read ===
  'ticket:read'`, `PermissionName`), from the same declarations, so the interface gates on the names the
  server requires.

### Changed

- **BREAKING** (for a service that mounts a regenerated module with no permissions on `AuthContext`):
  the generic routes, which checked nothing, now refuse a caller who holds no permission. A service
  opts in before it upgrades a module by installing `backbone_auth::resolve_grants` (or by having its
  own layer put the permissions on `AuthContext`); with neither, every route is `401` or `403`, and
  nothing is allowed by default. The generated read routes are no longer safe to serve to anonymous
  callers. A hard delete from the trash needs `<entity>:purge`, no longer covered by `delete`.
  [Migration guide](../docs/handbook/permissions-migration.md).
- **BREAKING**: a generated transition's permission is `<model>:<verb>`, no longer
  `<model>:transition:<verb>` (three segments, which the identity module's permission pattern cannot
  store). The old stored name still grants the verb (and only verbs) for one release and raises a
  deprecation signal; the migration guide has the SQL to rewrite stored rows.
- A generated module no longer re-exports `application::middleware::*` when its schema declares an
  `authorization:` block: those names exist only in a module that hand-writes them, and the block is now
  read, so the re-export would have broken a build.
- The generation warning for events without `on:` no longer calls them declaration-only: a typed
  payload is generated and hand code stages them. Declarations without `on:` keep their meaning;
  nothing is staged for them.
- The conformance fixture gains a permissions area (`I`): every generic verb, transition and custom
  verb refused with the violation and the permission named, the fail-closed default with no resolver
  installed, wildcards and authority by name, a tenant role created as rows after startup, a revoked
  or unreadable grant store, the legacy spellings, seeds applied, re-applied and applied over a
  tenant's edits, and variants for an unguarded hand route, an undeclared permission and a `requires:`
  rename; `RESULTS.md` is regenerated.
- The conformance fixture and `tests/conformance.rs` prove the write path with declared events (events
  staged with the row, rollback both ways, transitions, `update(<field>)`, hook failure, bulk, relay
  drain, dead letter, re-emit and inbox dedupe); `RESULTS.md` is regenerated.

## [0.36.0] - 2026-10-18

### Fixed

- `@email` and `@url` on a string field check the value as the `email` and `url` types do, with
  the same `email` / `url` code, in the write guard, the database CHECK and the webapp; the
  attributes were parsed and then ignored.
- A field no write DTO takes (`@exclude_from_dto`, `@readonly`, `@no_input`) is write-protected on
  the entity, so a generic PATCH, which merges any entity field, refuses a new value for it with
  `field_not_writable` instead of storing it. Hand code that sets such a field through its own
  repository or SQL, or a verb moving a state field, is unaffected.
- The `text` field type the module docs list is accepted as a string with no length cap (`String`,
  `TEXT`, a TypeScript string) instead of failing validation as an unknown type.
- A map-format hook file with a mistake in it (a rule missing `condition` or `message`) is reported
  as that mistake, with the rule, the key and the line, instead of being read by the list-format
  parser as a hook with no rules and no states and failing later with "State machine ... has no
  states".
- A model's hook split across files (its machine in one, its rules in another) is joined into one
  hook at load time, in the service and the webapp generators alike, so the generated transition
  routes are emitted and mounted whichever file loads first; they were silently dropped when the
  rules file came first. Generators look a model's hook up through `ModuleSchema::hook_for`.
- A generated transition refuses with the framework's error envelope (422, through
  `service_error_response`): a violation on the state field coded `transition_not_allowed`, with
  `transition`, `from` and `to` params, when the machine has no such edge from the current state,
  and `transition_guard_failed`, with `transition` and `guard`, when the edge's guard does not hold.
  The edge refusal was a bare 400 sentence and the guard refusal a 422 with no code.
- The org kind guard refuses with a SQLSTATE, the table, `COLUMN = 'org_unit_id'` and a
  `tg_<table>__<code>` constraint, as the state-transition trigger does, so the service answers a
  coded 422 on `org_unit_id` instead of a 500: `org_kind_refused` (`check_violation`) for a node of
  another kind, `reference_missing` (`foreign_key_violation`) for an id naming no node. A module
  whose `enable_org_fence` migration is already applied gets the functions again from a new
  `refresh_org_kind_guards_<digest>` migration; the old migration is left as it is.
- Generated unique indexes and row-rule CHECKs are named after the field a refusal is reported
  on, so the service can map a duplicate or a broken rule to that field on tables with row-level
  security, where Postgres reports no column: `@unique` and `indexes: unique` create
  `uq_<table>_[<tenant keys>_]<field>__unique` (was `idx_<table>_<fields>`, which the service did
  not map at all and answered 409 with the raw index name), a declared uniqueness rule
  `uq_<table>_[<tenant keys>_]<field>__<code>` (was `uq_<table>_<rule>__<code>`), and a row rule's
  CHECK `ck_<table>_<field>__<code>` (was `ck_<table>_<rule>__<code>`). Field checks keep
  `ck_<table>_<field>_<code>__<code>`. Indexes and constraints a database already has under the
  old names are renamed by the declared-checks migration; applied migrations are not edited. The
  migration diff names declared indexes as the table migration does.
- Generation, `schema validate` and `schema doctor` say that `events:` declared in a hook file or
  the model index, and workflows under `schema/workflows`, are declaration-only: nothing is
  generated from them and nothing generated publishes or runs them. Events were dropped at load
  without a word. Hook `triggers:` still fail validation, as before.
- An entity with foreign keys lists them in `PersistentEntity::references()` (a const slice of
  `backbone_core::Reference`: column, target table, target column), read from the same source as
  the generated `fk_<table>_<column>` constraints, so the service can refuse a key naming a row the
  writer cannot see; Postgres's own key check reads rows row-level security hides. An entity
  without foreign keys is generated unchanged.

## [0.35.0] - 2026-10-17

### Fixed

- A Create DTO fills a non-optional field the request leaves out from its literal `@default`
  (`#[serde(default)]`, or `default = "<fn>"` for a value other than the type's zero), as the column
  and the webapp form do, instead of refusing the request with "missing field". A full update still
  states every field. A `@required` text field with a non-blank default still refuses a blank the
  writer supplies, on create and update.
- A Patch DTO types a nullable column `Option<Option<T>>` (read through the generated
  `double_option` helper), so an absent field leaves the column alone and `null` clears it.
- The OpenAPI request schemas list what the DTOs take, from the same field filters: no `metadata`,
  no `@exclude_from_dto` field, no hand-set or projected field on create, no `@immutable` field on
  update, and a field with a literal default is not required on create. A read-only or hand-set
  model documents only the read routes it mounts (list, one, trash), in the combined and the split
  documents alike; split-document references also carry the schema segment of the path.
- An index name longer than Postgres's 63 bytes ends in a digest of the whole name, so two long
  names sharing their first 63 bytes no longer collapse into one index under `IF NOT EXISTS`. Every
  name that fits is unchanged, so existing indexes keep theirs.
- A generated transition writes its target state with the same label function as the SQL enum
  type and the Rust enum (`moved_301`, not `moved301`).
- A generated `can_transition` counts a `from: "*"` edge as leaving every state, final ones
  included, so a final state left only through a wildcard edge is no longer refused.
- The Create DTO's custom zone closes with the standard `// END CUSTOM` marker, and stripping an
  empty zone on the extension layout removes its instruction comments with it, so no generated
  file claims a section "will be preserved during regeneration".

### Added

- `schema doctor` fails on raw SQL in hand-written sources that writes or matches an enum column
  with a literal its enum lacks (`UPDATE … SET status = 'cancelled'`), which Postgres refuses at run
  time.
- The webapp types a decimal (`decimal`, `money`, `percentage`) as the string the service sends:
  its schema is the shared `decimalSchema` (`shared/types/decimal.ts`), which takes a string or a
  number, refuses anything else with the `invalid_decimal` code, and hands on the decimal string;
  its defaults are strings. An `int64` stays a `number` and refuses a value past
  `Number.MAX_SAFE_INTEGER` with the `range` code.

## [0.34.0] - 2026-10-17

### Fixed

- The webapp API client treats an empty `VITE_API_BASE_URL` as same origin. It used to fall back to
  `'/api'` and then append `/api/v1/...`, so every request went to `/api/api/v1/...`.
- Webapp client base paths mount under the module's Postgres `schema:`, the same segment the
  OpenAPI document and the service use, and fall back to `module:` only when the schema is
  missing, empty or `public`. Where the two names differ (`assets`/`asset`,
  `payment-gateway`/`payment_gateway`), the clients used to call routes nothing serves.
- Every field of a webapp entity schema takes its checks from the service's write guard. A field
  the guard does not check (filled by the service, projected, hand-set, or written by no form)
  no longer falls back to uncoded attribute checks such as `Must be zero or positive`. A text
  field keeps its declared maximum, counted in characters, including an optional one.
- The webapp create and update schemas offer the fields the Rust Create and Update DTOs take:
  server-filled, `@exclude_from_dto`, hand-set and projected fields leave the create schema, and
  `@immutable` and `@exclude_from_dto` fields leave the update schema.

### Added

- Every check in a webapp entity schema answers with one of the service's violation codes. A
  refinement carries it in `params.code`. The Zod checks screens read (`.uuid()`, `.date()`,
  `.datetime()`, a text field's `.max`, `z.enum`) carry the service's wording, and the new
  `shared/validation` `violationOf(issue)` reads their code off the issue.
- Each webapp entity schema exports `<entity>WriteProtectedFields`, the fields a generic write
  may not change.
- `schema generate:webapp` removes the files it generated earlier for entities the schema no
  longer declares. It removes only files carrying the generator's mark, only in directories the
  run wrote into, never after a run filtered to one entity, and it keeps a stale file whose
  CUSTOM block holds authored code. `--no-prune` turns this off. Every generated file now
  carries the mark.
- `schema doctor` flags a schema index whose `module:` and `schema:` name different route
  segments.
- A generated entity's `PersistentEntity` implementation lists `state_fields()`, the fields its
  state machines move, so a write-protected field bound to a machine (a hand-set status) is moved
  by its generated transition. The webapp's `<entity>StateFields` comes from the same function.
  Needs the backbone-core release that adds `PersistentEntity::state_fields`.
- A generated transition handler answers a refused write through
  `backbone_core::http::service_error_response` (422 with violations, 400, 404, 409) instead of
  always 500. Needs the backbone-core release that adds it.

## [0.33.7] — 2026-10-17

### Added

- A transition takes `enforced_by: "<file>::<fn>"`, verified like a rule's claim, for a guard
  held in hand-written verbs. The rule ratchet lists each guarded transition nothing visible holds
  — no generated verb compiles it and no verified claim covers it — in the baseline's
  `unclaimed_guards`, and fails when one joins the list; `schema rules` shows `GUARDS CLAIMED` or
  how many are unclaimed. A baseline written before this release compares nothing until it is
  next written.

## [0.33.6] — 2026-10-17

### Fixed

- `schema doctor` matches a rule guard's name whole: a hand-owned build that attached
  `MFASessionRowRules` no longer hides that `SessionRowRules` was never attached.
- `schema doctor` fails on a generated service built with `with_repository` and no guard when its
  entity has one, since its rules then check nothing on that service's writes; a statement that
  attaches `.with_guard(...)` is no longer reported.
- `schema rules` states how each state machine is held: `MOVES REFUSED` when the generated trigger
  refuses an undeclared move, `MOVES UNENFORCED` when the machine's states are not its field's
  values, and where its transition guards run. It printed `GUARDS UNENFORCED` for every machine.

## [0.33.5] — 2026-10-17

### Fixed

- `schema rules` labels each listed rule with how it is held (`GUARD`, `SHADOW`, `VERB` or
  `UNENFORCED`); it printed `UNENFORCED` for every rule.
- The raw-SQL bypass count leaves out a write inside a file the rule's own `enforced_by` names:
  that write is the enforcer, such as a conditional update that holds a cap.

## [0.33.4] — 2026-10-16

### Changed

- A required hand-set or projected field with an integer `@default` (an `int`, `decimal` or
  `money`) leaves the Create DTO too and starts at that value, like an enum, string or boolean
  one: a create cannot type in a count or a total only the entity's operations may set.

## [0.33.3] — 2026-10-16

### Added

- `schema doctor` fails on a route whose path parameters use the other axum version's syntax,
  read from the module's locked axum: before 0.8 a parameter is `:id` and `{id}` is a literal
  segment that never matches; from 0.8 `{id}` is the parameter and `:id` panics at startup.

## [0.33.2] — 2026-10-16

### Changed

- A row rule can test a JSON field for null (`backup_codes_data == null`): the guard reads the
  stored value itself, so an object counts as a value, and the `CHECK` is `IS NULL`. Every other
  operator on a JSON field is still refused with its reason.

### Added

- `schema doctor` names each hand-written write that binds an optional acting unit
  (`scope.map(|s| s.acting_unit_id())`): with no task-level scope it writes NULL, which only the
  table's `org_unit_fill` trigger turns back into the connection's unit. Leaving `org_unit_id`
  out of the insert lets the column default stamp it. Advisory, never a gate.

## [0.33.1] — 2026-10-16

### Fixed

- **An enum label with a break before a digit round-trips.** serde and sqlx spell
  `rename_all = "snake_case"` without one (`Pph22` reads `pph22`), while the SQL type, `Display`
  and `FromStr` write `pph_22`; such a variant now carries its label as an explicit
  `#[serde(rename)]` and `#[sqlx(rename)]`. A stored row could not be read and a client sending
  the schema's label was refused.
- A list field defaulting to `'{}'` or `'[]'` builds an empty `Vec` instead of a JSON object,
  which did not compile.

## [0.33.0] — 2026-10-16

### Fixed

- **A generated file nothing compiles is not written.** A generated `src/**.rs` file is written
  only when a chain of `mod` declarations (or a `#[path]` or `include!`) reaches it from
  `src/lib.rs`, read as the module will be on disk: generated indexes, hand-owned ones, and their
  extension files. Undeclared routes, config, handler, integration and value-object files, and an
  enum file a hand-owned entity index names differently, no longer come back on every
  regeneration; a copy an earlier run left is removed as retired output when git can restore it.
- `schema doctor` no longer reports a rule guard as unattached when the hand-owned build makes
  the service with its generated `build_<entity>_service`, which attaches the guard.
- `schema doctor` no longer reports an entity's read or write routes as drift because their name
  also spells the routes of a model that opts out of handlers (`create_announcement_read_routes`
  is `Announcement`'s read half, not `AnnouncementRead`'s routes).

### Added

- `schema doctor` reports a generated file that is missing on disk: the next regeneration would
  bring it back, so a stack deleted by hand is caught before a release instead of after it.
- **The rule ratchet counts the rules raw SQL walks past.** A rule only the service holds — a
  guard rule with no `CHECK` form, one in shadow, one a named verb enforces — is listed in the
  baseline's `bypassable_rules` when the module's hand-written sources `INSERT INTO`, `UPDATE …
  SET` or `DELETE FROM` its table for a write the rule applies to. `schema doctor` prints each
  with the writing lines, and fails when a rule joins the list. A baseline written before this
  release compares nothing until `schema rules . --update-baseline` records the set.

## [0.32.0] — 2026-10-16

### Changed

- **A record is never born past the verbs that move it.** A Create DTO leaves out a state
  machine's field and every hand-set or projected lifecycle field, and the create conversion
  starts each at its known value: a machine field in the machine's initial state, an optional
  hand-set stamp empty, a required hand-set field at its literal `@default`. A generic create
  could set them: a journal born `posted`, a fiscal period born `locked` with its own close
  stamps. A field whose starting value the schema does not give stays in the DTO.

### Added

- `schema doctor` refuses a module manifest that turns on `rust_decimal/serde-float` or
  `serde-arbitrary-precision`: Cargo unifies features across a build, so one module's switch made
  every decimal in the composed service a JSON float. A field that wants a number uses
  `serde-with-float` and a per-field `#[serde(with = ...)]`.

## [0.31.1] — 2026-10-15

### Fixed

- A declared-checks constraint is named with letters, digits and `_` only: a rule named
  `G-MAIL-3` gave a name Postgres refuses.
- A unique index on a table named without its schema is looked up in the current schema, so a
  migration no longer tries to create an index that is already there.

## [0.31.0] — 2026-10-15

### Added

- **One constructor per service.** `application/service/mod.rs` exports
  `build_<entity>_service(repository)`, which attaches the entity's write guard when its schema
  declares rules. The module's own build goes through it, and a host should too: `schema doctor`
  reports a generated service built with `with_repository` in hand-written code.
- `schema doctor` reports a declared field that no migration of its table names, the drift that
  leaves every generic read or write naming a column the database lacks.

### Fixed

- A uniqueness rule the generated unique index holds reads as enforced in the register, not
  unenforced.
- `schema rules --audit` counts a uniqueness rule's stored duplicates within one org unit, as the
  generated index holds it.

## [0.30.0] — 2026-10-15

### Changed

- **The webapp's field validation is the write guard's.** Each entity schema's fields run the
  checks the service refuses with, read from the rule register: the same bounds, codes and
  messages ("This field must be at most 80 characters"), carried in `params.code`. A text
  field's maximum stays Zod's own `.max`, so screens still size the input from it. Checks the
  attributes' own Zod versions missed now run in the browser too: a whitespace-only required
  text, `@range`, `@values`; an optional field's length message keeps "characters"; a pattern
  keeps its backslashes.

### Added

- `rules::fields::browser_checks`: each refusing field check as the browser runs it.

## [0.29.0] — 2026-10-14

### Changed

- **State machines refuse what they do not declare.** All three checks that ran in shadow now
  refuse:
  - The per-machine database trigger raises a `check_violation` on an undeclared move, naming
    the state column and `tg_<table>__state_transition_not_declared`, so backbone-core 3.8.1
    answers it as a 422 violation on that field.
  - The write guard refuses a generic write that changes a state field
    (`state_field_verbs_only`). A verb's write, run through `write_guard::as_transition`, goes
    through.
  - A generated transition route needs `{model}:transition:{verb}` or one of the machine's
    listed roles; `{model}:update` alone answers 403.
- The trigger migration is named `state_transition_check_<table>_<digest>`, after its text. A
  machine that declares another move lands as a new forward migration replacing the function;
  the earlier `add_state_transition_check_<table>` migrations stay as they were.

### Added

- `schema validate` warns when a transition names a state its machine does not list.
- The webapp's entity schema exports `<entity>StateFields`, the fields its state machines move,
  read from the rule register, so it covers every hook format.

## [0.28.2] — 2026-10-14

### Fixed

- A declared uniqueness on a table the host scopes per org unit holds within one unit: its
  unique index leads with `org_unit_id` where the table has that column when it migrates. It
  had been unique across every company, so a second company's record could be refused.

## [0.28.1] — 2026-10-14

### Fixed

- A declared-checks migration skips a constraint, with a notice, where the table lacks a column
  it reads, instead of failing the whole migration. A database that drifted from its schema
  still takes every other constraint.

## [0.28.0] — 2026-10-14

### Added

- **Declared rules reach the database.** Each module gets a forward migration,
  `add_declared_checks_<digest>`: a `CHECK` per refusing row rule and field check that has a
  SQL form, and a partial unique index per uniqueness rule. Each is added only where no stored
  row breaks it (otherwise a notice), and named `ck_`/`uq_<table>_<rule>__<code>` so a refusal
  from the database maps back to the rule's code. With backbone-core 3.8 that refusal answers 422 with the
  rule's code, as the service's own refusal does.
- **`schema doctor` names declared events nothing publishes.** An event under a schema file's
  `events:` that no hand-written source names is reported, and an `…Event` name whose hand code
  publishes it without the suffix is reported as a mismatch. Advisory; never a gate.
- `schema validate` warns about a `generators: workflows:` flag and about an `opt_in:` or
  `enabled:` entry naming a retired target, since both generate nothing.

### Removed

- **Hook trigger registries are no longer generated.** No write path ever ran them, and
  most declared actions could not compile. A `triggers:` block or a state's `on_enter` /
  `on_exit` actions now fail validation, except in a module that sets `legacy_triggers`, where
  they are warnings. What a trigger described belongs in the service, with the events it
  publishes declared under `events:`.
- **Workflow executors are no longer generated**, and `generators: workflows:` does nothing.
  A workflow YAML documents the saga a hand service runs.
- A full generation removes the old trigger and workflow files, including ones an older
  generator wrote with a looser header, when git holds them unchanged. A module whose
  hand-owned `lib.rs` or `application/mod.rs` declares `triggers` or `workflows` must drop
  those lines. This changes a module's public API.

### Fixed

- The domain-service integration test expects only the services module, as the generator
  has emitted since 0.25.0.

## [0.27.0] — 2026-10-13

### Added

- **Declared foreign keys reach the database.** A field's `@foreign_key(Entity.column)` written
  bare (unquoted) now becomes its relation, as the quoted form did; 222 declared same-module keys
  had been dropped. Each module gets a forward migration, `add_declared_foreign_keys_<digest>`,
  adding every same-module key its database lacks: only when the column carries no foreign key
  yet, `NOT VALID` so stored rows cannot block it, then validated; where stored rows still
  reference missing parents the key stays `NOT VALID` with a notice and still refuses new
  orphans. A newly emitted deferred (cycle) foreign key migration is guarded the same way.

### Fixed

- A declared key naming the far side's relation (`MailActivityType.activities`) points at the
  target's primary key, in the migration and in `schema rules --audit`.
- No database key reaches into another module's tables.
- The relation of a key field with no `_id` suffix (`generated_by`) is named after its target
  (`generated_by_user`), so it no longer collides with the field.

## [0.26.0] — 2026-10-13

### Changed

- **Compiled rules refuse.** Every rule the generator compiles into an entity's write guard
  (a hook row rule, an old-value, writer or time rule, a delete guard, and every field
  attribute check) now refuses a write that breaks it, answering 422 with the violation. The
  register reports it as `guard`.
- **`shadow:` keeps one rule reporting.** A hook rule whose declaration carries
  `shadow: "<why>"`, or a field carrying `@shadow(<why>)`, stays in shadow: a break is logged
  under `backbone::write_guard` and the write goes ahead, with the reason beside the declaration.

## [0.25.0] — 2026-10-13

### Added

- **Field attributes are checked by the write guard.** A model's field attributes compile into
  its `<Model>RowRules` guard beside its hook rules, so every generic create and update checks
  them and a break answers 422 with the field, a stable code and its parameters
  (`{"path": "name", "code": "max_length", "params": {"max": 80}}`).
  - `@required` **refuses**: the value must be present, and text must not be blank. A field with
    a `@default`, an input-excluded or server-filled field (`@exclude_from_dto`, `@readonly`,
    `@computed`, `@hashed`, …), the id, audit and tenant columns and a state-machine field are
    exempt.
  - `@max` / `@min` (a length on text, a bound on numbers), `@length(N)` (exact) and
    `@length(max=N, min=N)`, `@range`, `@positive`, `@non_negative`, `@pattern`, `@alpha_dash`,
    `@alpha_num`, `@values` and the `email` / `url` types run **in shadow**: a break is logged and
    the write goes ahead, until the stored-data audit clears the check.
  - An update checks only the fields it changes; a create checks every field.
  - `schema rules --audit` lists the stored rows each field check would refuse.

### Changed

- **The dead validation layers are no longer generated.** No write path called them: the
  per-model validator builders (`application/validator/`), the domain policies
  (`domain/services/*_domain_policy.rs`), the use-case aliases (`application/usecases/`), the
  specifications (`domain/specifications/`, even when opted in), the DTOs' `validator` derives
  behind the `validation` feature, and the `check_invariants` stub of a DDD entity. A full
  generation removes the files they left, when they are untouched generated code.
  `domain/services/mod.rs` is still generated, for the hand-written domain services beside it.

### Fixed

- **Attribute arguments.** `@length(max=200)` reads `max` as a named argument (it read as one
  identifier and was ignored); `@pattern(...)` / `@regex(...)` keep their whole argument (a colon
  or comma inside the regex split it).

## [0.24.1] — 2026-10-12

### Added

- **`enforced_by:` can name a database object:** `migrations/<file>.up.sql::<name>` holds when that
  migration defines the index, constraint, trigger or function, so a rule carried by the database
  counts as enforced.

## [0.24.0] — 2026-10-12

### Added

- **The rule ratchet.** Each module commits `schema/rules.baseline.yaml`: its unenforced rules
  (counted and listed), register warnings, state machines without a `verbs` declaration, and rule
  ids no test mentions. `schema doctor` fails when a count rises, when an unenforced rule appears
  that the baseline does not list, or when a module with rules has no baseline.
  `schema rules . --check-baseline` runs that check alone (for CI);
  `schema rules . --update-baseline` writes the module's current numbers after a fix.

## [0.23.5] — 2026-10-12

### Fixed

- **A transition's permission matches with wildcards.** `resource:action` grants with `*`
  segments (`*:*`, `<model>:*`, `<model>:transition:*`) allow the verb, as the rest of the
  permission model does; the exact-name comparison refused a `*:*` superuser every transition.

## [0.23.4] — 2026-10-12

### Fixed

- **A transition with roles generates valid code.** Its shadow log line embedded the roles as
  quoted names, ending the generated string literal early; it compiled only while the permission
  check sat behind the `auth` feature, which 0.23.3 removed. The roles are now plain words.

## [0.23.3] — 2026-10-12

### Fixed

- **A generated transition checks its caller's permission whatever the module's cargo features.**
  The check sat behind `#[cfg(feature = "auth")]`, so a module built without that feature compiled
  transition routes that checked no permission at all. The handler now takes the host's
  `AuthContext` as optional and answers 401 when there is none.

## [0.23.2] — 2026-10-11

### Fixed

- **The state-transition trigger is emitted only for a machine whose states are the values its
  column holds** (an enum or text field, or a bool field with `true`/`false` states). A bool field
  with named states (`enforced`/`unenforced`) got a trigger that warned on every legitimate toggle;
  such a machine now gets a `drop_state_transition_check_<table>` migration removing it.

## [0.23.1] — 2026-10-11

### Fixed

- **A model whose service file is hand-owned** gets its write guard in a generated file of its
  own (`src/application/service/<model>_row_rules.rs`), declared by the generated `mod.rs`. The
  guard used to be emitted only into the service file, which the generator never writes there, so
  the module failed to compile on the re-export.

## [0.23.0] — 2026-10-11

### Added

- **State fields are kept for their verbs, in shadow.** A generated guard reports a generic
  write that moves a machine's state field (`state_field_verbs_only`); a verb's own write runs
  inside `backbone_core::write_guard::as_transition` and passes. Needs **backbone-core 3.7**.
- **A shadow trigger per state machine** (`add_state_transition_check_<table>` migrations): a
  move along a transition the machine does not declare raises a WARNING, for every writer,
  hand-written SQL included.
- **`verbs: generated | hand` on a machine.** Generated transition routes mount, through the
  module's `transition_routes()`, only for machines declaring `verbs: generated`; a machine whose
  states are moved by hand-written code declares `hand` and gets nothing generated mounted.

### Fixed

- **Transition handlers** write the target state as the enum serializes (snake_case; PascalCase
  values failed to deserialize), refuse a stored state they cannot read (it used to read as the
  initial state), check the guard of the state the record leaves, and log a transition granted
  only by `{model}:update` (in shadow; the verb permission or a listed role is what grants it).
- **A machine whose state field is not an enum** gets no transition routes. The generator used
  to fall back to the model's first enum field and write into the wrong column.

## [0.22.0] — 2026-10-11

### Added

- **`enforced_by:` on a rule bound to a verb.** A rule whose check lives in hand-written verb code
  names the function, `"<file under the module>::<fn>"`, comma-separated when it holds on several
  paths. The register verifies the file defines each function: the rule then reads `verb` and no
  longer counts as unenforced; a claim naming no existing function is a warning.

## [0.21.0] — 2026-10-11

### Added

- **Role checks compile.** `$actor.has_role('admin')` asks the roles source the composing service
  installs (`backbone_core::actor_roles`); without one the rule holds. Needs **backbone-core 3.6**.
- **Delete guards compile.** `count(<another model>, fk == $this.id && …) == 0` on delete counts the
  rows still referencing the row, on the request's own connection, since deletes are soft and a
  foreign key's `ON DELETE` never fires. A guard with only delete rules checks nothing else.
- **Declared foreign keys are audited.** `schema rules --audit` counts, for every same-module
  `@foreign_key(Entity.column)`, quoted or bare, the stored rows referencing nothing. A declaration
  naming the target's table in place of the column is read as the primary key and flagged.

## [0.20.0] — 2026-10-11

### Added

- **Transition and context rules compile into the shadow guard.** A rule may read the row
  before the write (`$old.x`), the writer (`$actor.id`) and the time of the write (`now()`).
  A rule about time checks an update only when the update changes a field it reads, so a
  later edit of a row whose deadline has passed is not a break. These rules have no SQL form
  and no audit query. `$actor.has_role(..)` needs a lookup into authorization data and stays
  unenforced. The generated code needs **backbone-core 3.5**.
- **Uniqueness rules are recognized and audited.** `count(<own entity>, f == $this.f && … ) == 0`
  compiles to its keys and filter, the shape of the partial unique index it becomes once
  enforced; `schema rules --audit` counts the stored groups that already share the keys.
- A key inside a JSON field (`metadata.deleted_at`) may be tested for null; it has no type,
  so any other comparison is refused.

## [0.19.0] — 2026-10-11

### Added

- **Row rules compile into a write guard, running in shadow.** Each declared rule that is a
  condition over one row's own fields, applied on create and/or update, compiles into an
  `<Entity>RowRules` guard emitted beside the entity's service and attached by the generated
  build (`.with_guard`). A break is logged under `backbone::write_guard` (entity, rule code,
  write kind) and the write goes ahead; enforcing comes in a later release. Rules reading
  `$old`, `$actor`, `now()`, relations or aggregates, and rules bound to a verb, are not
  compiled and stay `unenforced` in `schema rules`; compiled ones read `shadow`. The generated
  code needs **backbone-core 3.4** (`backbone_core::row_rule`).
- **`schema doctor` fails, and `schema generate` warns, when a hand-owned `src/lib.rs` never
  attaches a generated guard**, since the entity's declared rules would then check nothing.
- **`schema rules --audit`** prints, per compiled rule, the SQL counting the stored rows that
  break it (null is not a break, soft-deleted rows count), to run before a rule is enforced.

### Fixed

- **Rule strings keep their regex escapes.** The rule lexer dropped every backslash, so
  `'^\+?[1-9]\d{1,14}$'` read as `^+?[1-9]d{1,14}$`. A backslash now escapes only a quote or
  itself.
- **New migrations keep the order the generators gave them.** Fresh timestamps were assigned by
  base name, so a new audited table's `add_data_change_audit_…` migration sorted before its
  `create_…` table and failed on a fresh database.

## [0.18.0] — 2026-10-11

### Added

- **The extension-file layout (ADR-0031)**, for a module with `generators: extensions: true`.
  Hand code lives beside generated files, never in them: `lib.ext.rs` (the module's
  `ModuleExt` / `ModuleBuilderExt` state, reached through `Deref`, its `impl ThisModule` /
  `impl ThisModuleBuilder` methods, and a `build` hook receiving `ModuleParts`: the pool and
  every generated service and repository), `mod.ext.rs` (a directory's hand-written module
  declarations and re-exports, `include!`d by its `mod.rs`, or by `lib.rs` for `src/`), and
  `<name>.ext.rs` beside an item file (attached through `#[path]` and re-exported). A
  validator with an extension passes through its `extend`; an entity with an extension gets no
  default domain-method stubs. Every `*.ext.rs` is user-owned.
- **`schema doctor` fails on a hand-edited generated file**: for a layout module, every
  generated `src/**/*.rs` file must equal what a generation writes now, and none may still hold
  hand code in a CUSTOM zone.
- **Secret fields are emitted for the runtime**: `@sensitive` and `@hashed` fields become
  `EntityRepoMeta::secret_fields`, and each relation's target secrets
  `relation_secret_fields`, so no generic route serves them (backbone-core 3.1+); secrets are
  left out of the searchable columns; a state transition of a model with secrets answers
  through `backbone_core::http::without_secrets` (backbone-core 3.2+).
- **`schema validate` secret rules**: an `@audited` model with a secret field is an error (the
  audit trail stores whole rows), and a field named like a secret that carries none of
  `@sensitive`, `@hashed` or `@not_secret` is a warning.

### Changed

- **CUSTOM zones are retired for a layout module**: its generated Rust files carry no markers
  and are written whole, and a generation refuses to overwrite a generated file that still
  holds hand code in a zone of any form. YAML config and seed files still merge as before.
- **`@sensitive` is no longer `@private`**: a secret is served to no caller, a platform caller
  or the row's owner included; `@private` keeps its owner/platform rule.

- **Targets nothing uses are off by default.** `trigger`, `specification`, `versioning`,
  `graphql`, `grpc` and `proto`, and the Rust seeders of `seeder` (`src/seeders`, the seeder
  binary), are generated, and declared in `lib.rs` and the layer `mod.rs` files, only for a
  module that lists them in `generators: opt_in:` (or in `enabled:`). The SQL seeds that
  `metaphor migration seed` runs are still generated by default. A module whose released API
  carries one keeps it by opting in.
- **Workflow executors are opt-in** with `generators: workflows: true`; `schema validate`
  reports every declared workflow as never started, since nothing runs them.
- **`schema validate` fails on a hook trigger the write path cannot compile.** Only `set` in a
  `before_*` trigger (or on entering or leaving a state) and `emit` compile. A trigger key that
  names no write event (`after_update_status`, `scheduled_daily`) is an error instead of running
  silently as `after_create`. `generators: legacy_triggers: true` reports these as warnings for a
  module whose declarations predate the rule.

## [0.17.3] — 2026-10-02

### Fixed

- **`generate:webapp` is deterministic.** A schema's states, transitions, permissions, validation
  rules, computed fields and workflow params were held in `HashMap`s, whose iteration order is
  randomised per instance, so the generated lifecycle reshuffled on every run: eight runs over
  backbone-mail gave eight different files, and `pnpm schema:gen` left diff noise each time. They
  now keep the order the schema writes them in. Two full runs over all 59 modules are identical,
  and the output equals the previous generator's line for line once ordering is ignored.

## [0.17.2] — 2026-10-02

### Fixed

- **No duplicate of a table a hand-written family migration already creates.** The stabilizer
  dropped a generated migration only when a hand-written one shared its base name, so a
  hand-written migration creating several tables under a name of its own
  (`create_request_family`, `create_event_family_tables`) went unseen: the generator emitted
  `create_<table>_table` duplicates whose unconditional statements (an `ADD CONSTRAINT` the family
  already declared) failed `migration run-all`, on fresh databases too. A new generated migration
  whose `CREATE TABLE` targets a table a hand-written migration creates is now dropped. Seen in
  backbone-maintenance (committed), backbone-calendar and backbone-lead (regenerated locally).

## [0.17.0] — 2026-09-16

### Added

- The generated CRUD client carries `aggregate(spec, filters)`, so a consumer
  can group and reduce server-side instead of spending one request per value it
  wants counted. It reaches `GET /{collection}/aggregate` with the endpoint's
  own grammar — `group_by`, `sum`, `avg`, `min`, `max`, `group_limit`, column
  lists comma-separated — alongside the ordinary row filters, which cannot
  collide with it because the endpoint strips those six keys before reading the
  rest as predicates. `AggregateSpec`, `AggregateGroup` and `AggregateResult`
  are emitted beside it.

  Reductions are typed as **strings**, deliberately. Postgres `numeric` carries
  more precision than a JSON double and money columns are exactly where that
  rounding would show, so the server declines to narrow them and neither does
  the client; a caller converts at the point of display. `AggregateResult`
  also carries `truncated`, so a chart cut short by `group_limit` can say so
  rather than pass for a complete one.

### Fixed

- The generated `count()` and `countDeleted()` read their response with
  `handle`, which returns the raw body — but these endpoints answer in the
  `{ success, data }` envelope, and only `handleEntity` unwraps it. Every call
  therefore returned `undefined`: no throw, no type error, just a number that
  silently was not one, for every entity in every module. It went unnoticed
  because consumers had worked around it — reading a list with a page size of
  one and taking its `total` — rather than calling `count()` at all.

### Changed

- **Breaking for hand-written implementors.** `aggregate()` is a required
  member of the `CrudService` and `CrudRepository` interfaces. Anything
  implementing either by hand must add it; anything extending the generated
  base classes inherits it and needs no change.

## [0.16.6] — 2026-09-14

### Fixed

- Module-level hook files are read instead of silently discarded. A hook file
  that states module-wide invariants names its `module:`; only an entity-level
  one names a `model:`. Two things conspired to drop the former: the
  list-format parser required `model:` and gave up when it was absent, and the
  index detector treated any file carrying `module:` as an index. The caller
  accepts only a hook, so an index verdict surfaced as "unparseable" — and
  since a parse failure is a warning that still exits zero, nineteen modules'
  rule registers vanished from generated output with no signal beyond a line in
  the log.

  A file that declares its own `rules:` is now a hook whatever else it carries,
  and the list parser accepts `module:` alongside `model:`.

- The list form's `assert:` and `error_code:` are carried instead of dropped.
  `assert:` is that dialect's spelling of the human statement of an invariant,
  so it lands in `message`; it is prose, not an evaluable expression, and is
  deliberately never promoted to `condition`, which would generate validation
  code from a sentence.

## [0.15.2] — 2026-09-09

### Fixed

- **Expression fields in per-unit uniques no longer break index names.** A descriptor unique may
  name an expression column (`lower(name)` — case-insensitive uniqueness walls are a legitimate
  ask), and the column list always carried it verbatim, but the derived index identifier joined
  the raw fields, so `uq_tags_org_unit_id_lower(name)` — not a legal identifier — was emitted
  (and `--check` looked for the same broken name). The name law now collapses every run of
  characters outside `[A-Za-z0-9_]` into a single `_` (`lower(name)` → `lower_name`); plain
  columns pass through unchanged. Emission and `--check` share one derivation, so the chain and
  its verification stay welded.

## [0.15.1] — 2026-09-09

### Added

- **Insert-path unit stamp in the tenancy decorator.** Every decorated table now also gets a
  `BEFORE INSERT` trigger (`<table>_org_unit_fill`) that fills a NULL `org_unit_id` from the
  acting-unit session variable. The column DEFAULT only applies when an INSERT omits the column —
  a writer that names every column (an ORM mapping the whole row type) inserts an explicit NULL
  and bypasses it, so such writes failed the kind guard with `<NULL>`. The stamp's name sorts
  ahead of the kind guard's, so the guard validates the stamped id and the row-level-security
  `WITH CHECK` — evaluated after BEFORE triggers — sees the final row. An unbound scope stays
  NULL and is still refused loudly; stamping never widens what an unscoped writer can do.
  `metaphor schema tenancy --check` now verifies the trigger per table alongside the kind guard.

## [0.15.0] — 2026-09-08

### Added

- **`metaphor schema tenancy` — composition-installed tenancy (ADR-0029).** Modules ship no
  tenancy; the composing backend-service owns a `tenancy.yaml` descriptor at its root, and this
  verb turns it into a service-owned decorator migration chain: `ADD COLUMN IF NOT EXISTS
  org_unit_id` with a company_id backfill guarded by runtime introspection, NOT NULL, a DEFAULT
  resolving `app.acting_unit_id` (unset/empty → NULL → loud NOT NULL violation), the
  entitlement-union RLS policy, the kind-guard trigger, per-unit unique indexes, and a
  deny-by-default event trigger over the scoped schemas (any later-created table there is
  locked — RLS armed with a false/false policy — until the descriptor covers it). The chain is
  idempotent and converges on fresh, adopted, and already-decorated databases. Modes:
  `--output <dir>` (default `migrations/`) writes the pair; `--preview` prints it; `--check`
  (database-feature build) introspects a live database against the descriptor — column
  presence/nullability/default, policy, RLS enable+force, kind-guard trigger, uniques, event
  trigger — and exits non-zero on any gap, so it can gate CI. Table references resolve through
  the workspace: a module missing from `metaphor.yaml` or a table the module does not define
  fails at emission, not against a live database. The emitted header deliberately avoids the
  `-- Generated by metaphor-schema` marker so `schema generate --force` cannot sweep the pair;
  listing it under `user_owned:` remains required regardless.

### Changed

- **An absent `company_fence:` declaration is legal and warning-free everywhere.** Under
  ADR-0029 modules are tenant-agnostic — undeclared is the intended end state, and the
  module-level declaration survives only until each module's strip release. The hard gates in
  `schema validate` and `schema validate-workspace` are removed; `generate`'s warning is
  removed; `validate-workspace` now prints a sweep-progress note counting the modules still
  DECLARING (each retires with its strip release), and a future train inverts that note to a
  failure once the sweep completes. Declared-fence audits (declaration with no effect,
  `shared_blank` with a dead NULL arm) still warn while a declaration exists.

### Fixed

- **The `database` feature compiles again.** Live introspection's `TableSnapshot` initializer
  missed the three org fields added for ADR-0028 (`org_scoped`, `org_root_shared`, `org_fence`),
  so `cargo check --features database` failed — invisible to CI because the release workflow
  builds default features. The introspected side now sets all three neutral, matching the
  documented rule that fence posture is read only from the schema-derived snapshot.

## [0.14.0] — 2026-09-07

### Added

- **The org fence is declared in model yaml and generated end to end (ADR-0028).** A module
  declares `org_fence:` in `index.model.yaml`; models scope with `org_unit_id` fields, and the
  generator emits the entitlement-union RLS policy and the org-tree kind-guard trigger from the
  declaration. Undeclared or half-declared org scoping (column without declaration,
  declaration without column) is rejected at resolve time. *(Superseded in direction by
  ADR-0029 — the declaration site moves to the composing service's tenancy descriptor — but
  the emission machinery and the org RLS/kind-guard templates are what the tenancy decorator
  reuses.)*
- **Incremental migrations can re-key `company_id` → `org_unit_id`**, copying values and
  keeping partial-index predicates, with apply-order simulation refusing to emit a chain that
  references not-yet-created relations.

## [0.13.2] — 2026-09-05

### Fixed

- **Query-side exports can no longer collide with another entity's name
  inside the module barrel.** The entity index re-exports every per-entity
  file with `export *`, and the query-side names were built by suffixing the
  entity name (`{entity}FilterSchema`), which is itself a valid entity-name
  shape: entity `Mailing`'s list-filter schema and entity `MailingFilter`'s
  own base schema both rendered as `mailingFilterSchema`, so the barrel
  failed only at the consumer's `tsc`, in a generated tree nobody may edit.
  Those exports now carry a distinct `List` segment (`mailingListFilterSchema`,
  `MailingListFilterParams`, and the query twins), whose shape no
  entity-derived base name can equal; schema models are untouched and no
  schema was renamed to accommodate the generator. Generation now also
  refuses to emit a module whose entity barrel would collide: the generator
  unions each entity's exported symbols and aborts before writing any file,
  naming both entities and the symbol, so the next collision class is caught
  at `schema generate` instead of in a downstream typecheck. The per-file
  symbol lists behind the check are pinned to the emitted templates by
  invariant tests and cannot drift.

## [0.13.1] — 2026-08-30

### Fixed

- **An entity whose name is a TypeScript keyword no longer emits a file that
  cannot parse.** The entity-helper generator bound the camelCased entity name
  as the clone helper's parameter, so an entity called `Package` produced
  `clonePackage = (package: Package, …)`. `package` is reserved under strict
  mode, and every file this generator emits is an ES module — which is strict
  by definition — so the file failed to parse and took the consumer's whole
  typecheck down with it. Names that collide now take a trailing underscore
  (`package_`), which is legal, still reads as the entity it names, and cannot
  itself collide because no keyword ends in `_`.
  The escape covers all 45 words reserved in strict mode, so `Class`,
  `Interface`, `Import`, `Delete` and the rest are handled before they are
  first generated rather than after. Relation *property* names are untouched:
  a keyword is a legal property name, and renaming one would change the shape
  of the emitted type.

## [0.13.0] — 2026-08-27

### Added

- **Field descriptions reach the generated schemas.** A field's `description:`
  is now emitted as `.describe('…')` on the base, create and update Zod
  schemas — the three a consumer introspects — as well as staying in the doc
  comment above the field. It was previously a TypeScript comment only, so it
  was stripped at compile time and no consumer could ever show it: 3,350
  descriptions across the composed backbone modules, of which 2,713 explain
  something a field name cannot ("Header account (cannot post transactions
  directly)", "Normal balance side (Debit or Credit)").
  Everything after a ` # ` in a description is a note to whoever maintains the
  schema ("logical FK to organization.Company.id", an ADR reference,
  "in-module") and is left out of `.describe()`; a description that is nothing
  but such a note emits none.
  · [`entity_schema.rs`](src/webgen/generators/domain/entity_schema.rs)
  (`describing`, `field_hint`).

- **`<entity>RelationTargets`: what each reference field points at, as data.**
  A new pure-data export per entity maps a reference field to the ENTITY it
  targets, read first from the field's `@foreign_key(JournalLine.id)`
  declaration and falling back to a `# logical FK to …` note. A `*_id` names its
  target only by convention, and the convention breaks on every alias
  (`reverses_id`, `matched_source_id`), every reference into another module, and
  every reference field not named `*_id` at all (`approved_by`, `conducted_by`);
  a consumer had no way to resolve those but to guess. The reference shape is
  taken strictly — qualified, PascalCase, or a plural table name — so prose after
  the marker yields nothing rather than a bogus target.
  · [`entity_schema.rs`](src/webgen/generators/domain/entity_schema.rs)
  (`generate_relation_targets`, `target_of`, `declared_target`,
  `relation_target`).

- **`user_owned` globs an app added survive regeneration.** The codegen manifest
  is generated with a default `user_owned:` list, and consuming apps append
  their own globs (a per-resource config folder, for instance). A wholesale
  rewrite dropped them, and a path absent from `user_owned` is wiped by the next
  `--force` regen. Extras are now merged back, keeping their lines, comments and
  order.
  · [`contracts/mod.rs`](src/webgen/generators/contracts/mod.rs)
  (`merge_user_owned`).

### Changed

- **Webapp REST clients namespace by the module's schema name.** Generated
  `BaseCrudApiClient` subclasses now derive their URL segment from the module's
  schema index (`<schema>/models/index.model.yaml`: `module:` field, `schema:`
  as fallback) instead of the module key passed on the CLI. A generation
  invoked as `metaphor schema generate:webapp backbone_sapiens --schema-dir
  modules/backbone-sapiens/schema` now emits clients for
  `/api/v1/sapiens/{collection}` (previously `/api/v1/backbone_sapiens/…`).
  Schema directories without an index keep falling back to the module key, and
  the API-root (product) module still mounts at `/api/v1/{collection}`.
  Generated directory/import naming is unchanged (still keyed by the module
  argument) — only the emitted base paths change.
  · [`config.rs`](src/webgen/config.rs) (`Config::url_segment`),
  [`api_client.rs`](src/webgen/generators/infrastructure/api_client.rs).

### Fixed

- **Prose in a generated enum label no longer breaks the emitted literal.** An
  enum variant's description is interpolated into a single-quoted TypeScript
  string; an apostrophe in it ("the kiosk's own reader") ended the literal early
  and the file did not compile. Quotes, backslashes and line breaks are escaped,
  and the same escaping is shared with the schema generator's `.describe()`.
  · [`entity.rs`](src/webgen/generators/domain/entity.rs)
  (`escape_single_quoted`).

## [0.12.0] — 2026-08-16

### Added

- **ADR-0014 fence sweep is machine-enforced.** `metaphor schema
  validate-workspace` (and per-module `validate`) now hard-fail when a module's
  `index.model.yaml` lacks a `company_fence:` declaration — the error lists the
  four legal postures. `metaphor schema generate` stays warning-only so
  unswept modules can still regenerate while a workspace is mid-sweep.
  · [`validate_workspace.rs`](src/commands/schema/validate_workspace.rs).

- **Posture flips regenerate their RLS.** The diff-based migration path now
  detects a `company_fence` change on an already-fenced table and emits the
  flip SQL: `DROP POLICY IF EXISTS` + the new posture's template (with the
  `company_subtree` helper emitted once before any `shared_tree` policy);
  flip-to-`none` drops the policy and disables RLS. Previously an incremental
  regen silently kept the old posture's policy on existing tables.
  · [`schema_diff.rs`](src/migration/schema_diff.rs).

- **Scheduled-job posture vocabulary + pickup-lock lint (ADR-0020).**
  `index.hook.yaml` jobs accept `posture:` (pull / self_arming / host_riding /
  read_time_lazy / inactive_then_icp / autovacuum_ride), `triggers:`,
  `commit_policy:`, `pickup_lock:`. Hard errors: `self_arming` without triggers;
  a queue-draining posture (pull/self_arming/host_riding/autovacuum_ride)
  without `pickup_lock: true` (MMB-4 double-processing class). Missing posture
  warns, never errors — the ~60 legacy modules parse identically. Hook-index
  parse failures now quote the real serde error instead of the generic
  "not a valid hook" message.
  · [`types.rs`](src/parser/yaml_parser/types.rs),
  [`validator.rs`](src/resolver/validator.rs),
  [`module_loader.rs`](src/commands/schema/module_loader.rs).

- **`lifecycle:` declaration on fields (ADR-0016).** The ten observed lifecycle
  shapes (`projection` default / `hand_set` / `hybrid` / `split` / `stage_ref` /
  `window` / `virtual` / `label` / `inert` / `none`) plus metadata (`sticky`,
  `latched`, `display_labels`, `driver`, `state_machine`). Bare-string or map
  form; references are validated (`split` needs a same-model `driver`,
  `stage_ref` needs a relation, `hand_set`'s `state_machine` must guard exactly
  that field); unknown shapes are named conversion errors. No codegen from it
  in v1.
  · [`model.rs`](src/ast/model.rs), [`types.rs`](src/parser/yaml_parser/types.rs),
  [`validator.rs`](src/resolver/validator.rs).

- **`enforcement:` / `justification:` on hook rules (ADR-0015).** `db` (default,
  unchanged for existing schemas) / `service` / `both`; `service` without a
  non-empty justification is a hard validation error — the declaration is the
  review surface for raw-SQL write paths that bypass service-layer guards.
  v1 emits no SQL from rule conditions; condition→SQL and the reachability lint
  are follow-ups.
  · [`hook.rs`](src/ast/hook.rs), [`validator.rs`](src/resolver/validator.rs).

- **`scheduled_jobs` from `index.hook.yaml` now reach the module schema** instead of
  being silently dropped at load time. New AST nodes `ScheduledJob` / `JobPosture` /
  `CommitPolicy` (ADR-0020 vocabulary, all optional) carried on `ModuleSchema`.
  · [`hook.rs`](src/ast/hook.rs), [`module_loader.rs`](src/commands/schema/module_loader.rs).

- **`company_fence:` module declaration (ADR-0014)** in `index.model.yaml` —
  `strict` (default, byte-identical to undeclared) / `shared_blank` (NULL-company rows
  shared) / `shared_tree` (subtree visibility via the emitted
  `organization.company_subtree` recursive-CTE helper) / `none` (nothing emitted; a
  non-`@global` `company_id` column under `none` is a hard validation error).
  Per-model `@global` still unfences under any declaration; the diff-based migration
  path honors the declaration via `TableSnapshot.company_fence`. Advisory
  `declaration_warnings` (no-effect fence, dead shared-NULL arm) print from `validate`
  and `generate` without gating.
  · [`sql.rs`](src/generators/sql.rs), [`validator.rs`](src/resolver/validator.rs),
  [`schema_diff.rs`](src/migration/schema_diff.rs).

## [0.6.3] — 2026-07-31

### Fixed

- **Comment-only CUSTOM placeholder blocks are no longer duplicated on regen.**
  0.6.2's dedup stopped keying on comments, which let template placeholder blocks
  (e.g. `// Add custom X here`, no real code) be collected *and* re-inserted on
  every run — duplicating the `// <<< CUSTOM …` block in specifications, DTOs,
  seeders, and events. `collect_custom_blocks` now requires real CODE (comments
  don't count as content), so placeholder blocks are left untouched.
  · [`single_marker.rs`](src/commands/schema/merge/custom_blocks/single_marker.rs).

- **`lib.rs` now declares `pub mod exports;` and ships a `CUSTOM FIELDS` marker.**
  The generator created the `exports/` directory but never declared the module,
  so `crate::exports` was unresolved and the contract layer didn't compile after a
  regen. Custom service fields on the `{Module}` struct (e.g. a hand-authored
  `FxService`) were also wiped because the struct definition had no CUSTOM marker.
  Both are fixed: `pub mod exports;` is emitted alongside `pub mod seeders;`, and a
  `// <<< CUSTOM FIELDS` / `// END CUSTOM` block is emitted in the struct so custom
  fields survive regen (pairing with the existing builder/literal CUSTOM blocks).
  · [`module.rs`](src/generators/module.rs).

## [0.6.2] — 2026-07-31

### Fixed

- **User CUSTOM content now survives `--force` regen even when the generated file
  already ships a CUSTOM block.** 0.6.1 fixed *detection* of the named
  `// <<< CUSTOM <SECTION> START >>>` / `END >>>` format, but the insert path still
  lost content in two cases: (a) a generated block carrying a placeholder comment
  (`// Add custom … here`) was treated as "content already present" and skipped, and
  (b) when the generator emitted example code inside a CUSTOM block (e.g. the
  `health_check` handler in `handlers/custom.rs`), the user's filled block was
  dedup-skipped because the example's first line also appeared in the generated
  output. A CUSTOM region is user-owned, so the user's block now **replaces** the
  generated block at that anchor (placeholder or shipped example alike); dedup only
  applies to blocks placed at a genuinely new spot.
  [backbone-corporate] · [`single_marker.rs`](src/commands/schema/merge/custom_blocks/single_marker.rs).

## [0.6.1] — 2026-07-31

### Fixed

- **Named `CUSTOM` blocks (`// <<< CUSTOM <SECTION> START >>>` … `// <<< CUSTOM <SECTION> END >>>`) are preserved on regen.**
  The merge keyed a START on `line.contains("// <<< CUSTOM")` and an END on
  `line.contains("END CUSTOM")`. The named END line contains `// <<< CUSTOM` (so it was
  misread as a START) and lacks `END CUSTOM` (so it was never an END) — the block never
  closed and its hand-written content was wiped on every regen. This silently destroyed
  custom code in the exports/services, exports/types, handlers/custom, and seeder
  generators. Detection now disambiguates by the ` START >>>` / ` END >>>` suffix; the bare
  `// <<< CUSTOM` / `// END CUSTOM` form is unchanged.
  [backbone-corporate maturity-council follow-up] · [`markers.rs`](src/commands/schema/merge/custom_blocks/markers.rs).

## [0.6.0] — 2026-07-30

### Changed

- **Disabled generators no longer leave dangling `pub mod <gen>;` declarations.**
  Disabling a generator (`config.generators.disabled`) stopped its files being emitted but
  still wrote `pub mod <gen>;` into `domain/mod.rs` → the regenerated tree didn't compile
  (E0583). The `specifications`/`event` declarations (and the `specifications` re-export)
  are now gated on `is_generator_disabled`, reusing the existing grpc/graphql pattern.
  Backward-compatible for enabled generators.
  [council 2026-07-29, backbone-catalog] · [`generate_domain_mod`](src/generators/module.rs).

- **The broken `{Module}QueryServiceImpl` half-impl is no longer emitted.** The export
  generator wrote a struct + `new()` next to the `QueryService` trait but never the
  `impl … for …`, compiling to an unused-field warning and masquerading as a default
  implementation. Only the trait (the public read contract) is emitted now; consumers
  implement it against the module's repositories.
  · [`generate_services`](src/generators/export.rs).

### Added

- **`config.generators.rls_migration` opt-out flag.** A module that hand-authors its own
  company-RLS fence (e.g. with a fail-loud stray check) can set `rls_migration: false` to
  suppress the redundant generated `<ts>_enable_company_rls` migration.
  · [`SqlGenerator`](src/generators/sql.rs).

## [0.5.7] — 2026-07-28

### Fixed

- Sanitize jsonb-expression index names so the generated `CREATE INDEX` is valid SQL.

## [0.5.6] — 2026-07-28

### Changed

- **Migrations are now immutable under `schema generate` — even with `--force`.**
  Previously a full `schema generate --force` would overwrite already-applied
  migration files (folding schema changes like a new `company_id` column back into
  the original `CREATE`) and delete "stale" ones (including hand-written `.down.sql`
  whose `.up.sql` survived). That broke sqlx's immutable-checksum contract: any DB
  that had already applied the original bytes would brick with `ChecksumMismatch` on
  the next `migrate run`. Now the write phase **never overwrites or deletes an
  existing migration**; `--force` only forces overwrite of generated **code**. A
  schema change to an existing table lands as a NEW forward migration
  (`migration generate`), exactly as the July `child_tables_company_rls` migration
  does for `company_id`. To regenerate migrations from scratch (disposable-DB /
  reset workflow), delete the `migrations/` directory first. The
  `migration_cleanup` phase was removed (it was the source of the `.down.sql`
  deletion and is obsolete once migrations are immutable).
  [council 2026-07-28, bounded-context-cleanliness]
  [`write_generated_files`](src/commands/schema/generate/write.rs).

## [0.5.5] — 2026-07-28

### Changed

- **The generated `{Domain}Module` no longer exposes its CRUD services to sibling
  crates, and the `{Domain}CrudServices` / `crud_services()` accessor is removed.**
  The module struct's per-entity service fields are now `pub(crate)` (was `pub`), and
  the `{Domain}CrudServices` grouping struct plus the `crud_services()` method are no
  longer emitted. Rationale: `GenericCrudService` carries full create/update/delete, so
  a `pub` field — or a "read/seed" accessor that hands those handles out — lets a
  sibling crate mutate documents around the module's validated write service and its
  invariants (3-way match, company scoping, event emission). The sanctioned surfaces
  are now: cross-module mutation → a hand-authored `{Base}WriteService`; unguarded
  CRUD → `all_crud_routes()` (HTTP only), never a programmatic CUD handle. Completes
  the earlier "demote raw CRUD behind an accessor" intent (council #2), which the
  `crud_services()` half-measure failed to deliver. Non-breaking for this workspace
  (no consumer read the public fields or called `crud_services()`).
  [council 2026-07-28, bounded-context-cleanliness]
  [`ModuleGenerator`](src/generators/module.rs).

## [0.5.4] — 2026-07-27

### Added

- **Emit a `{Domain}CrudServices` grouping + a `crud_services()` accessor on generated
  modules** (council #2 intent: demote raw CRUD behind an accessor). NOTE: this surface was
  removed in 0.5.5 — it handed out full-mutation `GenericCrudService` handles.
  [`ModuleGenerator`](src/generators/module.rs).

### Changed

- **Dropped the unused `event_store` + `event_subscription` generators** (council #4) — dead
  code that emitted modules nothing declared.

## [0.5.3] — 2026-07-23

The theme of this release is **one authority for migration timestamps**: the
write phase no longer carries its own migration-identity dedup, because the
upstream stabilization pass (added in 0.5.1/0.5.2) already resolves every
generated migration to its disk-aware filename.

### Changed

- **The write phase is now a dumb writer for migrations.** It dropped its
  separate "migration identity dedup" step (the `migration_identity_already_exists`
  sibling scan), which would skip a generated migration if a same-`_<suffix>`
  file existed under a different timestamp. That check is now redundant: the
  stabilization pass already remaps each generated migration to its on-disk
  filename (reused timestamp for an existing identity, `max+1` for a new one),
  so by the time the write phase runs, an existing identity's path already
  points at its on-disk file and the plain `exists()` gate skips it under
  `!force`. Removing the second dedup closes the loop where two passes owned
  the same decision and could drift.
  [`write_generated_files`](src/commands/schema/generate/write.rs).

- **`migration_timestamp_for` is documented as a seed, not the final
  timestamp.** The doc now states plainly that the value is positional (topo
  generation order) and therefore **not stable across regenerations** —
  adding or reordering an entity shifts every index — and that it only ever
  lands on disk on the very first generation, when no `migrations/` dir exists
  yet. The authoritative, disk-aware decision lives in
  `stabilize_migration_timestamps`, because a generator cannot see the disk.
  [`migration_timestamp_for`](src/generators/mod.rs).

### Removed

- `migration_identity_already_exists` and `migration_suffix` — the helpers that
  backed the write-phase dedup. Their tests were removed with them; the
  remaining `migration_base_name` / `migration_direction` / `build_migration_index`
  cover filename parsing and stabilization.

## [0.5.2] — 2026-07-23

The theme of this release is **the up/down pair stays unified**: a regeneration
can no longer split a migration's `.up.sql` and `.down.sql` across two
timestamps, and a hand-written migration sharing a name can no longer be
silently reused (or clobbered) by the generator.

### Changed

- **Timestamp stabilization now keys on a migration's base name — the identity
  shared by its up/down pair — and assigns the pair one shared timestamp.**
  Previously the stabilizer matched on the per-direction suffix, so when a
  migration's `.up.sql` existed on disk but its `.down.sql` did not (an
  asymmetric pair), a regenerated down landed at `max+1` while the up was
  reused at its existing timestamp — splitting one logical migration across two
  timestamps, which the migration runner then applied as two. The pair now
  always lands on a single timestamp: reused when the generator already owns it,
  fresh otherwise. [`stabilize_migration_timestamps`](src/commands/schema/generate/stabilize.rs).

### Fixed

- **A hand-written migration sharing a base name is never reused.** The
  stabilizer reused any on-disk timestamp whose logical name matched, regardless
  of authorship. A hand-written migration (no `-- Generated by metaphor-schema`
  marker) that happened to share a name with a generated entity would have its
  timestamp reused and the file overwritten in place, silently clobbering
  hand-written SQL. Only **generator-authored** migrations (marker present) are
  now reused for stabilization; a hand-written collision gets a fresh `max+1`
  timestamp and the hand-written file is left untouched for the cleanup pass to
  preserve.

### Internal

- Replaced the two separate directory scans
  (`existing_timestamp_for_suffix` + `max_migration_timestamp`) with a single
  `build_migration_index` pass that records both the maximum timestamp and the
  generator-authored base names in one walk. New helpers `migration_base_name`
  and `migration_direction` extract the pair identity and the `.up.sql` /
  `.down.sql` suffix. Behaviour is unchanged for symmetric, generator-owned
  pairs.

## [0.5.1] — 2026-07-23

The theme of this release is **stable migration filenames**: a regeneration no
longer renumbers existing migrations or races on colliding timestamps, and a
legacy class of duplicate-timestamp corruption is repaired deterministically.

### Added

- **Migration timestamp stabilization.** A new `stabilize` pass runs after
  generation and before the write/cleanup phase, normalizing every generated
  `migrations/<ts>_<suffix>.{up,down}.sql` filename against on-disk state:

  - A migration whose logical `_<suffix>` already exists on disk **keeps that
    on-disk timestamp** — it is overwritten in place at a stable identity, so a
    regen no longer shifts its position in the applied-migrations ordering.
  - A genuinely new migration gets a fresh timestamp **strictly greater** than
    every existing migration's, so it slots after them and never collides with
    an existing file or another new migration in the same run. Multiple new
    migrations are assigned successive timestamps in sorted order, making the
    assignment deterministic across runs (independent of `HashMap` iteration
    order).

  It runs under both plain `generate` and `--force`. Feeding already-stabilized
  names to the `--force` cleanup pass (which preserves any on-disk file whose
  name is in the generated set) means cleanup preserves existing identities and
  deletes only genuinely orphaned generated files. On first generation, when no
  `migrations/` dir exists yet, the generators' positional timestamps are left
  untouched. [`stabilize_migration_timestamps`](src/commands/schema/generate/stabilize.rs),
  [`migrations::existing_timestamp_for_suffix`](src/commands/schema/migrations.rs),
  [`migrations::max_migration_timestamp`](src/commands/schema/migrations.rs).

### Fixed

- **Duplicate-timestamp migration corruption is repaired deterministically.**
  The old positional-timestamp bug could leave the same logical migration under
  two different timestamps on disk. `existing_timestamp_for_suffix` now returns
  the **minimum** matching timestamp — independent of `read_dir` iteration order
  — so the stabilizer pins the migration to one stable identity, and the
  `--force` cleanup pass then removes the non-minimum duplicates as stale.

## [0.5.0] — 2026-07-17

The theme of this release is **fences that hold by default**: a company-scoped table
is fenced by Postgres RLS unless it signs an explicit opt-out, and a foreign key that
points at nothing now fails validation instead of surviving into generated code.

### Added

- **The `sql` target now generates the company Row-Level-Security fence from the
  schema (ADR-0008).** Every model carrying a `company_id` column that is not marked
  `@global` gets `ENABLE` + `FORCE ROW LEVEL SECURITY` and a `FOR ALL … USING … WITH
  CHECK` policy named `<table>_company_isolation`. The fence reads the request's
  company from `NULLIF(current_setting('app.company_id', true), '')::uuid`, which is
  fail-closed: an unset session var — or one a prior `set_config(.., true)` left as
  the empty string — collapses to `NULL`, so `company_id = NULL` yields **zero rows**
  rather than a `''::uuid` error. `FORCE` matters because a merely-`ENABLE`d policy is
  bypassed by the table owner; the app must therefore connect as a non-superuser role,
  while migrations and seeders keep running as the owner and are the deliberately
  unfenced system path. `WITH CHECK` gives write-side symmetry — a caller scoped to
  company A cannot INSERT a B-owned row. Models with no `company_id`, or one marked
  `@global` (reference data), emit no policy: silence means unfenced, and the opt-out
  is a signed attribute. [`sql`](src/generators/sql.rs).

- **`generate_split` emits a per-module `<ts>_enable_company_rls` migration as its
  last file.** Keeping the fence in its own additive migration that runs after every
  `CREATE TABLE` means it also works as a **retrofit** on a database whose tables
  already exist, and `ENABLE` + `DROP POLICY IF EXISTS` make it idempotent on re-run.
  A module with no company-scoped models emits no such file at all.
  [`sql`](src/generators/sql.rs).

- **`metaphor schema validate-workspace` — a cross-module foreign-key check.**
  Per-module validation cannot see other modules, so a
  `@foreign_key(corpus.Organization.id)` naming an entity that does not exist passed
  silently and reached generated code. The new command loads every module in
  `metaphor.yaml`, builds a module → entities registry keyed by the schema `module:`
  name (not the project name), and fails with a non-zero exit on every dangling
  reference. It covers both direct model fields and **shared-type fields** — the
  latter alone account for 34 of the 46 cross-module references in the workspace
  (the audit `Actors` FKs), so without them the check had a coverage hole wider than
  its coverage. A module that fails to parse is reported and skipped rather than
  hiding dangling FKs in the rest. [`validate_workspace`](src/commands/schema/validate_workspace.rs),
  [`cross_module_fk`](src/resolver/cross_module_fk.rs).

- **The `rust` target emits `EntityRepoMeta::company_field()` from the presence of the
  tenant column**, so a newly added entity is fenced by default and `@global` is the
  signed opt-out (ADR-0005). A regression test pins the polarity so a later refactor
  cannot quietly make the fence opt-in again. [`rust`](src/generators/rust.rs).

### Fixed

- **A company-scoped table added through the incremental (diff) migration path now
  ships with its RLS fence.** Only full regeneration emitted the policy, so a table
  created by `schema migration` — the path every incremental change actually takes —
  landed in production **unfenced**, readable across companies. The diff path now
  fences a newly created company-scoped table, and also fences an existing table the
  moment it *gains* a `company_id` column. Both paths draw their policy SQL from one
  shared `company_rls_sql()` source, so the full-regen and diff wordings cannot drift
  apart. The snapshot carries a `company_scoped` flag so `@global` is honoured here
  too. [`schema_diff`](src/migration/schema_diff.rs), [`sql`](src/generators/sql.rs).

- **`@foreign_key` targets parsed as `Ident` are now matched, not only `String`
  targets.** An unquoted dotted reference (`@foreign_key(User.id)` — i.e. how every
  real schema is written) parses as an `Ident`, and the FK-target check only looked at
  `String`, so the validation added for phantom references was a **silent no-op on
  every schema in the workspace**. [`validator`](src/resolver/validator.rs).

- **An intra-module `@foreign_key` whose target model does not exist is now a
  validation error**, so a phantom reference fails the build rather than reaching the
  generator. [`validator`](src/resolver/validator.rs).

## [0.4.8] — 2026-07-15

### Fixed

- **The generated `domain/mod.rs` now declares and re-exports `value_objects`
  only when the schema actually declares DDD value objects.** The declaration was
  gated on `models` being non-empty, but the `value-object` target writes
  `src/domain/value_objects/` only when `value_objects:` is non-empty — so any
  module with entities but no value objects got a `pub mod value_objects;` (plus
  `pub use value_objects::*;`) pointing at a directory that was never emitted, and
  the generated crate failed to compile with **E0583 (file not found for module)**.
  Both the declaration and the re-export are now gated on the same condition that
  writes the files. This is the same declared-but-never-emitted failure mode
  already documented in-place for `domain/permission.rs`.
  [`module`](src/generators/module.rs).

- **`to_pascal_case` now splits on `-` and ` ` as well as `_`, so hyphenated and
  spaced names become valid Rust identifiers.** A name like
  `serpa-posman-service` previously converted to `Serpa-posman-service` — only the
  first segment was capitalized and the hyphens survived into the output, which is
  not a legal identifier, so the generated code did not compile. It now yields
  `SerpaPosmanService`. Applied to the shared [`utils::to_pascal_case`](src/utils.rs)
  and to the per-generator copies in `app_state`, `config`, `export`,
  `handlers_module`, `mod`, `module`, and `routes_composer`, so every generator
  converts names identically. Existing `snake_case` inputs are unaffected.

## [0.4.7] — 2026-07-13

### Added

- **The `routes-composer` target now emits a read-only-by-default composer,
  `create_readonly_<module>_routes()`, as the guarded base.** The generic
  `create_stateless_routes` mounts full mutable CRUD on every entity backed by
  generic services with **no domain validation**, so a caller can bypass a
  hand-authored write service's invariants — the recurring gap the 2026-07-11
  hardening audit found hand-patched module after module (audit residual #2).
  The new composer mounts every entity **read-only**: a module with domain
  invariants mounts this instead of `create_stateless_routes` and merges its own
  validated-write endpoints onto it —
  `create_readonly_<module>_routes(m).merge(my_validated_writes)`. It carries a
  distinct name from any hand-authored `create_guarded_<name>_routes`, so both
  can coexist and layer. The composer imports the per-entity
  `create_<name>_read_routes` alongside the existing `create_<name>_routes`.
  [`routes_composer`](src/generators/routes_composer.rs).

- **The `sql` target now emits `NUMERIC(p, s)` from `@precision(p, s)` and a
  `CHECK (<col> >= 0)` column constraint from `@non_negative`, so the generated
  DDL enforces the bounds the schema declares.** Previously `@precision` was
  silently dropped and the column emitted as a bare, unbounded `NUMERIC`
  (unbounded scale, no enforced precision), and `@non_negative` was enforced only
  in hand-authored write services — every other writer (the generic 12-endpoint
  CRUD stack, a raw `INSERT`) could still write a negative value. Both were being
  hand-patched with a DB `CHECK`/typed `NUMERIC` module after module; emitting
  them from the schema closes every writer for every future module. `@precision`
  applies to any type that maps to `NUMERIC` (`decimal`, `money`); a lone
  precision arg emits `NUMERIC(p)`. The `@non_negative` CHECK also passes for
  `NULL`, so it is safe on optional fields. [`sql`](src/generators/sql.rs).

## [0.4.6] — 2026-07-02

### Changed

- **The generated module's unguarded full-CRUD mount is now named
  `all_crud_routes()`, and `routes()` is a `#[deprecated]` alias for it.**
  `routes()` reads like "the routes" but mounts all 12 generic CRUD endpoints per
  entity with **no domain validation** — a naive `.routes()` mount silently
  exposes unvalidated writes (soft-delete/patch/upsert/bulk), so a well-formed
  request can create invalid rows or soft-delete a referenced master out from
  under its dependents. The generator now emits `all_crud_routes()` as the
  explicit, self-documenting full/unguarded surface and keeps `routes()` as a
  `#[deprecated]` alias (still compiles, but nudges callers to compose a guarded
  router — read + validated writes — for production). The struct doc example now
  calls `all_crud_routes()`. [`module`](src/generators/module.rs).

### Fixed

- **The generated `Metadata` builder doc example is marked `ignore` and made
  self-contained.** It referenced an undeclared `user_id`, so the doctest failed
  to compile in the generated crate. The example now declares
  `let user_id = Uuid::new_v4();`, terminates the `.build();` statement, and is
  fenced ```ignore``` (it illustrates usage against the generated crate rather
  than being independently runnable). [`value_object`](src/generators/value_object.rs).

### Docs

- **New triage note: [Codegen Wiring Gaps](docs/codegen-module-wiring-gaps.md).**
  Documents generated-but-undeclared module trees (`handlers/`, `routes/`,
  `exports/`, and the `usecases/auth/bulk_operations/subscriptions` application
  layers) that fall out of the compile because `lib.rs` / `application/mod.rs`
  hard-code a fixed set of `pub mod` lines, plus the `subscriptions/registry.rs`
  incomplete-type-alias gap. Linked from the docs index. [`docs/README`](docs/README.md).

## [0.4.5] — 2026-07-01

### Added

- **The `integration-test` target now emits the `integration` module root and
  its support files, so the generated test crate compiles standalone.** The
  top-level `integration_tests.rs` does `mod integration;` and references
  `integration::{framework, helpers}`, but those files were never generated —
  every generated crate failed with `E0583` (file not found) plus unresolved
  `ApiTest` / `CommonUtils` types. The generator now writes
  `tests/integration/mod.rs`, `tests/integration/framework.rs` (the reqwest
  HTTP harness: `ApiTest`, `ApiResponse`, `TestResult`), and
  `tests/integration/helpers.rs` (`CommonUtils`).
  [`integration_test`](src/generators/integration_test.rs).

- **Required foreign-key parents are seeded before a child entity is created.**
  A new `TestDataGenerator::seed_dependencies` trait method (default: none) plus
  a `create_and_get_id` helper let a child entity's test POST a real parent row
  and inject its id into the payload, so create/update satisfy referential
  integrity. Only required, intra-module FKs are seeded — optional FKs,
  self-references, cross-module logical refs
  (`@exclude_from_foreign_key_check`), and out-of-module targets are skipped
  (no DB constraint to satisfy). [`integration_test`](src/generators/integration_test.rs).

- **Generated test crate carries `#![recursion_limit = "512"]`.** Entity
  test-data generators build large `json!{}` literals (one key per field) that
  exceed the default macro recursion limit (128) in this separate test crate.
  [`integration_test`](src/generators/integration_test.rs).

### Changed

- **`get_test_value_for_field` is now type-aware instead of name-guessing.** It
  emits a value from the field's declared `TypeRef`/`PrimitiveType` (unwrapping
  `Optional` when `@required` was set), so required fields get a value that
  actually deserializes and optional fields get `null` (always valid). Required
  enum fields emit a real variant (looked up from the schema's enums) instead of
  `null`, which previously 422'd. A few name-based niceties (`email`, `slug`,
  `url`, `code`) are kept for readability.
  [`integration_test`](src/generators/integration_test.rs).

- **`extract_id` reads the `{"data": {"id": …}}` response envelope.** Id
  extraction now looks under `data.id` first, falling back to a top-level `id`,
  matching the handler response shape.
  [`integration_test`](src/generators/integration_test.rs).

- **Batch soft-delete/restore steps are gated on soft-delete support.** The
  `run_all` flow only runs `test_bulk_delete` / `test_bulk_restore` /
  `test_restore_all` when the entity carries audit metadata (`deleted_at`).
  Entities without it (cascade children like `JournalLine`) hard-delete, which
  would 404 the subsequent cleanup. A new `CrudTestConfig.supports_soft_delete`
  flag drives the gate. [`integration_test`](src/generators/integration_test.rs).

## [0.4.4] — 2026-06-30

### Fixed

- **Generated module `lib.rs` / `mod.rs` no longer declares modules whose
  files are never emitted.** The module generator unconditionally wrote
  `pub mod permission;` (domain layer) and `pub mod middleware;` (application
  layer), but no generator emits `domain/permission.rs` or
  `application/middleware.rs` — the Permission target is unimplemented and no
  application-middleware generator exists — so every generated crate failed to
  compile with `E0583` (file not found for module). Both declarations are
  dropped; each will be re-added gated on the same condition that writes its
  file when the corresponding generator lands.
  [`module`](src/generators/module.rs).

### Changed

- **Generated `lib.rs` now carries a crate-level `#![allow(unused_imports)]`.**
  Each per-file generator emits a uniform import block and not every file uses
  every import, which produced widespread `unused_imports` warnings on freshly
  generated crates. The allow is applied crate-wide rather than teaching each
  generator to prune; real unused imports in hand-written `// <<< CUSTOM`
  blocks and `*_custom.rs` are still surfaced by clippy in review.
  [`module`](src/generators/module.rs).

## [0.4.3] — 2026-06-25

### Added

- **App-level `disabled_targets` in `metaphor.codegen.yaml` — skip Kotlin
  targets the consuming app hand-writes, across every module.** A mobile app
  that fully owns a target (e.g. `offline-repositories`, `sync`) can now opt out
  of generating it without touching the shared product schema or its read-only
  upstream module schemas. The Kotlin generator walks up from the resolved
  output (source root) to the nearest ancestor holding a `metaphor.codegen.yaml`,
  reads its `disabled_targets:` list, and removes those targets from the
  effective set — applied **after** `all` is expanded, so every module
  (including read-only transitive deps) honors the app's choice. Names are
  matched case-insensitively; unknown / non-Kotlin entries are ignored; a missing
  or unparseable file disables nothing. The skipped targets are echoed on each
  run. This complements the per-model `generators.disabled:` schema field: that
  gates one model for all consumers, while `disabled_targets` gates whole targets
  for one app across all models and modules.
  [`kotlin`](src/commands/kotlin.rs).

## [0.4.2] — 2026-06-24

### Changed

- **The `database` (per-entity SQLDelight `.sq`) target is no longer part of
  `all`.** Under the offline-first cache architecture, entities are persisted as
  JSON in a generic cache table (`CacheDao`), and the emitted `.sq` files land
  under `generated/sqldelight/` — which is not a SQLDelight source root — so they
  were never compiled. Dropping `database` from the default `all` set stops the
  generator from writing dead files on every run. The target is still available
  explicitly via `--target database`.
  [`config`](src/kotlin/config.rs).

## [0.4.1] — 2026-06-24

### Changed

- **Mapper generation now emits two files per entity, keeping each generated
  file under the 250-line size gate.** The DTO / FormData declarations
  (`<Entity>DTO`, the `<Entity>ListDTO` typealias, and `<Entity>FormData`) are
  split out of the mapper into a sibling `<Entity>DTO.kt` in the same
  `application/mappers/` package, so the mapper class in `<Entity>Mapper.kt`
  references them directly with no extra import. Wide entities that previously
  pushed the combined file over the limit now stay within it. `generate_mapper`
  returns the list of files it wrote (`Vec<PathBuf>`) instead of an
  `Option<PathBuf>`, and a new `mapper_dto` Handlebars template
  (`MAPPER_DTO_TEMPLATE`) backs the split.
  [`application`](src/kotlin/generators/application/mod.rs),
  [`templates`](src/kotlin/templates/mod.rs).
- **Compacted the navigation config and deep-link templates.** The `NavConfig`
  destinations, role-visibility companion, and `fromDeepLink` parser were
  condensed (one-line `data class` destinations, trimmed doc blocks) so the
  generated navigation files also stay under the size gate without changing
  behavior. [`templates`](src/kotlin/templates/mod.rs).

## [0.4.0] — 2026-06-24

### Changed

- **Generated Kotlin now lives under a module-first `<base>.generated`
  namespace, split from the hand-written framework.** Previously the generator
  emitted layer-first packages directly under the base
  (`com.bersihir.domain.sapiens`), interleaving generated files with
  hand-written ones. Generation now writes everything under a single
  generator-owned subtree — `<base>.generated.<module>.<layer>` (e.g.
  `com.bersihir.generated.sapiens.domain.entity`) — physically
  `kotlin/<base-path>/generated/…`. The constructor normalizes the package to
  exactly one trailing `.generated` segment (an already-suffixed value is
  accepted and not doubled), and a `metaphor.codegen.yaml` ownership manifest
  (`generated: ["**"]`) is dropped at the tree root so it's unmistakable that
  the whole subtree is overwritten on every regen. Hand-written code lives
  *outside* the tree (sibling packages like `<base>.core`,
  `<base>.infrastructure.di`) and customizes generated code via extension
  functions / subclasses / wrapper DTOs. A new `{{framework base_package}}`
  Handlebars helper (and `MobileGenerator::framework_package`) strips the
  trailing `.generated` so generated files still import the framework base
  classes (`core.*`, `OfflineFirstRepository`, `domain.types.*`, pagination
  contracts) from the true base package.
  [`mod`](src/kotlin/generators/mod.rs), [`templates`](src/kotlin/templates/mod.rs).
- **Module-first enum-import extraction.** With the namespace flipped to
  module-first, the entity generator derived the wrong module for enum imports
  (it took the second-to-last package segment, which is now the layer). It now
  strips the base prefix and takes the *first* segment after it, so an entity's
  `import <base>.generated.<module>.domain.enums.<Enum>` resolves to the
  entity's own module. [`entity`](src/kotlin/generators/domain/entity.rs).

### Added

- **Per-module `Metadata` typealias is now generated, making the tree
  self-contained.** Entities and mappers reference a `metadata: Metadata` audit
  field imported from `<base>.generated.<module>.domain.enums.Metadata`, but the
  typealias was never emitted (it isn't a schema enum), so the generated tree
  didn't compile on its own. The enums generator now emits one
  `Metadata.kt` per module (`typealias Metadata = Map<String, JsonElement?>`)
  into the module's enums package. [`enums`](src/kotlin/generators/domain/enums.rs).

### Fixed

- **Pagination meta now serializes as camelCase, matching the backend.** The
  generated `PaginatedApiResponse` / `PaginationMeta` carried
  `@SerialName("total_pages")` / `@SerialName("has_next")` / `@SerialName(
  "has_prev")`, expecting snake_case keys — but the backend serializes the whole
  response in camelCase (`totalPages`, `hasNext`, `hasPrev`). The `@SerialName`
  annotations (and the now-unused `kotlinx.serialization.SerialName` import) are
  dropped so the Kotlin property names match the wire keys directly; the
  generated API-client test fixtures were updated to camelCase to match.
  [`templates`](src/kotlin/templates/mod.rs).
- **Pagination types are no longer generated — they are framework contracts.**
  The generator emitted `PaginatedResult` / `PaginatedApiResponse` /
  `BackendPaginatedResponse` / `PaginationMeta` into each app's
  `infrastructure/pagination/`, guarded by a process-global `AtomicBool` so it
  only ran once per build. These types are consumed by the hand-written base
  `BaseCrudApiClient` / `OfflineFirstRepository`, so generating a second copy
  under `<base>.generated` split the type identity. The generator now stops
  emitting them entirely; repository, API-client, and offline-repository
  templates import them from the framework package via `{{framework
  base_package}}.infrastructure.pagination.…`.
  [`repository`](src/kotlin/generators/domain/repository.rs),
  [`templates`](src/kotlin/templates/mod.rs).

## [0.3.1] — 2026-06-21

### Fixed

- **Event-store generator now schema-qualifies its tables.** The repository,
  seeder, and migration generators already emit `schema.table` for modules that
  isolate their tables in a dedicated Postgres schema, but the event-store
  generator still emitted bare names: the `domain_events` / `aggregate_snapshots`
  table-name defaults and the hard-coded `projector_positions` references. When
  the module's schema isn't on the connection's `search_path`, generated event
  sourcing code failed with `relation "..." does not exist`. The generator now
  derives the module schema from the resolved models and prefixes all three, with
  bare names preserved for modules targeting `public`.

## [0.2.27] — 2026-06-20

### Added

- **`schema openapi-collect` — vendor composed modules' OpenAPI specs into a
  consumer app.** A consumer (typically a `backend-service`) composes several
  modules' routers but serves a single Swagger UI. Each module generates its own
  `schema/openapi/openapi.yaml`; this command copies them into the app so they
  can be embedded with `include_str!` and offered as additional Swagger specs. A
  copy (not a reference) is required because the service's build context is
  usually just the app directory — sibling `modules/` aren't reachable at build
  time.
  - Driven by an `openapi_vendor` section in the app's `metaphor.codegen.yaml`:
    `dest` (destination dir relative to the app root) and an optional `modules`
    list (defaults to the app's `depends_on` from `metaphor.yaml`).
  - Each spec lands at `<dest>/<short>.openapi.yaml`, where `<short>` strips any
    `backbone-` prefix (`backbone-sapiens` → `sapiens.openapi.yaml`). Modules
    missing a generated spec are skipped with a warning.
  - Run from the app directory (or pass the app name); rebuild the app afterward
    to embed the refreshed specs.

## [0.2.26] — 2026-06-20

### Fixed

- **Seeders ignored per-model schema, so seeds targeted the wrong table under a
  scoped module.** The seeder generator emitted bare `INSERT` / `SELECT` /
  `DELETE` against the table name, which resolved to `public` instead of the
  model's declared schema. Seed statements are now schema-qualified, matching the
  migration and repository generators. Unscoped models are unchanged.

## [0.2.25] — 2026-06-20

### Added

- **Per-module Postgres schema scoping.** Models can now declare a Postgres
  `schema:` so a module's tables live in their own namespace (`sapiens.*`,
  `bucket.*`) instead of a flat `public`, removing cross-module table-name
  collisions. Resolution order (most specific wins): per-model `schema:` →
  file-level `schema:` (top of a `*.model.yaml`) → module-level `schema:`
  (`index.model.yaml`) → none (= `public`, unchanged). An explicit empty string
  (`schema: ""`) pins a model to `public`, overriding any inherited default —
  used to keep shared kernel tables (`users`, RBAC) in `public` while the rest
  of the module is scoped.
  - `Model` gained `schema`, `qualified_table_name()`, and
    `audit_function_name()`.
  - The SQL generator emits `CREATE SCHEMA IF NOT EXISTS`, schema-qualified
    `CREATE TABLE` / index `ON` / audit-trigger `ON` / `ALTER TABLE` / down
    `DROP TABLE`, and qualifies the audit trigger function into the table's
    schema. Index and trigger *names* stay bare (Postgres scopes them to the
    table's schema automatically). Same-module FK `REFERENCES` targets are
    schema-qualified; cross-module references stay bare and resolve via the
    search path.
  - Repository `TABLE_NAME` is schema-qualified (`backbone_orm` interpolates it
    raw into `FROM`, so `schema.table` resolves directly).
  - Requires the consumer connection pool's `search_path` to include the module
    schema (`search_path = <module>, public`) for hand-written raw SQL.

### Fixed

- **The standalone audit-triggers generator ignored per-model schema, so its
  migration disagreed with the inline `CREATE TABLE` triggers.**
  `AuditTriggersGenerator` (the `audit-triggers` target, which emits a separate
  "add triggers to already-migrated tables" migration) still produced bare
  `CREATE FUNCTION <table>_audit_timestamp()` and `CREATE TRIGGER … ON <table>`.
  For a schema-scoped model that function name collided across schemas in
  `public`, and the `ON <table>` clause wouldn't resolve under the migration-time
  `public` search path. It now emits the schema-qualified function
  (`<schema>.<table>_audit_timestamp()`) and qualified `ON` targets while keeping
  trigger names bare, matching `SqlGenerator::generate_audit_triggers`. Unscoped
  models are unchanged.

### Internal

- Centralized the file/module schema-default fill into
  `Model::apply_schema_default`, replacing four hand-rolled `if schema.is_none()`
  copies across the parser (`converters.rs`, `parser/mod.rs`) and module loader.
- Collapsed the duplicated FK target resolver into a single
  `resolve_relation_target_table(…, qualify)` shared by the bare
  (`get_relation_target_table`) and qualified variants, so only the `Custom` arm
  differs.

### Known limitations

- Many-to-many join tables are not schema-scoped (tracked in the proposal).
- The migration-diff snapshot is single-schema (keyed by the bare table name);
  regenerate clean rather than diffing for schema-scoped modules.
- The legacy `.model.schema` format does not inherit the module-level `schema:`.
- Schema identifiers are interpolated without quoting/validation — use plain
  snake_case names.

## [0.2.24] — 2026-06-19

### Fixed

- **Cross-module foreign keys were schema-qualified with the module name
  (`REFERENCES sapiens.users`), so the constraint failed to create.** A relation
  whose target lives in another module (e.g. `@foreign_key(sapiens.User.id)`)
  emitted `REFERENCES <module>.<table>`, treating the module name as a Postgres
  schema. Modules are composed into a single schema (`public`), so that
  reference points at a schema that doesn't exist — and because migration
  runners typically don't stop on error, the `ALTER TABLE … ADD CONSTRAINT …`
  failed silently and the foreign key was never created. The SQL generator now
  emits the bare, conventionally-derived table name (`REFERENCES users`) for
  cross-module references, so the reference resolves via the search path.

## [0.2.23] — 2026-06-15

### Fixed

- **Single-entity API client methods returned the raw `{ success, data }`
  envelope instead of the bare entity, so detail/edit forms bound to envelope
  keys instead of real fields.** List endpoints were already unwrapped via
  `toPaginated`, but `getById`, `create`, `update`, `patch`, `upsert`,
  `getDeletedById`, and `restore` passed the response straight through `handle<T>`,
  leaking the server's `{ success, data }` wrapper. Added a `handleEntity<T>`
  helper to the shared runtime that unwraps the `{ success, data }` envelope
  (the list shape minus pagination), throwing `CrudApiError` when `success` is
  false, and tolerating an already-bare entity for forward-compat. All
  single-entity `BaseCrudApiClient` / `SoftDeleteCrudApiClient` methods now route
  through it, so callers receive the entity directly.

## [0.2.22] — 2026-06-08

### Fixed

- **OpenAPI generator emitted model schemas in the wrong place, leaving every
  `#/components/schemas/{Model}` $ref dangling.** `generate_spec` opened
  `components.schemas`, then called `write_common_schemas` (which closes
  `schemas:` and opens sibling `parameters:`/`responses:`/`requestBodies:`),
  and only *then* wrote the per-model schemas — so `Account`, `CreateAccountRequest`,
  `{Model}List`, etc. nested under `requestBodies` instead of `schemas`. Swagger UI
  reported "Could not resolve reference" for every entity. Fixed by writing the
  model schemas BEFORE the common sections, so all schema definitions sit under
  `components.schemas`. The generated spec now resolves with zero dangling refs.

## [0.2.21] — 2026-06-08

### Changed

- **Generated request DTOs now accept snake_case input in addition to the
  canonical camelCase wire name.** `Create`/`Update`/`Patch{Entity}Dto` keep
  `#[serde(rename_all = "camelCase")]` (so `providerId` stays the documented
  format) but each multi-word field also gets `#[serde(alias = "<snake_name>")]`,
  letting clients send `provider_id` or `providerId` interchangeably. Response
  DTOs are unchanged (output stays camelCase), so this is non-breaking. The alias
  is emitted only when the snake and camel forms differ (multi-word fields).

## [0.2.20] — 2026-06-07

### Changed

- **CUSTOM-block preservation now applies to every webapp writer, not just the
  TS schema files.** 0.2.19 preserved `// <<< CUSTOM … // END CUSTOM` blocks only
  in the `{Entity}.schema.ts` path; every other generated file still went through
  a plain `fs::write` and lost any hand-authored block content on regen. A new
  drop-in `preserve_and_write` helper wraps `preserve_custom_blocks` + `fs::write`,
  and every webgen writer (domain, application, infrastructure, presentation,
  contracts) now calls it in place of `fs::write`. Behaviour is unchanged for
  files that contain no CUSTOM markers — they are written through verbatim — so
  this is a safe, uniform substitution rather than a per-file opt-in.
  [`preserve_and_write`](src/webgen/custom_blocks.rs).

## [0.2.19] — 2026-06-07

### Added

- **`// <<< CUSTOM … // END CUSTOM` blocks are preserved across webapp regen.**
  The webapp generators emit these markers but write each file fresh, so any
  hand-authored content inside a block (e.g. a `listSchema` added to a generated
  `{Entity}.schema.ts`) was previously lost on the next `schema generate:webapp`.
  A new `preserve_custom_blocks` merge keeps the **generator's marker placement**
  and only substitutes each block's body, matched by its open-marker header line.
  This differs from the Rust `mod.rs` merge — which re-anchors single-line markers
  and would misfire on nested brace structures — and is correct for the TS schema
  files, where the block sits at a fixed, generator-controlled spot. A missing
  file or a file with no CUSTOM blocks passes through unchanged.
  [`custom_blocks`](src/webgen/custom_blocks.rs),
  [`entity_schema`](src/webgen/generators/domain/entity_schema.rs).

## [0.2.18] — 2026-06-07

### Added

- **`EntityRepoMeta::relations()` emitted from to-one relations.** Each `@one`
  relation that carries a `@foreign_key` and points at another model in the
  schema is collected into a generated `relations()` override returning
  `&[(relation_name, target_table, local_fk)]`. The relation name and local FK
  are emitted as camelCase response keys; the target table comes from the target
  model's collection name. This gives handlers the metadata to expand sibling
  records via `?include=`. The override is only emitted when the model actually
  declares includable to-one relations. The relation's `@foreign_key` is read
  locally (accepting both `String` and `Ident` argument spellings) so a bare FK
  name resolves here without widening the shared `Relation::foreign_key()` — which
  would change FK-constraint emission in migration generation.
  [`rust`](src/generators/rust.rs).

## [0.2.17] — 2026-06-06

### Added

- **Field-level security attributes `@private` and `@owner`.** A field tagged
  `@private` is collected into a generated `EntityRepoMeta::private_fields()`
  override, and a field tagged `@owner` becomes the `EntityRepoMeta::owner_field()`
  override. Both are emitted as camelCase response keys so they line up with the
  serialized body that backbone-core's `apply_field_security` prunes for
  non-owner/non-root callers. The overrides are only emitted when the model
  actually declares such fields (`private_fields()` when at least one `@private`
  field exists, `owner_field()` when an `@owner` column exists).
  [`rust`](src/generators/rust.rs).

## [0.2.16] — 2026-06-06

### Changed

- **Nullable response fields now serialize as explicit `null` by default.**
  Previously every optional field on a generated DTO/entity response carried
  `#[serde(skip_serializing_if = "Option::is_none")]`, so `None` values were
  omitted from the JSON body entirely. The default is now reversed: nullable
  fields serialize as present-with-`null`, giving typed clients a stable
  response shape. Opt back into omission per field with the new `@omit_if_none`
  attribute, for cases where absence is semantically meaningful. Applies to both
  the response DTO generator and the entity serializer.
  [`dto`](src/generators/dto.rs), [`rust`](src/generators/rust.rs).

## [0.2.15] — 2026-06-05

### Changed

- **Webgen hook parser now accepts both hook authoring forms.** `parse_content`
  tries the rich map-based form (`RawHookSchema`) first, and on failure falls
  back to the canonical `parse_hook_yaml_flexible` parser — which also accepts
  the list/sequence authoring form (`YamlHookSchema`). The canonical schema is
  converted into webgen's `HookSchema` via two new helpers (`from_canonical`,
  with `convert_canonical_state_machine` / `convert_canonical_permission`), and
  the existing map-based path is factored into `build_from_raw`. This keeps
  webgen aligned with the backend codegen: both now accept the same hook grammar,
  so any authored `*.hook.yaml` parses in every generator regardless of which
  spelling (map or list) it uses.
  [`hook`](src/webgen/parser/hook.rs).

## [0.2.14] — 2026-06-05

### Changed

- **Webgen trigger actions accept both the bare-string and struct spellings.**
  Entries under a trigger's `actions:` list were previously required to be plain
  strings (`- send_email(...)`); they now also deserialize from the struct form
  (`- action: foo` / `- type: foo`, optionally with `params`), matching how
  actions are authored elsewhere in `*.hook.yaml`. The raw form is an untagged
  `Simple | Detailed` enum (`RawTriggerAction`), and `name()` yields the action
  name regardless of which spelling was used. Extra keys are ignored by webgen
  but preserved in the schema source.
  [`state_machine`](src/webgen/ast/state_machine.rs),
  [`hook`](src/webgen/parser/hook.rs).

## [0.2.13] — 2026-06-05

### Changed

- **Webgen hook parser now mirrors the canonical permission/validation
  grammar.** The `*.hook.yaml` parser was carrying a narrower shape than the
  rest of the schema toolchain; it now accepts the same fields the canonical
  `YamlPermissionAction` grammar exposes:
  - **Permission rules (`allow:` / `deny:`).** Each entry may be either a bare
    action string (`- all`, `- read`) or a full struct with `if` (condition),
    `only` (restrict to these fields), and `except` (all fields except these).
    `PermissionRule` gains `only` and `except`; the raw form is now an untagged
    `Simple | Full` enum so both spellings deserialize.
    [`state_machine`](src/webgen/ast/state_machine.rs).
  - **Validation rules (`rules:`).** `code` is now optional and a new optional
    `severity` (`error`, `warning`) field is parsed — warnings commonly omit a
    code. The parser also keys each rule by its map name instead of dropping it,
    so `ValidationRule.name` is populated.
    [`hook`](src/webgen/parser/hook.rs).

### Fixed

- Validation rules parsed from `*.hook.yaml` no longer lose their name (the
  map key is now carried through to `ValidationRule.name`).

## [0.2.12] — 2026-06-04

### Added

- **Atomic batch mutations across every generated API surface.** Beyond the
  existing `bulkCreate`/`upsert`, the CRUD stack now emits a full set of
  id-based batch operations that run in a single atomic transaction:
  - `bulkDelete(ids)` — soft-delete many by id (`POST /delete/bulk`).
  - `bulkUpdate(items)` — full-update many, one `{ id } & Update` payload per
    item (`PUT /bulk`).
  - `bulkPatch(body)` — partial-update many, either a shared `{ ids, patch }`
    or per-id `{ items: [{ id, patch }] }` (`PATCH /bulk`).

  For soft-deletable entities the trash surface also gains:
  - `bulkRestore(ids)` — restore many by id (`POST /restore/bulk`).
  - `restoreAll()` — restore every soft-deleted row (`POST /restore/all`).
  - `bulkPermanentDelete(ids)` — purge many from trash by id
    (`DELETE /trash/bulk`).

  Operations that return affected rows resolve to a `BulkResult<T>` envelope
  (`items`, `total`, `failed`, `errors`); count-only operations return a small
  count object (`soft_deleted` / `restored` / `permanently_deleted`).

  Generated through every layer:
  - **Web (TS).** Wired through every layer, matching the 0.2.9
    bulk-create/upsert pattern. New `bulkDelete`/`bulkUpdate`/`bulkPatch` on
    `CrudService` and `BaseCrudApiClient`, with `bulkRestore`/`restoreAll`/
    `bulkPermanentDelete` on the soft-delete variants, plus the exported
    `BulkResult<T>` envelope. The `makeCrudUseCases`, `makeSoftDeleteUseCases`,
    and `makeCrudAppService` factories expose the same operations (with
    `BULK_DELETE_*` / `BULK_UPDATE_*` / `BULK_PATCH_*` / `BULK_RESTORE_*` /
    `RESTORE_ALL_*` / `BULK_PERMANENT_DELETE_*` error codes), and each entity
    now exports `bulkDelete{Entity}UseCase`, `bulkUpdate{Entity}UseCase`,
    `bulkPatch{Entity}UseCase` (and, for soft-delete entities,
    `bulkRestore{Entity}UseCase`, `restoreAll{Entity}UseCase`,
    `bulkPermanentDelete{Entity}UseCase`).
    [`shared_runtime`](src/webgen/generators/shared_runtime.rs),
    [`usecase`](src/webgen/generators/application/usecase.rs).
  - **OpenAPI.** `PUT`/`PATCH` on the collection plus `/delete/bulk`,
    `/restore/bulk`, `/restore/all`, `/trash/bulk` paths, a shared `BatchIds`
    request body, and a `{Model}BulkResult` schema; module-index `$ref`s wired
    for each batch path. [`openapi`](src/generators/openapi.rs).
  - **gRPC.** `BulkDelete`/`BulkRestore`/`RestoreAll`/`BulkPermanentDelete`/
    `BulkUpdate`/`BulkPatch` RPCs with shared `Bulk{Model}Response` and
    `BulkMutate{Model}Response` messages. [`grpc`](src/generators/grpc.rs).
  - **GraphQL.** `{module}_bulk_delete_*`, `{module}_bulk_restore_*`,
    `{module}_restore_all_*`, and `{module}_bulk_permanent_delete_*`
    mutations. [`graphql`](src/generators/graphql.rs).
  - **Kotlin.** `bulkDelete`/`bulkRestore`/`restoreAll`/`bulkPermanentDelete`
    on the repository interface and the offline repository (online-only; the
    cache is fully invalidated on success). [`templates`](src/kotlin/templates/mod.rs).
  - **Integration tests.** `test_bulk_delete`/`test_bulk_restore`/
    `test_restore_all` exercised against created entities in `run_all`.
    [`integration_test`](src/generators/integration_test.rs).

## [0.2.11] — 2026-06-04

### Fixed

- **List query params now alias camelCase keys to snake_case on the wire.** The
  generated TS API stays idiomatic camelCase (`sortBy`, `sortOrder`), but the
  backend list endpoints parse snake_case query params and treat any
  unrecognized key as a column filter — so a raw `sortOrder` landed in the
  filter map and produced `column "sortorder" does not exist`.
  [`buildQuery()`](src/webgen/generators/shared_runtime.rs) now maps
  `sortBy → sort_by` and `sortOrder → sort_order` via a `QUERY_KEY_ALIASES`
  table before appending; all other keys pass through unchanged.

## [0.2.10] — 2026-06-02

### Added

- **API-root mounting for the product module.** The generated REST clients now
  distinguish the app's *primary* (product) module from its dependency
  (backbone) modules. The primary module's collections mount at the API root —
  `/api/v1/{collection}` with no module segment — while backbone modules keep
  mounting under `/api/v1/{module}/{collection}`. In workspace "app" mode this
  is resolved automatically (the primary module is flagged as the API root);
  the single-module command keeps the module-segmented layout. Exposed on
  [`Config`](src/webgen/config.rs) as the `api_root` field and the
  `with_api_root(bool)` builder, and consumed by
  [`BaseCrudApiClient.basePath()`](src/webgen/generators/shared_runtime.rs) and
  the per-entity [`api_client`](src/webgen/generators/infrastructure/api_client.rs)
  generator (an empty `module` collapses the segment).

### Changed

- **`BaseCrudApiClient.basePath()` now builds `/api/v1` explicitly.** The base
  path is composed as `${API_BASE_URL}/api/${API_VERSION}{segment}/{collection}`,
  where `{segment}` is empty for the API-root (product) module and `/{module}`
  for backbone modules.

## [0.2.9] — 2026-06-02

### Added

- **Bulk-create and upsert across the whole CRUD stack.** The shared runtime now
  carries `bulkCreate(inputs)` (POST `/bulk`) and `upsert(input)` (POST `/upsert`)
  through every layer: `CrudService`/`CrudRepository` ports, `BaseCrudApiClient`,
  `BaseRepositoryImpl`, the `crudUseCases` factory (`BULK_CREATE_*` / `UPSERT_*`
  error codes), and `crudAppService`. Each entity now also exports
  `bulkCreate{Entity}UseCase` and `upsert{Entity}UseCase`. `createMany` is now
  implemented on top of `bulkCreate` (one round-trip instead of N parallel
  `create` calls). See
  [`shared_runtime`](src/webgen/generators/shared_runtime.rs) and
  [`usecase`](src/webgen/generators/application/usecase.rs).
- **Soft-delete auto-detection by Backbone convention.** Beyond an explicit
  `soft_delete: true`, an entity is now treated as soft-deletable when it carries
  an audit `metadata` field or a `deleted_at` field — matching the Backbone
  backend which exposes the trash endpoints (`listDeleted` / `restore` /
  `emptyTrash`) for those entities. See
  [`ModelParser`](src/webgen/parser/model.rs).

### Changed

- **Soft-delete use cases now mirror the backend trash surface.** The
  `makeSoftDeleteUseCases` factory drops the redundant `softDelete` (a soft
  delete is just the normal `delete`) and now emits `listDeleted`, `restore`,
  `emptyTrash`, and `permanentDelete`. Each entity exports
  `list{Entity}DeletedUseCase`, `restore{Entity}UseCase`,
  `emptyTrash{Entity}UseCase`, and `permanentDelete{Entity}UseCase`.
- **`emptyTrash` endpoint moved from `DELETE /trash` to `DELETE /empty`** to
  match the Backbone REST contract.

## [0.2.8] — 2026-06-02

### Added

- **Shared, framework-free CRUD runtime emitted once into `shared/`.** A new
  [`shared_runtime`](src/webgen/generators/shared_runtime.rs) module emits a set
  of generic bases — an injectable HTTP transport (`shared/http`), pagination
  types (`shared/types`), and the generic CRUD building blocks under
  `shared/crud/` (`CrudService`, `CrudRepository`, `BaseCrudApiClient`,
  `BaseRepositoryImpl`, `crudUseCases`, `crudAppService`) plus `shared/entity`
  helpers. The whole tree is pure TypeScript (no `zod`/React/framework imports),
  so the contracts purity guard still holds. The HTTP transport defaults to the
  global `fetch` and can be swapped once at startup via `setHttpRequest(...)`
  (e.g. to route through `ky` for shared auth/refresh). Emitted by the
  `ContractsGenerator` into `<output>/shared/`.

### Changed

- **Generated per-entity files are now thin wrappers over the shared runtime.**
  Domain entities/repositories/services, infrastructure API clients and
  repository impls, and application use-cases/app-services now extend or call the
  generic `shared/crud/` bases instead of repeating ~300 lines of identical CRUD
  per entity. Net effect across the generators: ~1700 lines of duplicated
  boilerplate removed in favor of the shared bases, with no change to the
  generated public surface.

## [0.2.7] — 2026-06-02

### Added

- **New `contracts` target — a pure, framework-free domain "genotype".** A
  deliberately slim subset of `domain` that emits *only* the framework-agnostic
  contracts every target shares: entity types, Zod schemas + inferred DTOs
  (Create/Update/Patch), enums, and repository **ports** — pure TypeScript whose
  sole external import is `zod`. No React Query hooks, MUI/Mantine forms, pages,
  use cases, or repository implementations. It is **opt-in only** (never included
  by `--target all`, to avoid colliding with the framework-coupled `domain`
  output) and is requested via `--target contracts` (aliases: `pure`,
  `genotype`). Intended for webapps that hand-write their own runtime *phenotype*
  (e.g. Mantine + TanStack Query) on top of the generated port. New
  [`ContractsGenerator`](src/webgen/generators/contracts/mod.rs) and
  `Target::Contracts` variant; wired through `Generator::generate_contracts_layer`.
- **Workspace "app" mode for `generate:webapp`.** Mirroring the kotlin/mobile
  generator, passing an **app name** to `--output` (a single path segment that
  resolves to a workspace app, or `apps/<name>/`) now resolves the app's
  `src/generated/` dir and the module set from `metaphor.yaml` (the primary
  module + its transitive `depends_on` / `external_imports`), then fans out —
  one command regenerates everything for an app, no per-app script. The primary
  module is auto-detected from the CWD project when omitted. Modules referenced
  as deps but absent from the workspace are skipped with a warning. See
  [`Workspace::webapp_output_for_app`](src/commands/workspace.rs) and
  [`webapp::run`](src/commands/webapp.rs).
- **`--schema-dir` flag** — point the generator at an explicit schema root
  (containing `models/`, `hooks/`) instead of the default
  `libs/modules/<module>/schema`, letting the logical module name stay clean
  (e.g. `bersihir`) while the schema lives elsewhere (e.g.
  `apps/bersihir-service/schema`). Backed by `Config::schema_dir_override` /
  `Config::with_schema_dir`.
- **`--import-alias` flag** (default `@/generated`) — the import root alias
  generated application/infrastructure code uses to reference the generated tree.
  Backed by `Config::import_root` / `Config::with_import_root`.
- **`--with-grpc` flag** (off by default) — also emit gRPC clients
  (nice-grpc-web); the REST API client is always generated. Backed by
  `Config::enable_grpc` / `Config::with_grpc`.

### Changed

- **`generate:webapp` default `--target` is now
  `contracts,application,infrastructure`** (the framework-free Clean Architecture
  stack) instead of `all`. The legacy MUI/hooks output (`domain`, `hooks`,
  `forms`, `pages`, `types`, `all`) is now opt-in.
- **`<MODULE>` is now optional** on `generate:webapp` — in workspace "app" mode
  it is auto-detected from the current project dir and fanned out across module
  deps.

## [0.2.6] — 2026-06-01

### Fixed

- **Kotlin mappers no longer emit a crash-prone `!!` for required-but-
  optional-on-form fields.** When a field is required by the entity
  (`!is_nullable`) but nullable on the generated `FormData`
  (`form_is_nullable`) — most commonly a required enum, whose form default is
  `null` — `toEntity` previously asserted it with a raw `formData.field!!`,
  which throws an **uncaught** `NullPointerException` and crashes the app when
  the user submits a partially-filled form. The mapper now emits
  `formData.field.required("field")`, a catchable, message-bearing validation
  helper the UI can surface. The `import {base}.core.mapper.required` is added
  only when at least one field needs it (gated by a new `needs_required` flag).
  See [`kotlin/generators/application/mod.rs`](src/kotlin/generators/application/mod.rs)
  and [`kotlin/templates/mod.rs`](src/kotlin/templates/mod.rs).

## [0.2.5] — 2026-06-01

### Fixed

- **Generated `lib.rs` now raises the macro recursion limit
  (RUST-GEN-001).** `generate_lib_rs` emits a crate-level
  `#![recursion_limit = "1024"]` inner attribute (mirroring the
  user-owned `main.rs`) immediately after the header doc-comments. Deeply
  nested `serde_json::json!{}` literals in generated domain policies
  exceed Rust's default limit of 128 when the crate is compiled as a
  **library** — which is what integration tests in `tests/**` link — so
  `cargo build` / `cargo check --bin` passed while `cargo test
  --test …` failed with *"recursion limit reached while expanding
  `$crate::json_internal!`"*. See
  [`module.rs::generate_lib_rs`](src/generators/module.rs).
- **`to_snake_case` keeps mixed-case acronyms intact.** `"OAuthProvider"`
  now converts to `oauth_provider` instead of `o_auth_provider`. `OAuth`
  is structurally identical to a CamelCase word (upper, upper, lower…),
  so it cannot be split correctly by casing rules alone; it is normalized
  via a small known-acronym table before conversion. Other acronyms
  (`MFADevice` → `mfa_device`, `HTTPRequest` → `http_request`, etc.) are
  unchanged. See [`webgen/parser/proto.rs`](src/webgen/parser/proto.rs).
- **Single-quoted attribute argument strings are unquoted.** The webapp
  model parser only treated double quotes as string delimiters, so
  `@default('value')` parsed to `'value'` (quotes retained). Both single-
  and double-quoted strings are now recognized, with the opening quote
  tracked so the matching closer ends the string. See
  [`webgen/parser/model.rs`](src/webgen/parser/model.rs).
- **Kotlin android `namespace` base-package detection covers more module
  suffixes.** `parse_android_namespace` previously stripped only
  `.shared` / `.android`, so `namespace = "com.example.mobile"` resolved
  to `com.example.mobile` instead of the base `com.example`. The
  recognized module/platform suffixes now also include `.mobile`, `.ios`,
  `.desktop`, `.web`, `.jvm`, `.js`, `.native`, and `.common`. See
  [`kotlin/package_detector.rs`](src/kotlin/package_detector.rs).

### Internal

- Refreshed generator unit/integration tests that had drifted from the
  current code-gen output (BackboneCrudHandler wiring, `GenericCrudRepository`
  newtype + `impl_crud_repository!` macro, trigger/registry type aliases,
  `from_state` state-machine construction, model-driven domain-policy and
  auth generators) and fixed the `resolve_package` doctest import. No
  change to generated output.

## [0.2.4] — 2026-05-25

### Fixed

- **Generator marker now lands in the first lines of enum-prelude
  migrations.** The `create_<table>_table.up.sql` template was emitting
  the `DO $$ … CREATE TYPE …` enum prelude *before* the
  `-- Generated by metaphor-schema` header. For tables with several
  enum-typed columns, the marker drifted past line 10 — outside the
  scan window used by [`is_generator_authored_migration`](src/commands/schema/migrations.rs#L32)
  — so the `migration_cleanup` sweep saw the file as hand-written and
  refused to delete its renamed predecessor on `generate -f`. The
  header is now written up front (above the enum prelude) and the
  duplicate header emitted by `generate_table` is stripped, keeping
  the marker reliably within the first three lines regardless of how
  many enums the model declares.

## [0.2.3] — 2026-05-25

### Added

- **`metaphor schema doctor`.** New read-only subcommand that scans every
  `.rs` file under the consumer root for references to handler-route
  symbols (`create_<name>_routes`, `create_<name>_read_routes`,
  `create_protected_<name>_routes`, …) that the generator won't emit
  because the model opted out via `config.generators.disabled: [handler,
  …]`. Findings are tagged `user-owned` (the caller must edit) vs
  `generator-managed` (next `generate -f` will heal). Exits non-zero on
  drift so it slots into CI. See
  [docs/cli-reference.md § `metaphor schema doctor`](docs/cli-reference.md#metaphor-schema-doctor).
- **Model-level `description:` field.** Optional free-form string on
  every model. Informational only — ignored by all generators today,
  but reserved so schemas can carry intent without tripping the new
  strict parser.

### Changed

- **Strict model parsing (`deny_unknown_fields`).** `YamlModel` and the
  per-model `config:` block now reject unknown keys at parse time. The
  common foot-gun this catches: writing `disabled: [handler]` at the
  top level of a model when it belongs under `config.generators.disabled`.
  Previously the misplaced key was silently dropped and only surfaced
  later as "why isn't per-model gating working?". Now the parse fails
  with `unknown field 'disabled', expected one of …` pointing at the
  offending model.
- **Parse errors expose the full anyhow chain.** Module loader now
  formats schema-file errors with `{:#}` so serde's inner message
  (e.g. the `unknown field` line above) surfaces instead of being
  hidden behind the generic top-level context.

## [0.2.2] — 2026-05-25

### Fixed

- **`--force` cleanup now sweeps paired `.down.sql` files.** Previously the
  stale-migration pass only considered `.up.sql` candidates, so when an up
  was deleted (or renumbered) its down survived as a phantom — eventually
  causing duplicate-sequence noise and broken rollbacks. The pass now
  treats `NNN_*.down.sql` as in-scope, keeps a down whenever its up was
  just generated, and skips the `-- Generated by metaphor-schema` header
  check for downs (they're paired with ups by construction and don't
  carry the marker). Hand-written up-files and `user_owned` matches are
  still preserved.
- **Module aggregator and routes-composer skip handler-disabled models.**
  When a model opted out of the `handler` generator via per-model
  `generators.disabled`, the generated `mod.rs` / routes-composer still
  imported and called `create_<name>_routes`, breaking compilation. Both
  generators now filter the model list through the same
  `model_skips_target(Handler)` check used elsewhere.

## [0.2.1] — 2026-05-25

### Added

- **Per-model generator overrides.** Individual model entries now honour
  `enabled` / `disabled` lists, either as a direct `generators:` field or
  wrapped under `config.generators:` to mirror the file-level shape.
  Models that opt out of a target are dropped wholesale — no file emitted
  and no entry in the generated parent `mod.rs`. See
  [docs/schema-format.md § Generators Configuration](docs/schema-format.md#generators-configuration).

### Fixed

- **SQL per-model migrations are now self-contained for enums.** Each
  table migration prepends `CREATE TYPE ... IF NOT EXISTS` for every
  enum its fields reference. Previously a new enum declared alongside a
  new model could be silently skipped on non-`--force` regens because
  the consolidated `create_enums.up.sql` already existed.
- **Rust generator** emitted a duplicate `#[cfg(feature = "openapi")]`
  attribute above the `utoipa::ToSchema` import in some files.

## [0.2.0] — 2026-05-20

### Added

- **`metaphor.codegen.yaml` manifest** with a `user_owned` glob list. Files
  matched by these globs are skipped wholesale during generation — neither
  read, merged, nor written. Lets application code own files inside the
  generator's output tree without losing them on regen. The `--force`
  migration cleanup pass also honours the manifest. Missing manifest →
  empty allowlist, preserving the previous behaviour for repos that
  haven't adopted it.
- **Hand-written migration protection** under `--force`. The cleanup pass
  now only deletes files that carry the `-- Generated by metaphor-schema`
  header; audit-trigger migrations, backfills, and ad-hoc data fixes
  survive even when they share the `NNN_*.up.sql` numbering convention.

### Changed

- **Internal refactor: `src/commands/schema.rs` (3562 LOC) → 29 focused
  files** under `src/commands/schema/`. No public-API changes; the CLI
  surface (`metaphor schema {generate,parse,validate,…}`) is unchanged.
  The schema command is now organised by responsibility:
  - `mod.rs` — top-level dispatcher and `SchemaAction` enum.
  - `generate/` — orchestrator split into named phases
    (`change_detect`, `announce`, `load`, `migration_cleanup`, `write`,
    `post_check`).
  - `merge/` — merge strategies split into `yaml_config`, `seed`, and
    `custom_blocks/{markers, single_marker, paired_methods, unprotected}`.
  - `migration_cmd/` — `migration` and `status` commands sharing a
    `snapshot` helper.
  - Per-command files: `parse`, `validate`, `diff`, `watch`, `changed`.
  - Shared helpers: `discovery`, `module_loader`, `migrations`, `manifest`.

  No file now exceeds 290 LOC. Each submodule keeps its own tests next
  to the code they cover.

### Tests

- Fix `test_deep_merge_yaml_recursive_merge` — the assertion expected
  `port: 3000` to come back as a YAML String, but `serde_yaml` parses
  unquoted integers as Number. The merge behaviour was always correct;
  only the assertion was wrong.
- Replace `test_missing_end_custom_truncation` with
  `test_large_paired_custom_block_preserved_in_full` to match the
  intentional removal of the 200-line truncation cap in 0.1.21
  (commit `11723ed`). Large paired CUSTOM blocks now survive merge
  intact.

## [0.1.21] — 2026-05-17

### Fixed

- **merge:** `// <<< CUSTOM` blocks now use an anchor-trailing-comma
  heuristic to decide whether they belong **inside** the enclosing
  container (struct fields, enum variants, `pub use { … }` lists) or
  **after** it (module-scope items like `pub mod`, `pub use`, `pub fn`,
  `impl …`). The merger inspects the first real content line of the
  block instead of relying on the anchor alone. See
  [docs/generate-rust.md → Preserving Custom Code](docs/generate-rust.md#preserving-custom-code-on-regeneration).
- **graphql:** deduplicate the `Service` import in resolver modules
  when a module has multiple entities; emit `soft_delete<Entity>` /
  `restore<Entity>` mutations for `SoftDeletable` models instead of a
  hard `delete<Entity>`; always append the `Schema` suffix to merged
  roots (`SchemaQuery` / `SchemaMutation`) to avoid colliding with the
  per-entity `Query` / `Mutation` types in the host service.
- **config:** write to `src/config/generated.rs` (not `src/config.rs`)
  and rename the emitted struct from `Config` to `ModuleConfig` so a
  hand-written `src/config/mod.rs` can re-export it and consumer crates
  can `use crate::config::ModuleConfig` from multiple modules without
  name collisions.
- **module:** respect `generators.disabled: [grpc]` / `[graphql]` when
  emitting `lib.rs` — drop the router-mount, gRPC service registration,
  and `MergedObject!` entries for disabled transports. Insert a
  `// <<< CUSTOM` placeholder immediately after `with_database(...)` so
  consumers have a stable, merge-safe slot for extra setup. Rename the
  per-module merged GraphQL roots to `SchemaQuery` / `SchemaMutation`.
- **dto / rust:** gate `use utoipa::ToSchema;` behind
  `#[cfg(feature = "openapi")]` so modules that opt out of the
  `openapi` feature compile without pulling in `utoipa`.
- **handler:** use `middleware::AuthContext` from the framework crate,
  destructure `Extension<AuthContext>` at the handler boundary, extract
  the bearer token from the `Authorization` header, and add
  `Send + Sync` bounds on async dependencies so generated handlers
  compose with Axum's `Router`.

## [0.1.20] — 2026-05-16

### Fixed

- **schema:** dedup regenerated migrations by **identity**, not exact
  filename. Migration filenames are timestamped on every regen
  (`20260426220110_create_provider_staff_table.up.sql`), so a naive
  `exists()` check always missed and wrote duplicates. The generator
  now treats any sibling under `migrations/` with the same
  `_<identity>.{up,down}.sql` suffix as "already migrated" and skips
  it. `--force` bypasses the check.

### Docs

- **kotlin:** document SWR `observeAll` inheritance in the offline
  repository template.

## [0.1.19] — 2026-05-15

### Docs

- **kotlin:** document the `offline-repositories` generation target.

## [0.1.18] — 2026-05-15

### Added

- **kotlin:** `offline-repositories` generation target — emits
  `Offline<Entity>Repository.kt` subclasses of `OfflineFirstRepository<T>`
  with cache-first reads, cache-aware writes, and TTL caching. Delta-sync
  is opt-in via a `// <<< CUSTOM` companion file.

### Docs

- **kotlin:** document camelCase field generation and the flat
  `/api/v1` base path.

## [0.1.17] — 2026-05-14

### Fixed

- **kotlin/api:** drop the module prefix from the API client base path.
- **kotlin/entity:** drop `@SerialName` generation; the API uses
  camelCase end-to-end.

### Docs

- **kotlin:** document the `Metadata` typealias and `isDeleted` helper
  behavior.

## [0.1.16] — 2026-05-13

### Fixed

- **kotlin:** scope `NavConfig` parent ref via `../` in handlebars
  `each` blocks.
- **kotlin:** suppress derived `isDeleted` when an explicit
  `is_deleted` column exists on the model.
- **kotlin:** emit `@audit_metadata` fields as the `Metadata` typealias.

## [0.1.15] — 2026-05-12

### Added

- **schema / kotlin:** workspace-aware `MODULE` resolution. The
  positional `MODULE` argument auto-detects from CWD via
  `metaphor.yaml` lookup; Kotlin generation resolves `--output` to a
  workspace project name and walks transitive `external_imports` /
  `depends_on` deps.
- New `workspace` module for `metaphor.yaml`-aware project lookups.

### Docs

- Document workspace-aware MODULE auto-detect and the kotlin
  `--output` flag.

## [0.1.14] — 2026-05-11

### Changed

- **sql:** share the migration timestamp helper across generators (no
  user-visible change).

## [0.1.13] — 2026-05-10

### Added

- **sql:** emit timestamped paired up/down migrations with foreign keys
  inlined into the `CREATE TABLE` statement.
- **sql:** expression indexes on audit-metadata `created_at` /
  `updated_at` keys.

### Docs

- Document partial indexes and the audit-metadata `WHERE` rewrite.

## [0.1.12] — 2026-05-09

### Fixed

- Rewrite audit-metadata keys in partial-index `WHERE` clauses
  (`metadata->>'created_by'` form), matching the JSONB shape on disk.

## [0.1.11] — 2026-05-08

### Fixed

- Exclude doc comments (`/// … // <<< CUSTOM …`) from CUSTOM-marker
  detection — previously, prose mentioning the marker could leak stale
  content into the merged output.

## [0.1.10] — 2026-05-07

### Added

- Separate read/write route generators for CRUD handlers.

### Fixed

- Emit the `grpc` module unconditionally; keep `graphql` feature-gated.

## [0.1.9] — 2026-05-07

### Fixed

- Declare per-entity service modules as `pub`.
- Emit generated routes into `routes/generated.rs` to avoid `E0761`.

### Changed

- Simplify event-stream methods to `fetch_all + stream::iter`.

## [0.1.8] — 2026-05-06

### Fixed

- Skip the `ServiceGuard` alias when a sibling `{Name}Service` entity
  exists.

### Changed

- Consolidate `to_snake_case` into shared utils with acronym support.

---

Older versions are not retroactively chronicled — see `git log` for
pre-0.1.8 history.
