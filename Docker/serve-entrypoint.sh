#!/bin/sh
# The entrypoint of the xynthex serve image (docs/deploy.md): a serve run
# seals when it ends and its run directory must not exist beforehand, so
# each start makes a fresh timestamped run directory under XYNTHEX_RUNS_DIR,
# writes the serve configuration from the secret files to memory
# (/dev/shm) and runs `xynthex serve`, in a loop: each run is closed (its
# inputs and live output hash written, docs/design/seal-async.md) and the
# next run starts at once. `serve` keeps one verifier alive while closed
# runs wait (`xynthex verify --next`, at nice 19 and idle IO priority, one
# at a time through the runs directory's lock), which seals them in the
# background. The orchestrator's restart policy is the backstop: the
# entrypoint exits after XYNTHEX_MAX_FAILURES failed runs in a row, or on
# SIGTERM (which stops the current run first).
#
# Everything is checked before anything is deleted. Then the oldest sealed
# runs (a run directory with a manifest.json) are removed so that at most
# XYNTHEX_KEEP_RUNS of them remain, the previous run always among them (runs
# sealed by the verifier since the last pass are counted at the next one).
# What an aborted or killed run left (a `<name>.diag-staging` directory, or
# a run directory without pending.json nor a manifest) is pruned on its
# own, to the newest XYNTHEX_KEEP_ABORTED, and never counts against the
# sealed runs. A closed run waiting for its verification (pending.json),
# one whose replay differed (mismatch.json) and one that could not be
# verified (unverifiable.json) are never pruned. No secret is ever
# printed.
set -eu
# No globbing: tokens and lines are split on blanks only.
set -f

runs=${XYNTHEX_RUNS_DIR:-/data/runs}
keep=${XYNTHEX_KEEP_RUNS:-20}
keep_aborted=${XYNTHEX_KEEP_ABORTED:-5}
conf_dir=${XYNTHEX_CONFIG_DIR:-/dev/shm/xynthex}
preset=${XYNTHEX_PRESET:-seconds}
length=${XYNTHEX_LENGTH-1200}
seed=${XYNTHEX_SEED:-}
speed=${XYNTHEX_SPEED:-1}
cash=${XYNTHEX_ACCOUNT_CASH:-10000000000000}
base=${XYNTHEX_ACCOUNT_BASE:-100000}
stop_grace_ms=${XYNTHEX_STOP_GRACE_MS:-60000}
max_pending=${XYNTHEX_MAX_PENDING:-2}
max_failures=${XYNTHEX_MAX_FAILURES:-5}
# The history store (XM9-M1b): 1 writes `"history": true` (the store at
# <runs_dir>/history.db, on the runs volume), 0 leaves it out.
history=${XYNTHEX_HISTORY:-1}
# The edge rate limits (issue #27, docs/adr "edge rate limits"): order
# entry over every protocol and REST, per account (key) and per client
# address (IP); a rate a second sustained and a burst at once. 1 turns
# them on (the default), 0 leaves them out; a rate or burst of 0 is no
# limit for that bucket. XYNTHEX_TRUSTED_PROXIES lists the proxies whose
# X-Forwarded-For the REST and WS edge reads (address blocks, comma or
# blank separated, `private` for every private and local block); empty
# by default: no header is trusted.
rate_limits=${XYNTHEX_RATE_LIMITS:-1}
order_rate_key=${XYNTHEX_ORDER_RATE_PER_KEY:-50}
order_burst_key=${XYNTHEX_ORDER_BURST_PER_KEY:-250}
order_rate_ip=${XYNTHEX_ORDER_RATE_PER_IP:-100}
order_burst_ip=${XYNTHEX_ORDER_BURST_PER_IP:-500}
rest_rate_key=${XYNTHEX_REST_RATE_PER_KEY:-20}
rest_burst_key=${XYNTHEX_REST_BURST_PER_KEY:-100}
rest_rate_ip=${XYNTHEX_REST_RATE_PER_IP:-50}
rest_burst_ip=${XYNTHEX_REST_BURST_PER_IP:-250}
trusted_proxies=${XYNTHEX_TRUSTED_PROXIES:-}
# The binary (a test points it at a stub) and one pass only (tests).
xynthex=${XYNTHEX_BIN:-/usr/local/bin/xynthex}
once=${XYNTHEX_ONCE:-}
op_file=${XYNTHEX_OPERATOR_TOKEN_FILE:-/run/secrets/xynthex_operator_token}
acc_file=${XYNTHEX_ACCOUNT_TOKENS_FILE:-/run/secrets/xynthex_account_tokens}
min_token=24

die() {
    echo "serve-entrypoint: $*" >&2
    exit 2
}

# The verifier's tools: without them `serve` could not start it, and closed
# runs would wait for ever. Refused at start, loudly.
for tool in nice ionice od; do
    command -v "$tool" > /dev/null 2>&1 || die "$tool is missing: the verifier cannot run"
done

is_uint() {
    case $1 in '' | *[!0-9]*) return 1 ;; esac
}

# A token goes into the JSON as is: only characters that need no escaping,
# at least $min_token of them.
check_token() {
    case $1 in
        *[!A-Za-z0-9._~+/=-]*) die "$2: a character outside [A-Za-z0-9._~+/=-]" ;;
    esac
    [ "${#1}" -ge "$min_token" ] || die "$2: shorter than $min_token characters"
}

# --- Checks: nothing is deleted before they all pass. -------------------
is_uint "$keep" && [ "$keep" -ge 1 ] || die "XYNTHEX_KEEP_RUNS must be a positive integer"
is_uint "$keep_aborted" || die "XYNTHEX_KEEP_ABORTED must be an integer"
is_uint "$cash" || die "XYNTHEX_ACCOUNT_CASH must be an integer"
is_uint "$base" || die "XYNTHEX_ACCOUNT_BASE must be an integer"
is_uint "$stop_grace_ms" || die "XYNTHEX_STOP_GRACE_MS must be an integer"
is_uint "$max_pending" && [ "$max_pending" -ge 1 ] || die "XYNTHEX_MAX_PENDING must be a positive integer"
is_uint "$max_failures" && [ "$max_failures" -ge 1 ] || die "XYNTHEX_MAX_FAILURES must be a positive integer"
case $history in 0 | 1) ;; *) die "XYNTHEX_HISTORY must be 0 or 1" ;; esac
case $rate_limits in 0 | 1) ;; *) die "XYNTHEX_RATE_LIMITS must be 0 or 1" ;; esac
# A rate or a burst: an integer of at most 9 digits (it fits a u32).
check_count() {
    is_uint "$2" && [ "${#2}" -le 9 ] || die "XYNTHEX_$1 must be an integer"
}
check_count ORDER_RATE_PER_KEY "$order_rate_key"
check_count ORDER_BURST_PER_KEY "$order_burst_key"
check_count ORDER_RATE_PER_IP "$order_rate_ip"
check_count ORDER_BURST_PER_IP "$order_burst_ip"
check_count REST_RATE_PER_KEY "$rest_rate_key"
check_count REST_BURST_PER_KEY "$rest_burst_key"
check_count REST_RATE_PER_IP "$rest_rate_ip"
check_count REST_BURST_PER_IP "$rest_burst_ip"
# The trusted proxies as a JSON array: each an address block or `private`.
proxies_json=""
for net in $(printf '%s\n' "$trusted_proxies" | tr ',' ' '); do
    case $net in
        private) ;;
        *[!0-9A-Fa-f:./]* | */*/*) die "XYNTHEX_TRUSTED_PROXIES: not an address block: $net" ;;
    esac
    proxies_json="$proxies_json${proxies_json:+, }\"$net\""
done
rate_limits_field=""
if [ "$rate_limits" = 1 ]; then
    rate_limits_field="\"rate_limits\": {
      \"order_entry\": { \"per_key\": { \"rate\": $order_rate_key, \"burst\": $order_burst_key },
                       \"per_ip\": { \"rate\": $order_rate_ip, \"burst\": $order_burst_ip } },
      \"rest\": { \"per_key\": { \"rate\": $rest_rate_key, \"burst\": $rest_burst_key },
                \"per_ip\": { \"rate\": $rest_rate_ip, \"burst\": $rest_burst_ip } },
      \"trusted_proxies\": [ $proxies_json ] },"
fi
[ -z "$length" ] || is_uint "$length" || die "XYNTHEX_LENGTH must be an integer"
# The default seed is drawn from the kernel's CSPRNG, not the clock: a
# time-derived seed is guessable from the run's public start time and id
# (the run id is a UUIDv5 of the scenario and the seed), and the seed gives
# away the run's exogenous path. It is printed only to this container's
# log, the operator's. An explicit XYNTHEX_SEED still wins.
[ -z "$seed" ] || is_uint "$seed" || die "XYNTHEX_SEED must be an integer"
fixed_seed=$seed
# A positive decimal (`serve` checks the range it accepts).
printf '%s\n' "$speed" | grep -Eq '^[0-9]+(\.[0-9]+)?$' || die "XYNTHEX_SPEED must be a decimal such as 1 or 1.5"
printf '%s\n' "$speed" | grep -Eq '^0+(\.0+)?$' && die "XYNTHEX_SPEED must be above 0"

case $preset in
    seconds | short | rm3_days)
        is_uint "$length" && [ "$length" -ge 1 ] || die "XYNTHEX_PRESET=$preset needs XYNTHEX_LENGTH"
        ;;
    rm3 | b4) ;;
    *) die "XYNTHEX_PRESET: one of b4, rm3, seconds, short, rm3_days" ;;
esac
# The scenario of one run, with its seed.
scenario_of() {
    case $preset in
        seconds | short | rm3_days) echo "{ \"preset\": \"$preset\", \"seed\": $1, \"length\": $length }" ;;
        *) echo "{ \"preset\": \"$preset\", \"seed\": $1 }" ;;
    esac
}
[ -r "$op_file" ] || die "no operator token file at $op_file"
op_token=$(tr -d ' \r\n\t' < "$op_file")
check_token "$op_token" "the operator token"
[ -r "$acc_file" ] || die "no account tokens file at $acc_file"

# The external accounts: one `<account> <token>` a line (`#` comments). The
# token is the account's WS and REST token and its FIX and SBE order entry
# secret (the WS edge checks an account token against that secret). The
# FIX SenderCompID of account N is ACCN. Accounts and tokens are unique,
# and no account token is the operator token.
external=""
tokens=""
comp_ids=""
seen_accounts=" "
seen_tokens=" $op_token "
n=0
while IFS= read -r line || [ -n "$line" ]; do
    line=$(printf '%s' "$line" | tr -d '\r')
    case $line in '' | '#'*) continue ;; esac
    set -- $line
    [ $# -eq 2 ] || die "account tokens: a line is not '<account> <token>'"
    account=$1
    is_uint "$account" && [ "$account" -ge 100 ] && [ "$account" -le 999 ] ||
        die "account tokens: an account id outside 100..999"
    check_token "$2" "the token of account $account"
    case $seen_accounts in *" $account "*) die "account tokens: account $account twice" ;; esac
    case $seen_tokens in *" $2 "*) die "account tokens: the token of account $account is not unique" ;; esac
    seen_accounts="$seen_accounts$account "
    seen_tokens="$seen_tokens$2 "
    sep=","
    [ "$n" -gt 0 ] || sep=""
    external="$external$sep
    { \"account\": $account, \"cash\": \"$cash\", \"base\": \"$base\", \"inbound_latency_ns\": 0, \"max_sessions\": 2, \"cancel_on_disconnect\": true, \"feed\": 1 }"
    tokens="$tokens$sep \"$account\": \"$2\""
    # Two interactive sessions (max_sessions 2; the run adds the REST
    # slot apart, ADR 0022) and one FIX CompID for each (the FIX edge
    # refuses fewer): ACC<account> and ACC<account>-2.
    comp_ids="$comp_ids$sep \"ACC$account\": $account, \"ACC$account-2\": $account"
    n=$((n + 1))
done < "$acc_file"
[ "$n" -gt 0 ] || die "account tokens: no account"
unset seen_tokens
history_field=""
[ "$history" = 0 ] || history_field="\"history\": true,"

# --- The run directories. ------------------------------------------------
mkdir -p "$runs"
name_re='^[0-9]{8}T[0-9]{6}Z(-[0-9]+)?$'

# Classes the run directories: sealed, pending (closed, not yet verified),
# mismatch and unverifiable (terminal, kept) and aborted. `pending.json` is
# a closed run's commit point, written after its diag/ is in: a run with
# it is pending whatever else is beside it.
classify() {
    sealed=""
    pending=""
    mismatch=""
    aborted=""
    for entry in $(ls -1 "$runs" | sort); do
        case $entry in
            *.diag-staging)
                stem=${entry%.diag-staging}
                printf '%s\n' "$stem" | grep -Eq "$name_re" || continue
                if [ -f "$runs/$stem/pending.json" ] && [ ! -e "$runs/$stem/diag" ]; then
                    # A closed run whose diag/ move did not finish (an older
                    # build committed first): finish it.
                    mv -- "$runs/$entry" "$runs/$stem/diag" || true
                    continue
                fi
                # The staging of a sealed or closed run is gone at its end: an orphan.
                aborted="$aborted $entry"
                ;;
            *)
                printf '%s\n' "$entry" | grep -Eq "$name_re" || continue
                [ -d "$runs/$entry" ] || continue
                if [ -e "$runs/$entry/mismatch.json" ] || [ -e "$runs/$entry/unverifiable.json" ]; then
                    mismatch="$mismatch $entry"
                elif [ -f "$runs/$entry/pending.json" ]; then
                    pending="$pending $entry"
                elif [ -e "$runs/$entry.diag-staging" ]; then
                    # Killed before its end: neither sealed nor closed.
                    aborted="$aborted $entry"
                elif [ -f "$runs/$entry/manifest.json" ]; then
                    sealed="$sealed $entry"
                else
                    aborted="$aborted $entry"
                fi
                ;;
        esac
    done
}

# prune <list> <how many to keep>: removes the oldest beyond the count.
prune() {
    # shellcheck disable=SC2086
    total=$(printf '%s\n' $1 | grep -c . || true)
    drop=$((total - $2))
    [ "$drop" -gt 0 ] || return 0
    for entry in $(printf '%s\n' $1 | head -n "$drop"); do
        rm -rf -- "${runs:?}/$entry"
        echo "serve-entrypoint: removed $entry" >&2
    done
}

# SIGTERM or SIGINT stops the current run (serve closes it) and ends the loop.
stopping=""
child=""
on_signal() {
    stopping=1
    [ -z "$child" ] || kill -TERM "$child" 2>/dev/null || true
}
trap on_signal TERM INT

failures=0
while [ -z "$stopping" ]; do
    classify
    # The newest run that ended (sealed, closed or not verified), for the
    # status's `previous`.
    # shellcheck disable=SC2086
    last=$(printf '%s\n' $sealed $pending $mismatch | sort | tail -n 1)
    previous=""
    [ -z "$last" ] || previous="$runs/$last"
    # The previous run is never pruned: the status shows it.
    # shellcheck disable=SC2086
    old_sealed=$(printf '%s\n' $sealed | grep -vx -- "$last" || true)
    if printf '%s\n' $sealed | grep -qx -- "$last"; then
        prune "$old_sealed" $((keep - 1))
    else
        prune "$old_sealed" "$keep"
    fi
    prune "$aborted" "$keep_aborted"

    name=$(date -u +%Y%m%dT%H%M%SZ)
    i=1
    candidate=$name
    while [ -e "$runs/$candidate" ] || [ -e "$runs/$candidate.diag-staging" ]; do
        candidate="$name-$i"
        i=$((i + 1))
    done
    name=$candidate
    run_dir="$runs/$name"
    seed=$fixed_seed
    [ -n "$seed" ] || seed=$(od -An -N8 -tu8 /dev/urandom | tr -d ' ')
    scenario=$(scenario_of "$seed")
    prev_field=""
    [ -z "$previous" ] || prev_field="\"previous_run\": \"$previous\","
    # Soft continuity: the run starts where the previous one ended, from
    # the carry `serve` writes at each run's end. A missing or corrupt carry
    # starts the run as configured (serve says so in its log).
    continue_field=""
    [ ! -f "$runs/carry.json" ] || continue_field="\"continue\": true,"

    signed_auth_field=""
    if [ -n "${XYNTHEX_SIGNED_AUTH_PUBKEY_FILE:-}" ] && [ -f "${XYNTHEX_SIGNED_AUTH_PUBKEY_FILE}" ]; then
        signed_auth_field="\"signed_auth\": { \"public_key_file\": \"${XYNTHEX_SIGNED_AUTH_PUBKEY_FILE}\", \"default_feed\": 1 },"
    elif [ -n "${XYNTHEX_SIGNED_AUTH_PUBKEY_HEX:-}" ]; then
        signed_auth_field="\"signed_auth\": { \"public_key_hex\": \"${XYNTHEX_SIGNED_AUTH_PUBKEY_HEX}\", \"default_feed\": 1 },"
    fi
    cors_field=""
    if [ -n "${XYNTHEX_CORS_ORIGIN:-}" ]; then
        cors_field="\"cors_origin\": \"${XYNTHEX_CORS_ORIGIN}\","
    fi

    # --- The configuration, in memory only. -------------------------------
    umask 077
    mkdir -p "$conf_dir"
    conf="$conf_dir/config.json"
    cat > "$conf" <<JSON
{ "run_dir": "$run_dir", "speed": "$speed",
  "seal": "async", "runs_dir": "$runs", $prev_field $continue_field $history_field "max_pending": $max_pending,
  "verifier": [ "nice", "-n", "19", "ionice", "-c3", "$xynthex", "verify", "--next" ],
  "scenario": $scenario,
  "external": [$external ],
  "external_feeds": [ { "id": 1, "set": "listed", "latency": { "fixed_ns": 1000000 } } ],
  "gateway": {
    "listeners": { "ws": "0.0.0.0:8080", "rest": "0.0.0.0:8080", "fix": "0.0.0.0:9878",
                   "sbe": "0.0.0.0:9879", "sbe_md": "0.0.0.0:9880" },
    "allow_remote": true,
    $signed_auth_field
    $cors_field
    $rate_limits_field
    "secrets": {$tokens },
    "tokens": {$tokens },
    "comp_ids": {$comp_ids },
    "operator": { "token": "$op_token", "feed": 1 },
    "stop_grace_ms": $stop_grace_ms, "open_wait_ms": 10000, "max_connections": 256 } }
JSON

    # A stop that came during this pass starts no run.
    if [ -n "$stopping" ]; then
        rm -f -- "$conf"
        break
    fi
    echo "serve-entrypoint: run $name, preset $preset, seed $seed, speed $speed, $n external account(s)" >&2
    "$xynthex" serve "$conf" &
    child=$!
    # A stop between the check above and `child=$!` is forwarded now.
    [ -z "$stopping" ] || kill -TERM "$child" 2>/dev/null || true
    # `wait` returns early on a signal (128 + its number) while the run
    # goes on: the status kept is that of the `wait` after which the run is
    # gone, its own.
    while :; do
        code=0
        wait "$child" || code=$?
        kill -0 "$child" 2>/dev/null || break
    done
    child=""
    rm -f -- "$conf"
    if [ "$code" -eq 0 ] || [ -n "$stopping" ]; then
        # A run stopped by the orchestrator is not a failure.
        failures=0
    else
        failures=$((failures + 1))
        echo "serve-entrypoint: run $name exited $code ($failures in a row)" >&2
        # A carry that reads but fails its run would fail every run after:
        # it is set aside after one failure, so the next pass starts fresh.
        if [ -n "$continue_field" ] && [ -f "$runs/carry.json" ]; then
            mv -f -- "$runs/carry.json" "$runs/carry.json.bad"
            echo "serve-entrypoint: WARNING: run $name continued from carry.json and failed: carry.json moved to carry.json.bad, the next run starts as configured" >&2
            # The accounts it carried go aside with it (ADR 0026).
            if [ -f "$runs/account_carry.json" ]; then
                mv -f -- "$runs/account_carry.json" "$runs/account_carry.json.bad"
            fi
        fi
        # So would a stored roster of actors (ADR 0033): the second failure in
        # a row sets it aside, and the next run has the factory roster.
        if [ "$failures" -ge 2 ] && [ -f "$runs/roster.json" ]; then
            mv -f -- "$runs/roster.json" "$runs/roster.json.bad"
            echo "serve-entrypoint: WARNING: $failures runs in a row failed: roster.json moved to roster.json.bad, the next run starts with the factory roster" >&2
        fi
        [ "$failures" -lt "$max_failures" ] || exit 1
    fi
    [ -z "$once" ] || break
done
# A closed run the verifier did not seal before the container stopped is
# verified after the next start.
exit 0
