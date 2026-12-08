---
id: 01M9AHD824YZGXH3FR48HS6WQM
number: 5
title: "bump_timestamp treats a migration version as a clock time, so a version whose hour is over 23 is returned unchanged and every new migration reuses the newest existing version"
type: bug
status: done
priority: p2
reporter: faridlab
labels: [schema-generator, migrations, stabilizer]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

A genuinely new migration gets "the highest version on disk plus one". `bump_timestamp` computes that by parsing the 14-digit version as `YYYYMMDDHHMMSS` with `chrono` and adding one second. Projects that number their hand-written migrations by convention (day, then a counter) use versions such as `20261210500100`. Read as a clock time that has hour 50, so the parse fails, and the function returns its input unchanged. The new version is then equal to the existing maximum. And because the same unchanged value is fed back in for the next migration, every new migration in the run gets the same version.

In the real service, all 18 new migrations (36 files) were named `20261210500100_...`, the same prefix as an existing hand-written migration, and the same as each other.

## Reproduction

Unit level:

```rust
assert_eq!(bump_timestamp("20261210500100"), "20261210500101"); // actual: "20261210500100"
```

End to end: put `migrations/20261210500100_store_role_policy_sets.up.sql` (hand-written, no generator marker) in a module, add a model, run `metaphor-schema generate . --force -t sql`. Every new file is named `20261210500100_<name>.{up,down}.sql`.

Effect: the runner keys on the file name, so nothing fails at run time. But a fresh database applies the new files in name order before or after the hand file depending only on the suffix, the project's one-version-per-migration rule is broken, and the clash repeats on every later regeneration.

## Where in v0.44.2

`src/commands/schema/generate/stabilize.rs`:

- `bump_timestamp` (lines 172-181): `NaiveDateTime::parse_from_str(ts, "%Y%m%d%H%M%S")` fails for hour 50, and the fallback `ts.to_string()` returns the input. Its doc comment says the failure "should not happen" because the index only emits valid 14-digit prefixes, but the index only checks for 14 digits, not for a valid clock time.
- `stabilize_migration_timestamps`, line 62 (`let mut next_new = bump_timestamp(&max_ts);`) and line 137 (`next_new = bump_timestamp(&next_new);`) rely on the result being strictly greater.
- Existing tests (lines 209-212) only cover valid clock times.

## Expected

A new migration always gets a version strictly greater than every version on disk, and each new migration gets its own, whatever convention the existing versions follow.

## Suggested fix

- Treat the version as a 14-digit number: parse it as `u64` and add 1 (string order and numeric order agree for equal-length digits). There is no benefit in clock arithmetic here; the version only has to sort.
- Keep the clock path only if second-rollover tidiness matters (`...59` to `...00` of the next minute), and fall back to numeric `+1` when the clock parse fails.
- Make the failure loud: if the result is not strictly greater than the input, return a typed error from the stabilizer instead of continuing, and never hand out one version twice in a run.
- Add tests with an hour over 23 (`20261210500100`), a minute or second over 59, and a run that assigns several new versions in a row.

## Resolution

Fixed in commit `623ef30`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- commands::schema::generate::stabilize::tests::bump_counts_up_when_the_version_is_not_a_clock_time
- commands::schema::generate::stabilize::tests::new_migrations_follow_a_hand_numbered_version_that_is_not_a_clock_time
- commands::schema::generate::stabilize::tests::a_new_migration_with_no_later_version_left_is_an_error
