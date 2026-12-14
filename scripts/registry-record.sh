#!/bin/sh
# Records the X-M5 gate entries into registry/ (XM5-18; X-M5 plan section 6
# items 3 and 5; docs/design/registry.md sections 5 and 8): the five
# library scenario goldens and the gate's training run, then writes
# gate.txt and runs `verify --gate`. Run at the root of a clean checkout of
# a commit on main: `add` records the build's commit, and
# scripts/registry-reproduce.sh reproduces each entry at that commit,
# which must be an ancestor of the commit under test.
#
# Every entry, the training episodes included, is a repository entry
# (registry.md 5 and 8, as amended by XM5-18).
#
# Environment:
#   RECORD_WORK    scratch directory for the run directories (default: a
#                  new temporary directory, removed on exit).
#   RECORD_PROFILE cargo profile: release (default) or dev. The entries
#                  record it; reproduce them with the same REPRO_PROFILE.
#   RECORD_ANY_COMMIT=1  allow a commit that is not on origin/main.
#   RECORD_SET     gate (default): the five scenarios, the training run and
#                  gate.txt. live (XM6-14; DES-BENCH 10.2): only the five
#                  library scenarios on the live process (ADR 0017), added
#                  beside the gate entries; gate.txt and the training run
#                  are left as they are. It prints the lines
#                  `scenario <name> <entry_id> <mode>`.
set -eu

ROOT=$(pwd)
REG="$ROOT/registry"
PROFILE="${RECORD_PROFILE:-release}"
SET="${RECORD_SET:-gate}"
case "$SET" in
  gate|live) ;;
  *) echo "registry-record: unknown RECORD_SET $SET" >&2; exit 2 ;;
esac
case "$PROFILE" in
  release) PFLAG=--release; PDIR=release ;;
  dev) PFLAG=; PDIR=debug ;;
  *) echo "registry-record: unknown RECORD_PROFILE $PROFILE" >&2; exit 2 ;;
esac
fail() { echo "registry-record: FAIL: $*" >&2; exit 1; }

own_work=""
if [ -z "${RECORD_WORK:-}" ]; then
  RECORD_WORK=$(mktemp -d)
  own_work=1
fi
mkdir -p "$RECORD_WORK"
cleanup() { [ -z "$own_work" ] || rm -rf "$RECORD_WORK"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

HEAD_SHA=$(git rev-parse HEAD)
[ -z "$(git status --porcelain)" ] || fail "the tree is not clean"
if [ "${RECORD_ANY_COMMIT:-}" != 1 ]; then
  git merge-base --is-ancestor "$HEAD_SHA" origin/main || fail "$HEAD_SHA is not on origin/main"
fi
echo "recording at $HEAD_SHA ($PROFILE)"

# The toolchain: the running rustc is the pin, as registry-reproduce.sh
# requires of every entry commit.
PIN=$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' rust-toolchain.toml | head -1)
[ -n "$PIN" ] || fail "no toolchain channel in rust-toolchain.toml"
RUSTC=$(rustc --version)
case "$RUSTC" in
  "rustc $PIN "*) ;;
  *) fail "rustc is not the pinned $PIN: $RUSTC" ;;
esac

TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
CARGO_TARGET_DIR="$TARGET" cargo build $PFLAG --locked -p xynthex-cli --bin xynthex
BIN="$TARGET/$PDIR/xynthex"

[ -f "$REG/FORMAT" ] || "$BIN" registry init --registry "$REG"

lines="$RECORD_WORK/gate.lines"
: > "$lines"
for name in expiry-pinning funding-squeeze jump-crash liquidity-withdrawal vol-spike; do
  dir="$RECORD_WORK/$name"
  rm -rf "$dir"
  rec=$("$BIN" record scenario "$name" "$dir")
  echo "$rec"
  out=$("$BIN" registry add "$dir" --registry "$REG")
  echo "$out"
  id=${out##* }
  if [ "$SET" = live ]; then
    echo "scenario $name $id ${rec##* mode }" >> "$lines"
  else
    echo "scenario $name $id" >> "$lines"
  fi
done

if [ "$SET" = live ]; then
  "$BIN" registry verify --registry "$REG"
  "$BIN" registry verify --gate --registry "$REG"
  for id in $(cut -d' ' -f3 "$lines"); do
    c=$(awk -v i="$id" '$2 == i { print $6 }' "$REG/index.txt")
    [ "$c" = "$HEAD_SHA" ] || fail "entry $id not recorded at $HEAD_SHA: $c"
  done
  cat "$lines"
  echo "registry-record: live set ok at $HEAD_SHA"
  exit 0
fi

rm -rf "$RECORD_WORK/training"
out=$("$BIN" record training "$RECORD_WORK/training" --registry "$REG")
echo "$out"
echo "training ${out##* }" >> "$lines"

LC_ALL=C sort "$lines" > "$REG/gate.txt"
"$BIN" registry verify --gate --registry "$REG"
# Every entry records this commit (index.txt column 6).
other=$(awk -v c="$HEAD_SHA" '$6 != c' "$REG/index.txt")
[ -z "$other" ] || fail "entries not recorded at $HEAD_SHA: $other"
echo "registry-record: ok at $HEAD_SHA, $(wc -l < "$REG/index.txt" | tr -d ' ') entries"
