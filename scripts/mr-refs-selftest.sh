#!/bin/sh
# Self test of scripts/mr-refs-gate.sh (XM7-08) on planted directories, a
# planted git repo and the real tree.
# The references are built at run time, so this file holds none.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
gate="$here/mr-refs-gate.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
b=!
m=M; m=${m}R
mq=merge_; mq=${mq}requests
expect() { # expect <0|1> <label> <text> [file]
  rm -rf "$work/t"; mkdir -p "$work/t/sub/deep"
  printf "%s\n" "$3" > "$work/t/${4:-a.rs}"
  if "$gate" "$work/t" > "$work/out" 2>&1; then got=0; else got=1; fi
  [ "$got" = "$1" ] || { echo "mr-refs-selftest: $2: exit $got, want $1" >&2; cat "$work/out" >&2; exit 1; }
}
expect 0 "clean" "/// A review note with no number."
expect 0 "not equal" "if a ${b}= 12 { x(${b}0) }"
expect 0 "macro" "assert${b}(x); vec${b}[1, 2]; println${b}(\"{}\", 10)"
expect 0 "one digit" "/// the value ${b}1 here"
expect 0 "five digits" "/// the value ${b}12345 here"
expect 0 "word before" "/// x${b}123 here"
expect 0 "word ending in the letters" "/// FOR${m}12 or X${m} 3"
expect 1 "review of" "/// (review of ${b}123, M1)"
expect 1 "line start" "${b}82 review: a note"
expect 1 "parenthesis" "// held (${b}1234)."
expect 1 "possessive" "// as ${b}94's tests do"
expect 1 "letters and bang" "// see ${m}${b}123"
expect 1 "letters and space" "// see ${m} 12"
expect 1 "letters and hash" "// see ${m}s #12"
expect 1 "letters glued" "// see ${m}12"
expect 1 "link" "// https://example.org/g/p/-/${mq}/12"
expect 1 "nested markdown" "Review of ${b}123." sub/deep/notes.md
expect 1 "nested toml" "# from ${b}123" sub/deep/Cargo.toml
expect 1 "readme" "Shipped in ${b}123." README.md
# A DIR that does not exist cannot be scanned.
if "$gate" "$work/none" > "$work/out" 2>&1; then
  echo "mr-refs-selftest: missing DIR: exit 0, want 1" >&2; exit 1
fi
# With no DIR, outside any git work tree.
if (cd "$work" && "$gate") > "$work/out" 2>&1; then
  echo "mr-refs-selftest: no work tree: exit 0, want 1" >&2; exit 1
fi
# With no DIR, the files git tracks under crates/ and README.md.
repo="$work/repo"; mkdir -p "$repo/crates/x"
(
  cd "$repo"
  git init -q; git config user.email t@t; git config user.name t; git config commit.gpgsign false
  echo "// held (${b}123)" > crates/x/a.rs; echo "clean" > README.md
  echo "see ${b}123" > other.md
  git add .; git commit -q -m one
  if "$gate" > "$work/out" 2>&1; then echo "mr-refs-selftest: committed hit under crates/: exit 0, want 1" >&2; exit 1; fi
  echo "// held" > crates/x/a.rs; echo "Shipped in ${b}123." > README.md
  if "$gate" > "$work/out" 2>&1; then echo "mr-refs-selftest: hit in README.md: exit 0, want 1" >&2; exit 1; fi
  echo "clean" > README.md
  "$gate" > "$work/out" 2>&1 || { echo "mr-refs-selftest: clean repo (hit outside the scope): exit 1, want 0" >&2; cat "$work/out" >&2; exit 1; }
)
# The tracked tree itself is clean.
(cd "$here/.." && "$gate") > "$work/out" 2>&1 || { echo "mr-refs-selftest: the tree has references" >&2; cat "$work/out" >&2; exit 1; }
echo "mr-refs-selftest: ok"
