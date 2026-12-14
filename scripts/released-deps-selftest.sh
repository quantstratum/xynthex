#!/bin/sh
# XM6-09a: the Python part of scripts/released-deps-gate.sh on fixtures.
# The good lock and pyproject pass; each bad one is refused, and for its
# own reason: a missing fixture is an error, never a pass.
set -eu
d=scripts/fixtures/python-deps
gate() { SKIP_CARGO=1 sh scripts/released-deps-gate.sh Cargo.lock "$1" "$2" 2>&1; }
# refused <lock> <toml> <text>: the gate fails and names <text>.
refused() {
  [ -f "$1" ] && [ -f "$2" ] || { echo "released-deps-selftest: missing fixture $1 or $2" >&2; exit 1; }
  if out=$(gate "$1" "$2"); then
    echo "released-deps-selftest: $1 with $2 passes" >&2; exit 1
  fi
  printf '%s\n' "$out" | grep -qF -- "$3" || { echo "released-deps-selftest: $1 with $2 is refused, but not for '$3': $out" >&2; exit 1; }
}
gate "$d/good.lock" "$d/good.toml" >/dev/null || { echo "released-deps-selftest: the good fixtures are refused" >&2; exit 1; }
L="$d/good.lock"
T="$d/good.toml"
refused "$d/git.lock" "$T" "not a pinned release"
refused "$d/path.lock" "$T" "not a pinned release"
refused "$d/url.lock" "$T" "not a pinned release"
refused "$d/index.lock" "$T" "option: --extra-index-url"
refused "$d/nohash.lock" "$T" "(no hash)"
refused "$d/unpinned.lock" "$T" "not a pinned release"
refused "$d/editable.lock" "$T" "option: -e"
refused "$d/self.lock" "$T" "comes from the checkout"
refused "$d/nojoin.lock" "$T" "hash not joined"
refused "$d/comment.lock" "$T" "comment line inside an entry"
refused "$d/dangling.lock" "$T" "ends in a backslash"
refused "$d/selfruns.lock" "$T" "comes from the checkout"
refused "$d/localver.lock" "$T" "not a pinned release"
refused "$d/shorthash.lock" "$T" "option or continuation"
refused "$d/marker.lock" "$T" "in a marker"
refused "$d/empty.lock" "$T" "no requirement"
refused "$L" "$d/direct.toml" "pyproject: 3"
refused "$L" "$d/sources.toml" "table [tool.uv.sources]"
refused "$L" "$d/uvindex.toml" "table [tool.uv]"
refused "$L" "$d/subtable.toml" "table [tool.uv.sources.foo]"
refused "$L" "$d/spaced.toml" "table [ tool.uv.sources ]"
refused "$L" "$d/relpath.toml" "foo @ ../foo"
refused "$L" "$d/urlother.toml" "pyproject: 4"
refused "$L" "$d/authorsurl.toml" "pyproject: 3"
refused "$L" "$d/urldots.toml" "pyproject: 4"
# A pyproject that does not exist is refused, not skipped.
if out=$(gate "$L" "$d/absent.toml"); then
  echo "released-deps-selftest: an absent pyproject passes" >&2; exit 1
fi
printf '%s\n' "$out" | grep -qF "no $d/absent.toml" || { echo "released-deps-selftest: absent pyproject refused for another reason: $out" >&2; exit 1; }
echo "released-deps-selftest: the Python gate refuses every bad fixture for its reason"
