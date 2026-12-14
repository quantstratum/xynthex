#!/bin/sh
# XM7-08: what goes into a published `.crate` names no internal merge
# request. That is every file under `crates/` and the root README.md,
# which all the crate manifests ship (`readme = "../../README.md"`).
# Matched: `!` followed by two to four digits, as in "review of !123"
# (also `MR!123`); `MR 12`, `MRs #12` and the like; and a
# `merge_requests/12` link. A comment says the idea, not the number.
# `!=` and macros are not matched (a digit must follow the `!`, with no
# word character or `!` before it, `MR` aside). Known false positive: a
# `!12` integer literal (bitwise NOT); write `!(12)` or a named constant.
#
# Usage: scripts/mr-refs-gate.sh [DIR...]
#   no DIR: the files git tracks under crates/ and README.md, in the
#           git work tree of the current directory;
#   DIR:    every file under each DIR (the self test plants them).
# It fails when it cannot scan (no work tree, a missing DIR).
set -eu
LC_ALL=C; export LC_ALL
re='(^|[^A-Za-z0-9_!]|MR)![0-9]{2,4}([^0-9]|$)|(^|[^[:alnum:]_])MRs? ?#?[0-9]|merge_requests/[0-9]'
set +e
if [ "$#" -eq 0 ]; then
  top=$(git rev-parse --show-toplevel 2>/dev/null)
  rc=$?
  if [ "$rc" -eq 0 ]; then
    hits=$(cd "$top" && git grep -n -I -E "$re" -- crates/ README.md)
    rc=$?
  else
    hits=""
  fi
else
  hits=$(grep -rn -I -E "$re" "$@")
  rc=$?
fi
set -e
if [ "$rc" -gt 1 ]; then
  echo "mr-refs-gate: cannot scan (exit $rc)" >&2
  exit 1
fi
if [ -n "$hits" ]; then
  printf "%s\n" "$hits" >&2
  echo "mr-refs-gate: merge request references under crates/ or in README.md (say the idea, not the number)" >&2
  exit 1
fi
echo "mr-refs-gate: ok"
