# Xynthex workspace. The same `make ci` runs locally and on both reference
# targets in CI (docs/ci.md). BENCH-1 has its own Makefile in bench/.

# Crates under the CORE 9 item 1 bans: the core crates, the agents, the
# metrics and the RL environment (ADR 0016 section 1).
GATED_SRC := crates/xynthex-types/src crates/xynthex-core/src crates/xynthex-tape/src crates/xynthex-agents/src crates/xynthex-kernels/src crates/xynthex-driver/src crates/xynthex-metrics/src crates/xynthex-rl/src crates/xynthex-rl-py/src
# Float free crates (CORE 2.4 rule 5).
FLOAT_FREE_SRC := crates/xynthex-types/src crates/xynthex-core/src crates/xynthex-tape/src

# The frontend (ADR 0015 decision 8): its own target, outside `make ci`,
# so the Rust jobs need no Node.
.PHONY: bench-measure bench-sizes bench-times test-shard-1 test-shard-2 test-shard-3 test-shards-check ci-check bench-e2e frontend-ci node-pin-check gate gate-slow gate-rm4-full soak-continuous build fmt fmt-check lint test test-types doc f64-gate float-literal-gate wrapping-gate lint-selftest b4-nightly-selftest registry-reproduce-selftest released-deps released-deps-selftest private-refs private-refs-selftest release-metadata release-metadata-selftest mr-refs mr-refs-selftest python-check ci pre-push

build:
	cargo build --workspace --all-targets --locked --features xynthex-cli/e2e

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all --check

lint:
	cargo clippy --workspace --all-targets --locked --features xynthex-cli/e2e -- -D warnings

test:
	cargo test --workspace --locked

# The test shards of CI (XM6-17d2; DES-BENCH 10.4): `cargo test --workspace`
# split in three by measured time (pipeline 9047), each its own job.
# Shard 1: the longest xynthex-scenarios binaries; shard 2: the other
# xynthex-scenarios binaries, its library and doc tests, xynthex-cli and
# xynthex-rl; shard 3: every other crate. `test-shards-check` proves the union is the
# whole workspace.
SCEN_SHARD_1 := library_flow rfull_relations lockstep_rfull rfull baseline_run

test-shard-1:
	cargo test --locked -p xynthex-scenarios $(addprefix --test ,$(SCEN_SHARD_1))

test-shard-2:
	cargo test --locked -p xynthex-scenarios --lib $(addprefix --test ,$(filter-out $(SCEN_SHARD_1),$(basename $(notdir $(wildcard crates/xynthex-scenarios/tests/*.rs)))))
	cargo test --locked -p xynthex-scenarios --doc
	cargo build --locked -p xynthex-scenarios --examples
	cargo test --locked -p xynthex-cli
	cargo test --locked -p xynthex-rl

test-shard-3:
	cargo test --workspace --locked --exclude xynthex-scenarios --exclude xynthex-cli --exclude xynthex-rl

test-shards-check:
	sh scripts/test-shards-check.sh $(SCEN_SHARD_1)

# xynthex-types on its own: inside the workspace, feature unification could
# enable rust_decimal features (for example `maths`) that only xynthex-core
# asks for.
test-types:
	cargo test -p xynthex-types --locked

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked --features xynthex-cli/e2e

# CORE 9 item 1: textual backup of the type aware clippy bans on std f64
# transcendentals.
f64-gate:
	scripts/f64-gate.sh $(GATED_SRC)

# Wrapping arithmetic only in the allowlisted hash and generator state.
wrapping-gate:
	scripts/wrapping-gate.sh $(GATED_SRC)

# Float literals in the float free crates (inferred floats name no type).
float-literal-gate:
	scripts/float-literal-gate.sh $(FLOAT_FREE_SRC)

# The bans and the gate themselves are tested on fixtures.
lint-selftest:
	scripts/lint-selftest.sh

b4-nightly-selftest:
	scripts/b4-nightly-selftest.sh

# X-M5 plan 6 item 6: every non workspace crate of Cargo.lock is a
# published crates.io release (XM5-18); every package of the Python lock
# is a PyPI release pinned with its hashes (XM6-09a).
released-deps:
	scripts/released-deps-gate.sh

# The Python part of the gate on fixtures (XM6-09a).
# XM8-21: the serve entrypoint's run loop, pruning and verifier lock.
serve-entrypoint-selftest:
	sh scripts/serve-entrypoint-selftest.sh

released-deps-selftest:
	sh scripts/released-deps-selftest.sh

# XM7-04: no private reference in the tracked tree (contents, binaries
# and file names). The deny list lives outside the tree: XYNTHEX_PRIVATE_DENY
# or ~/.config/xynthex/private-deny.txt (docs/ci.md). In pre-push and
# in its own CI job; the self test needs no deny list and is in ci.
private-refs:
	scripts/private-refs-gate.sh

private-refs-selftest:
	sh scripts/private-refs-selftest.sh

# XM7-07: versions, licenses, the 17 published crates and MAJOR.MINOR
# requirements; the tag only part (`--tag`) runs in release-check on tags.
release-metadata:
	python3 -I scripts/release-metadata-check.py

# The check on altered copies of the manifests: each is refused for its
# own reason.
release-metadata-selftest:
	python3 -I scripts/release-metadata-selftest.py

mr-refs:
	sh scripts/mr-refs-gate.sh

mr-refs-selftest:
	sh scripts/mr-refs-selftest.sh

# The `xynthex-rl-py` wheel built from this checkout and the Python parity
# episode on it (XM6-09a), then the PettingZoo and Gymnasium tests; with
# PY_FULL=1 the whole lock and the SB3 VecEnv test too (XM6-09b). Outside `ci`, since it needs Python 3.12 and PyPI;
# CI runs it in `python:linux-x86_64` and in `check:macos-aarch64`.
python-check:
	PY_FULL=$(PY_FULL) sh scripts/python-check.sh

# The registry reproduce procedure on a fixture with a stub binary (XM5-17).
registry-reproduce-selftest:
	sh scripts/registry-reproduce-selftest.sh

# The X-M3 gate scenario, R-M3, whole (plan section 6 items 1 to 4; XM3-20b),
# the X-M4 R-M4 checks (XM4-20), the lockstep R-FULL episodes on the
# library scenarios and R-M3 variants (XM6-22) and the R-FULL lockstep
# registry episode (XM6-23): release only. Their stored hashes are
# checked on both targets. The live FIX and SBE runs (X-M4 items 2, 3 and 9
# live) run alone after the others: on a loaded host its paced driver lags, and the
# client waits on each answer, so it would slow without bound beside them.
LIVE_FIX := rm4_gate::rm4_live_fix_client_trades_and_replays
LIVE_SBE := rm4_sbe::rm4_live_sbe_client_trades_and_replays
# The external test clients' binaries (gate items 2 and 9), built here and
# named to the tests: they are not dependencies of `serve`.
CLIENT_DIR := $(abspath $(or $(CARGO_TARGET_DIR),target)/release)
gate:
	cargo build --release --locked -p xynthex-fix-client -p xynthex-sbe-client --bins
	XYNTHEX_FIX_CLIENT_BIN=$(CLIENT_DIR)/xynthex-fix-client XYNTHEX_SBE_CLIENT_BIN=$(CLIENT_DIR)/xynthex-sbe-client \
	cargo test --release --locked -p xynthex-cli --test rm3 -- --ignored --skip slow_ --skip nightly_ --skip $(LIVE_FIX) --skip $(LIVE_SBE)
	XYNTHEX_FIX_CLIENT_BIN=$(CLIENT_DIR)/xynthex-fix-client XYNTHEX_SBE_CLIENT_BIN=$(CLIENT_DIR)/xynthex-sbe-client \
	cargo test --release --locked -p xynthex-cli --test rm3 -- --ignored --exact $(LIVE_FIX) $(LIVE_SBE) --test-threads=1
	cargo test --release --locked -p xynthex-scenarios --test lockstep_rfull -- --ignored
	cargo test --release --locked -p xynthex-scenarios --test continuous -- --ignored
	cargo test --release --locked -p xynthex-registry --test registry -- --ignored --exact an_rfull_lockstep_episode_adds_as_an_episode
	cargo test --release --locked -p xynthex-rl --test rfull_env -- --ignored
	cargo test --release --locked -p xynthex-rl --test options_env -- --ignored
	cargo test --release --locked -p xynthex-rl --test execution_env -- --ignored --nocapture
	cargo test --release --locked -p xynthex-scenarios --test baseline_run -- --ignored
	cargo test --release --locked -p xynthex-scenarios --test checkpoint -- --ignored --nocapture
	cargo test --release --locked -p xynthex-scenarios --test arb_packages -- --ignored --nocapture
	cargo test --release --locked -p xynthex-scenarios --test live_market -- --ignored --nocapture
	cargo test --release --locked -p xynthex-bench --test e2e -- --ignored --exact a_slot_that_never_trades_scores_zero trading_net_on_the_endowment_lane

# X-M4 gate item 1 (c) on the full R-M4 listing (XM4-20): nightly only,
# schedule-only in CI and allowed to fail until the margin work lands.
gate-rm4-full:
	cargo test --release --locked -p xynthex-cli --test rm3 -- --ignored --exact rm4_gate::nightly_rm4_full_listing_paced_gives_the_afap_hashes

# The continuous market soak (XM9-M4): SOAK_DAYS simulated days (30) of the
# `continuous` preset, AFAP, its spool replayed; nightly only (docs/ci.md).
soak-continuous:
	cargo test --release --locked -p xynthex-scenarios --test continuous_soak -- --ignored --nocapture

# The fast scenario figures against margin-rs alone, in release (XM4-00;
# about half an hour, not in any pipeline): docs/ci.md.
gate-slow:
	cargo test --release --locked -p xynthex-cli --test rm3 -- --ignored slow_

# The steps of `ci` but the workspace tests. CI's Linux check job runs
# them (`ci-check`) and the three test shards run the tests; `ci` (local,
# macOS) runs both.
CI_STEPS := fmt-check lint test-types doc f64-gate float-literal-gate wrapping-gate lint-selftest b4-nightly-selftest registry-reproduce-selftest released-deps released-deps-selftest private-refs-selftest release-metadata release-metadata-selftest mr-refs-selftest serve-entrypoint-selftest

ci-check: $(CI_STEPS) test-shards-check

ci: $(CI_STEPS) test test-shards-check

pre-push: ci gate private-refs

# The frontend checks of ADR 0015 decision 8: install from the lockfile,
# format, lint with zero warnings, type check, tests, production build.
node-pin-check:
	scripts/node-pin-check.sh

frontend-ci:
	scripts/frontend-ci.sh

# The benchmark end to end (XM6-17d): the five library rows with real
# entries, add-benchmark and verify --gate; minutes, so its own target and
# Linux CI job, not make gate.
bench-e2e:
	cargo test --release --locked -p xynthex-bench --test e2e -- --ignored --exact the_benchmark_end_to_end
	cargo test --release --locked -p xynthex-cli --test bench_row -- --ignored

# The benchmark measurements (DES-BENCH 10.2 to 10.4; XM6-17d2), by hand,
# outside CI: the end to end, then its entry sizes and the reproduce
# times of its entries. `bench-sizes` and `bench-times` read what the last
# end to end left under the target directory.
bench-measure: bench-e2e bench-sizes bench-times

# The entry sizes: the end to end writes target/tmp/bench-sizes.txt.
bench-sizes:
	cat $(or $(CARGO_TARGET_DIR),target)/tmp/bench-sizes.txt

# The reproduce times: xynthex-cli's bench_times reproduces the end to
# end's entries one at a time, into target/tmp/bench-e2e/bench-times.txt.
bench-times:
	cargo test --release --locked -p xynthex-cli --test bench_times -- --ignored --nocapture
