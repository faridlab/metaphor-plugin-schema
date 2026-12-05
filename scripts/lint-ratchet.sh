#!/usr/bin/env bash
# Lint ratchet for the Rust CI gate (cargo fmt + cargo clippy).
#
# The repo predates its CI gate, so it carries formatting drift and clippy
# findings (pedantic, unwrap/expect, swallowed results, #[allow] without a
# reason). Failing on every one of them would keep CI red, so this script
# compares today's state with a committed baseline instead:
#
#   ci/fmt-baseline.txt     files allowed to stay unformatted (may only shrink)
#   ci/clippy-baseline.tsv  findings per lint (counts may only shrink)
#
# A new unformatted file, or more findings of any lint than the baseline
# records, fails. Fewer findings pass and print a reminder to lower the
# baseline with `scripts/lint-ratchet.sh update`.
#
# Usage: scripts/lint-ratchet.sh [check|update]
set -euo pipefail

mode="${1:-check}"
case "$mode" in check|update) ;; *) echo "usage: $0 [check|update]" >&2; exit 2 ;; esac

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
mkdir -p ci
fmt_base=ci/fmt-baseline.txt
clippy_base=ci/clippy-baseline.tsv
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

toolchain="$(rustc --version | awk '{print $2}')"

# --- rustfmt: list unformatted files, relative to the repo root -------------
# `cargo fmt --check -- -l` exits 1 when files differ; the list is the data.
cargo fmt --all --check -- -l >"$work/fmt.raw" 2>/dev/null || true
sed "s#^$root/##" "$work/fmt.raw" | sort -u >"$work/fmt.now"

# --- clippy: one line per distinct finding, then a count per lint ----------
# Lint levels come from [lints] in Cargo.toml, so local runs and CI agree.
if ! cargo clippy --all-targets --message-format=json --quiet >"$work/clippy.json" 2>"$work/clippy.err"; then
  echo "cargo clippy failed (a compile error, or a lint at deny level):" >&2
  jq -r 'select(.reason=="compiler-message" and .message.level=="error") | .message.rendered' \
    "$work/clippy.json" >&2 || true
  cat "$work/clippy.err" >&2
  exit 1
fi
jq -r 'select(.reason=="compiler-message" and .message.level=="warning" and .message.code != null)
       | .message as $m | ($m.spans[] | select(.is_primary)) as $s
       | "\($m.code.code)\t\($s.file_name):\($s.line_start):\($s.column_start)"' \
  "$work/clippy.json" | sort -u >"$work/findings"
cut -f1 "$work/findings" | sort | uniq -c | awk '{print $2 "\t" $1}' | sort >"$work/clippy.now"

if [ "$mode" = update ]; then
  {
    echo "# Files cargo fmt would still change (toolchain $toolchain). May only shrink."
    cat "$work/fmt.now"
  } >"$fmt_base"
  {
    echo "# clippy findings per lint, cargo clippy --all-targets (toolchain $toolchain). Counts may only shrink."
    cat "$work/clippy.now"
  } >"$clippy_base"
  echo "baseline written: $(wc -l <"$work/fmt.now" | tr -d ' ') unformatted files, $(wc -l <"$work/findings" | tr -d ' ') clippy findings"
  exit 0
fi

status=0
base_toolchain="$(sed -n 's/.*(toolchain \([^)]*\)).*/\1/p' "$clippy_base" | head -n1)"
if [ -n "$base_toolchain" ] && [ "$base_toolchain" != "$toolchain" ]; then
  echo "note: baseline recorded with rustc $base_toolchain, running $toolchain; lint counts can differ between versions" >&2
fi

grep -v '^#' "$fmt_base" | sort -u >"$work/fmt.base" || true
new_fmt="$(comm -13 "$work/fmt.base" "$work/fmt.now")"
if [ -n "$new_fmt" ]; then
  echo "FAIL rustfmt: files not in ci/fmt-baseline.txt need formatting (run cargo fmt):" >&2
  echo "$new_fmt" | sed 's/^/  /' >&2
  status=1
fi
fixed_fmt="$(comm -23 "$work/fmt.base" "$work/fmt.now")"

grep -v '^#' "$clippy_base" | sort >"$work/clippy.base" || true
# Join on lint name; a lint missing from the baseline has an allowance of 0.
awk -F'\t' 'NR==FNR { base[$1]=$2; next } { now[$1]=$2 }
  END {
    for (l in now) { b = (l in base) ? base[l] : 0; if (now[l] > b) printf "over\t%s\t%d\t%d\n", l, now[l], b; else if (now[l] < b) printf "under\t%s\t%d\t%d\n", l, now[l], b }
    for (l in base) if (!(l in now) && base[l] > 0) printf "under\t%s\t0\t%d\n", l, base[l]
  }' "$work/clippy.base" "$work/clippy.now" | sort >"$work/diff"

if grep -q '^over' "$work/diff"; then
  echo "FAIL clippy: more findings than ci/clippy-baseline.tsv allows:" >&2
  grep '^over' "$work/diff" | while IFS=$'\t' read -r _ lint now base; do
    echo "  $lint: $now (baseline $base)" >&2
    awk -F"\t" -v l="$lint" '$1==l {print "    " $2}' "$work/findings" | head -n 20 >&2
  done
  status=1
fi

if [ "$status" -eq 0 ] && { [ -n "$fixed_fmt" ] || grep -q '^under' "$work/diff"; }; then
  echo "ok, and the baseline can shrink: run scripts/lint-ratchet.sh update and commit ci/"
fi
[ "$status" -eq 0 ] && echo "lint ratchet: ok ($(wc -l <"$work/findings" | tr -d ' ') clippy findings, $(wc -l <"$work/fmt.now" | tr -d ' ') unformatted files, all within baseline)"
exit "$status"
