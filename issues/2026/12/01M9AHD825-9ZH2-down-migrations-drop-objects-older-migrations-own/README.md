---
id: 01M9AHD8259ZH218ZGF44W3AMN
number: 6
title: "Generated down migrations drop foreign keys, check constraints, indexes and audit triggers that older migrations created; a down should drop only what its own up added"
type: bug
status: done
priority: p1
reporter: faridlab
labels: [schema-generator, migrations, data-loss]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

Several generated forward migrations are guarded: each statement runs only when the object is not there yet (`IF NOT EXISTS`, "only when the column has no foreign key", "only when the constraint name is absent"). On a database that already has the object, the up does nothing. The matching down migration is not guarded. It drops every object the up *would* have added, including the ones that were already there from older migrations (generated or hand-written). Rolling back one migration therefore removes things it never created.

## Reproduction

Take a database built from the service's existing migrations (`r_main`), apply the new generated up migrations, then apply the generated down migrations, and compare the schema with the original:

| Object | Before | After the downs |
|---|---|---|
| Foreign keys | 65 | 55 |
| Check constraints | 429 | 368 |
| Data-change audit triggers | 24 | 18 |
| Unique indexes | `uq_order_payment_states_order_id__unique`, `uq_sysparams_key__unique` | renamed to `idx_...` |

Specifics:

- `add_declared_foreign_keys_<digest>.down.sql` drops 10 foreign keys that two October migrations created; its up added none of them (proved: the key count was 65 both before and after the up).
- `add_declared_checks_<digest>.down.sql` drops all 149 constraints it lists. 61 of those already existed from earlier migrations and were skipped by the up. It also reverses two index renames the up never performed.
- `add_data_change_audit_<table>.down.sql` runs `DROP TRIGGER IF EXISTS <table>_data_change_audit` for six tables. Four of those triggers were created by hand-written migrations. Rolling back stops audit capture on those tables.

Only the permission-seed down (empty) and the state-transition checks (their own new objects) were safe.

## Where in v0.44.2

- `src/generators/sql.rs`, `generate_split`:
  - Deferred foreign keys: line 2331 (`ALTER TABLE ... DROP CONSTRAINT IF EXISTS`), written next to a guarded up (the `guarded_foreign_key` helper, line 3228).
  - Declared foreign keys: `drops.push(...)` at line 2380 and the down file at lines 2403-2408.
  - Declared rules: `check_drops.push(...)` at line 2427 (reverse of an index rename), line 2460 (`DROP CONSTRAINT IF EXISTS`), line 2495 (`DROP INDEX IF EXISTS`), and the down file at lines 2515-2520. The up statements for the same objects (lines 2426, 2461-2494) are guarded `DO $$ ... IF NOT EXISTS` blocks.
- `src/generators/data_change_audit.rs`, `generate_down` (lines 130-141): an unconditional `DROP TRIGGER IF EXISTS`, while its up (line 67) is a `DROP` plus `CREATE`.

The same shape probably applies to the other guarded forward migrations in `sql.rs`; the three above are the ones proved.

## Expected

After `up` then `down` on a database that already had the objects, `pg_dump --schema-only` is identical to the starting state. A down removes exactly what its own up added, on that database.

## Suggested fix

Pick one of these, cheapest first:

1. **No-op down for guarded ups.** Write the down as a comment (as the permission-seed down already does) when the up only adds what is missing. Simple, but a rollback then leaves the objects in place on a database where the up did add them.
2. **Mark what the up adds, drop only what is marked.** In the up, right after each `ADD CONSTRAINT`, `CREATE TRIGGER` or `CREATE INDEX`, run `COMMENT ON CONSTRAINT/TRIGGER/INDEX ... IS 'metaphor-schema:<migration digest>'`. In the down, drop an object only when its comment equals that marker (`obj_description` / `pg_description`, guarded in a `DO $$` block). An object that existed beforehand carries no marker and is left alone. Index renames are reversed only when the marker says the up renamed them.
3. **Split the generator's output** so each forward migration contains only objects that no earlier migration creates (computed from the migration files on disk, as the stabilizer already reads them), and the down drops only those.

Add a test for the round trip: schema with the object created by a first migration, then the generated up and down, then a comparison.

## Resolution

Fixed in commit `42c9096`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- generators::sql::tests::guarded_downs_drop_only_what_their_up_marked
- generators::data_change_audit::tests::up_creates_only_an_absent_trigger_and_down_drops_only_its_own
