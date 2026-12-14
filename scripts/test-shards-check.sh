#!/bin/sh
# XM6-17d2: the CI test shards cover the workspace exactly once. Every
# name given (shard 1) is a test binary of xynthex-scenarios, and shard 2
# takes the others by `filter-out`, so each binary runs in one shard;
# shard 3 excludes exactly the three packages shards 1 and 2 run.
set -eu
dir=crates/xynthex-scenarios/tests
for name in "$@"; do
    if [ ! -f "$dir/$name.rs" ]; then
        echo "test-shards-check: shard 1 names $name, not a test of $dir" >&2
        exit 1
    fi
done
seen=$(printf '%s\n' "$@" | sort | uniq -d)
if [ -n "$seen" ]; then
    echo "test-shards-check: shard 1 names $seen twice" >&2
    exit 1
fi
excluded=$(grep -A1 '^test-shard-3:' Makefile | grep -o -- '--exclude [a-z-]*' | sed 's/--exclude //' | sort | tr '\n' ' ')
if [ "$excluded" != "xynthex-cli xynthex-rl xynthex-scenarios " ]; then
    echo "test-shards-check: shard 3 excludes '$excluded', not xynthex-cli, xynthex-rl and xynthex-scenarios" >&2
    exit 1
fi
# The recipes: shard 2 runs xynthex-scenarios' other binaries, its library
# and doc tests and builds its examples, and runs xynthex-cli and
# xynthex-rl whole; shard 3 runs the rest of the workspace.
recipe() {
    awk -v t="$1:" '$0 == t || index($0, t) == 1 { on = 1; next } on && /^\t/ { print; next } on { exit }' Makefile
}
shard2=$(recipe test-shard-2)
for want in '-p xynthex-scenarios --lib' '-p xynthex-scenarios --doc' '-p xynthex-scenarios --examples'; do
    if ! printf '%s\n' "$shard2" | grep -q -- "$want"; then
        echo "test-shards-check: shard 2 has no '$want'" >&2
        exit 1
    fi
done
for want in 'cargo test --locked -p xynthex-cli' 'cargo test --locked -p xynthex-rl'; do
    if ! printf '%s\n' "$shard2" | grep -qx "	$want"; then
        echo "test-shards-check: shard 2 has no line '$want'" >&2
        exit 1
    fi
done
if ! recipe test-shard-3 | grep -q -- '--workspace'; then
    echo "test-shards-check: shard 3 is not --workspace" >&2
    exit 1
fi
# xynthex-scenarios has no target the shards would miss: no [[test]],
# [[bin]] or autotests in its manifest, no src/bin, no tests/*/main.rs,
# and at least one tests/*.rs.
if grep -Eq '^\[\[(test|bin)\]\]|^autotests' crates/xynthex-scenarios/Cargo.toml; then
    echo "test-shards-check: xynthex-scenarios declares its own test or bin targets" >&2
    exit 1
fi
if [ -e crates/xynthex-scenarios/src/bin ] || ls "$dir"/*/main.rs >/dev/null 2>&1; then
    echo "test-shards-check: xynthex-scenarios has a bin or a directory test" >&2
    exit 1
fi
if ! ls "$dir"/*.rs >/dev/null 2>&1; then
    echo "test-shards-check: $dir has no tests" >&2
    exit 1
fi
echo "test-shards-check: ok"
