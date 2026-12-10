#!/usr/bin/env bash
# Lint ratchet for the Rust CI gate (cargo fmt + cargo clippy).
#
# The repo predates its CI gate, so it carries formatting drift and clippy
# findings (pedantic, unwrap/expect, swallowed results, #[allow] without a
# reason). Failing on every one of them would keep CI red, so the gate compares
# today's state with a committed baseline instead:
#
#   ci/rust-gate.baseline   findings per folder and lint, and the files cargo fmt
#                           would change per folder (gate::rustfmt); counts may only shrink
#
# More findings of a lint in a folder than the baseline records fails. Fewer pass
# and print a reminder to lower the baseline with `scripts/lint-ratchet.sh update`.
# Lint levels come from [lints] in Cargo.toml. Test code (tests/ folders,
# *_tests.rs, tests.rs and *_test_support.rs files) is not counted for the lints
# a test may break (unwrap_used, expect_used, panic, dbg_macro,
# let_underscore_must_use, indexing_slicing, arithmetic_side_effects).
#
# The counting is the shared Rust gate, backbone-framework scripts/rust-gate.py,
# at the commit scripts/rust-gate.pin names. It is downloaded once per commit from
# GitHub into the git directory (shared by every worktree of this clone) and its
# sha256 is checked on every run; nothing is copied into this repository. To move
# to a newer gate, set both lines of the pin file in one reviewed commit.
# RUST_GATE_PY runs a local rust-gate.py instead (for work on the shared gate).
#
# Usage: scripts/lint-ratchet.sh [check|update]
set -euo pipefail

mode="${1:-check}"
case "$mode" in check|update) ;; *) echo "usage: $0 [check|update]" >&2; exit 2 ;; esac

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

shared_gate() {
  if [ -n "${RUST_GATE_PY:-}" ]; then
    echo "note: RUST_GATE_PY=$RUST_GATE_PY runs in place of the pinned shared gate" >&2
    printf '%s\n' "$RUST_GATE_PY"
    return 0
  fi
  local commit sum cache
  commit="$(sed -n 's/^commit=//p' scripts/rust-gate.pin)"
  sum="$(sed -n 's/^sha256=//p' scripts/rust-gate.pin)"
  if ! [[ "$commit" =~ ^[0-9a-f]{40}$ && "$sum" =~ ^[0-9a-f]{64}$ ]]; then
    echo "lint ratchet: scripts/rust-gate.pin needs a commit=<40 hex> and a sha256=<64 hex> line" >&2
    return 1
  fi
  cache="$(git rev-parse --path-format=absolute --git-common-dir)/rust-gate/$commit/rust-gate.py"
  if [ ! -f "$cache" ]; then
    mkdir -p "$(dirname "$cache")"
    if ! curl -sSfL --retry 2 -o "$cache.part" \
        "https://raw.githubusercontent.com/faridlab/backbone-framework/$commit/scripts/rust-gate.py"; then
      rm -f "$cache.part"
      echo "lint ratchet: could not download the shared gate at $commit (offline? set RUST_GATE_PY to a local copy)" >&2
      return 1
    fi
    mv "$cache.part" "$cache"
  fi
  if [ "$(python3 -I -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$cache")" != "$sum" ]; then
    rm -f "$cache"
    echo "lint ratchet: the shared gate at $commit does not match the sha256 in scripts/rust-gate.pin" >&2
    return 1
  fi
  printf '%s\n' "$cache"
}
gate_py="$(shared_gate)"

# per-folder is passed as a flag as well as read from the baseline, so editing the
# baseline's options line cannot switch the per-folder rows off.
args=(--per-folder --skip-deny)
[ "$mode" = update ] && args+=(--write)
RUST_GATE_BASELINE=ci/rust-gate.baseline python3 -I "$gate_py" "${args[@]}"
