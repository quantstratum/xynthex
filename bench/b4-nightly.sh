#!/bin/sh
# Nightly B4 (XM3-21, CORE 14): the full B4 by bench/b4-reference.sh, then
# the check against the ADR 0018 value of this machine. Run from the
# repository root:
#
#   B4_BASELINE=2.882 sh bench/b4-nightly.sh
#
# B4_BAND (default 0.20) is the tolerated drop. B4_IDLE_LOAD is the mean
# 1 minute load, over the per-minute samples of the run, above which the
# host counts as busy (default 4: the benchmark's own 1, the M4's system
# daemons about 1.5, and margin). With fewer samples than half the
# minutes the rounds took (SAMPLE_SECONDS, default 60, apart) the host
# state is unknown. The output goes to B4_OUT (default
# b4-nightly.txt); B4_RESULT checks an existing output instead, with
# B4_RESULT_STATUS as the run's exit status (default 0). Exit
# status:
#   0  N median at or above (1 - band) x baseline;
#   1  a drop beyond the band on a quiet host: a regression;
#   2  the run failed (no median);
#   3  a drop beyond the band on a busy host, or with too few load
#      samples: reported, not a regression
#      (the job allows this status to fail).
set -u
export LC_ALL=C
: "${B4_BASELINE:?B4_BASELINE, the ADR 0018 value of this machine}"
B4_BAND="${B4_BAND:-0.20}"
B4_IDLE_LOAD="${B4_IDLE_LOAD:-4}"
B4_OUT="${B4_OUT:-b4-nightly.txt}"

if [ -n "${B4_RESULT:-}" ]; then
    # Check an existing output instead of running (the self test).
    cp "$B4_RESULT" "$B4_OUT"
    st="${B4_RESULT_STATUS:-0}"
else
    ONLY=full sh bench/b4-reference.sh > "$B4_OUT" 2>&1
    st=$?
fi
grep -E '^(==|B4 rounds|B4 round [0-9] sim|DONE)' "$B4_OUT" | cut -c1-200
median=$(sed -n 's/^B4 rounds [0-9]* N median \([0-9.]*\).*/\1/p' "$B4_OUT" | tail -1)
if [ "$st" -ne 0 ] || [ -z "$median" ]; then
    echo "B4 nightly: the run failed (status $st)"
    exit 2
fi
# Mean and maximum 1 minute load over the samples (the macOS form is
# "{ a b c }", the Linux one "a b c ...").
loads=$(sed -n 's/^-- sample [^ ]* load: [{]* *\([0-9.]*\).*/\1/p' "$B4_OUT")
# Expected samples: the rounds' wall seconds over the sampling period.
wall=$(sed -n 's/^B4 round [0-9]* sim [0-9]* s wall \([0-9.]*\) s.*/\1/p' "$B4_OUT" | awk '{ w += $1 } END { print w + 0 }')
verdict=$(echo "$loads" | awk -v m="$median" -v b="$B4_BASELINE" -v band="$B4_BAND" -v idle="$B4_IDLE_LOAD" -v wall="$wall" -v period="${SAMPLE_SECONDS:-60}" '
    NF { n++; s += $1; if ($1 > mx) mx = $1 }
    END {
        mean = n ? s / n : 0
        floor = (1 - band) * b
        enough = n > 0 && 2 * n >= wall / period
        busy = !enough ? "unknown" : (mean > idle ? "busy" : "quiet")
        drop = (m < floor) ? "drop" : "ok"
        printf "%s %s %.3f %.2f %.2f %d %.3f\n", drop, busy, floor, mean, mx, n, m / b
    }')
set -- $verdict
echo "B4 nightly: N median $median, baseline $B4_BASELINE, floor $3 ($B4_BAND band), ratio $7; host $2 (mean 1 minute load $4, max $5 over $6 samples, limit $B4_IDLE_LOAD)"
grep -m1 'input_hash' "$B4_OUT" | sed 's/^B4 round 0 /B4 nightly tape: /'
case "$1:$2" in
    ok:*) exit 0 ;;
    drop:quiet) echo "B4 nightly: REGRESSION"; exit 1 ;;
    *) echo "B4 nightly: below the floor on a busy or unsampled host, not counted as a regression"; exit 3 ;;
esac
