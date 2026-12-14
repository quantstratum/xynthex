#!/usr/bin/env bash
# f64 grep gate (CORE 9 item 1), the textual backup of the type-aware clippy
# bans: rejects std f32/f64 transcendental calls (`x.exp()`, `f64::ln(x)`).
# Transcendentals go through the pinned `libm` crate (CORE 2.4 rule 5);
# `sqrt`, `mul_add` and `+ - * /` are correctly rounded and allowed.
#
# Exceptions, covered by scripts/lint-selftest.sh:
# - comment lines;
# - a line ending in `// f64-gate: decimal`: a Decimal method of the same
#   name, for example `Decimal::exp` (ECON 2.3). The forbidden, type aware
#   clippy ban still rejects the line if the call is on an f64.
#
# Usage: scripts/f64-gate.sh DIR...   (exit 1 and a listing on any hit)
set -euo pipefail

if [ "$#" -eq 0 ]; then
    echo "usage: $0 DIR..." >&2
    exit 2
fi

FUNCS='exp|exp2|exp_m1|ln|ln_1p|log|log2|log10|powf|powi|sin|cos|tan|sin_cos|asin|acos|atan|atan2|sinh|cosh|tanh|asinh|acosh|atanh|cbrt|hypot|gamma|ln_gamma'
PATTERN="(\.(${FUNCS})\(|\bf(32|64)::(${FUNCS})\b)"

hits=""
while IFS= read -r -d '' file; do
    found=$(grep -nE "$PATTERN" "$file" \
        | grep -vE '^[0-9]+:[[:space:]]*//' \
        | grep -vE '// f64-gate: decimal[[:space:]]*$' || true)
    if [ -n "$found" ]; then
        hits+=$(sed "s|^|$file:|" <<<"$found")$'\n'
    fi
done < <(find "$@" -name '*.rs' -print0 | sort -z)

if [ -n "$hits" ]; then
    echo "f64 gate: std transcendental calls are banned; use libm (CORE 2.4 rule 5):" >&2
    printf '%s' "$hits" >&2
    exit 1
fi
echo "f64 gate: clean ($*)"
