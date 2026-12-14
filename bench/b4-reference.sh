#!/bin/sh
# B4 on a reference host (XM3-19, CORE 14): the sweeps on the shortened
# R-FULL, then the full B4 (5 minutes of warm-up, one measured hour), each
# block with the host load before and after. Run from the repository root:
#
#   PIN="taskset -c 2" sh bench/b4-reference.sh > out.txt 2>&1   # Linux
#   sh bench/b4-reference.sh > out.txt 2>&1                       # macOS
#
# SWEEP_MINUTES (default 1) and ROUNDS (default 5) set the sweep length and
# the rounds of every block; FULL=0 skips the full B4. ONLY=replicas runs
# only the feeds and latency agent sweeps, ONLY=full only the full B4 (the
# nightly job, XM3-21). While a block runs, a line
# `-- sample` records the load and the four busiest processes every
# SAMPLE_SECONDS (default 60), so interference inside a round is visible.
# A failing run (a panic included) stops the script with its status.
set -eu
ROUNDS="${ROUNDS:-5}"
SWEEP_MINUTES="${SWEEP_MINUTES:-1}"
FULL="${FULL:-1}"
ONLY="${ONLY:-}"
PIN="${PIN:-}"
SAMPLE_SECONDS="${SAMPLE_SECONDS:-60}"
OUT="$(mktemp ./bench/b4-out.XXXXXX)"
sp=""
stop_sampler() {
    if [ -n "$sp" ]; then
        # The sampler's pending sleep first, then the sampler.
        pkill -P "$sp" 2>/dev/null || true
        kill "$sp" 2>/dev/null || true
        wait "$sp" 2>/dev/null || true
        sp=""
    fi
}
trap 'stop_sampler; rm -f "$OUT"' EXIT
trap 'stop_sampler; rm -f "$OUT"; exit 130' INT TERM

load() {
    if [ -r /proc/loadavg ]; then cat /proc/loadavg; else sysctl -n vm.loadavg; fi
}

top_cpu() {
    if [ "$(uname -s)" = Darwin ]; then
        ps -Aceo pcpu,comm -r | head -6
    else
        ps -eo pcpu,comm --sort=-pcpu | head -6
    fi
}

system() {
    echo "commit: $(git rev-parse HEAD)"
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    uname -a
    if [ "$(uname -s)" = Darwin ]; then
        sw_vers
        sysctl -n machdep.cpu.brand_string hw.ncpu hw.perflevel0.physicalcpu hw.perflevel1.physicalcpu hw.memsize
        pmset -g batt | head -1
    else
        lscpu | grep -E 'Model name|^CPU\(s\)|Thread|Core|Socket|MHz'
        free -g | head -2
        echo "governor: $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo unavailable)"
        echo "pstate driver: $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_driver 2>/dev/null || echo unavailable)"
    fi
    echo "pin: ${PIN:-none}"
    rustc --version --verbose
}

sampler() {
    while :; do
        sleep "$SAMPLE_SECONDS"
        echo "-- sample $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load) | $(top_cpu | sed -n 2,5p | tr -s ' ' | paste -sd ';' -)"
    done
}

block() {
    name="$1"
    shift
    echo "== $name $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load)"
    top_cpu
    sampler &
    sp=$!
    st=0
    if [ "$(uname -s)" = Darwin ]; then
        /usr/bin/time -l ./target/release/examples/b4 --rounds "$ROUNDS" "$@" > "$OUT" 2>&1 || st=$?
        grep -E '^B4|maximum resident|panicked' "$OUT" || true
    else
        $PIN ./target/release/examples/b4 --rounds "$ROUNDS" "$@" || st=$?
    fi
    stop_sampler
    if [ "$st" -ne 0 ]; then
        echo "== FAILED $name status $st"
        exit "$st"
    fi
    echo "== end $name $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load)"
}

system
cargo build --release --locked -p xynthex-scenarios --example b4
m="--minutes $SWEEP_MINUTES"
replicas() {
    # Feeds with a replica, and agents with their own feed and latency.
    block "feeds-4" $m --feeds 4
    block "feeds-16" $m --feeds 16
    block "latency-10" $m --latency-agents 10
    block "latency-50" $m --latency-agents 50
}
if [ "$ONLY" = full ]; then
    block "b4-full"
    echo "DONE $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load)"
    exit 0
fi
if [ "$ONLY" = replicas ]; then
    block "short-base" $m
    replicas
    echo "DONE $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load)"
    exit 0
fi
# The baseline of the sweeps: B4 as configured (refresh off, 1 s, one
# options maker, one level), shortened.
block "short-base" $m
# Requote interval sweep, refresh on (CORE 14 counts the cancel and
# replace traffic of every series at every requote).
block "refresh-100ms" $m --refresh 1 --requote-ms 100
block "refresh-1s" $m --refresh 1 --requote-ms 1000
block "refresh-5s" $m --refresh 1 --requote-ms 5000
# Options maker count.
block "omm-2" $m --options-mms 2
block "omm-4" $m --options-mms 4
# Resting depth, refresh off.
block "ladder-3" $m --ladder 3
replicas
if [ "$FULL" = 1 ]; then
    block "b4-full"
fi
echo "DONE $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(load)"
