#!/bin/sh
# Self test of scripts/private-refs-gate.sh (XM7-04), on planted
# directories with a stand-in deny list. The private-looking literals are
# built at run time, so this file needs no allow list line.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
gate="$here/private-refs-gate.sh"
work=$(mktemp -d)
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT
host=example-private-host
h=/home; u=/Users; at=@; tok=glpat-
printf '# stand-in\n%s\n' "$host" > "$work/deny"
: > "$work/allow"
export XYNTHEX_PRIVATE_DENY="$work/deny" PRIVATE_REFS_ALLOW="$work/allow"

fresh() { rm -rf "$work/t"; mkdir -p "$work/t/sub"; echo "clean text" > "$work/t/sub/a.md"; }
expect() { # expect <0|1> <label> [DIR]
  if "$gate" "${3:-$work/t}" > "$work/out" 2>&1; then got=0; else got=1; fi
  [ "$got" = "$1" ] || { echo "private-refs-selftest: $2: exit $got, want $1" >&2; cat "$work/out" >&2; exit 1; }
}
deny() { printf "$@" > "$work/deny"; }
deny_ok() { printf '# stand-in\n%s\n' "$host" > "$work/deny"; }

fresh; expect 0 "clean tree"
fresh; echo "built on Example-Private-Host" >> "$work/t/sub/a.md"; expect 1 "deny hit in text"
fresh; printf '\000\001%s\000' "$host" > "$work/t/blob.bin"; expect 1 "deny hit in a binary"
# H2: bytes that are not UTF-8 next to the hit.
fresh; printf '\377\376%s\377\n' "$host" > "$work/t/blob.bin"; expect 1 "deny hit next to non UTF-8 bytes"
fresh; printf '\377%s/someone/x\377\n' "$u" > "$work/t/blob.bin"; expect 1 "home path next to non UTF-8 bytes"
fresh; : > "$work/t/sub/run-$host.md"; expect 1 "deny hit in a file name"
fresh; echo "Compiling x ($h/someone/x)" >> "$work/t/sub/a.md"; expect 1 "home path"
fresh; echo "$u/someone/.cargo" >> "$work/t/sub/a.md"; expect 1 "macOS home path"
fresh; echo "mail someone${at}example.org" >> "$work/t/sub/a.md"; expect 1 "email"
fresh; echo "token ${tok}abcdefghijklmnopqrst" >> "$work/t/sub/a.md"; expect 1 "token"
fresh; echo "mail someone${at}example.org" >> "$work/t/sub/a.md"
printf '# reason\n.*/sub/a\\.md\tsomeone@example\\.org\n' > "$work/allow"; expect 0 "allowed hit"
printf '.*/other\\.md|x\tsomeone@example\\.org\n' > "$work/allow"; expect 1 "allow line for another path (anchored alternation)"
: > "$work/allow"
# H1: an invalid pattern and an unreadable file fail.
fresh; deny '%s\nbroken(\n' "$host"; expect 1 "invalid ERE in the deny list"; deny_ok
fresh; echo "clean" > "$work/t/locked.md"; chmod 000 "$work/t/locked.md"
if [ ! -r "$work/t/locked.md" ]; then expect 1 "unreadable file"; fi
chmod 644 "$work/t/locked.md"
# H4: CRLF, BOM and trailing blanks still match; empty lists fail.
fresh; echo "on $host" >> "$work/t/sub/a.md"
deny '%s\r\n' "$host"; expect 1 "CRLF deny list"
deny '\357\273\277%s\n' "$host"; expect 1 "BOM deny list"
deny '%s  \n' "$host"; expect 1 "trailing blanks in the deny list"
fresh; deny '# only comments\n\n'; expect 1 "empty deny list"
fresh; deny_ok; (export XYNTHEX_PRIVATE_DENY_MIN=2; expect 1 "fewer patterns than the minimum")
# H5: a DIR under a home path is clean; symlinks, directories, packed files.
mkdir -p "$work$h/someone"; fresh; mv "$work/t" "$work$h/someone/t"
expect 0 "clean DIR under a home-like path" "$work$h/someone/t"; rm -rf "$work$h"
fresh; ln -s "/srv/$host/x" "$work/t/link"; expect 1 "symlink to a private target"
fresh; mkdir "$work/t/$host"; expect 1 "directory with a private name"
fresh; echo "on $host" | gzip > "$work/t/x.gz"; expect 1 "packed file"
# H6: with no DIR, the committed tree, not the work tree.
repo="$work/repo"; mkdir "$repo"
(
  cd "$repo"
  git init -q; git config user.email t@t; git config user.name t; git config commit.gpgsign false
  echo "on $host" > a.md; git add a.md; git commit -q -m one
  echo "clean" > a.md
  if "$gate" > "$work/out" 2>&1; then echo "private-refs-selftest: committed hit, edited work tree: exit 0, want 1" >&2; exit 1; fi
  git commit -q -am two
  "$gate" > "$work/out" 2>&1 || { echo "private-refs-selftest: clean commit: exit 1, want 0" >&2; cat "$work/out" >&2; exit 1; }
)
fresh; XYNTHEX_PRIVATE_DENY="$work/none"; expect 1 "missing deny list"
echo "private-refs-selftest: ok"
