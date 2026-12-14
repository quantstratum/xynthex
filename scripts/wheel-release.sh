#!/bin/sh
# XM7-06 (X-M7 plan 2.2): the PyPI wheel of `xynthex-rl-py` for one
# target, built, checked and tested; nothing is uploaded (the upload takes
# the artifacts of the `v0.1.0` tag pipeline, never a rebuild).
#
# Usage: scripts/wheel-release.sh linux|macos
#   linux: inside quay.io/pypa/manylinux_2_28_x86_64 (pinned by digest in
#          .gitlab-ci.yml), `--compatibility manylinux_2_28`;
#   macos: on the macOS arm64 runner, MACOSX_DEPLOYMENT_TARGET=11.0.
# Env: PYTHON (a CPython 3.12 to 3.14, default python3), WHEEL_OUT
# (default target/wheel-release), CI_PROJECT_DIR (default the checkout),
# CARGO_HOME (default ~/.cargo), XYNTHEX_PRIVATE_DENY (the deny list).
#
# Steps, each one failing the script:
#   1. the third party notices are up to date (scripts/third-party-notices.py);
#   2. maturin from the hash pinned lock builds the wheel with
#      `--release --locked`, RUSTFLAGS remapping CI_PROJECT_DIR to /src
#      and CARGO_HOME to /cargo (CARGO_HOME last: it may lie inside the
#      checkout and rustc applies the last matching prefix);
#   3. the file name is exactly the expected one (version, abi3, platform
#      tag), and `unzip -l` lists LICENSE and THIRD-PARTY-NOTICES under
#      `.dist-info/licenses/`;
#   4. the private references gate on the unpacked wheel: the extension
#      module (its bytes, so its strings), METADATA and the SBOM, which
#      must all be present, and LICENSE, the notices and the one SBOM
#      equal to the committed files;
#   5. `$WHEEL_OUT/SHA256SUMS`, and the same line in
#      `$WHEEL_OUT/SHA256SUMS.<target>` (joined by release-check:sums);
#   6. a fresh empty venv: numpy from the lock (hashes), `pip install
#      --no-index` of the wheel, `import xynthex_rl_py` and the parity episode.
set -eu
target="${1:?usage: wheel-release.sh linux|macos}"
PY="${PYTHON:-python3}"
OUT="${WHEEL_OUT:-target/wheel-release}"
PKG=crates/xynthex-rl-py
src="${CI_PROJECT_DIR:-$(pwd)}"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
fail() { echo "wheel-release: $*" >&2; exit 1; }
"$PY" -c 'import sys; sys.exit(not (3, 12) <= sys.version_info[:2] < (3, 15))' || fail "$PY is not Python 3.12 to 3.14"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[ -n "$version" ] || fail "no workspace version in Cargo.toml"
case "$target" in
  linux) plat=manylinux_2_28_x86_64; compat="--compatibility manylinux_2_28" ;;
  macos) plat=macosx_11_0_arm64; compat=""; MACOSX_DEPLOYMENT_TARGET=11.0; export MACOSX_DEPLOYMENT_TARGET ;;
  *) fail "unknown target $target" ;;
esac
want="xynthex_rl_py-$version-cp312-abi3-$plat.whl"

rm -rf "$OUT"
mkdir -p "$OUT/dist"
# 1.
"$PY" scripts/third-party-notices.py --check
# 2.
"$PY" -m venv "$OUT/build-venv"
awk '/^[a-z]/ { on = ($0 ~ /^maturin==/) } on' "$PKG/requirements.lock" > "$OUT/maturin.lock"
grep -q '^maturin==' "$OUT/maturin.lock" || fail "no maturin in the lock"
"$OUT/build-venv/bin/pip" install --quiet --require-hashes --no-deps -r "$OUT/maturin.lock"
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$src=/src --remap-path-prefix=$cargo_home=/cargo"
export RUSTFLAGS
echo "wheel-release: RUSTFLAGS=$RUSTFLAGS"
# shellcheck disable=SC2086
"$OUT/build-venv/bin/maturin" build --release --locked $compat -i "$OUT/build-venv/bin/python" \
  -m "$PKG/Cargo.toml" --out "$OUT/dist"
# 3.
got=$(cd "$OUT/dist" && ls)
[ "$got" = "$want" ] || fail "built '$got', expected $want"
wheel="$OUT/dist/$want"
dist="xynthex_rl_py-$version.dist-info"
unzip -l "$wheel" > "$OUT/list"
for f in "$dist/licenses/LICENSE" "$dist/licenses/THIRD-PARTY-NOTICES" "$dist/METADATA"; do
  grep -q " $f\$" "$OUT/list" || fail "$f is not in $want"
done
# 4.
mkdir "$OUT/unpacked"
unzip -q "$wheel" -d "$OUT/unpacked"
ls "$OUT"/unpacked/xynthex_rl_py/_native*.so > /dev/null 2>&1 || fail "no extension module in $want"
ls "$OUT/unpacked/$dist"/sboms/*.json > /dev/null 2>&1 || fail "no SBOM in $want"
[ "$(ls "$OUT/unpacked/$dist/sboms" | wc -l | tr -d ' ')" = 1 ] || fail "more than one SBOM in $want"
cmp -s "$OUT/unpacked/$dist/licenses/LICENSE" LICENSE || fail "LICENSE of $want is not the workspace LICENSE"
cmp -s "$OUT/unpacked/$dist/licenses/THIRD-PARTY-NOTICES" "$PKG/THIRD-PARTY-NOTICES" || fail "notices of $want differ"
cmp -s "$OUT/unpacked/$dist/sboms/xynthex-rl-py.cyclonedx.json" "$PKG/sbom/xynthex-rl-py.cyclonedx.json" || fail "SBOM of $want differs"
sh scripts/private-refs-gate.sh "$OUT/unpacked"
# 5.
if command -v sha256sum > /dev/null; then
  (cd "$OUT/dist" && sha256sum "$want") > "$OUT/SHA256SUMS"
else
  (cd "$OUT/dist" && shasum -a 256 "$want") > "$OUT/SHA256SUMS"
fi
cp "$OUT/SHA256SUMS" "$OUT/SHA256SUMS.$target"
cat "$OUT/SHA256SUMS"
# 6.
"$PY" -m venv "$OUT/test-venv"
awk '/^[a-z]/ { on = ($0 ~ /^numpy==/) } on' "$PKG/requirements.lock" > "$OUT/numpy.lock"
grep -q '^numpy==' "$OUT/numpy.lock" || fail "no numpy in the lock"
"$OUT/test-venv/bin/pip" install --quiet --require-hashes --no-deps -r "$OUT/numpy.lock"
# No index: numpy from the lock must be the only runtime requirement.
"$OUT/test-venv/bin/pip" install --quiet --no-index "$wheel"
(cd "$OUT" && test-venv/bin/python -c 'import xynthex_rl_py, sys; print("wheel-release: import", xynthex_rl_py.__name__, "from", xynthex_rl_py.__file__.replace(sys.prefix, "<venv>"))')
"$OUT/test-venv/bin/python" "$PKG/python/tests/test_parity.py"
echo "wheel-release: $want ok"
