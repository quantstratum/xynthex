#!/bin/sh
# The serve image's entrypoint loop (docs/design/seal-async.md 7, test 6),
# with a stub `xynthex`, under every shell at hand as `sh` (dash, bash):
# - the classes and the pruning: closed, mismatched and unverifiable runs
#   are never pruned, nor the previous run; a closed run with a staging
#   diag/ left beside it stays closed (the move is finished); the oldest
#   sealed and aborted runs go;
# - the configuration: the async seal, the runs directory, the previous
#   run, the backlog cap and the verifier;
# - exit codes: a run that exits 0 is no failure, XYNTHEX_MAX_FAILURES
#   failures in a row end the entrypoint with 1;
# - continuity: a carry asks the run to continue, and a continued run
#   that fails sets the carry aside as carry.json.bad;
# - SIGTERM: reaches the run, the entrypoint exits 0 at once, and the
#   stopped run is no failure;
# - the edge rate limits: on at their defaults, tuned, off, and a bad
#   value refused at start;
# - a missing verifier tool is refused at start.
# Portable: a stub `ionice` stands in where there is none (macOS).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
entry="$here/../Docker/serve-entrypoint.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() {
    echo "serve-entrypoint-selftest ($shell): $*" >&2
    [ ! -f "$work/log" ] || cat "$work/log" >&2
    [ ! -f "$work/err" ] || cat "$work/err" >&2
    exit 1
}

# The tools the entrypoint uses, in a directory of their own, so one can
# be left out; `ionice` is a pass-through stub where it is missing.
tools="$work/tools"
mkdir -p "$tools"
for t in cat cp date grep head ls mkdir mv nice od rm sed sort tail tr sleep basename dirname; do
    p=$(command -v "$t") || { echo "serve-entrypoint-selftest: no $t" >&2; exit 1; }
    ln -s "$p" "$tools/$t"
done
if p=$(command -v ionice); then
    ln -s "$p" "$tools/ionice"
else
    printf '#!/bin/sh\nshift 2\nexec "$@"\n' > "$tools/ionice"
    chmod +x "$tools/ionice"
fi

# The stub: `serve <conf>` copies its configuration, makes its run
# directory closed (diag/ then pending.json), sleeps STUB_SLEEP seconds
# (a TERM ends it with 0) and exits STUB_CODE.
cat > "$work/xynthex" << 'STUB'
#!/bin/sh
[ "$1" = serve ] || exit 9
cp "$2" "$STUB_DIR/conf.$$"
dir=$(sed -n 's/.*"run_dir": "\([^"]*\)".*/\1/p' "$2")
mkdir "$dir" "$dir/diag"
echo '{"runId":"r"}' > "$dir/pending.json"
echo "serve $(basename "$dir")" >> "$STUB_DIR/log"
trap 'echo "term $(basename "$dir")" >> "$STUB_DIR/log"; exit 0' TERM
i=0
while [ "$i" -lt "${STUB_SLEEP:-0}" ]; do
    sleep 1 &
    wait $! || true
    i=$((i + 1))
done
exit "${STUB_CODE:-0}"
STUB
chmod +x "$work/xynthex"
printf '%s\n' "op-token-0123456789abcdefghij" > "$work/op"
printf '%s\n' "100 acc-token-0123456789abcdefghij" > "$work/acc"

# entry <shell> [VAR=value...]: one entrypoint in the background; its pid
# in $pid.
entry_bg() {
    sh_cmd=$1
    shift
    env PATH="$tools" XYNTHEX_BIN="$work/xynthex" STUB_DIR="$work" \
        XYNTHEX_RUNS_DIR="$runs" XYNTHEX_CONFIG_DIR="$work/conf" \
        XYNTHEX_OPERATOR_TOKEN_FILE="$work/op" XYNTHEX_ACCOUNT_TOKENS_FILE="$work/acc" \
        "$@" $sh_cmd "$entry" 2> "$work/err" &
    pid=$!
}

# wait_for <seconds> <pid>: its exit status, or 124 if it is still running.
wait_for() {
    i=0
    while kill -0 "$2" 2>/dev/null; do
        [ "$i" -lt $(($1 * 10)) ] || return 124
        sleep 0.1
        i=$((i + 1))
    done
    st=0
    wait "$2" || st=$?
    return $st
}

check_shell() {
    shell=$1
    rm -rf "$work/runs" "$work/conf" "$work/log" "$work/err" "$work"/conf.*
    runs="$work/runs"
    mkdir -p "$runs"
    : > "$work/log"

    # --- Classes and pruning, one pass. -------------------------------
    sealed_run() { mkdir "$runs/$1"; echo '{"results":{}}' > "$runs/$1/manifest.json"; }
    sealed_run 20260101T000000Z
    sealed_run 20260101T000100Z
    sealed_run 20260101T000200Z
    mkdir "$runs/20260101T000300Z"
    echo '{"runId":"p"}' > "$runs/20260101T000300Z/pending.json"
    mkdir "$runs/20260101T000310Z" "$runs/20260101T000310Z.diag-staging"
    echo '{"runId":"q"}' > "$runs/20260101T000310Z/pending.json"
    mkdir "$runs/20260101T000400Z"
    echo '{}' > "$runs/20260101T000400Z/mismatch.json"
    mkdir "$runs/20260101T000410Z"
    echo '{}' > "$runs/20260101T000410Z/unverifiable.json"
    mkdir "$runs/20260101T000500Z" "$runs/20260101T000600Z" "$runs/20260101T000700Z"
    sealed_run 20260101T000800Z
    entry_bg "$shell" XYNTHEX_ONCE=1 XYNTHEX_KEEP_RUNS=2 XYNTHEX_KEEP_ABORTED=1 XYNTHEX_MAX_PENDING=3
    wait_for 20 "$pid" || fail "one pass exited $?"
    [ -d "$runs/20260101T000300Z" ] || fail "a closed run was pruned"
    [ -d "$runs/20260101T000310Z/diag" ] || fail "a closed run's staging diag/ was not moved in"
    [ ! -e "$runs/20260101T000310Z.diag-staging" ] || fail "a closed run's staging was left"
    [ -d "$runs/20260101T000400Z" ] || fail "a mismatched run was pruned"
    [ -d "$runs/20260101T000410Z" ] || fail "an unverifiable run was pruned"
    [ -d "$runs/20260101T000800Z" ] || fail "the previous run was pruned"
    [ -d "$runs/20260101T000200Z" ] || fail "the newest older sealed run was pruned"
    [ ! -e "$runs/20260101T000100Z" ] || fail "an old sealed run was kept"
    [ ! -e "$runs/20260101T000000Z" ] || fail "the oldest sealed run was kept"
    [ ! -e "$runs/20260101T000500Z" ] || fail "an old aborted run was kept"
    [ -d "$runs/20260101T000700Z" ] || fail "the newest aborted run was pruned"
    conf=$(cat "$work"/conf.*)
    for want in '"seal": "async"' "\"runs_dir\": \"$runs\"" \
        "\"previous_run\": \"$runs/20260101T000800Z\"" '"max_pending": 3' \
        "\"verifier\": [ \"nice\", \"-n\", \"19\", \"ionice\", \"-c3\", \"$work/xynthex\", \"verify\", \"--next\" ]"; do
        case $conf in *"$want"*) ;; *) fail "the configuration lacks $want" ;; esac
    done
    [ ! -e "$work/conf/config.json" ] || fail "the configuration was left in memory"
    case $conf in *'"continue"'*) fail "continue without a carry" ;; esac
    case $conf in *'"history": true,'*) ;; *) fail "the store is not on by default" ;; esac
    # The edge rate limits are on by default, at the documented defaults,
    # with no trusted proxy (issue #27).
    for want in '"rate_limits": {' '"order_entry": { "per_key": { "rate": 50, "burst": 250 }' \
        '"per_ip": { "rate": 100, "burst": 500 }' '"rest": { "per_key": { "rate": 20, "burst": 100 }' \
        '"per_ip": { "rate": 50, "burst": 250 }' '"trusted_proxies": [  ]'; do
        case $conf in *"$want"*) ;; *) fail "the configuration lacks $want" ;; esac
    done

    # --- Rate limits: tuned, trusted proxies listed, or off. ----------
    rm -f "$work"/conf.*
    entry_bg "$shell" XYNTHEX_ONCE=1 XYNTHEX_ORDER_RATE_PER_KEY=5 \
        XYNTHEX_TRUSTED_PROXIES="private, 203.0.113.0/24"
    wait_for 20 "$pid" || fail "a pass with tuned limits exited $?"
    conf=$(cat "$work"/conf.*)
    for want in '"per_key": { "rate": 5, "burst": 250 }' \
        '"trusted_proxies": [ "private", "203.0.113.0/24" ]'; do
        case $conf in *"$want"*) ;; *) fail "the configuration lacks $want" ;; esac
    done
    rm -f "$work"/conf.*
    entry_bg "$shell" XYNTHEX_ONCE=1 XYNTHEX_RATE_LIMITS=0
    wait_for 20 "$pid" || fail "a pass without limits exited $?"
    case $(cat "$work"/conf.*) in *'"rate_limits"'*) fail "XYNTHEX_RATE_LIMITS=0 kept the limits" ;; esac
    for bad in "XYNTHEX_RATE_LIMITS=on:XYNTHEX_RATE_LIMITS must be 0 or 1" \
        "XYNTHEX_REST_BURST_PER_IP=-1:XYNTHEX_REST_BURST_PER_IP must be an integer" \
        "XYNTHEX_TRUSTED_PROXIES=10.0.0.0/8\";x:not an address block"; do
        entry_bg "$shell" XYNTHEX_ONCE=1 "${bad%%:*}"
        st=0
        wait_for 20 "$pid" || st=$?
        [ "$st" -eq 2 ] || fail "${bad%%:*}: exit $st, not 2"
        grep -q "${bad#*:}" "$work/err" || fail "${bad%%:*}: not said"
    done

    # --- Soft continuity: a carry asks the next run to continue. -------
    rm -f "$work"/conf.*
    echo '{ "version": 2, "t": "1", "index": "1000", "fundamental": "1000", "preset": "seconds", "identity": "x" }' > "$runs/carry.json"
    entry_bg "$shell" XYNTHEX_ONCE=1 XYNTHEX_HISTORY=0
    wait_for 20 "$pid" || fail "a pass with a carry exited $?"
    case $(cat "$work"/conf.*) in *'"continue": true'*) ;; *) fail "a carry did not ask to continue" ;; esac
    case $(cat "$work"/conf.*) in *'"history"'*) fail "XYNTHEX_HISTORY=0 kept the store" ;; esac
    [ -f "$runs/carry.json" ] || fail "the carry was removed"
    # A run that continued and failed sets the carry aside.
    rm -f "$work"/conf.*
    entry_bg "$shell" XYNTHEX_ONCE=1 STUB_CODE=3
    wait_for 20 "$pid" || fail "a failed continued pass exited $?"
    [ ! -e "$runs/carry.json" ] || fail "the carry of a failed run was kept"
    [ -f "$runs/carry.json.bad" ] || fail "the carry of a failed run was not set aside"
    grep -q "carry.json moved to carry.json.bad" "$work/err" || fail "no warning for the set aside carry"
    rm -f "$runs/carry.json.bad"

    # --- Exit codes: failures in a row end it. ------------------------
    rm -f "$work"/conf.*
    echo '{ "version": 1, "revision": 1, "actors": null }' > "$runs/roster.json"
    entry_bg "$shell" STUB_CODE=1 XYNTHEX_MAX_FAILURES=2
    st=0
    wait_for 20 "$pid" || st=$?
    [ "$st" -eq 1 ] || fail "two failed runs in a row: exit $st, not 1"
    grep -q "exited 1 (2 in a row)" "$work/err" || fail "the failures are not counted"
    # The second one sets the stored roster aside.
    [ ! -e "$runs/roster.json" ] || fail "the roster of two failed runs was kept"
    [ -f "$runs/roster.json.bad" ] || fail "the roster of two failed runs was not set aside"
    rm -f "$runs/roster.json.bad"
    # A run that exits 0 is no failure (bash as sh once counted 127).
    entry_bg "$shell" XYNTHEX_ONCE=1
    wait_for 20 "$pid" || fail "a clean pass exited $?"
    grep -q "in a row" "$work/err" && fail "a clean run was counted as a failure"

    # --- SIGTERM: reaches the run, exits at once, no failure. ---------
    : > "$work/log"
    entry_bg "$shell" STUB_SLEEP=60 XYNTHEX_MAX_FAILURES=1
    i=0
    until grep -q '^serve ' "$work/log"; do
        [ "$i" -lt 100 ] || fail "no run started"
        sleep 0.1
        i=$((i + 1))
    done
    kill -TERM "$pid"
    st=0
    wait_for 5 "$pid" || st=$?
    [ "$st" -ne 124 ] || fail "SIGTERM: still running after 5 s"
    [ "$st" -eq 0 ] || fail "SIGTERM: exit $st, not 0"
    grep -q '^term ' "$work/log" || fail "SIGTERM did not reach the run"
    [ "$(grep -c '^serve ' "$work/log")" -eq 1 ] || fail "a run started after SIGTERM"

    # --- A bad XYNTHEX_HISTORY is refused at start. --------------------
    entry_bg "$shell" XYNTHEX_ONCE=1 XYNTHEX_HISTORY=yes
    st=0
    wait_for 20 "$pid" || st=$?
    [ "$st" -eq 2 ] || fail "XYNTHEX_HISTORY=yes: exit $st, not 2"
    grep -q "XYNTHEX_HISTORY must be 0 or 1" "$work/err" || fail "XYNTHEX_HISTORY=yes: not said"

    # --- A missing verifier tool is refused at start. -----------------
    mv "$tools/ionice" "$tools/ionice.off"
    entry_bg "$shell" XYNTHEX_ONCE=1
    st=0
    wait_for 20 "$pid" || st=$?
    mv "$tools/ionice.off" "$tools/ionice"
    [ "$st" -eq 2 ] || fail "no ionice: exit $st, not 2"
    grep -q "ionice is missing" "$work/err" || fail "no ionice: not said"
    echo "serve-entrypoint-selftest: ok ($shell)"
}

ran=""
for sh_path in dash bash; do
    p=$(command -v "$sh_path") || continue
    # bash as `sh` (POSIX mode), as an image whose /bin/sh is bash runs it.
    case $sh_path in bash) check_shell "$p --posix" ;; *) check_shell "$p" ;; esac
    ran=1
done
[ -n "$ran" ] || check_shell "$(command -v sh)"
