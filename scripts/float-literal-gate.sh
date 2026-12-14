#!/usr/bin/env bash
# Float literal gate (CORE 2.4 rule 5) for the float free crates
# (xynthex-types, -core, -tape). Clippy bans the f64/f32 types by path and
# forbids float arithmetic and comparisons there, but an inferred float
# from a bare literal (`let x = 1.5; x as u64`) names no type and does no
# arithmetic. This gate rejects float literals: `1.5`, `1.`, `1e3`,
# `2.0_f64`, `1f32`. String literals and comments are ignored; ranges
# (`0..5`), tuple fields (`t.0`), methods on integers (`1.max(2)`) and hex
# literals are not floats.
#
# Usage: scripts/float-literal-gate.sh DIR...
set -euo pipefail

if [ "$#" -eq 0 ]; then
    echo "usage: $0 DIR..." >&2
    exit 2
fi

SUFFIX='(_?f(32|64))'
FLOAT="(^|[^A-Za-z0-9_.])[0-9][0-9_]*(\.[0-9][0-9_]*([eE][+-]?[0-9_]+)?${SUFFIX}?|[eE][+-]?[0-9][0-9_]*${SUFFIX}?|${SUFFIX}|\.([^.A-Za-z_0-9]|$))"

hits=""
while IFS= read -r -d '' file; do
    found=$(sed -E -e 's/"([^"\\]|\\.)*"/""/g' -e 's://.*$::' "$file" \
        | grep -nE "$FLOAT" || true)
    if [ -n "$found" ]; then
        hits+=$(sed "s|^|$file:|" <<<"$found")$'\n'
    fi
done < <(find "$@" -name '*.rs' -print0 | sort -z)

if [ -n "$hits" ]; then
    echo "float literal gate: binary float literals are banned in float free crates (CORE 2.4 rule 5):" >&2
    printf '%s' "$hits" >&2
    exit 1
fi
echo "float literal gate: clean ($*)"
