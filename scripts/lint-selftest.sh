#!/usr/bin/env bash
# Self tests of the determinism gates (CORE 9 item 1). See docs/ci.md.
#
# 1. Layout: xynthex-types, -core and -tape share the strict clippy.toml,
#    xynthex-agents, xynthex-kernels, xynthex-metrics, xynthex-rl and
#    xynthex-bench have
#    the base one (the strict file minus the float type ban), the driver,
#    the scenarios and the root have none, and the bans are forbidden in
#    the workspace lints.
# 2. Bans: in a scratch copy of the workspace, the probe
#    scripts/fixtures/lint-probe/lint_probe.rs is added to every crate with
#    real uuid, rand, dashmap, ahash and rust_decimal dependencies, and the
#    workspace clippy command of CI runs. Each core and agent crate must
#    report every ban from its own clippy.toml, the float free crates must
#    also report f64 and f32, the driver must report none, and
#    Decimal::exp must pass.
# 3. Escapes: a second scratch copy gets lint_escape.rs in the same crates.
#    Every attribute that tries to lift a ban must be error E0453, and
#    allow(warnings) must leave the ban in force.
# 4. Inferred floats: lint_floats.rs in the float free crates must trip
#    float_arithmetic and float_cmp, and the float literal gate.
# 5. The f64, float literal and wrapping gates on the probes and fixtures,
#    and overflow-checks on in release.
# 6. The toolchain pin is the same in the workspace and in bench/.
#
# 2b and 2c cover the known upstream wall clock surface of xynthex-core
# (scripts/fixtures/lint-probe/lint_clock.rs) and the features its graph
# must not enable.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd)

STRICT="xynthex-types xynthex-core xynthex-tape"
BASE="xynthex-agents xynthex-kernels xynthex-metrics xynthex-rl xynthex-bench xynthex-rl-py"
FREE="xynthex-driver xynthex-scenarios"
PROBES=scripts/fixtures/lint-probe
fail() {
    echo "lint selftest: $*" >&2
    if [ -n "${current_log:-}" ] && [ -f "$current_log" ]; then
        echo "--- last lines of $current_log" >&2
        tail -n 40 "$current_log" >&2
    fi
    exit 1
}

# 1. Layout.
canonical=crates/xynthex-core/clippy.toml
for crate in $STRICT; do
    cmp -s "$canonical" "crates/$crate/clippy.toml" || fail "crates/$crate/clippy.toml differs from $canonical"
done
base=crates/xynthex-agents/clippy.toml
for crate in $BASE; do
    cmp -s "$base" "crates/$crate/clippy.toml" || fail "crates/$crate/clippy.toml differs from $base"
done
lines=$(($(wc -l <"$base") - 1)) # without the closing bracket
head -n "$lines" "$base" | cmp -s - <(head -n "$lines" "$canonical") \
    || fail "$canonical does not start with $base"
grep -q 'path = "f64"' "$canonical" || fail "$canonical lacks the f64 type ban"
grep -q 'path = "f64"' "$base" && fail "$base must not ban the f64 type"
for crate in $FREE; do
    [ ! -e "crates/$crate/clippy.toml" ] || fail "crates/$crate must not have a clippy.toml"
done
for file in clippy.toml .clippy.toml; do
    [ ! -e "$file" ] || fail "no $file at the root: it would apply to every crate"
done
for lint in disallowed_methods disallowed_types; do
    grep -qE "^$lint = \"forbid\"" Cargo.toml || fail "$lint must be forbidden in the workspace lints"
done
for crate in $STRICT; do
    grep -qE '^#!\[forbid\(clippy::float_arithmetic, clippy::float_cmp, clippy::float_cmp_const\)\]' \
        "crates/$crate/src/lib.rs" || fail "crates/$crate must forbid the float lints"
done

# For each crate in $3: copies the workspace to $1/<crate>, adds the probe
# file $2 as a module of that crate only, and runs the CI clippy command
# there. One crate per copy, because a probed crate fails to compile and
# would hide every crate that depends on it. The logs are concatenated into
# $1.log. The probe dependencies change the lock file, so without --locked.
probe_run() {
    local ws=$1 file=$2 crates=$3 crate dir module copy
    module=$(basename "$file" .rs)
    rm -rf "$ws" "$ws.log"
    current_log="$ws.log"
    for crate in $crates; do
        copy="$ws/$crate"
        mkdir -p "$copy"
        git ls-files -z -co --exclude-standard \
            | while IFS= read -r -d '' path; do [ -e "$path" ] && printf '%s\0' "$path"; done \
            | xargs -0 tar cf - | tar xf - -C "$copy"
        dir="$copy/crates/$crate"
        cp "$file" "$dir/src/$module.rs"
        printf '\nmod %s;\n' "$module" >>"$dir/src/lib.rs"
        # A target table that applies everywhere, so it never collides with
        # the crate's own [dependencies].
        cat >>"$dir/Cargo.toml" <<'DEPS'

[target.'cfg(all())'.dependencies]
ahash = "0.8"
dashmap = "6"
rand = "0.9"
rust_decimal = { version = "1.43", features = ["maths"] }
uuid = { version = "1", features = ["v4"] }
optionstratlib-core = "0.24"
DEPS
        # The real graph has no clock (2c). The clock probe turns it on in
        # this copy, so the bans are proven for the day a dependency brings
        # the surface back.
        if [ "$module" = lint_clock ]; then
            cat >>"$dir/Cargo.toml" <<'DEPS'
chrono = { version = "0.4", features = ["clock"] }
expiration_date = { version = "0.6", features = ["clock"] }
option-chain-orderbook = { version = "0.15", features = ["clock"] }
DEPS
        fi
        # The logs are parsed: no colour codes, whatever CI sets. Paths in
        # the log are relative to the copy, so they read crates/<crate>/...
        # The driver has no bans and accepts the probe; for the other crates
        # the expected diagnostics are checked below.
        (cd "$copy" && CARGO_TERM_COLOR=never CARGO_TARGET_DIR="$root/target/lint-selftest-target" \
            cargo clippy -p "$crate" --all-targets --keep-going -- -D warnings) >"$copy.log" 2>&1 || true
        # A manifest or resolution error would look like missing diagnostics.
        grep -qE "(Checking|Compiling) $crate v" "$copy.log" \
            || fail "clippy did not check $crate with $file (see $copy.log)"
        cat "$copy.log" >>"$ws.log"
    done
}

# "<crate> <kind> <item> <line>" for every disallowed diagnostic in $2.
disallowed() {
    awk -v probe="$2" '
        /use of a disallowed (method|type) `/ {
            kind = ($0 ~ /disallowed method/) ? "method" : "type"
            item = $0; sub(/^[^`]*`/, "", item); sub(/`.*$/, "", item)
            pending = 1; next
        }
        pending && /-->/ {
            if (match($0, "crates/[^/]+/src/" probe "\\.rs:[0-9]+")) {
                loc = substr($0, RSTART, RLENGTH)
                split(loc, parts, "/"); split(loc, line, ":")
                print parts[2], kind, item, line[2]
            }
            pending = 0
        }' "$1" | sort -u
}

work="$root/target/lint-selftest"
mkdir -p "$work"

# 2. Bans.
probe=$PROBES/lint_probe.rs
probe_run "$work/bans" "$probe" "$STRICT $BASE xynthex-driver"
disallowed "$work/bans.log" lint_probe >"$work/bans.txt"
METHODS="std::time::SystemTime::now std::time::Instant::now std::thread::spawn std::env::var
    std::env::var_os std::hash::RandomState::new uuid::Uuid::new_v4 rand::rng rand::thread_rng
    rand::random f64::exp f64::ln f64::powf f32::sin"
TYPES="std::collections::HashMap std::collections::HashSet std::hash::RandomState dashmap::DashMap
    ahash::RandomState"
for crate in $STRICT $BASE; do
    for item in $METHODS; do
        grep -q "^$crate method $item " "$work/bans.txt" || fail "$crate: clippy did not report method $item (see $work/bans.log)"
    done
    for item in $TYPES; do
        grep -q "^$crate type $item " "$work/bans.txt" || fail "$crate: clippy did not report type $item (see $work/bans.log)"
    done
done
for crate in $STRICT; do
    for item in f64 f32; do
        grep -q "^$crate type $item " "$work/bans.txt" || fail "$crate: clippy did not report the $item type"
    done
done
for crate in $BASE; do
    grep -q "^$crate type f64 " "$work/bans.txt" && fail "$crate must allow the f64 type"
done
grep -q "^xynthex-driver " "$work/bans.txt" && fail "the driver must not inherit the core bans"
decimal_line=$(grep -n 'f64-gate: decimal' "$probe" | cut -d: -f1)
grep -qE " $decimal_line\$" "$work/bans.txt" && fail "Decimal::exp was reported as a disallowed call"

# 2b. The known upstream wall clock surface (CORE 10.2): every item the
#     probe marks `// ban:` must be reported in xynthex-core, at its line.
clock_probe=$PROBES/lint_clock.rs
probe_run "$work/clock" "$clock_probe" "xynthex-core"
disallowed "$work/clock.log" lint_clock >"$work/clock.txt"
clock_bans=0
for line in $(grep -nE '^[^/]+// ban:' "$clock_probe" | cut -d: -f1); do
    item=$(sed -n "${line}p" "$clock_probe" | sed 's|.*// ban: ||')
    grep -qE "^xynthex-core (method|type) $item $line\$" "$work/clock.txt" \
        || fail "xynthex-core: clippy did not report $item at lint_clock.rs:$line (see $work/clock.log)"
    clock_bans=$((clock_bans + 1))
done
[ "$clock_bans" -gt 0 ] || fail "no // ban: lines in $clock_probe"

# 2c. Features the core's graph must not enable anywhere (CORE 10.2): no
#     NATS, journal or sequencer in orderbook-rs and OCOB, no uuid version
#     that reads the clock, and no upstream `clock` feature.
features=$(cargo tree -p xynthex-core -e features --locked --prefix none)
for banned in 'orderbook-rs feature "nats"' 'orderbook-rs feature "journal"' \
    'option-chain-orderbook feature "nats"' 'option-chain-orderbook feature "sequencer"' \
    'uuid feature "v1"' 'uuid feature "v6"' 'uuid feature "v7"' \
    'chrono feature "clock"' 'expiration_date feature "clock"' \
    'option_type feature "clock"' 'optionstratlib-core feature "clock"' \
    'option-chain-orderbook feature "clock"'; do
    if grep -qF "$banned" <<<"$features"; then
        fail "the xynthex-core graph enables $banned"
    fi
done

# 2c, workspace. The workspace build (the edges included) enables none of
#     chrono's wall clock surface (CORE 10.2): any crate that turns on
#     chrono's `default`, `clock` or a feature `clock` brings fails. The
#     exception for ironfix-core ended with IronFix 0.5.3 (chrono without
#     default features). The core never reads a wall clock: the clippy bans
#     of 2b cover that surface whatever the graph enables.
ws=$(cargo tree --workspace -e features -i chrono --locked --prefix depth --depth 2 --no-dedupe)
# Prints one line per violation of the rule in a `cargo tree --prefix depth`
# text; prints nothing when the graph keeps it.
chrono_violations() {
    local tree=$1 f enablers
    for f in default clock now wasmbind oldtime iana-time-zone winapi windows-link js-sys wasm-bindgen; do
        enablers=$(awk -v head="1chrono feature \"$f\"" '$0 == head {p=1; next} /^1/ {p=0} p && !/^2chrono feature/ {sub(/^2/, ""); sub(/ v[0-9].*/, ""); print}' <<<"$tree" | sort -u)
        if [ -n "$enablers" ]; then
            echo "the workspace graph enables chrono feature \"$f\" from: $(tr '\n' ' ' <<<"$enablers")"
        fi
    done
}
violations=$(chrono_violations "$ws")
[ -z "$violations" ] || fail "$violations"
# The check itself fails where it must, on the real graph with one
# synthetic crate each enabling chrono's `clock` and its `default`.
for f in clock default; do
    extra=$(printf '%s\n1chrono feature "%s"\n2probe-wall-clock v0.0.1\n' "$ws" "$f")
    grep -q "enables chrono feature \"$f\" from: probe-wall-clock" <<<"$(chrono_violations "$extra")" \
        || fail "2c did not catch a synthetic crate enabling chrono $f"
done

# 2d. Lossy integer casts (rule 5): every lint fires in a strict crate.
probe_run "$work/casts" "$PROBES/lint_casts.rs" "xynthex-core"
for message in 'may truncate the value' 'may wrap around the value' 'may lose the sign of the value'; do
    grep -q "$message" "$work/casts.log" || fail "clippy did not report a cast that $message (see $work/casts.log)"
done

# 3. Escapes.
escape=$PROBES/lint_escape.rs
probe_run "$work/escapes" "$escape" "$STRICT $BASE"
disallowed "$work/escapes.log" lint_escape >"$work/escapes.txt"
warnings_line=$(grep -n 'Clock::now()' "$escape" | cut -d: -f1)
for crate in $STRICT $BASE; do
    for line in $(grep -nE '^#\[(allow|expect|cfg_attr)\(' "$escape" | grep -v 'allow(warnings)' | cut -d: -f1); do
        grep -B6 -E "crates/$crate/src/lint_escape\.rs:$line:" "$work/escapes.log" | grep -q 'E0453' \
            || fail "$crate: the escape at lint_escape.rs:$line was not rejected with E0453 (see $work/escapes.log)"
    done
done
# allow(warnings) does not lift a forbidden lint; run the escape probe
# without the E0453 attributes, which stop clippy before it reports.
grep -vE '^#\[(allow|expect|cfg_attr)\(clippy|^#\[cfg_attr\(' "$escape" >"$work/lint_warnings.rs"
probe_run "$work/warnings" "$work/lint_warnings.rs" "$STRICT $BASE"
disallowed "$work/warnings.log" lint_warnings >"$work/warnings.txt"
for crate in $STRICT $BASE; do
    grep -q "^$crate method std::time::Instant::now " "$work/warnings.txt" \
        || fail "$crate: allow(warnings) lifted the Instant::now ban (see $work/warnings.log)"
done

# 4. Inferred floats.
floats=$PROBES/lint_floats.rs
probe_run "$work/floats" "$floats" "$STRICT"
for crate in $STRICT; do
    for line in $(grep -nE ' x [*+] y | x == 2\.0' "$floats" | cut -d: -f1); do
        grep -B6 -E "crates/$crate/src/lint_floats\.rs:$line:" "$work/floats.log" \
            | grep -qE 'floating-point arithmetic detected|strict comparison of `f32` or `f64`' \
            || fail "$crate: no float lint at lint_floats.rs:$line (see $work/floats.log)"
    done
done
current_log=""
if scripts/float-literal-gate.sh "$work/floats/xynthex-core/crates/xynthex-core/src" >/dev/null 2>"$work/literal.err"; then
    fail "the float literal gate accepted the float probe"
fi
expected=$(grep -cE '= -?[0-9.e]+;|== 2\.0' "$floats")
found=$(grep -c 'lint_floats.rs:' "$work/literal.err")
[ "$found" -eq "$expected" ] || fail "the float literal gate reported $found of $expected probe lines"

# 5. The f64 and float literal gates.
if scripts/f64-gate.sh "$work/bans/xynthex-core/crates/xynthex-core/src" >/dev/null 2>"$work/f64.err"; then
    fail "the f64 gate accepted the probe"
fi
grep -q 'lint_probe.rs:.*<f64>::exp' "$work/f64.err" || fail "the f64 gate missed the f64 calls"
grep -q 'f64-gate: decimal' "$work/f64.err" && fail "the f64 gate rejected the annotated Decimal call"
if scripts/f64-gate.sh scripts/fixtures/f64-gate/bad >/dev/null 2>"$work/f64-bad.err"; then
    fail "the f64 gate accepted the bad fixture"
fi
expected=$(grep -cE '^[[:space:]]+let [a-h] =' scripts/fixtures/f64-gate/bad/bad.rs)
found=$(grep -c 'bad.rs:' "$work/f64-bad.err")
[ "$found" -eq "$expected" ] || fail "the f64 gate reported $found of $expected bad lines"
scripts/f64-gate.sh scripts/fixtures/f64-gate/good >/dev/null || fail "the f64 gate rejected the good fixture"
if scripts/float-literal-gate.sh scripts/fixtures/float-literal-gate/bad >/dev/null 2>"$work/literal-bad.err"; then
    fail "the float literal gate accepted the bad fixture"
fi
expected=$(grep -cE '^[[:space:]]+let [a-h] =' scripts/fixtures/float-literal-gate/bad/bad.rs)
found=$(grep -c 'bad.rs:' "$work/literal-bad.err")
[ "$found" -eq "$expected" ] || fail "the float literal gate reported $found of $expected bad lines"
scripts/float-literal-gate.sh scripts/fixtures/float-literal-gate/good >/dev/null \
    || fail "the float literal gate rejected the good fixture"

# The wrapping gate. In every fixture, the rejected lines must be exactly the
# lines after a `// reject (next line)` marker: the banned names, UFCS calls
# and function paths, the dropped overflow flags, and an unlisted file next
# to an allowlisted one. The marker is a comment line of its own, so it never
# changes the verdict on the line it marks. The allowlisted hash.rs and the
# checked overflow uses must pass.
wfix=scripts/fixtures/wrapping-gate
if WRAPPING_ALLOWLIST=$wfix/allowlist.txt \
    scripts/wrapping-gate.sh $wfix >/dev/null 2>"$work/wrapping.err"; then
    fail "the wrapping gate accepted the banned fixtures"
fi
while IFS= read -r -d '' file; do
    expected=$(grep -n '// reject (next line)$' "$file" | cut -d: -f1 | while read -r n; do echo $((n + 1)); done | tr '\n' ' ' || true)
    found=$(grep -F "$file:" "$work/wrapping.err" | sed "s|^$file:||" | cut -d: -f1 | tr '\n' ' ' || true)
    [ "$found" = "$expected" ] \
        || fail "the wrapping gate rejected lines [$found] of $file, expected [$expected]"
done < <(find $wfix -name '*.rs' -print0 | sort -z)
grep -q '// reject (next line)$' $wfix/allowed/distribution.rs \
    || fail "the unlisted file next to an allowlisted one has no rejected line"

# overflow-checks stays on in every profile (CORE 2.4 rule 5): native `+`,
# `-` and `*` panic on overflow in release builds too.
grep -A3 '^\[profile\.release\]' Cargo.toml | grep -qE '^overflow-checks[[:space:]]*=[[:space:]]*true' \
    || fail "Cargo.toml does not set overflow-checks = true in [profile.release]"
if grep -rnE 'overflow-checks[[:space:]]*=[[:space:]]*false|OVERFLOW_CHECKS' Cargo.toml crates/*/Cargo.toml .cargo 2>/dev/null; then
    fail "a profile or cargo config turns overflow-checks off"
fi

# 6. One toolchain pin.
channel() { sed -n 's/^channel = "\(.*\)"/\1/p' "$1"; }
[ "$(channel rust-toolchain.toml)" = "$(channel bench/rust-toolchain.toml)" ] \
    || fail "rust-toolchain.toml and bench/rust-toolchain.toml pin different toolchains"

# 7. Released dependencies only (X-M5 plan 6 item 6): a git source in a
# copy of Cargo.lock is refused, the lock file itself passes.
scripts/released-deps-gate.sh Cargo.lock > /dev/null || fail "the released deps gate refused Cargo.lock"
awk '/^source = "registry\+/ && !done { print "source = \"git+https://example.invalid/x#0\""; done = 1; next } { print }' Cargo.lock > "$work/git.lock"
if scripts/released-deps-gate.sh "$work/git.lock" > /dev/null 2>&1; then
    fail "the released deps gate accepted a git source"
fi
# A source-less package that is not a workspace member is refused, even
# when a crate of that name lies in the tree (a cargo cache).
mkdir -p "$work/cache/not-a-member"
printf '[package]\nname = "not-a-member"\nversion = "0.1.0"\n' > "$work/cache/not-a-member/Cargo.toml"
{ cat Cargo.lock; printf '\n[[package]]\nname = "not-a-member"\nversion = "0.1.0"\n'; } > "$work/path.lock"
if scripts/released-deps-gate.sh "$work/path.lock" > /dev/null 2>&1; then
    fail "the released deps gate accepted a path package that is not a workspace member"
fi

echo "lint selftest: ok"
