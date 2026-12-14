#!/bin/sh
# XM7-03b (X-M7 plan section 3 and D6): build and check the release asset
# xynthex-0.1.0-benchmark-registry.tar.zst, the benchmark registry of
# 0.1.0 without its content store (docs/user/benchmark.md).
#
# Usage: scripts/benchmark-asset.sh <gate-registry> <out-dir>
#   <gate-registry>  the merged gate registry of the X-M6 exit gate
#                    (X-M6 plan 6.2): FORMAT, index.txt, retired.txt, the
#                    benchmark record, six training records, 730 entries.
#                    It is read only; its store is not used.
#   <out-dir>        where the asset and its .sha256 file are written.
# Run at the root of a checkout of the repository. Environment:
#   XYNTHEX_BIN      the `xynthex` binary for the check (required); built
#                    from a commit after XM7-04.
#   BENCH_ASSET_REV  the commit whose `registry/` gives the five scenario
#                    entries, their index.txt lines and retired.txt
#                    (default HEAD).
#   XYNTHEX_PRIVATE_DENY  passed to scripts/private-refs-gate.sh.
#   TMPDIR           scratch space: about 1 GB (the staged tree, two
#                    packs and the unpacked check).
#
# The asset unpacks to `registry/` with:
#   FORMAT, retired.txt, benchmark/, training/ (copied from the gate
#   registry), entries/ (its 730 entries plus the five scenario entries
#   of registry/gate.txt at BENCH_ASSET_REV), index.txt (both indexes
#   merged, sorted) and a gate.txt of 12 lines: `benchmark`, six
#   `training`, five `scenario`.
# The tar is deterministic: entries sorted by name, mtime 0, owner and
# group 0, modes 0644/0755, no atime or ctime; zstd level 19 on one
# thread. The script packs twice and fails if the two archives differ.
# Then it unpacks the asset into an empty directory and fails unless
#   - scripts/private-refs-gate.sh passes on it (grep -a, file names too);
#   - `xynthex registry verify --gate` prints `verify ok`, one
#     `row <name>: negative` line for each of the five scenarios and the
#     `item 2: negative result` line, and exits 0.
# Needs GNU tar and zstd.
set -eu
LC_ALL=C; export LC_ALL
NAME=xynthex-0.1.0-benchmark-registry.tar.zst
ROWS="expiry-pinning funding-squeeze jump-crash liquidity-withdrawal vol-spike"
fail() { echo "benchmark-asset: $*" >&2; exit 1; }

[ $# -eq 2 ] || fail "usage: $0 <gate-registry> <out-dir>"
src=$(cd "$1" && pwd) || fail "no gate registry at $1"
mkdir -p "$2"; out=$(cd "$2" && pwd)
: "${XYNTHEX_BIN:?set XYNTHEX_BIN to the xynthex binary}"
[ -x "$XYNTHEX_BIN" ] || fail "XYNTHEX_BIN $XYNTHEX_BIN is not executable"
rev="${BENCH_ASSET_REV:-HEAD}"
root=$(git rev-parse --show-toplevel) || fail "not in a git checkout"
TAR=tar
command -v gtar > /dev/null 2>&1 && TAR=gtar
"$TAR" --version 2>/dev/null | grep -q 'GNU tar' || fail "GNU tar is needed"
command -v zstd > /dev/null 2>&1 || fail "zstd is needed"
zstd --version | grep -q 'v1\.5\.7,' || fail "zstd 1.5.7 is needed for the published sha256"
echo "benchmark-asset: $("$TAR" --version | head -1); $(zstd --version)"

work=$(mktemp -d)
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM HUP

# 1. The gate registry as X-M6 6.2 left it.
[ "$(cat "$src/FORMAT")" = "xynthex-registry/1" ] || fail "$src/FORMAT is not xynthex-registry/1"
[ ! -s "$src/gate.txt" ] || fail "$src/gate.txt is not empty: not the X-M6 6.2 gate registry"
[ "$(ls "$src/benchmark" | wc -l)" -eq 1 ] || fail "expected one benchmark record in $src/benchmark"
bench=$(ls "$src/benchmark")
[ -f "$src/benchmark/$bench/benchmark.xm" ] || fail "no benchmark.xm in $src/benchmark/$bench"
for t in $(ls "$src/training"); do
  [ -f "$src/training/$t/training.xm" ] || fail "no training.xm in $src/training/$t"
done
[ "$(ls "$src/training" | wc -l)" -eq 6 ] || fail "expected six training records in $src/training"
[ "$(ls "$src/entries" | wc -l)" -eq 730 ] || fail "expected 730 entries in $src/entries"
for d in "$src"/*; do
  case "${d##*/}" in
    FORMAT|index.txt|gate.txt|retired.txt|benchmark|entries|training) ;;
    *) fail "unexpected file in the gate registry: ${d##*/}" ;;
  esac
done

# 2. The staged registry: the gate registry without its lock, plus the
#    five scenario entries of the repository's gate list.
reg="$work/stage/registry"
mkdir -p "$reg"
cp "$src/FORMAT" "$src/retired.txt" "$reg/"
cp -R "$src/benchmark" "$src/training" "$src/entries" "$reg/"
git -C "$root" show "$rev:registry/retired.txt" | cmp -s - "$reg/retired.txt" \
  || fail "retired.txt of the gate registry differs from $rev"
git -C "$root" show "$rev:registry/gate.txt" | grep '^scenario ' > "$work/scen" || true
[ "$(wc -l < "$work/scen")" -eq 5 ] || fail "registry/gate.txt at $rev has not five scenario lines"
cut -d' ' -f2 "$work/scen" | tr '\n' ' ' | grep -qx "$ROWS " || fail "the scenario lines at $rev are not the five library scenarios"
git -C "$root" show "$rev:registry/index.txt" > "$work/repo-index"
cp "$src/index.txt" "$work/index"
while read -r _ name id; do
  [ ! -e "$reg/entries/$id" ] || fail "scenario entry $id is already in the gate registry"
  git -C "$root" archive --format=tar "$rev" "registry/entries/$id" | "$TAR" -x -C "$work/stage"
  [ -f "$reg/entries/$id/entry.xm" ] || fail "no entry $id ($name) at $rev"
  awk -v id="$id" '$2 == id' "$work/repo-index" > "$work/lines"
  [ -s "$work/lines" ] || fail "no index.txt line for $id at $rev"
  cat "$work/lines" >> "$work/index"
done < "$work/scen"
sort -u "$work/index" > "$reg/index.txt"
{
  echo "benchmark $bench"
  ls "$src/training" | sed 's/^/training /'
  cat "$work/scen"
} | sort > "$reg/gate.txt"
[ "$(wc -l < "$reg/gate.txt")" -eq 12 ] || fail "gate.txt has not 12 lines"
[ "$(ls "$reg/entries" | wc -l)" -eq 735 ] || fail "expected 735 entries in the asset"
find "$reg" -name '.*' | grep -q . && fail "hidden file in the staged registry"
find "$reg" ! -type f ! -type d | grep -q . && fail "symlink or special file in the staged registry"

# 3. Pack, deterministically, twice.
pack() {
  "$TAR" -C "$work/stage" --sort=name --format=pax \
    --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime \
    --mtime=@0 --owner=0 --group=0 --numeric-owner \
    --mode='u=rwX,go=rX,u-s,g-s' -cf "$1.tar" registry || fail "tar failed"
  zstd -q -19 -T1 -o "$1" < "$1.tar" || fail "zstd failed"
  rm -f "$1.tar"
}
pack "$work/a.tar.zst"
pack "$work/b.tar.zst"
cmp -s "$work/a.tar.zst" "$work/b.tar.zst" || fail "two packs of the same tree differ"

# 4. Check the asset as a user gets it.
mkdir "$work/unpacked"
zstd -q -d -o "$work/check.tar" "$work/a.tar.zst" || fail "zstd -d failed"; "$TAR" -x -C "$work/unpacked" -f "$work/check.tar"
[ "$(ls "$work/unpacked")" = registry ] || fail "the asset does not unpack to registry/ alone"
sh "$root/scripts/private-refs-gate.sh" "$work/unpacked" || fail "private references gate failed"
rc=0
"$XYNTHEX_BIN" registry verify --gate --registry "$work/unpacked/registry" > "$work/verify" 2>&1 || rc=$?
cat "$work/verify"
[ "$rc" -eq 0 ] || fail "registry verify --gate exited $rc"
grep -q '^verify ok' "$work/verify" || fail "no verify ok line"
for r in $ROWS; do
  grep -qx "row $r: negative" "$work/verify" || fail "no negative row for $r"
done
[ "$(grep -c '^row ' "$work/verify")" -eq 5 ] || fail "not five rows"
grep -qx "item 2: negative result: $ROWS" "$work/verify" || fail "the item 2 line does not name the five rows"

# 5. Publishable output.
mv "$work/a.tar.zst" "$out/$NAME"
(cd "$out" && sha256sum "$NAME" 2>/dev/null || shasum -a 256 "$NAME") > "$out/$NAME.sha256"
cat "$out/$NAME.sha256"
