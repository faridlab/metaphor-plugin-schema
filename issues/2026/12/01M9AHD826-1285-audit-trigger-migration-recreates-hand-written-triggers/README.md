---
id: 01M9AHD82612857JEBMM98KM51
number: 7
title: "Generated audit-trigger migrations re-create triggers that hand-written migrations already define, and widen deliberately narrower ones; the stabilizer should skip them as it already does for tables"
type: bug
status: done
priority: p2
reporter: faridlab
labels: [schema-generator, migrations, stabilizer, audit]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

For every `@audited` model the generator writes a migration `add_data_change_audit_<table>` that runs

```sql
DROP TRIGGER IF EXISTS <table>_data_change_audit ON <schema>.<table>;
CREATE TRIGGER <table>_data_change_audit
    AFTER INSERT OR UPDATE OR DELETE ON <schema>.<table>
    FOR EACH ROW EXECUTE FUNCTION auditlog.capture_data_change('<pk>');
```

When a hand-written migration already defines a trigger with that name on that table, the new migration either repeats it (harmless, but now two migrations own one trigger) or silently replaces it with a wider one. The stabilizer protects a hand-written table (it drops a generated migration whose `CREATE TABLE` targets a table a hand file creates), but it has no equivalent for triggers, and the base name `add_data_change_audit_<table>` never collides with a hand-written name.

## Reproduction

In the real service, with the hand-written migrations already on disk:

| Table | Hand-written trigger | Generated migration | Effect |
|---|---|---|---|
| `catalog_collections`, `catalog_collection_items`, `menu_templates`, `store_profiles` | identical definition and name, in three older migrations | same trigger again | no change in behaviour, but two owners (and its down drops the hand trigger, see issue #6) |
| `store_verifications` | `AFTER INSERT OR UPDATE` | `AFTER INSERT OR UPDATE OR DELETE` | widens a deliberate definition (the table refuses deletes anyway, so the extra arm never fires) |
| `store_verification_documents` | `AFTER INSERT` only, on a default-deny table | `AFTER INSERT OR UPDATE OR DELETE` | widens a deliberately insert-only capture |

Steps: put a hand migration with `CREATE TRIGGER store_verification_documents_data_change_audit AFTER INSERT ...` in `migrations/`, mark the model `@audited`, run `metaphor-schema generate . --force -t sql`. A new `add_data_change_audit_store_verification_documents` pair appears and its `DROP TRIGGER IF EXISTS` + `CREATE TRIGGER` replaces the hand definition when applied.

## Where in v0.44.2

- `src/generators/data_change_audit.rs`, `generate_up` (lines 67-126): the unconditional `DROP TRIGGER IF EXISTS` (line 112) followed by `CREATE TRIGGER` (line 116). `generate` (lines 168-190) emits the pair for every audited model.
- `src/commands/schema/generate/stabilize.rs`, `stabilize_migration_timestamps` (the decision loop at lines 105-130): the only "already covered" checks are the base-name match (`index.all_base_names`) and `created_tables(...)` against `index.hand_written_tables` (the `creates_hand_written_table` block).
- `src/commands/schema/migrations.rs`, `MigrationIndex` (lines 136-145) and `build_migration_index` (lines 177 onward): records hand-written *tables* only (`created_tables`, line 149, matches only lines starting with `create table`). It records no triggers.

## Expected

If a hand-written migration already creates a trigger of the same name on the same table, the generator does not emit a migration that drops or re-creates it. It prints a notice naming the skipped trigger and, when the hand definition differs from what it would have generated (different events or function), says so, so the owner can decide. The generator never replaces a hand-written trigger.

## Suggested fix

- Extend `MigrationIndex` with `hand_written_triggers`: the (trigger name, table) pairs found in hand-written (no generator marker) `.up.sql` files, scanned with a small tolerant matcher for `CREATE [OR REPLACE] [CONSTRAINT] TRIGGER <name> ... ON <table>`, the same way `created_tables` scans for tables. In the stabilizer, drop a generated `add_data_change_audit_*` pair whose trigger name and table are in that set (add it to `drop_paths`), and print one line per skip.
- Make the generated up safe on its own: replace `DROP TRIGGER IF EXISTS` + `CREATE TRIGGER` with a guarded block that creates the trigger only when `pg_trigger` has no trigger of that name on the table. A re-run then never rewrites an existing definition.
- Optionally compare the event list of the hand trigger with the generated one and warn when the hand one is narrower.
- Tests: hand migration with the same trigger name leads to the generated pair being dropped; a hand trigger with a different event list leads to the same drop plus a warning.

## Resolution

Fixed in commit `12dea6b`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- commands::schema::generate::stabilize::tests::audit_trigger_a_hand_written_migration_defines_is_not_generated_again
- commands::schema::migrations::tests::build_migration_index_records_hand_written_triggers
