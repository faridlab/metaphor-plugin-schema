# metaphor-schema (Metaphor plugin)

> Type: **`cli-tool`**: the `metaphor-schema` binary that the `metaphor` CLI runs as a subprocess for `metaphor schema …` (arguments passed through unchanged) and `metaphor webapp …` (as `generate:webapp`).
> Its contract with the CLI is argv, stdout/stderr and the exit code; there is no linked API.

## Rules

- **MUST** stay a separate binary (`[[bin]]`). `metaphor` finds it in `$METAPHOR_PLUGIN_BIN_DIR`, then `$PATH`, then `~/.metaphor/bin`.
- **MUST** print data to stdout and errors to stderr, and exit non-zero on failure; scripts and `metaphor` read both.
- **NEVER** write files or touch the network on a dry-run path; writing needs an explicit flag.
- A changed flag, subcommand or output format is a contract change: update `docs/` and the dispatching arm in metaphor-cli (`crates/metaphor-cli/src/main.rs`) together.
- `metaphor schema` passes its arguments through as-is, so the plugin sees its own subcommand first (`metaphor schema schema rules`).
- Releases go out by pushing a `v*` tag (`.github/workflows/release.yml`); bump the `Cargo.toml` version and `CHANGELOG.md` first.
- **MUST** read the target repo's own `CLAUDE.md` before editing another repo; the more local one wins.


<!-- rust-rules:start (full text: metaphora docs/handbook/rust-rules.md) -->
## Rust rules (NS01 to NS12)

Every Rust change follows NS01 to NS12 (types carry meaning, never panic on input, typed errors,
designed ownership, contained unsafe, pure core, structure, naming, reuse, dependencies, proof,
the CI gate). Full text: [`docs/handbook/rust-rules.md`](https://github.com/faridlab/metaphora/blob/main/docs/handbook/rust-rules.md)
in metaphora. Cite the code (for example `NS04`) in reviews and commits.

Enforced here: `unsafe_code = "forbid"` in `Cargo.toml` `[lints]` (NS05), and CI runs `cargo test` plus `scripts/lint-ratchet.sh check` (NS12; every `#[allow]` says why), a thin wrapper that runs backbone-framework's shared `scripts/rust-gate.py` at the commit `scripts/rust-gate.pin` names and holds `ci/rust-gate.baseline` (findings per folder and lint, unformatted files per folder; counts may only go down; lower it with `scripts/lint-ratchet.sh update`, which refuses a rise).
<!-- rust-rules:end -->
