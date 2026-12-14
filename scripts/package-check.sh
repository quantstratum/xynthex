#!/bin/sh
# XM7-05 (X-M7 plan section 2.1): the 17 published crates package and
# build and test from their `.crate`. While the workspace version is not on
# crates.io, they also pass `cargo package`'s verify and `cargo publish
# --dry-run` (workspace form: cargo resolves the `xynthex-*` dependencies
# against the packages of the same run). Once that version is on crates.io
# (any change after a release, before the version bump), cargo's verify
# would build against the published crates instead, so both are skipped:
# the unpacked `cargo test` below is then the build and test of what will
# be published. Whether the version is published is read from the public
# sparse index (no token).
#   - `cargo package --list` of each shows LICENSE;
#   - no packaged manifest names a `*-client` crate (the test clients are
#     path-only dev dependencies, stripped by cargo);
#   - the private references gate passes on the unpacked crates (DIR mode);
#   - each unpacked crate runs `cargo test`, its `xynthex-*` dependencies
#     patched to the other unpacked crates, so what is tested is what is
#     published.
# Tests that cannot run from a `.crate` are left out of the package by
# `exclude` in the crate's manifest, each with its reason (plan, row
# XM7-05); they run in the git workspace.
#
# Usage: scripts/package-check.sh   (from a clean, committed work tree)
#
# The work directory takes more than 30 GB of build products and a full
# run more than an hour. It is created under PACKAGE_CHECK_TMPDIR
# (default: TMPDIR, else /tmp): point it at a disk, not at a tmpfs. It
# cannot be under target/: inside the work tree cargo would take the
# unpacked crates for members of the workspace.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
fail() { echo "package-check: $*" >&2; exit 1; }

# The unpacked crates hold no rust-toolchain.toml: outside the work tree
# rustup would take its default toolchain. Every cargo below runs the pin.
RUSTUP_TOOLCHAIN=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
[ -n "$RUSTUP_TOOLCHAIN" ] || fail "no channel in rust-toolchain.toml"
export RUSTUP_TOOLCHAIN

# Section 2.1, leaves to root, and xynthex-history (XM9-M1b), which the
# edge, the scenarios and the binary depend on.
CRATES="xynthex-types xynthex-kernels xynthex-tape xynthex-core
xynthex-driver xynthex-gateway xynthex-agents xynthex-fix xynthex-sbe
xynthex-history xynthex-ws xynthex-metrics xynthex-scenarios xynthex-registry xynthex-rl
xynthex-bench xynthex-cli"
UNPUBLISHED="xynthex-fix-client xynthex-sbe-client xynthex-rl-py xynthex-auth"
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$VERSION" ] || fail "no workspace version"
head=$(git rev-parse HEAD)

target=${CARGO_TARGET_DIR:-$root/target}
excludes=""
for c in $UNPUBLISHED; do excludes="$excludes --exclude $c"; done

for c in $CRATES; do
    cargo package --list -p "$c" > /dev/null
    cargo package --list -p "$c" | grep -qx LICENSE || fail "$c: no LICENSE in the package"
    # A copy, not a symlink: Portainer git stacks refuse a repository with symlinks.
    lic="$root/crates/$c/LICENSE"
    [ -f "$lic" ] && [ ! -L "$lic" ] && cmp -s "$lic" "$root/LICENSE" || fail "$c: crates/$c/LICENSE is not a copy of LICENSE"
done
# The sparse index path of a crate name of 4 or more characters.
index_url() { echo "https://index.crates.io/$(echo "$1" | cut -c1-2)/$(echo "$1" | cut -c3-4)/$1"; }
published=""
# A file of its own: target/ need not exist yet (a clean checkout).
entry=$(mktemp)
for c in $CRATES; do
    # 404: never published. Any other failure stops the check.
    code=$(curl -sS -o "$entry" -w '%{http_code}' "$(index_url "$c")") \
        || { rm -f "$entry"; fail "cannot read the crates.io index for $c"; }
    case $code in
        200) grep -qF "\"vers\":\"$VERSION\"" "$entry" && published="$published $c" ;;
        404) ;;
        *) rm -f "$entry"; fail "the crates.io index answered $code for $c" ;;
    esac
done
rm -f "$entry"
rm -f "$target"/package/*.crate
if [ -z "$published" ]; then
    # shellcheck disable=SC2086
    cargo package --locked --workspace $excludes
    cargo publish --dry-run --workspace
else
    echo "package-check: $VERSION is already on crates.io for:$published"
    echo "package-check: cargo's verify and cargo publish --dry-run would resolve against it;"
    echo "package-check: packaging without verify, the unpacked cargo test below builds and tests"
    # shellcheck disable=SC2086
    cargo package --locked --workspace --no-verify $excludes
fi
# Exactly the 17 (section 2.1 and xynthex-history): a crate added to the workspace and not to
# CRATES or UNPUBLISHED fails here, not at the first real publish.
want=$(for c in $CRATES; do echo "$c-$VERSION.crate"; done | sort)
got=$(cd "$target/package" && ls -- *.crate | sort)
# shellcheck disable=SC2086
[ "$got" = "$want" ] || fail "cargo packaged other crates than the 17 published:" $got

base=${PACKAGE_CHECK_TMPDIR:-${TMPDIR:-/tmp}}
[ -d "$base" ] || fail "no directory $base (PACKAGE_CHECK_TMPDIR)"
work=$(mktemp -d "$base/xynthex-package-check.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/src" "$work/.cargo"
patch="$work/.cargo/config.toml"
echo '[patch.crates-io]' > "$patch"
seen=""
set --
for c in $CRATES; do
    file="$target/package/$c-$VERSION.crate"
    [ -f "$file" ] || fail "no $file"
    tar -xzf "$file" -C "$work/src"
    dir="$work/src/$c-$VERSION"
    [ -f "$dir/LICENSE" ] || fail "$c: no LICENSE in the .crate"
    [ -f "$dir/.cargo_vcs_info.json" ] || fail "$c: no .cargo_vcs_info.json"
    grep -q "\"sha1\": \"$head\"" "$dir/.cargo_vcs_info.json" \
        || fail "$c: .cargo_vcs_info.json does not name HEAD"
    if grep -q '"dirty"' "$dir/.cargo_vcs_info.json"; then
        fail "$c: packaged from a dirty tree"
    fi
    if grep -nE '[A-Za-z0-9_-]+-client' "$dir/Cargo.toml"; then
        fail "$c: the packaged manifest names a *-client crate"
    fi
    # The order of section 2.1 is the order of the real publish: every
    # internal dependency (normal, dev or build) comes earlier.
    for d in $(grep -oE '^\[(dev-|build-)?dependencies\.xynthex-[a-z-]+\]$' "$dir/Cargo.toml" \
        | sed 's/.*\.\(xynthex-[a-z-]*\)\]$/\1/'); do
        case " $seen " in
            *" $d "*) ;;
            *) fail "$c depends on $d, which is not earlier in the order of section 2.1" ;;
        esac
    done
    seen="$seen $c"
    echo "$c = { path = \"$dir\" }" >> "$patch"
    set -- "$@" "$dir"
done

"$root/scripts/private-refs-gate.sh" "$@"

failed=""
for c in $CRATES; do
    echo "package-check: cargo test of the unpacked $c"
    (cd "$work/src/$c-$VERSION" \
        && CARGO_TARGET_DIR="$work/target" XYNTHEX_EXPECT_BUILD_ORIGIN=package \
            cargo test --no-fail-fast) \
        || failed="$failed $c"
done
[ -z "$failed" ] || fail "cargo test from the .crate failed for:$failed"
echo "package-check: ok, $(echo $CRATES | wc -w | tr -d ' ') crates"
