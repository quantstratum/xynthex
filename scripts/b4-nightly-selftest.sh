#!/bin/sh
# Self test of the nightly B4 verdict (bench/b4-nightly.sh, XM3-21) on
# made-up outputs: pass, regression, busy host, too few samples, failed
# runs (no median, or a median then a non-zero status).
set -u
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
fail=0
check() {
    want="$1"
    shift
    printf '%s\n' "$@" > "$dir/in.txt"
    B4_RESULT="$dir/in.txt" B4_RESULT_STATUS="${ST:-0}" B4_OUT="$dir/out.txt" \
        B4_BASELINE=1.561 sh bench/b4-nightly.sh > /dev/null 2>&1
    got=$?
    if [ "$got" -ne "$want" ]; then
        echo "b4 nightly selftest: expected $want, got $got for: $*"
        fail=1
    fi
}
m() { echo "B4 rounds 5 N median $1 p10 1 p90 1"; }
check 0 "-- sample t load: { 2.10 2 2 } | x" "$(m 1.300)"
check 0 "-- sample t load: 0.55 1 1 1/3 4 | x" "$(m 1.250)"
check 1 "-- sample t load: { 2.10 2 2 } | x" "-- sample t load: { 3.00 2 2 } | x" "$(m 1.200)"
check 3 "-- sample t load: { 6.0 2 2 } | x" "$(m 1.200)"
check 3 "$(m 1.200)"
check 2 "nothing"
# The mean decides, not the maximum: one spike on a quiet host.
check 1 "-- sample t load: { 1 1 1 } | x" "-- sample t load: { 1 1 1 } | x" "-- sample t load: { 8 1 1 } | x" "$(m 1.200)"
# One sample over ten minutes of rounds is too few: unknown.
check 3 "-- sample t load: { 1 1 1 } | x" "B4 round 0 sim 60 s wall 600.0 s (measured 600.0 s) N 0.1" "$(m 1.200)"
# The admission counters line of XM6-15 (ADR 0018) does not touch the verdict.
check 0 "-- sample t load: { 2.10 2 2 } | x" "B4 round 0 admission answered 351368 fallbacks 0 deferred 0 builds 1" "$(m 1.300)"
# A run that printed a median and then failed.
ST=101 check 2 "-- sample t load: { 1 1 1 } | x" "$(m 1.300)"
[ "$fail" -eq 0 ] && echo "b4 nightly selftest: ok"
exit "$fail"
