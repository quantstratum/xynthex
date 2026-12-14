#!/bin/sh
# bench-1 section 10.5: separate the harness and dependency change from the
# host. Run from the repository root on the M4 runner (bench:m4-diagnose).
set -u
OLD=a1cd8e0
OLD_DIR="${CI_PROJECT_DIR:-$PWD}/.bench-old"
cleanup() {
    git worktree remove --force "$OLD_DIR" 2>/dev/null
    git worktree prune
}
trap cleanup EXIT
ctx() {
    echo "== $1 $(date -u +%Y-%m-%dT%H:%M:%SZ) load: $(sysctl -n vm.loadavg)"
    ps -Aceo pcpu,comm -r | head -6
}
echo "commit: $(git rev-parse HEAD)"
sw_vers
pmset -g batt | head -1
echo "job shell: $(ps -o pid=,pri=,nice=,comm= -p $$)"
echo "runner processes:"
ps -Ao pid,ppid,user,pri,nice,comm | grep -i gitlab-runner | grep -v grep
for s in "gui/$(id -u)" "user/$(id -u)" system; do
    if out=$(launchctl print "$s/homebrew.mxcl.gitlab-runner" 2>/dev/null); then
        echo "service: $s"
        echo "$out" | grep -iE 'state|type|program|nice|priority|throttl' | head -12
    fi
done
grep -E '^concurrent|limit|executor' "$HOME/.gitlab-runner/config.toml" 2>/dev/null
cleanup
git worktree add --detach "$OLD_DIR" "$OLD" >/dev/null 2>&1
(cd "$OLD_DIR/bench" && cargo build --release --locked -q)
(cd bench && cargo build --release --locked -q)
grep -A1 -E 'name = "(orderbook-rs|option-chain-orderbook)"' "$OLD_DIR/bench/Cargo.lock" bench/Cargo.lock
for pass in 1 2; do
    ctx "old-$pass"
    (cd "$OLD_DIR/bench" && ./target/release/xynthex-bench b1 --rounds 5) | grep -E '^\| (raw|leaf)'
    ctx "new-$pass"
    (cd bench && ./target/release/xynthex-bench b1 --rounds 5) | grep -E '^\| (raw|leaf)'
done
ctx end
