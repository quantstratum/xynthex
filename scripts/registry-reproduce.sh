#!/bin/sh
# Reproduce the registry's gate entries from a clean checkout
# (docs/design/registry.md sections 6 and 10.2; X-M5 plan section 6
# item 5; XM5-17). Run at the root of a full depth clone of the commit
# under test. It fails on an empty registry, on a partial gate list, when
# a negative run is not refused, and when any gate entry is not
# reproduced. Self test: scripts/registry-reproduce-selftest.sh.
#
# Environment:
#   REPRO_PROFILE  cargo profile of every build: release (default) or dev.
#   REPRO_WORK     scratch directory for the worktrees and the negative
#                  copies (default: .registry-reproduce, ignored by git).
#   XYNTHEX_BIN    use this binary for every step instead of building
#                  (the self test's stub); the builds are skipped.
#   REPRO_FLOOR    the reproduce floor (X-M7 plan 2.3): a commit that is
#                  HEAD or an ancestor of it. An entry that the floor
#                  commit already lists in registry/index.txt, and whose
#                  recording commit is not the floor or a descendant of
#                  it, is verified only (step 2), not rebuilt: its commit
#                  may not exist in this repository (the public snapshot).
#                  Unset, every entry is reproduced.
#   CARGO_TARGET_DIR is honoured for the build of the commit under test.
set -eu

ROOT=$(pwd)
REG="$ROOT/registry"
PROFILE="${REPRO_PROFILE:-release}"
WORK="${REPRO_WORK:-$ROOT/.registry-reproduce}"
case "$PROFILE" in
  release) PFLAG=--release; PDIR=release ;;
  dev) PFLAG=; PDIR=debug ;;
  *) echo "registry-reproduce: unknown REPRO_PROFILE $PROFILE" >&2; exit 2 ;;
esac

wt=""
tmp=$(mktemp -d)
cleanup() {
  if [ -n "$wt" ] && [ -d "$wt" ]; then
    git -C "$ROOT" worktree remove --force "$wt" 2>/dev/null || rm -rf "$wt"
  fi
  git -C "$ROOT" worktree prune 2>/dev/null || true
  rm -rf "$tmp" "$WORK/neg"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

fail() { echo "registry-reproduce: FAIL: $*" >&2; exit 1; }

# Step 1: a clean tree at the commit under test.
HEAD_SHA=$(git rev-parse HEAD)
[ -z "$(git status --porcelain --untracked-files=no)" ] || fail "the tree is not clean"
[ "$(git rev-parse --is-shallow-repository)" = false ] || fail "shallow clone: set GIT_DEPTH 0"
echo "commit under test: $HEAD_SHA"

# The toolchain: the pin of the commit under test is the running rustc,
# and each entry commit must pin the same one (section 6 step 4).
pin() { sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$1/rust-toolchain.toml" 2>/dev/null | head -1; }
HEAD_PIN=$(pin "$ROOT")
[ -n "$HEAD_PIN" ] || fail "no toolchain channel in rust-toolchain.toml"
RUSTC=$(rustc --version)
echo "$RUSTC"
case "$RUSTC" in
  "rustc $HEAD_PIN "*) ;;
  *) fail "rustc is not the pinned $HEAD_PIN: $RUSTC" ;;
esac

# An empty or partial registry never passes (registry.md section 8).
[ -f "$REG/FORMAT" ] || fail "no registry at registry/ (empty registry)"
[ -s "$REG/gate.txt" ] || fail "registry/gate.txt is missing or empty"
[ -f "$REG/index.txt" ] || fail "registry/index.txt is missing"

build() { # <dir> <target dir>
  (cd "$1" && CARGO_TARGET_DIR="$2" cargo build $PFLAG --locked -p xynthex-cli --bin xynthex)
}
if [ -n "${XYNTHEX_BIN:-}" ]; then
  HEAD_BIN=$XYNTHEX_BIN
else
  HEAD_TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
  build "$ROOT" "$HEAD_TARGET"
  HEAD_BIN="$HEAD_TARGET/$PDIR/xynthex"
fi

# Step 2: verify --gate with the binary of the commit under test, which
# prints the gate entries (the scenario lines and the gate's training
# record's episodes; registry.md section 8).
"$HEAD_BIN" registry gate-ids --registry "$REG" > "$tmp/expected" || fail "verify --gate"
[ -s "$tmp/expected" ] || fail "no gate entry"

ancestor() { git merge-base --is-ancestor "$1" "$HEAD_SHA" 2>/dev/null; }

# The reproduce floor: entries recorded below it are verified only.
FLOOR=""
if [ -n "${REPRO_FLOOR:-}" ]; then
  FLOOR=$(git rev-parse --verify --quiet "$REPRO_FLOOR^{commit}") || fail "REPRO_FLOOR $REPRO_FLOOR is not a commit"
  ancestor "$FLOOR" || fail "REPRO_FLOOR $FLOOR is not an ancestor of $HEAD_SHA"
  echo "reproduce floor: $FLOOR"
fi
# The (entry id, recording commit) pairs the floor commit itself already
# holds in registry/index.txt: only these can be below the floor.
: > "$tmp/floor-index"
if [ -n "$FLOOR" ] && git cat-file -e "$FLOOR:registry/index.txt" 2>/dev/null; then
  git show "$FLOOR:registry/index.txt" | awk '{ print $2, $6 }' | sort -u > "$tmp/floor-index"
fi
# above <c>: no floor, or <c> is the floor or a descendant of it.
above() { [ -z "$FLOOR" ] || git merge-base --is-ancestor "$FLOOR" "$1" 2>/dev/null; }
# below <id> <c>: verified only. The floor commit already records <id> at
# <c>, and <c> is not the floor or a descendant of it (it may be missing
# from the repository). An entry added after the floor is never below it,
# so a recording commit dropped after the floor still fails step 3a.
below() { [ -n "$FLOOR" ] && ! above "$2" && grep -q -x -F "$1 $2" "$tmp/floor-index"; }

# Negative runs (registry.md 10.2), each on a scratch copy of the registry.
mkdir -p "$WORK"
refused() { # <what>: the copy at $WORK/neg must fail verify --gate
  if "$HEAD_BIN" registry gate-ids --registry "$WORK/neg" > /dev/null 2>&1; then
    fail "negative run accepted: $1"
  fi
  echo "negative run refused: $1"
}
copy() { rm -rf "$WORK/neg"; cp -R "$REG" "$WORK/neg"; }
copy; : > "$WORK/neg/gate.txt"; refused "empty gate.txt"
copy
first_scenario=$(grep -m1 '^scenario ' "$REG/gate.txt" || true)
[ -n "$first_scenario" ] || fail "gate.txt has no scenario line"
grep -v -x -F "$first_scenario" "$REG/gate.txt" > "$WORK/neg/gate.txt" || true
refused "gate.txt without $(echo "$first_scenario" | cut -d' ' -f2)"
copy; grep -v '^training ' "$REG/gate.txt" > "$WORK/neg/gate.txt" || true
refused "gate.txt without the training line"
copy
flip_id=$(head -1 "$tmp/expected")
f="$WORK/neg/entries/$flip_id/inputs.xt"
[ -s "$f" ] || fail "gate entry $flip_id has no inputs.xt"
b=$(od -An -tu1 -N1 "$f" | tr -d ' ')
printf "\\$(printf '%03o' $(( b ^ 1 )))" | dd of="$f" bs=1 count=1 conv=notrunc 2>/dev/null
refused "one flipped byte in $flip_id/inputs.xt"
rm -rf "$WORK/neg"
orphan=$(GIT_AUTHOR_NAME=ci GIT_AUTHOR_EMAIL=ci@localhost GIT_COMMITTER_NAME=ci GIT_COMMITTER_EMAIL=ci@localhost \
  git commit-tree --no-gpg-sign "$(git mktree < /dev/null)" -m "registry-reproduce: not an ancestor")
if ancestor "$orphan"; then fail "negative run accepted: non-ancestor commit"; fi
echo "negative run refused: a gate entry commit that is not an ancestor"

# compat <bin> <commit> <id>: the check of registry.md 12.8 on a scratch
# copy of the registry with format 2 files planted beside the entries.
compat() {
  rm -rf "$WORK/neg"; cp -R "$REG" "$WORK/neg"
  f2=$(printf 'xm6-25 format 2' | cksum | cut -d' ' -f1)
  f2=$(printf '%064d' "$f2")
  mkdir -p "$WORK/neg/entries/$f2" "$WORK/neg/training/$f2" "$WORK/neg/benchmark/$f2"
  printf '\002\000format 2 entry record\n' > "$WORK/neg/entries/$f2/entry.xm"
  printf '\002\000format 2 training block\n' > "$WORK/neg/training/$f2/training.xm"
  printf 'benchmark record\n' > "$WORK/neg/benchmark/$f2/benchmark.xm"
  { cat "$REG/gate.txt"; echo "benchmark $f2"; echo "training $f2"; } | sort > "$WORK/neg/gate.txt"
  "$1" registry reproduce --commit "$2" --registry "$WORK/neg" "$3" > "$tmp/compat" 2>&1 \
    || { cat "$tmp/compat"; fail "$2 does not reproduce $3 beside format 2 files"; }
  grep -q "^$3: replay ok, results ok, " "$tmp/compat" || fail "$2 did not reproduce $3 beside format 2 files"
  if "$1" registry reproduce --gate --commit "$2" --registry "$WORK/neg" > /dev/null 2>&1; then
    fail "negative control accepted: --gate at $2 on a registry with a benchmark line"
  fi
  echo "format 2 compatibility at $2: ok, and --gate refused"
  rm -rf "$WORK/neg"
}

# The commits the gate entries record (index.txt column 6).
awk 'NR == FNR { want[$1] = 1; next } ($2 in want) { print $2, $6 }' "$tmp/expected" "$REG/index.txt" | sort -u > "$tmp/at"
missing=$(cut -d' ' -f1 "$tmp/at" | sort -u | comm -23 "$tmp/expected" -)
[ -z "$missing" ] || fail "gate entries not in index.txt: $missing"
# Gate entries recorded below the floor leave the reproduce set; step 2
# verified them.
: > "$tmp/below"
if [ -n "$FLOOR" ]; then
  : > "$tmp/above"
  while read -r id c; do
    if below "$id" "$c"; then echo "$id" >> "$tmp/below"; else echo "$id $c" >> "$tmp/above"; fi
  done < "$tmp/at"
  mv "$tmp/above" "$tmp/at"
  sort -u -o "$tmp/below" "$tmp/below"
  comm -23 "$tmp/expected" "$tmp/below" > "$tmp/want"
  mv "$tmp/want" "$tmp/expected"
fi
commits=$(cut -d' ' -f2 "$tmp/at" | sort -u)

# Step 3a: every commit index.txt records (column 6), gate entry or not,
# is an ancestor of the commit under test, so a squash or a rebase that
# drops an entry's recording commit fails here (ci.md). Commits below the
# floor are skipped: they may not exist here.
nbelow=0
awk '{ print $2, $6 }' "$REG/index.txt" | sort -u > "$tmp/all"
while read -r id c; do
  case "$c" in
    *[!0-9a-f]*) fail "index.txt records '$c', not a 40 hex digit commit" ;;
  esac
  [ ${#c} -eq 40 ] || fail "index.txt records '$c', not a 40 hex digit commit"
  if below "$id" "$c"; then nbelow=$((nbelow + 1)); continue; fi
  ancestor "$c" || fail "index.txt records $c, which is not an ancestor of $HEAD_SHA"
done < "$tmp/all"
if [ -n "$FLOOR" ]; then
  echo "every entry commit in index.txt not below the floor is an ancestor of $HEAD_SHA; $nbelow entries below the floor"
else
  echo "every entry commit in index.txt is an ancestor of $HEAD_SHA"
fi

: > "$tmp/got"
for c in $commits; do
  echo "== entries recorded at $c"
  # Step 3: every entry commit is an ancestor of the commit under test
  # (checked for all of index.txt in step 3a).
  # Step 4: build xynthex at that commit and reproduce its gate entries
  # against the registry of the commit under test.
  wt="$WORK/$c"
  rm -rf "$wt"
  git worktree prune
  git worktree add --detach "$wt" "$c" > /dev/null
  [ "$(pin "$wt")" = "$HEAD_PIN" ] || fail "$c pins rustc '$(pin "$wt")', only $HEAD_PIN is available"
  if [ -n "${XYNTHEX_BIN:-}" ]; then
    bin=$XYNTHEX_BIN
  else
    build "$wt" "$wt/target"
    bin="$wt/target/$PDIR/xynthex"
  fi
  # The binary of the commit under test selected the ids (step 2); the
  # binary of <c> gets them explicitly, with --commit and without --gate,
  # so it reads only those entries' files (registry.md 6 step 4, 12.8).
  ids_at=$(awk -v c="$c" '$2 == c { print $1 }' "$tmp/at")
  { "$bin" registry reproduce --commit "$c" --registry "$REG" $ids_at 2>&1; echo $? > "$tmp/st"; } | tee "$tmp/out"
  st=$(cat "$tmp/st")
  [ "$st" -eq 0 ] || fail "reproduce at $c exited $st"
  sed -n 's/^\([^ :]*\): replay ok, results ok, .*/\1/p' "$tmp/out" >> "$tmp/got"
  # registry.md 12.8: the binary of <c>, called this way, reproduces its
  # entries in a registry that also holds a `benchmark` line, a format 2
  # training record and a format 2 entry, which it cannot read and never
  # reads (one id); and the same binary with --gate on that copy fails,
  # so the control is not vacuous.
  compat "$bin" "$c" "$(echo "$ids_at" | head -1)"
  git worktree remove --force "$wt" || echo "registry-reproduce: could not remove $wt" >&2
  wt=""
done

# Step 5: every gate entry was reproduced.
sort -u -o "$tmp/got" "$tmp/got"
missing=$(comm -23 "$tmp/expected" "$tmp/got")
[ -z "$missing" ] || fail "gate entries not reproduced: $missing"
echo "registry-reproduce: ok, $(wc -l < "$tmp/got" | tr -d ' ') gate entries reproduced at $HEAD_SHA"
if [ -n "$FLOOR" ]; then
  echo "registry-reproduce: $(wc -l < "$tmp/below" | tr -d ' ') gate entries below the floor $FLOOR, verified only"
fi
