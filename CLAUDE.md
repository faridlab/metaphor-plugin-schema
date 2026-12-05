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

Full text, with the reason for each rule: [`docs/handbook/rust-rules.md`](https://github.com/faridlab/metaphora/blob/main/docs/handbook/rust-rules.md) in metaphora. Cite the code (for example `NS04`) in reviews and commits.

- **NS01 Types carry the meaning:** newtypes and enums for ids, money and states; parse input once, at the boundary.
- **NS02 Never panic on input:** no `unwrap`, `expect`, indexing or unchecked arithmetic on request, file, env, row or message data; return a typed error.
- **NS03 Errors are typed, never swallowed:** `thiserror` in libraries, `anyhow` only in binaries; no `let _ =`, `.ok()` or `unwrap_or_default()` that hides a failure.
- **NS04 Ownership is designed, not appeased:** never add `clone`, `to_vec`, `to_owned`, `Rc`/`Arc`, `RefCell`/`Cell`, `Box`, indices, a split, a lifetime or `unsafe` only to make it compile. `Arc` for state shared across tasks is design, not appeasement.
- **NS06 Pure core, effects at the edge:** domain logic does no database, network, clock or env access; the edge passes those in.
- **NS07 Structure:** one concept per module, private or `pub(crate)` by default, dependencies point inward.
- **NS08 Comments and naming:** domain names, comments say why, every public item documented, no session jargon.
- **NS09 Reuse before writing:** search std, current dependencies and the framework first; promote shared code upstream, never copy it.
- **NS10 Dependencies:** each new crate justified, unused default features off.
- **NS11 Proof, tests, speed:** a fix starts with a test that fails on the old code; a speed claim comes with a measurement.
- **NS05 and NS12** are enforced: `unsafe_code = "forbid"` in `Cargo.toml` `[lints]`, and CI runs `cargo test` plus `scripts/lint-ratchet.sh check`; every `#[allow]` says why.
<!-- rust-rules:end -->
