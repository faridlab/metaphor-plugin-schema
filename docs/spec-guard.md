# `metaphor schema spec-guard`

Holds a crate's tests to its hook files. The hook files under `schema/hooks/` declare rules
(with ids such as `R330` and error codes), state machines, and `enforced_by` pointers to the code
that enforces each rule. The guard fails when something new is declared that no test covers, or
when a pointer stops pointing at anything.

```bash
metaphor schema spec-guard                       # check (the default): fail on a new gap
metaphor schema spec-guard --update              # rewrite the baseline from the current gaps
metaphor schema spec-guard --update --base origin/main   # ... and refuse a raise against main
metaphor schema spec-guard skeleton --hook orders.hook.yaml --missing
metaphor schema spec-guard skeleton --rule R330 --rule R331
metaphor schema spec-guard report                # the gaps per hook file, most first
```

Options: `--module <name or path>` (default `.`), `--baseline <file>` (default
`schema/spec-guard.baseline`, relative to the crate root), `--loader <path>` (the function a
machine stub calls, default `crate::shared::state_spec_test_support::Machine::load`).

Output: results on stdout, failures on stderr with a `fix:` and a `see:` line, and a non-zero exit
on failure. `check`, `skeleton` and `report` write nothing.

## The four lists

| List | An entry is | Covered when |
|---|---|---|
| `codes_without_test` | a rule's `error_code` (not `none` or empty) | a test names the code as a whole word |
| `rules_without_test` | a rule `id` | a test names the id as a whole word (`R33` is not `R330`) |
| `machines_without_test` | `<hook file> <Entity>.<field>` | a test calls `Machine::load("<hook file>", "<Entity>", "<field>")`, or holds those three strings as a tuple |
| `broken_pointers` | `<rule id> <pointer>` | the pointer's file exists and, after `::`, the file defines the symbol |

A test is a `.rs` or `.sql` file under `tests/`, or a test file under `src/` (`*_tests.rs`,
`tests.rs`, or a file in a `tests` folder). Production code never counts, even when it names the
code. A symbol is defined when a Rust file has `fn`, `struct`, `enum`, `trait`, `type`, `const`,
`static` or `mod` with that name, or an SQL file creates a function, procedure, table, trigger,
view, index, policy, type, schema, constraint or sequence with it (case ignored). A call is not a
definition.

Fix a new entry with a test, or by repairing the pointer. The baseline is not the fix.

## The baseline

The committed baseline lists each list's accepted entries. A check fails on an entry the baseline
does not hold; an entry that is covered since passes and asks for `--update`, so the file only
shrinks. With `--base <ref>`, `--update` reads the baseline at that git ref and refuses to add an
entry it does not hold, unless `BASELINE_RAISE_REASON` is set (state the reason in review).

The file format is YAML: a `<list>:` line (or `<list>: []`), then `  - <entry>` lines, sorted
naturally (`R9` before `R10`). A baseline written by the older `scripts/spec-guard.py` reads the
same.

## How the spec is read

The guard reads the hook files with the same parser as `metaphor schema rules`, so a rule the
register shows is a rule the guard holds. When the schema does not parse, the guard fails before
checking anything: run `metaphor schema doctor .` to see why.

## Skeleton

`skeleton` prints test stubs to start from: one per rule (its code, when it applies, its assertion
and its pointers) and, per state machine, one that loads it plus one per move. Name what to write
with `--hook <file>` or `--rule <id>` (both repeatable); `--missing` leaves out what a test already
covers.

Every stub carries a `// spec-skeleton` mark and an `#[ignore = "spec-skeleton: …"]`. The guard
skips a stub, from its mark to its closing brace, until both are gone, so a pasted stub never
passes for a test; a check notes how many unwritten stubs each file still holds.
