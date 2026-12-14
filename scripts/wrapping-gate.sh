#!/usr/bin/env bash
# Wrapping gate (CORE 2.4 rule 5): arithmetic is checked, with no silent
# wrapping. The one exception is hash and generator state, arithmetic
# modulo 2^64 by definition (FNV-1a, SplitMix64, xoshiro256++), in the exact
# files listed in scripts/wrapping-allowlist.txt. Everywhere else it rejects:
#
# - any mention of a `wrapping_*` name, so method calls, UFCS calls
#   (`u64::wrapping_add(a, b)`) and function paths (`fold(0, u64::wrapping_add)`)
#   alike;
# - any mention of a `Wrapping*` name: the `Wrapping` type, its imports and
#   renames (`use std::num::Wrapping as W` is rejected at the `use`);
# - an `overflowing_*`, `carrying_*` or `borrowing_*` call whose overflow flag
#   is dropped. The only accepted form names both results on one line,
#   `let (value, flag) = <receiver>.overflowing_op(...);` (or the UFCS
#   `u64::overflowing_op(...)`): one such call on the line, as the outermost
#   expression (no `(` between `=` and the call, so a parenthesised receiver
#   must be bound first), a flag name that does not start with `_`, and no
#   tuple field access. An unused flag is then an `unused_variables` error
#   under `-D warnings`. Everything else is rejected: `.0` on the result,
#   `let (x, _)`, `let (x, _c)`, a tuple kept whole, a function path, a
#   `match` on the result, a call split over several lines.
#
# Comment lines are ignored. The gate is textual: a `wrapping_*` or
# `Wrapping*` name in a string or a trailing comment is rejected too, and the
# one-line form above is checked on the code before a trailing comment.
#
# Usage: scripts/wrapping-gate.sh DIR...
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "$#" -eq 0 ]; then
    echo "usage: $0 DIR..." >&2
    exit 2
fi

ALLOWLIST=${WRAPPING_ALLOWLIST:-scripts/wrapping-allowlist.txt}
WRAPPING='\bwrapping_[A-Za-z0-9_]*|\bWrapping[A-Za-z0-9_]*'
FLAGGED='\b(overflowing|carrying|borrowing)_[A-Za-z0-9_]*'
IDENT='[A-Za-z_][A-Za-z0-9_]*'
FLAG='[A-Za-z][A-Za-z0-9_]*'
CHECKED="^[[:space:]]*let[[:space:]]+\\([[:space:]]*(mut[[:space:]]+)?$IDENT[[:space:]]*,[[:space:]]*(mut[[:space:]]+)?$FLAG[[:space:]]*\\)[[:space:]]*=[^;(]*$FLAGGED[[:space:]]*\\([^;]*\\);[[:space:]]*$"
FIELD='\)[[:space:]]*\.[0-9]'

allowlisted() {
    local file=$1 entry
    while IFS= read -r entry; do
        case "$entry" in '' | '#'*) continue ;; esac
        [ "$file" = "$entry" ] && return 0
    done <"$ALLOWLIST"
    return 1
}

# Prints the offending lines of one file as `N:line`.
offending() {
    local file=$1 n line code count
    { grep -nE "$WRAPPING|$FLAGGED" "$file" || true; } | while IFS= read -r hit; do
        n=${hit%%:*}
        line=${hit#*:}
        [[ "$line" =~ ^[[:space:]]*// ]] && continue
        if grep -qE "$WRAPPING" <<<"$line"; then
            echo "$hit"
            continue
        fi
        # The one-line form is checked on the code before a trailing `//`
        # comment, so a comment does not change the verdict.
        code=${line%%//*}
        count=$(grep -oE "$FLAGGED" <<<"$code" | wc -l | tr -d ' ')
        if [ "$count" -eq 1 ] && grep -qE "$CHECKED" <<<"$code" && ! grep -qE "$FIELD" <<<"$code"; then
            continue
        fi
        echo "$n:$line"
    done
}

hits=""
while IFS= read -r -d '' file; do
    allowlisted "$file" && continue
    found=$(offending "$file")
    if [ -n "$found" ]; then
        hits+=$(sed "s|^|$file:|" <<<"$found")$'\n'
    fi
done < <(find "$@" -name '*.rs' -print0 | sort -z)

if [ -n "$hits" ]; then
    echo "wrapping gate: silent wrapping is banned outside $ALLOWLIST (CORE 2.4 rule 5):" >&2
    printf '%s' "$hits" >&2
    exit 1
fi
echo "wrapping gate: clean ($*)"
