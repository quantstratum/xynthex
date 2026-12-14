#!/bin/sh
# X-M5 plan section 6 item 6 (vision 4.8; XM5-18): every package of
# Cargo.lock that is not a member of this workspace is a published
# crates.io release; no git, path or other registry source. XM6-09a
# (vision 4.8): every Python package of the hash pinned lock is a PyPI
# release pinned `==` with its hashes; no git, path or URL source, no other
# index, and never `xynthex-rl-py` itself (the gate builds its wheel from
# the recording checkout); the package's `pyproject.toml` has no direct
# reference either.
# Usage: scripts/released-deps-gate.sh [Cargo.lock [requirements.lock [pyproject.toml]]]
# `SKIP_CARGO=1` checks only the Python files (the self test).
set -eu
LOCK="${1:-Cargo.lock}"
PY_LOCK="${2:-crates/xynthex-rl-py/requirements.lock}"
PY_PROJECT="${3:-crates/xynthex-rl-py/pyproject.toml}"

[ -f "$PY_PROJECT" ] || { echo "released-deps-gate: no $PY_PROJECT" >&2; exit 1; }
# The Python lock: one requirement per entry, `name==version`, an optional
# environment marker, then `--hash=sha256:` lines joined by backslashes
# (pip ignores a hash that no backslash joins to its requirement).
py_bad=$(awk '
  function flush() {
    if (req != "" && hashes == 0) print req " (no hash)"
    req = ""; hashes = 0
  }
  {
    joined = cont; cont = ($0 ~ /\\$/)
    line = $0; sub(/[ \t]*\\$/, "", line); sub(/^[ \t]+/, "", line)
  }
  line == "" || line ~ /^#/ {
    if (joined || cont) print "blank or comment line inside an entry, line " NR
    cont = 0; next
  }
  line ~ /^--hash=sha256:[0-9a-f]+$/ && length(line) == 78 {
    if (req == "" || !joined) print "hash not joined to a requirement, line " NR
    else hashes++
    next
  }
  /^[ \t]/ || joined { print "option or continuation: " line; next }
  line ~ /^-/ { flush(); print "option: " line; next }
  {
    flush(); req = line; n++
    if (line ~ /;.*(--|@|:\/\/)/) print "option or URL in a marker: " line
    spec = line; sub(/[ \t]*;.*$/, "", spec)
    if (spec !~ /^[A-Za-z0-9][A-Za-z0-9._-]*(\[[A-Za-z0-9,._-]*\])?==[A-Za-z0-9.!_-]+$/)
      print "not a pinned release: " line
    name = spec; sub(/[\[=].*$/, "", name); name = tolower(name); gsub(/[-._]+/, "-", name)
    if (name == "xynthex-rl-py") print "xynthex-rl-py comes from the checkout: " line
  }
  END { flush(); if (cont) print "the lock ends in a backslash"; if (n == 0) print "no requirement in the lock" }
' "$PY_LOCK")
# The pyproject: only the tables the package needs (so no `tool.uv`, no
# index, no source), and no direct reference, URL or dotted `tool.` key.
# XM7-06: the extras table `[project.optional-dependencies]` (under the same
# rules), and two exceptions for the PyPI metadata: `[project.urls]`, whose
# values are links into the public repository and nothing else (no `.` or
# `..` segment), and an `authors` line of `[project]` whose only `@` is in an `email = "..."` value.
py_proj=$(awk '
  /^[ \t]*#/ { next }
  /^[ \t]*\[/ {
    t = $0; gsub(/[ \t]/, "", t); table = t
    if (t != "[build-system]" && t != "[project]" && t != "[tool.maturin]" && t != "[project.urls]" && t != "[project.optional-dependencies]") print "pyproject: " NR ": table " $0
    next
  }
  table == "[project.urls]" {
    if ($0 !~ /^[ \t]*$/ && ($0 !~ /^[ \t]*"?[A-Za-z][A-Za-z0-9 _.-]*"?[ \t]*=[ \t]*"https:\/\/github\.com\/quantstratum\/xynthex(\/[A-Za-z0-9_.\/#-]*)?"[ \t]*$/ || $0 ~ /\/\.\.?(\/|")/)) print "pyproject: " NR ": " $0
    next
  }
  table == "[project]" && /^[ \t]*authors[ \t]*=/ {
    l = $0; gsub(/email[ \t]*=[ \t]*"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+"/, "", l)
    if (l ~ /@|git\+|file:|:\/\//) print "pyproject: " NR ": " $0
    next
  }
  /@|git\+|file:|:\/\/|^[ \t]*"?tool"?[ \t]*\./ { print "pyproject: " NR ": " $0 }
' "$PY_PROJECT")
py_bad=$(printf '%s\n%s\n' "$py_bad" "$py_proj" | sed '/^$/d')
if [ -n "$py_bad" ]; then
  echo "released-deps-gate: not a published PyPI release pinned with its hashes:" >&2
  echo "$py_bad" >&2
  exit 1
fi
echo "released-deps-gate: every package of $PY_LOCK is a pinned PyPI release with its hashes"
[ "${SKIP_CARGO:-}" = 1 ] && exit 0

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
# The workspace members, from cargo metadata of the root manifest (run at
# the root of the checkout): never a crate found elsewhere in the tree,
# such as the CI cargo cache.
WS_MANIFEST="${WS_MANIFEST:-Cargo.toml}"
# A member id is `path+file://<dir>#<version>`, or `...#<name>@<version>`
# when the name is not the directory's.
cargo metadata --no-deps --format-version 1 --manifest-path "$WS_MANIFEST" |
  grep -o '"workspace_members":\[[^]]*\]' | tr ',' '\n' |
  sed -n 's/.*\/\([^/#]*\)#\([^"@]*@\)\{0,1\}.*/\1 \2/p' |
  awk '{ if ($2 != "") { sub(/@$/, "", $2); print $2 } else print $1 }' | sort -u > "$tmp"
[ -s "$tmp" ] || { echo "released-deps-gate: no workspace member" >&2; exit 1; }
bad=$(awk '
  FILENAME == ARGV[1] { ws[$1] = 1; next }
  function check() {
    if (name == "") return
    if (source == "") { if (!(name in ws)) print name " " version " (no source)" }
    else if (source != "\"registry+https://github.com/rust-lang/crates.io-index\"") print name " " version " " source
  }
  /^\[\[package\]\]/ { check(); name = ""; version = ""; source = "" }
  /^name = / { name = $3; gsub(/"/, "", name) }
  /^version = / { version = $3; gsub(/"/, "", version) }
  /^source = / { source = $3 }
  END { check() }
' "$tmp" "$LOCK")
if [ -n "$bad" ]; then
  echo "released-deps-gate: not a published crates.io release:" >&2
  echo "$bad" >&2
  exit 1
fi
echo "released-deps-gate: every non workspace package of $LOCK is a crates.io release"
