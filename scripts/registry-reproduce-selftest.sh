#!/bin/sh
# Self test of scripts/registry-reproduce.sh (XM5-17) on a fixture git
# repository with a stub `xynthex`: the happy path (including an
# evaluation entry outside the gate, which must not be selected), an
# entry not reproduced, negative runs the binary fails to refuse, an
# entry commit that is not an ancestor (gate entry or not), an empty registry, a dirty tree
# and a toolchain pin that is not the running rustc; and the reproduce
# floor (REPRO_FLOOR, X-M7 plan 2.3): entries below it verified only, an
# entry commit missing below it accepted, a floor that is not an
# ancestor or not a commit refused, an entry commit dropped after it
# refused, a gate with entries on both sides.
set -u
script="$(cd "$(dirname "$0")" && pwd)/registry-reproduce.sh"
dir=$(mktemp -d)
trap '[ -n "${KEEP:-}" ] || rm -rf "$dir"' EXIT
fail=0
rustc_ver=$(rustc --version | cut -d' ' -f2)

# The stub: `gate-ids` checks what `verify --gate` would for the negative
# runs (an empty gate list, fewer than two scenario lines, no training
# line, an inputs.xt that is not "ok"); `reproduce` prints an ok line for
# each gate entry recorded at the commit, but those in STUB_SKIP.
stub="$dir/xynthex"
cat > "$stub" <<'EOF'
#!/bin/sh
cmd=$2; shift 2
reg=""; c=""; want=""
while [ $# -gt 0 ]; do
  case "$1" in
    --registry) reg=$2; shift ;;
    --commit) c=$2; shift ;;
    --gate) [ "$cmd" != reproduce ] || exit 2 ;;
    -*) ;;
    *) want="$want $1" ;;
  esac
  shift
done
ids() {
  awk '$1 == "scenario" { print $3 }' "$reg/gate.txt"
  for t in $(awk '$1 == "training" { print $2 }' "$reg/gate.txt"); do cat "$reg/training/$t/eval.txt"; done
}
case "$cmd" in
  gate-ids)
    if [ "${STUB_ACCEPT_ALL:-0}" != 1 ]; then
      [ "$(grep -c '^scenario ' "$reg/gate.txt")" -ge 2 ] || exit 1
      grep -q '^training ' "$reg/gate.txt" || exit 1
      for f in "$reg"/entries/*/inputs.xt; do [ "$(cat "$f")" = ok ] || exit 1; done
    fi
    ids | sort -u ;;
  reproduce)
    # As the binary of an entry commit is called (registry.md 6 step 4):
    # explicit ids, --commit, never --gate.
    [ -n "$c" ] && [ -n "$want" ] || exit 2
    for id in $want; do
      awk -v i="$id" -v c="$c" '$2 == i && $6 == c { found = 1 } END { exit !found }' "$reg/index.txt" || continue
      case " ${STUB_SKIP:-} " in *" $id "*) continue ;; esac
      echo "$id: replay ok, results ok, resim ok"
    done ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$stub"

g() { git -c user.name=t -c user.email=t@localhost -c commit.gpgsign=false "$@"; }

# fixture <name> <pin>: a repository whose base commit pins <pin> and
# whose second commit adds a registry citing it.
fixture() {
  r="$dir/$1"
  mkdir -p "$r"
  (
    cd "$r" || exit 1
    g init -q
    printf '[toolchain]\nchannel = "%s"\n' "$2" > rust-toolchain.toml
    g add -A && g commit -q -m base
    base=$(git rev-parse HEAD)
    mkdir -p registry/training/t1
    printf 'xynthex-registry/1\n' > registry/FORMAT
    printf 'scenario a e1\nscenario b e2\ntraining t1\n' > registry/gate.txt
    printf 'e3\n' > registry/training/t1/eval.txt
    for e in e1 e2 e3 e4; do mkdir -p registry/entries/$e; printf ok > registry/entries/$e/inputs.xt; done
    {
      echo "r1 e1 x none cross-platform $base"
      echo "r2 e2 x none cross-platform $base"
      echo "r3 e3 x baseline cross-platform $base"
      echo "r4 e4 x trained cross-platform $base"
    } > registry/index.txt
    g add -A && g commit -q -m registry
  ) > /dev/null 2>&1
}

check() { # <want> <repo> <label> [<text the failure must print>]
  out=$(cd "$dir/$2" && XYNTHEX_BIN="$stub" REPRO_WORK="$dir/$2.work" sh "$script" 2>&1)
  got=$?
  if [ "$got" -ne "$1" ]; then
    echo "registry-reproduce selftest: $3: expected $1, got $got"
    echo "$out" | tail -5
    fail=1
  elif [ -n "${4:-}" ] && ! echo "$out" | grep -q -F "$4"; then
    echo "registry-reproduce selftest: $3: failed for another reason"
    echo "$out" | tail -3
    fail=1
  fi
  if [ "$1" -eq 0 ] && ! echo "$out" | grep -q "ok, ${WANT_COUNT:-3} gate entries reproduced"; then
    echo "registry-reproduce selftest: $3: wrong count"; echo "$out" | tail -3; fail=1
  fi
  if [ "$(cd "$dir/$2" && git worktree list | wc -l | tr -d ' ')" != 1 ]; then
    echo "registry-reproduce selftest: $3: worktree left behind"; fail=1
  fi
}

fixture ok "$rustc_ver"
check 0 ok "happy path"
# An assignment before a function call stays set in POSIX sh: unset each.
STUB_SKIP=e3 check 1 ok "an entry not reproduced" "gate entries not reproduced"
unset STUB_SKIP
STUB_ACCEPT_ALL=1 check 1 ok "negative runs accepted" "negative run accepted"
unset STUB_ACCEPT_ALL

fixture orphan "$rustc_ver"
(
  cd "$dir/orphan" || exit 1
  o=$(g commit-tree "$(git mktree < /dev/null)" -m orphan)
  sed -i.bak "s/^r1 e1 x none cross-platform .*/r1 e1 x none cross-platform $o/" registry/index.txt
  rm registry/index.txt.bak
  g commit -q -am orphan
) > /dev/null 2>&1
check 1 orphan "a commit that is not an ancestor" "is not an ancestor of"

fixture orphan_any "$rustc_ver"
(
  cd "$dir/orphan_any" || exit 1
  o=$(g commit-tree "$(git mktree < /dev/null)" -m orphan)
  sed -i.bak "s/^r4 e4 x trained cross-platform .*/r4 e4 x trained cross-platform $o/" registry/index.txt
  rm registry/index.txt.bak
  g commit -q -am orphan
) > /dev/null 2>&1
check 1 orphan_any "an entry outside the gate whose commit is not an ancestor" "index.txt records"

fixture badhash "$rustc_ver"
(
  cd "$dir/badhash" || exit 1
  sed -i.bak "s/^r4 e4 x trained cross-platform .*/r4 e4 x trained cross-platform HEAD/" registry/index.txt
  rm registry/index.txt.bak
  g commit -q -am badhash
) > /dev/null 2>&1
check 1 badhash "an index.txt commit that is not 40 hex digits" "not a 40 hex digit commit"

# The floor. At the base commit every entry is at the floor: all three
# reproduced. At HEAD every entry is below it: none rebuilt, all verified.
base_ok=$(cd "$dir/ok" && git rev-parse HEAD~1)
REPRO_FLOOR=$base_ok check 0 ok "floor at the entries' commit"
REPRO_FLOOR=HEAD WANT_COUNT=0 check 0 ok "every entry below the floor"
unset REPRO_FLOOR WANT_COUNT
# An entry commit outside the history (the snapshot case) passes below
# the floor and still fails without one (checked above).
REPRO_FLOOR=HEAD WANT_COUNT=0 check 0 orphan "a non-ancestor entry commit below the floor"
unset REPRO_FLOOR WANT_COUNT
orphan_c=$(cd "$dir/ok" && g commit-tree "$(git mktree < /dev/null)" -m floor)
REPRO_FLOOR=$orphan_c check 1 ok "a floor that is not an ancestor" "is not an ancestor of"
REPRO_FLOOR=0000000000000000000000000000000000000000 check 1 ok "a floor that is not a commit" "is not a commit"
unset REPRO_FLOOR
# A recording commit dropped after the floor still fails: the floor is
# the commit that added the registry, the entry now names an orphan.
floor_o=$(cd "$dir/orphan" && git rev-parse HEAD~1)
REPRO_FLOOR=$floor_o check 1 orphan "a gate entry commit dropped after the floor" "is not an ancestor of"
unset REPRO_FLOOR
floor_a=$(cd "$dir/orphan_any" && git rev-parse HEAD~1)
REPRO_FLOOR=$floor_a check 1 orphan_any "an entry outside the gate dropped after the floor" "is not an ancestor of"
unset REPRO_FLOOR
# A mixed gate: e1 and e2 below the floor, e3 recorded on top of it.
fixture mixed "$rustc_ver"
(
  cd "$dir/mixed" || exit 1
  f=$(git rev-parse HEAD)
  sed -i.bak "s/^r3 e3 x baseline cross-platform .*/r3 e3 x baseline cross-platform $f/" registry/index.txt
  rm registry/index.txt.bak
  g commit -q -am mixed
) > /dev/null 2>&1
floor_m=$(cd "$dir/mixed" && git rev-parse HEAD~1)
REPRO_FLOOR=$floor_m WANT_COUNT=1 check 0 mixed "entries below and above the floor"
unset REPRO_FLOOR WANT_COUNT

fixture empty "$rustc_ver"
(cd "$dir/empty" && g rm -q -r registry && g commit -q -m empty) > /dev/null 2>&1
check 1 empty "empty registry"

fixture dirty "$rustc_ver"
echo x >> "$dir/dirty/rust-toolchain.toml"
check 1 dirty "dirty tree"

fixture pin "0.0.1"
check 1 pin "pin is not the running rustc"

[ "$fail" -eq 0 ] && echo "registry-reproduce selftest: ok"
exit "$fail"
