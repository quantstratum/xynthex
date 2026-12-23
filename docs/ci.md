# CI

GitLab CI (`.gitlab-ci.yml`) runs `make ci` on the two reference targets of CORE 9 item 3: on Linux split into `make ci-check` and three test shards whose union is `make ci` (XM6-17d2), on macOS whole. Locally, `make pre-push` runs the same checks and `make gate`, so a change of the R-M3 hashes is caught before a push.

| Job | Target | Runner | Toolchain | Status |
|---|---|---|---|---|
| `check:linux-x86_64` | x86_64 Linux | `local` tag (shell executor with Docker) | `rust:1.99.1` image | active: `make ci-check`, `make ci` without its tests (XM6-17d2) |
| `test-shard-1:linux-x86_64`, `-2`, `-3` | x86_64 Linux | `local` tag | `rust:1.99.1` image | active: `make test-shard-N`, the workspace tests in three parallel parts (XM6-17d2) |
| `bench:e2e:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | main, schedules and branches that change bench, registry, agents or scenarios; after the check and the shards (XM6-17d1, XM6-27) |
| `check:macos-aarch64` | aarch64 macOS | `macos-arm64` tag: the M4 shell runner with rustup | `rust-toolchain.toml`, 1.99.1 | active |
| `bench:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | manual only (XM3-02) |
| `bench:b4-macos-aarch64` | aarch64 macOS | `macos-arm64` tag (the M4) | `rust-toolchain.toml`, 1.99.1 | manual only (XM3-19) |
| `bench:m4-diagnose` | aarch64 macOS | `macos-arm64` tag (the M4) | `rust-toolchain.toml`, 1.99.1 | manual only (XM3-19) |
| `nightly:b4-macos-aarch64` | aarch64 macOS | `macos-arm64` tag: `m4-runner` | `rust-toolchain.toml`, 1.99.1 | scheduled pipeline with `NIGHTLY_B4=1` only (XM3-21) |
| `nightly:continuous-soak-linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | scheduled pipeline with `NIGHTLY_CONTINUOUS_SOAK=1` only (XM9-M4) |
| `gate:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | active, every pipeline (XM3-20b) |
| `gate:macos-aarch64` | aarch64 macOS | `macos-arm64` tag | `rust-toolchain.toml`, 1.99.1 | active, every pipeline (XM3-20b) |
| `frontend:linux-x86_64` | x86_64 Linux | `local` tag | `node:26.13.0-bookworm-slim` image; `frontend/.nvmrc` | active, every pipeline except the nightly B4 schedule (XM4-17) |
| `registry:reproduce:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | every pipeline, required (XM5-17, XM5-18) |
| `registry:reproduce:macos-aarch64` | aarch64 macOS | `macos-arm64` tag: `m4-runner` | `rust-toolchain.toml`, 1.99.1 | every pipeline, required (XM5-17, XM5-18) |
| `private-refs:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | every pipeline except the nightly schedules, required; needs the file variable `XYNTHEX_PRIVATE_DENY` (XM7-04) |
| `wheel:linux-x86_64` | x86_64 Linux | `local` tag | `quay.io/pypa/manylinux_2_28_x86_64` pinned by digest; `rust-toolchain.toml`, 1.99.1, from a pinned rustup-init | every pipeline except the nightly schedules; needs `XYNTHEX_PRIVATE_DENY` (XM7-06) |
| `wheel:macos-aarch64` | aarch64 macOS | `macos-arm64` tag | `rust-toolchain.toml`, 1.99.1 | every pipeline except the nightly schedules; needs `XYNTHEX_PRIVATE_DENY` (XM7-06) |
| `release-check:package:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image | every pipeline except the nightly schedules; needs `XYNTHEX_PRIVATE_DENY` (XM7-05, XM7-07) |
| `release-check:metadata:linux-x86_64` | x86_64 Linux | `local` tag | `rust:1.99.1` image (its Python 3.13) | every pipeline except the nightly schedules; `--tag` on tags `v*` (XM7-07) |
| `release-check:sums` | x86_64 Linux | `local` tag | `alpine:3.22` pinned by digest | tags `v*` only (XM7-07) |

The bench job runs only when started by hand and may fail without blocking a pipeline. It runs `make -C bench pre-push`, `make -C bench bench` and B5 (`--example b5 -- 5`) pinned to one core with `taskset`, and keeps the raw output with the host's system record (CPU, cores, RAM, kernel, governor, load and running containers before and after) as its artifact, for bench-1 section 7. Start it only when no other job is on the runner; the record shows whether that held.

`bench:b4-macos-aarch64` runs `bench/b4-reference.sh` (the B4 sweeps and the full B4, with the load and the busiest processes at every block boundary and once a minute) and keeps its output as the artifact, for ADR 0018 (and the history of ADR 0007). `bench:m4-diagnose` runs `bench/m4-diagnose.sh` (B1 with the 2026-11-01 harness against the current one, bench-1 section 13) and then the B4 feeds and latency agent sweeps. Both run only when started by hand. The M4 runner takes one job at a time, so while either runs (the B4 job takes about 4.5 h, the diagnosis about 30 min) the `check:macos-aarch64` job of every pipeline waits for it.

## Release check (XM7-07)

The stage `release-check` checks, on every branch pipeline and on tags `v*`, what 0.1.0 publishes (X-M7 plan, row XM7-07); it never publishes, tags, uploads or pushes. Its jobs start at once (`needs: []`), beside the `check` stage. It holds `private-refs:linux-x86_64` (XM7-04), the `wheel:*` jobs and their tag twins (XM7-06, `LICENSE` in each wheel), `release-check:package:linux-x86_64` (XM7-05, `scripts/package-check.sh`: the 17 crates packaged (plan 2.1's 16 and `xynthex-history`, XM9-M1b), `cargo publish --dry-run`, `LICENSE` in each `.crate`, built and tested from the `.crate`), and `release-check:metadata:linux-x86_64`, which runs `scripts/release-metadata-check.py`: every member at the workspace version and the wheel's version dynamic; `license = "MIT"` on every member except `xynthex-fix` (`MIT AND Apache-2.0`), `MIT` and `LICENSE` in the wheel's `pyproject.toml`, the root `LICENSE`; exactly the 17 published crates with `publish = true` and `publish = false` on the other members; every external requirement of the 17 manifests (all dependency tables, and the workspace entries they inherit) `X.Y`, with no git, path or registry source, and every requirement on one of the 17 the `X.Y` of the workspace version; and the placeholder grep of plan row XM7-07 (the placeholder of the public repository URL and a CHANGELOG heading without its date, in every tracked file but the plan), where the one hit allowed is the CHANGELOG heading of the workspace version. On tags `v*` it adds `--tag $CI_COMMIT_TAG`: the tag must be `v` and the workspace version and the grep must find nothing, so a branch pipeline with the CHANGELOG entry still undated passes and the tag does not. `make release-metadata` (in `make ci`) runs the same script without `--tag`, and `make release-metadata-selftest` (in `make ci`) runs it on altered copies of the manifests, each refused for its own reason (`scripts/release-metadata-selftest.py`). On tags `v*`, `release-check:sums` joins the one line `SHA256SUMS.linux` and `SHA256SUMS.macos` of the two tag wheel jobs into one `SHA256SUMS`, checks the two expected file names and every sum against the wheel bytes, and keeps it with the two wheels it checked as one artifact with `expire_in: never`: the release set that the upload of plan section 5 step 4 takes and checks. `release-check:package:linux-x86_64` unpacks the crates beside the checkout (`$CI_PROJECT_DIR.package-check`, on the runner's disk and outside the work tree, emptied before and after the run) and removes its container when the job is cancelled.

## Private references gate (XM7-04)

`scripts/private-refs-gate.sh` checks that the tree published as the 0.1.0 snapshot (X-M7 plan 2.3) holds no private reference: host and runner names, home and build paths, email addresses, tokens, team role and reviewer tool names, private projects and links to the private GitLab. It reads every tracked file as text (`grep -a`, so `registry/**`, marked binary, is read too) and checks every file name. Given directories instead (`scripts/private-refs-gate.sh DIR...`), it checks every file under them: the unpacked `.crate` files (XM7-05) and wheels (XM7-06).

- **Patterns.** The generic ones (home paths, emails, token shapes) are in the script. The private names are not in the repository, since listing them would publish them: the deny list is a file, one extended regular expression per line, named by `XYNTHEX_PRIVATE_DENY` (default `~/.config/xynthex/private-deny.txt`). In GitLab it is the project's file variable `XYNTHEX_PRIVATE_DENY`. Without a deny list, with an empty one, with an invalid pattern or with fewer patterns than `XYNTHEX_PRIVATE_DENY_MIN` (the CI job sets 19) the gate fails. With no directory it checks the committed tree of `PRIVATE_REFS_REV` (default `HEAD`) through `git archive`, not the work tree. Contents are read as bytes (`LC_ALL=C`); a packed file (`.crate`, `.whl`, `.gz`, ...) fails until unpacked; UTF-16 text is not covered. The variable `XYNTHEX_PRIVATE_DENY` holds the private host and runner names, the build directory, the company domain and group, team roles, reviewer and agent tool names, private projects and test binaries, the local checkouts directory and the local unix user in a process column; it is maintained by the coordinator, together with the copies on the build hosts.
- **Exemptions.** `scripts/private-refs-allow.txt`, `<path ERE><TAB><match ERE>`, each line with its reason, each field anchored whole; empty at XM7-04; since XM7-02 it holds only the public author address of decision D8 (the self test builds its private-looking literals at run time).
- **Where it runs.** `make private-refs`, in `make pre-push`, and the job `private-refs:linux-x86_64` on every pipeline. `make ci` runs the self test `scripts/private-refs-selftest.sh`, which needs no deny list.
- **What the rewrite chose (XM7-04).** Hosts and runners carry neutral labels: `linux-ref` (the x86_64 reference host of ADR 0007 and ADR 0018), `linux-alt` (the x86_64 CI runner of the BENCH-1 run), `m4-host` and `m4-runner` (the M4 and its runner). Team roles are `COORDINATOR`, `REVIEWER`, `REVIEWER-2` and `IMPLEMENTER-NN`; build directories are `<work>/`; user processes in the raw captures of `bench/results/` are `(user process)`. Repositories of the owner that are not public are not named: the inventory of one was dropped and FE-OCS in ADR 0015 is the review of a private frontend; local checkout paths are "the local checkout of X". The busiest processes in the captures keep generic tool names (`limactl`, `htop`, `git-remote-https`, `MainThread`) and the runner processes ADR 0007 reasons about (`Runner.Listener`, `Runner.Worker`, the VM); other projects' binaries are `(user process)`; the `ps` user column is `user`. Times carry an offset, not a city. The owner's name stays (decision D7); the public GitHub handle is decided with D10. Bare MR, job and pipeline numbers are not links: they stay in `docs/`, `frontend/` and `bench/`, but not under `crates/` or in the root `README.md`, which the published `.crate` files carry (XM7-08, below). The redaction of comments in `xynthex-core` and `xynthex-kernels` (XM7-04, XM7-08) moves the core fingerprint: 0.1.0 does not have the fingerprint of the X-M6 records (built at `1be0c7b`), so `registry verify` checks them while a replay or `bench row` of an X-M6 run with the 0.1.0 binary is not conforming.
- **Merge request references (XM7-08).** `scripts/mr-refs-gate.sh` checks that the files git tracks under `crates/` and the root `README.md` (every crate manifest ships it as its `readme`) name no merge request: `!` with two to four digits, `MR 12`, `MRs #12`, `MR!12` and the like, or a `merge_requests/12` link. A comment says the idea, not the number. It fails when it cannot scan (no git work tree, a missing directory). A `!12` integer literal (bitwise NOT) is a known false positive. `make mr-refs` runs it; `make ci` runs the self test `scripts/mr-refs-selftest.sh`, which plants hits in directories and in a temporary git repository, then runs the gate on the tree itself.

## Nightly continuous soak (XM9-M4)

The job `nightly:continuous-soak-linux-x86_64` runs `make soak-continuous` (`crates/xynthex-scenarios/tests/continuous_soak.rs`): the `continuous` preset of R-FULL, AFAP and seeded, at the soak's light load (options maker requotes at least every 5 s, 10 noise traders; B4's load costs 0.35 wall s per simulated s and is measured separately), for `SOAK_DAYS` simulated days, or `SOAK_HOURS` from `SOAK_START_HOUR` UTC (the job: 6 hours from 05:00, across the 08:00 settlement, roll and funding, which it then requires). Every input streams through memory to a replay thread, so nothing is kept on disk. It checks a settlement and a roll every day, the live book count at every day end, no order to a settled or unknown book, every agent account solvent, the index inside the 2 sigma band of the weak pull, funding at 00, 08 and 16 UTC only, resident memory flat after day 2 (within 10 %), the wall cost per simulated day flat (slope under 5 %) and under 0.7 of simulated time, and the replay equal to live over the day 29 window (the last day of a shorter run) and over the whole tape. The report is the job's artifact for 90 days.

- **Trigger.** Only a scheduled pipeline with `NIGHTLY_CONTINUOUS_SOAK=1`; every other job skips that pipeline, as for the other nightlies. The schedule is set in GitLab, not in the repository.
- **Length and runner.** A `local` x86_64 runner, in the `rust:1.99.1` image, job timeout 3 h. The six hours took about 90 min (5,392 s, 0.249 wall s per simulated s) on an x86_64 host (live and replay together). `SOAK_DAYS=30` is the acceptance run, about 8 days: a one-off, recorded in `CHANGELOG.md`, not a nightly. The cost bar (under 0.7 of simulated time) and the day checks apply to whole day runs only.

## Nightly B4 (XM3-21)

CORE 14 runs B4 every night after X-M3 and fails on a drop of more than 20 % against the ADR 0018 value. The job `nightly:b4-macos-aarch64` does it on the M4.

- **Runner.** `m4-runner`, the only runner with the `macos-arm64` tag (shell executor, one job at a time). The baseline is the M4 value of ADR 0018: N median 2.882 (full B4, 5 rounds, XM6-16).
- **Trigger.** Only a scheduled pipeline whose variables set `NIGHTLY_B4=1`; in that pipeline every other job is skipped (their `rules` test the same pair, so `NIGHTLY_B4=1` outside a schedule changes nothing), and on a push the nightly job never runs. The `workflow` rules allow branch pipelines only, not merge request pipelines, so a push to an MR branch makes one pipeline. The schedule is set in GitLab (CI/CD, Schedules), not in the repository, and exists since 2026-11-12: target `main`, variable `NIGHTLY_B4=1`, cron `30 0 * * *` in local time (UTC+1).
- **What it blocks.** `bench/b4-nightly.sh` runs the full B4 (5 minutes of warm-up and one measured hour, 5 rounds), about 1 h 51 min on the M4 at `7e02fef` (05:14Z to 07:05Z in ADR 0018; the nightly job 31945 took 1 h 56 min), so from 00:30 to about 02:30 local time. The runner takes one job at a time: `check:macos-aarch64` of any pipeline started in that window waits until the nightly job ends, and the nightly job, once queued, waits for any job already on the runner.
- **How idleness is checked.** `bench/b4-reference.sh` records the 1 minute load and the four busiest processes at every block boundary and once a minute (`-- sample` lines). The job takes the mean 1 minute load over those samples; above `B4_IDLE_LOAD` (4: the benchmark's own 1, the system daemons' 1.5 the M4 always shows, and margin) the host counts as busy. It does not stop other work on the host; it records it and judges the run with it. The limit is close to what the M4 shows on an ordinary night: the system daemons (about 1.5), the benchmark (1) and the macOS virtual machine (0.16 to 2.06 cores in ADR 0007) already sum to 2.7 to 4.6, so on many nights a drop will only warn (exit 3). With fewer samples than half the minutes the rounds took, the host state counts as unknown, with the same result.
- **Verdict** (`bench/b4-nightly.sh`, self test `scripts/b4-nightly-selftest.sh` in `make ci`): N median at or above 0.8 x 2.882 = 2.306 passes; below it on a quiet host the job fails (a regression); below it on a busy host, or with too few load samples, the job exits 3, which the job allows: a warning to look at, not a regression. A run that fails (a panic, no median) fails the job. The log line names the median, the floor, the ratio to the baseline, the host load and the tape hashes of round 0; the full output is the artifact for 30 days.
- **The band and quiet nights.** The baseline comes from a quiet measurement: 4 of the 5 M4 rounds of ADR 0018 ran with no other job (round 0 overlapped 7 minutes of Spotlight indexing), and the five rounds lie within 2.879 to 2.883, so the median holds no loaded-host slack and the 20 % band is the whole tolerance.
- **x86_64.** There is no nightly on x86_64. `linux-ref`, the x86_64 reference host of ADR 0007 and ADR 0018, is not a GitLab runner and keeps Docker off; it is not set up for this. The reachable x86_64 runners (`local` tag) are KVM guests running containers, not the reference host, with no visible governor, so the `linux-ref` median (1.444, ADR 0018) does not apply there. A proposal, not implemented: a nightly job on a `local` runner, pinned with `taskset`, running a shortened B4 (for example 10 measured minutes, 3 rounds, about 1 h) in report-only mode (allowed to fail) until a baseline is measured on that runner and recorded; then the same 20 % rule against it.

The check jobs are required: a pipeline passes only when `make ci` passes on both targets (on Linux, the check job and the three test shards), which is the XM2-01 acceptance. The cross-architecture comparison of tape hashes (CORE 9 item 3, X-M2 plan section 6, item 1) has no job of its own: both jobs run `crates/xynthex-scenarios/tests/goldens.rs`, which compares each run's BLAKE3 input and output hashes with the same stored values, so a pipeline with both jobs green means the hashes are equal on both targets. The run is R-M2 short, a shortened configuration that covers one funding cycle and the expiry of the chain and the future; `tests/rm2.rs` checks that those outputs occur. Both jobs also run `crates/xynthex-scenarios/tests/library.rs` (XM5-10): the library goldens jump crash (seed 51) and vol spike (seed 52), each with stored input and output hashes and its occurrence condition read from the output tape. Both jobs run `crates/xynthex-scenarios/tests/metrics.rs` (XM5-13): the metrics of R-M2 short computed from its tape by `xynthex-metrics`, with the stored length and BLAKE3 hash of its results file, so equal results on both targets is the same check.

The two gate jobs run `make gate`: the whole R-M3 run (X-M3 plan section 6 items 1 to 4) in release, `crates/xynthex-cli/tests/rm3.rs` with `--ignored` (in `xynthex-scenarios` until XM5-07 moved the `xynthex` binary and its tests to `xynthex-cli`). It compares the run's input and output hashes with stored values, as `goldens.rs` does, so a hash that differs between the targets fails the job on one of them. Since XM6-22 and XM6-23 the gate also runs, in release, the ignored lockstep episodes of `crates/xynthex-scenarios/tests/lockstep_rfull.rs` (a scripted episode on each library scenario and R-M3 variant, about 10 s) and the R-FULL lockstep episode added to a registry with `--form episode` in `crates/xynthex-registry/tests/registry.rs` (about 10 s); in debug they take minutes, so `make ci` keeps a short episode only. Since feat/arb-packages it also runs, in release, the ignored live arbitrage run of `crates/xynthex-scenarios/tests/arb_packages.rs` (three five minute runs of the `seconds` preset with the live taker population: one that must start and fill relation packages, its re-simulation, and the same run without the arbitrage desks' terms; about 120 s on the M4, far longer in debug). Since feat/liquidation-impact it also runs, in release, the ignored live market runs of `crates/xynthex-scenarios/tests/live_market.rs`: a two minute `seconds` run in which a crash liquidates an account (with its replay and re-simulation, and the run before the change), and two seven minute runs that measure the index impact of a 1,000 lot market order and its decay (and the exogenous run before the change). The R-M3 test takes about 67 s after the release build on the M4 (the whole run, its replay, and the run written as a directory and replayed through `xynthex replay`); at that length the jobs run on every pipeline, except the scheduled nightly B4 pipeline, which skips them like every other job. `make ci` keeps a short R-M3 (two compressed days) written as a run directory, replayed through `xynthex replay` and re-simulated through `xynthex resim` (XM5-07). As of XM4-00 the gate jobs take about 555 s on Linux (89 s of build, 458 s of tests) and 108 s on the M4; the Linux check job, about 1,200 s, runs beside them.

**The fast scenario figures against margin-rs (XM4-00).** Under `xynthex-scenario-pm/1`, admission and the collateral views take exact fixed-point figures from `scenario_exact` where its domain holds. `make gate` covers them through the pinned hashes of the third liquidation variant, and debug builds compare every fast figure with margin-rs's. To re-establish equality in release (for example before pinning a new scenario-rule golden), run `make gate-slow`. It runs the third variant with the host option `HostOptions::MARGIN_RS`, so every figure comes from margin-rs, and checks the same pinned hashes. It takes about half an hour on an M4 and 11 minutes on an M5, and is in no pipeline. The option is the host's, not part of any recorded or hashed configuration. `make gate` skips the `slow_` tests.

## Registry reproduce (XM5-17, X-M5 plan section 6 item 5)

The jobs `registry:reproduce:linux-x86_64` and `registry:reproduce:macos-aarch64` run `scripts/registry-reproduce.sh`, the procedure of `docs/design/registry.md` section 6 with the negative runs of its section 10.2, on each reference target from a clean checkout at full depth (`GIT_DEPTH: 0`), with a 3 h timeout:

1. The tree must be clean and not shallow. `rust-toolchain.toml` must pin a channel and the running `rustc` must be that version. The script fails at once when `registry/FORMAT`, `registry/gate.txt` (or an empty one) or `registry/index.txt` is missing, so an empty registry never passes.
2. It builds `xynthex` at the commit under test and runs `xynthex registry gate-ids`: `verify --gate` (which fails on an empty or partial gate list, registry.md section 8), then the gate entry ids, one a line: the scenario entries of `gate.txt` and every episode of its training record, training and evaluation (XM5-18). Only those are reproduced; a repository entry outside the gate record is not selected.
3. **Negative runs**, each on a scratch copy of the registry, each of which must be refused by `gate-ids`: an empty `gate.txt`; `gate.txt` without its first library scenario line; `gate.txt` without the training line; one flipped byte in the first gate entry's `inputs.xt`. The ancestor check must also refuse a commit that is not an ancestor of the commit under test (an orphan commit made for the test). A negative run that is accepted fails the job.
4. Each distinct `git_commit` the gate entries record (column 6 of `index.txt`) must be an ancestor of the commit under test. For each, the script checks the commit out in a worktree under `.registry-reproduce/` (ignored by git), checks that its `rust-toolchain.toml` pins the same `rustc`, builds `xynthex` there and runs `xynthex registry reproduce --commit <c> --registry <registry of the commit under test> <ids>`, with the ids the binary of the commit under test selected for `<c>` and without `--gate` (`docs/design/registry.md` 6 step 4, 12.8; XM6-25), streaming its output. The worktree and its build are removed on success, failure or cancel.
   Before that, every distinct `git_commit` in `index.txt`, of a gate entry or not, must be an ancestor of the commit under test, so a squash or a rebase that drops an entry's recording commit fails the job; a column 6 that is not 40 hex digits fails it too. The gate store index of DES-BENCH 10.3 needs the same check when it lands: every commit its stored entries record must be an ancestor of the commit under test.
5. It fails if any step fails or any gate entry has no `replay ok, results ok` line.

`make ci` runs `scripts/registry-reproduce-selftest.sh` (`make registry-reproduce-selftest`): the script on a fixture repository with a stub `xynthex` (`XYNTHEX_BIN`, which skips the builds), covering the happy path with an evaluation entry outside the gate, an entry not reproduced, negative runs the binary fails to refuse, an entry commit that is not an ancestor (a gate entry, and an entry outside the gate), an empty registry, a dirty tree and a pin that is not the running `rustc`, and that no worktree is left behind, and the reproduce floor (`REPRO_FLOOR`): the floor at the entries' commit, every entry below it, an entry commit missing below it, an entry commit dropped after it, a gate with entries on both sides, and a floor that is not an ancestor or not a commit.

**Recording the entries (XM5-18).** `scripts/registry-record.sh`, run at the root of a clean checkout of a commit on `main` (it refuses a dirty tree and, without `RECORD_ANY_COMMIT=1`, a commit that is not on `origin/main`), builds `xynthex` and records the gate entries into `registry/`: `xynthex record scenario <name>` for each of the five library scenarios with its fixed seed (its occurrence condition must hold), each added with `registry add`; `xynthex record training`, the gate's training run (`GATE_TRAINING` in `crates/xynthex-rl/src/trainer.rs`, also the training test's: training seed 11, `E` = 1001 to 1010, `E'` = 2001 to 2010, `n_train` 24), every episode added as a repository entry (registry.md 5) and the record added with `add-training`; then it writes `gate.txt`, runs `verify --gate` and checks that every entry records the commit (`index.txt` column 6). It checks the `rustc` pin as the reproduce script does, and builds in `CARGO_TARGET_DIR`. Every entry records that commit, so it is an ancestor of the MR that adds `registry/` and of every later commit.

After each commit's reproduce, the same binary runs the check of `docs/design/registry.md` 12.8 on a scratch copy of the registry that also holds a `benchmark` line, a format 2 training record and a format 2 entry: it reproduces one of that commit's entries, called as above, and `reproduce --gate` on that copy must fail (the negative control).

**Preferred way to add entries.** Merge the code first, then record at its merge commit on `main` (a clean checkout of it, without `RECORD_ANY_COMMIT`) and add the entries in a follow up MR. Recording on a branch with `RECORD_ANY_COMMIT=1` ties the entries to a branch commit that only stays an ancestor of `main` if the MR is merged with a merge commit; a squash or a rebase leaves `index.txt` naming a commit outside `main`, which the ancestor check of step 4 refuses. Use `RECORD_ANY_COMMIT=1` only when that is not possible, and then say in the MR that it must be merged with a merge commit.

The builds use the release profile; `REPRO_PROFILE=dev` selects the dev profile when the entries record it. Locally, `sh scripts/registry-reproduce.sh` runs the same procedure from a clean clone. `REPRO_FLOOR=<commit>` sets the reproduce floor (`docs/user/registry.md`): entries the floor commit already lists are verified only. The CI jobs do not set it.

**Required since XM5-18.** XM5-18 added the gate entries (`registry/`, recorded by `scripts/registry-record.sh` at `61a699dffe16edb86f3e40f7e1a447bc4401de77` on `main`: the five library goldens and the gate's training record with its 24 training and 40 evaluation episodes, 69 entries) and removed `allow_failure` from both jobs in the same MR, so they are required like the check and gate jobs. XM5-17 made them fail on an empty registry. They are skipped by the nightly schedules like every other job. On the M4 the job adds one release build per distinct entry commit to the runner's queue.

## The benchmark rows (XM6-21a, X-M6 plan section 6 item 2)

The exit gate builds the benchmark with the release binary at the exit
commit, from a clean tree (`add` refuses a dirty build), on the registry
and content store the gate reproduces. `T_s` is the training record of
the row of scenario `s` (a format 2 block with `bench`), `C_s` the commit
its episodes were built at (`build.git_commit` of their manifests) and
`F` the feedback training record of gate item 1.

**The baselines run on the training's simulator.** The trained and
control episodes on `E_s` were simulated at `C_s`; the baselines are
simulated at the exit commit. The scenario hash covers the configuration
blocks only and the core fingerprint four crates, so a change to the
driver, the scenarios, the agents, the environment or the metrics between
the two gives the baselines another market on the same seeds and hashes,
and every entry still reproduces at its own commit. `bench row` refuses a
training record whose evaluations have another core fingerprint or
`Cargo.lock` than the running build, and prints both commits when only
the commit differs. Before the rows, for each `C_s`, this must print
nothing; otherwise the row is trained again at the exit commit or the
difference is justified in writing in the gate record:

```sh
git diff --quiet "<C_s>" HEAD -- crates/xynthex-types crates/xynthex-core crates/xynthex-kernels crates/xynthex-tape crates/xynthex-driver crates/xynthex-scenarios crates/xynthex-agents crates/xynthex-rl crates/xynthex-metrics crates/xynthex-bench Cargo.lock || echo "C_s differs"
```

Every `C_s` must stay an ancestor of `main` (the training MR is merged
without squash or rebase), since `registry:reproduce` needs every commit
of `index.txt` on `main`, and each `T_s` comes from a clean build of its
commit. The registry holds one benchmark training record per scenario
(`add-benchmark` refuses two): a training run again is retired first. The
feedback record `F` must meet its own learning criterion, or
`add-benchmark` refuses the whole benchmark, a negative item 2 result
included.

```sh
cargo build --release --locked -p xynthex-cli --bin xynthex
X=target/release/xynthex
for s in expiry-pinning funding-squeeze jump-crash liquidity-withdrawal vol-spike; do
  $X bench row "$s" --training "<T_s of $s>" --registry registry --store store --work bench-work
done
$X bench submit bench-work --feedback "<F>" --registry registry --store store
# gate.txt: the benchmark, a training line for each of the six records it
# names, and each row's scenario line (registry.md 8), sorted.
{
  echo "benchmark <the id bench submit printed>"
  for t in "<T_s of each s>" "<F>"; do echo "training $t"; done
  for s in expiry-pinning funding-squeeze jump-crash liquidity-withdrawal vol-spike; do
    echo "scenario $s <the entry of xynthex record scenario $s>"
  done
} | sort > registry/gate.txt
$X registry verify --gate --require-pass --registry registry --store store
```

`bench row` refuses before any run a record that `add-benchmark` would
refuse after the row: another scenario's controlled hash at this commit,
other slots, score, options `SpecId`, decision step or `max_commands`,
`|E_s|` under 20, `m_bench` other than 2, pilot seeds, or a dirty build.
It prints the path of the row's `benchmark-input.xm`; `bench submit`
(which needs the store: the tuning scores are read there) prints the
benchmark record id. A row runs `8 x |U_s|` tuning runs per tuned member
and `|E_s|` baseline runs per member, `--jobs` at a time (default: the
host's cores, at most 8): about 2.5 s a run with `--jobs 8` on linux-ref, 320
runs a row with the real blocks, 13 to 14 minutes a row, about 70 minutes
the five. The run directories stay in `<work>/runs/`, about 2.6 MiB each
(about 830 MiB a row): a rerun after an interruption reuses every sealed
run of the same configuration, group and build there without simulating
it, and its add finds the entry unchanged.

`make bench-e2e` runs the CLI flow (`crates/xynthex-cli/tests/bench_row.rs`,
roster `none` and `mm-grid`, `|U_s| = 1`): one row with its refusals and
rerun, and the five rows with the feedback record to `bench submit` and
`registry verify --gate`; the `bench:e2e:linux-x86_64` job runs it when
`crates/xynthex-cli` changes too. `make gate` does not run it (minutes).

## The Linux test shards (XM6-17d2)

On Linux `check:linux-x86_64` runs `make ci-check`, the steps of `make ci` but `test`, and three jobs from one template, `test-shard-1` to `-3:linux-x86_64` (2 h each, five build jobs each), run `make test-shard-N`:

| Shard | Runs |
|---|---|
| `test-shard-1` | the longest `xynthex-scenarios` test binaries (`SCEN_SHARD_1` in the Makefile) |
| `test-shard-2` | the other `xynthex-scenarios` binaries, its library and doc tests and examples, `xynthex-cli` and `xynthex-rl` |
| `test-shard-3` | `cargo test --workspace` without those three packages |

`make test-shards-check` (in `make ci` and `make ci-check`) proves the union is the workspace: every shard 1 name is a test of `xynthex-scenarios`, shard 2 takes the others, both recipes hold the lines named above, shard 3 is `--workspace` with exactly those three excluded, and `xynthex-scenarios` declares no test or bin target of its own. Per package (`-p`, `--exclude`) cargo unifies features over the packages built, not the whole workspace, so a shard can build a crate with fewer features than `make test` does; `check:macos-aarch64`, which runs the whole `make ci`, covers the workspace unification.

The benchmark measurements are by hand, outside CI: `make bench-measure` runs the end to end, then `make bench-sizes` (the entry sizes it wrote) and `make bench-times` (xynthex-cli's `bench_times`, the serial `reproduce` times of its entries), DES-BENCH 10.2 to 10.4.

## What `make ci` checks

| Step | Command | Covers |
|---|---|---|
| `fmt-check` | `cargo fmt --all --check` | formatting |
| `lint` | `cargo clippy --workspace --all-targets --locked -- -D warnings` | every lint, including the bans below |
| `test` | `cargo test --workspace --locked` | all tests, including that `xynthex_tape::RUST_TOOLCHAIN` matches both toolchain files |
| `test-types` | `cargo test -p xynthex-types --locked` | `xynthex-types` on its own, without the dependency features that workspace feature unification would add |
| `test-shards-check` | `scripts/test-shards-check.sh` | that the three Linux test shards together are `test` (below) |
| `doc` | rustdoc with `-D warnings` | documentation |
| `f64-gate` | `scripts/f64-gate.sh` | textual backup for the `std` transcendental bans |
| `float-literal-gate` | `scripts/float-literal-gate.sh` | float literals in the float-free crates |
| `wrapping-gate` | `scripts/wrapping-gate.sh` | `wrapping_*` and `Wrapping*` names outside `scripts/wrapping-allowlist.txt`, and dropped `overflowing_*`, `carrying_*` and `borrowing_*` flags |
| `lint-selftest` | `scripts/lint-selftest.sh` | that the gates themselves work |
| `released-deps` | `scripts/released-deps-gate.sh` | X-M5 plan 6 item 6: every package of `Cargo.lock` outside the workspace (its members from `cargo metadata --no-deps`) has the crates.io source, so it is a published release; no git, path or other registry source; and (XM6-09a) every entry of `crates/xynthex-rl-py/requirements.lock` is a PyPI release pinned `==` (no local version), its `--hash=sha256:` lines (64 hex digits) joined to it by backslashes, with no git, path or URL source, no option line or option in a marker, no other index, no blank or comment line inside an entry, no trailing backslash, at least one requirement, and never `xynthex-rl-py` itself under any PEP 503 spelling; `crates/xynthex-rl-py/pyproject.toml` must exist, hold only the tables `[build-system]`, `[project]`, `[project.optional-dependencies]`, `[project.urls]` and `[tool.maturin]` (so no `tool.uv` index or source), and no direct reference, URL or dotted `tool.` key, except (XM7-06) the values of `[project.urls]`, which must be links into `https://github.com/quantstratum/xynthex`, and the `email` of the `authors` line |
| `mr-refs` | `scripts/mr-refs-gate.sh` | no merge request reference under `crates/` or in `README.md` (XM7-08); run by `mr-refs-selftest` on the tree, so not a step of its own |
| `mr-refs-selftest` | `scripts/mr-refs-selftest.sh` | that the gate catches planted references, fails when it cannot scan, and passes on the tree |
| `released-deps-selftest` | `scripts/released-deps-selftest.sh` | the Python part of the gate on `scripts/fixtures/python-deps`: the good lock passes; each bad lock or pyproject, and an absent pyproject, is refused for its own reason (the gate's message is checked), and a missing fixture is an error (XM6-09a) |

**The Python wheel (XM6-09a).** `make python-check` (`scripts/python-check.sh`) builds the `xynthex-rl-py` wheel from the checkout with maturin installed from `crates/xynthex-rl-py/requirements.lock` (`--require-hashes`), into a fresh venv (`PY_VENV`, default `target/python-check`) of the interpreter `PYTHON` (default `python3`, refused outside 3.12 to 3.14: pettingzoo 1.27.0 of the lock requires below 3.15), prints the commit, whether the tree is clean, and the wheel's SHA-256 (the record of the wheel a gate run uses), and runs the Python parity episode (`crates/xynthex-rl-py/python/tests/test_parity.py`), then (XM6-09b) the PettingZoo and Gymnasium tests (`test_pz`, `test_gym`) on the runtime packages of the lock (numpy, gymnasium, pettingzoo and their dependencies). It writes the wheel record to `$PY_VENV/wheel.json`. With `PY_FULL=1` it installs the whole lock, writes pip's install report (each wheel's SHA-256) to `$PY_VENV/install-report.json`, and also runs the `VecEnv` test (`test_vec`: Stable-Baselines3 PPO) and the trainer test (`test_train`, XM6-11); the trainer takes its package records from those two files. It needs network access to PyPI, so it is outside `make ci`; CI runs it in the job `python:linux-x86_64` (`rust:1.99.1-trixie` with its Python 3.13, after clippy of the crate with feature `python`, the wheel kept as an artifact for a week) and at the end of `check:macos-aarch64` with `/opt/homebrew/bin/python3.12` and `PY_FULL=1`. The `VecEnv` is tested on macOS only (coordinator decision): torch from PyPI on Linux brings the CUDA libraries, several GB per run, while the macOS wheel is small; the wrapper has no platform specific code.

**The PyPI wheels (XM7-06, X-M7 plan 2.2).** `scripts/wheel-release.sh linux|macos` builds the wheel of `xynthex-rl-py` that would go to PyPI, for one target, and checks it; it never uploads, and there is no sdist (D3). In order: the third party notices `crates/xynthex-rl-py/THIRD-PARTY-NOTICES` are up to date (`scripts/third-party-notices.py --check`: every crate of the normal dependency graph of `xynthex-rl-py` with feature `python`, for all targets, with its license expression and the text of its license files, each distinct text once, plus the Apache-2.0 license of the FIX Orchestra repositories that `ironfix-dictionary` embeds and of the `xynthex-fix` dictionary derived from them; a crate under BSD-2-Clause, BSD-3-Clause, BSL-1.0, Zlib, Unicode-3.0, Unicode-DFS-2016, ISC or Apache-2.0 alone that ships no license file fails it); maturin from the lock builds `--release --locked` (on Linux `--compatibility manylinux_2_28`, on macOS `MACOSX_DEPLOYMENT_TARGET=11.0`) with `RUSTFLAGS` adding `--remap-path-prefix=$CI_PROJECT_DIR=/src --remap-path-prefix=$CARGO_HOME=/cargo`; the file name must be exactly `xynthex_rl_py-<version>-cp312-abi3-manylinux_2_28_x86_64.whl` or `...-macosx_11_0_arm64.whl`; `unzip -l` must list `.dist-info/licenses/LICENSE`, `.dist-info/licenses/THIRD-PARTY-NOTICES` and `METADATA`; the wheel is unpacked and `scripts/private-refs-gate.sh` runs on it (the extension module's bytes, `METADATA` and the SBOM under `.dist-info/sboms/`, all required to be there; the SBOM is `crates/xynthex-rl-py/sbom/xynthex-rl-py.cyclonedx.json`, written and checked by the same script with no author field, local path or timestamp, maturin own Rust SBOM being off because it names `path+file://` build paths and the crates author addresses; the author address of D8 in `METADATA` is the only allowed hit); `SHA256SUMS` is written; then a fresh venv gets numpy from the lock (`--require-hashes`), `pip install` of the wheel, `import xynthex_rl_py` and the parity episode. CI runs it in `wheel:linux-x86_64` (the manylinux_2_28 image pinned by digest, CPython 3.12 of the image, the toolchain of `rust-toolchain.toml` from rustup-init 1.28.2 checked against its SHA-256) and `wheel:macos-aarch64` (`/opt/homebrew/bin/python3.12`); both keep `target/wheel-release/dist/` and `target/wheel-release/SHA256SUMS` as artifacts for a week; on tags `v*` they do not run and their twins `wheel:linux-x86_64:tag` and `wheel:macos-aarch64:tag` keep the same files with `expire_in: never` (the bytes uploaded to PyPI). The rustup proxies of the Linux job go to `/opt/cargo` in the container, never to the shared `.cargo-ci`. The notices script also refuses a crate without a license file outside its `NO_FILE_OK` table and a license outside `ACCEPTED`. After a dependency change, run `python3 scripts/third-party-notices.py` and commit the file.

### Bans (CORE 9 item 1, CORE 2.4)

The core crates (`xynthex-types`, `xynthex-core`, `xynthex-tape`), the float kernels (`xynthex-kernels`), the agents (`xynthex-agents`), the metrics (`xynthex-metrics`, whose results file must be equal on both targets) and the RL environment (`xynthex-rl`, and its Python wrapper `xynthex-rl-py`) each carry a `clippy.toml`. `xynthex-kernels`, `xynthex-agents`, `xynthex-metrics` and `xynthex-rl` share the base file. The three core crates add the float type ban.

The workspace lints set `clippy::disallowed_methods` and `disallowed_types` to `forbid`, so no attribute can lift a ban:

- `allow`, `expect` or `cfg_attr(..., allow(...))` on these lints is error E0453;
- the same holds for a group that contains them (`clippy::all`, `clippy::style`);
- `allow(warnings)` does not lower a forbidden lint.

`types`, `core` and `tape` also forbid `clippy::float_arithmetic`, `float_cmp` and `float_cmp_const`.

| Ban | Items | Crates |
|---|---|---|
| Wall clock (rule 1) | `SystemTime::now`, `Instant::now` | core, kernels, agents and metrics |
| Threads (rule 2) | `std::thread::spawn` | core, kernels, agents and metrics |
| Hidden inputs | `std::env::var`, `std::env::var_os` | core, kernels, agents and metrics |
| Unordered containers (rule 3) | `HashMap`, `HashSet`, `std::hash::RandomState`, `dashmap::DashMap`, `ahash::RandomState` | core, kernels, agents and metrics |
| Randomness (rule 4) | `rand::rng`, `rand::thread_rng`, `rand::random`, `uuid::Uuid::new_v4` | core, kernels, agents and metrics |
| `std` transcendentals (rule 5) | `f64::` and `f32::` `exp`, `ln`, `log*`, `pow*`, trigonometric and hyperbolic functions, `cbrt`, `hypot` | core, kernels, agents and metrics |
| Silent wrapping (rule 5) | any `wrapping_*` or `Wrapping*` name (method and UFCS calls, function paths, imports and renames), except the hash and generator state in the files of `scripts/wrapping-allowlist.txt` (`rng/splitmix.rs`, `rng/xoshiro.rs`); an `overflowing_*`, `carrying_*` or `borrowing_*` call is accepted only as `let (value, flag) = ...;` on one line, with a named flag (`unused_variables` then rejects an unused one); `overflow-checks = true` in `[profile.release]`, so native `+ - *` panic on overflow in release too | core, kernels, agents and metrics; overflow checks in every crate |
| Lossy integer casts (rule 5) | `cast_possible_truncation`, `cast_possible_wrap` and `cast_sign_loss` at `deny`; an audited exception is a local `#[expect]` with a `reason`, otherwise use `try_from` | every crate |
| Binary floats (rule 5) | the `f64` and `f32` types by path; arithmetic and comparisons on inferred floats (`float_arithmetic`, `float_cmp`, `float_cmp_const`); float literals (`scripts/float-literal-gate.sh`) | `types`, `core`, `tape` |

The transcendental bans are type-aware: `f64::exp`, `<f64>::exp` and `x.exp()` on an `f64` are rejected, while `Decimal::exp` (ECON 2.3) and `libm::exp` are not. The driver, the scenarios and the workspace root have no `clippy.toml`, because the driver owns time and threads.

### Exceptions

There are none in code. The bans are forbidden, so no file can switch them off.

- **Float kernels.** The exchange Black-76 and the fundamental kernel need `f64`, which the core crates ban. They live in `xynthex-kernels` (D3 amendment). Its `clippy.toml` is the base file: binary floats are allowed, and every other ban applies, including all `std` transcendentals, so `libm` is the only route. The exception is a crate boundary, not an attribute.
- **SamePlatform agents (CORE 2.4 rule 6, 5.6).** The X-M2 exit run allows only `CrossPlatform` agents (plan section 5), so `xynthex-agents` has no exception. A future SamePlatform agent would live in its own crate.
- **Decimal methods.** A line that calls a `Decimal` method with a transcendental name ends in `// f64-gate: decimal`, and only the textual f64 gate skips it. The forbidden, type-aware clippy ban still rejects the line if the call is on an `f64`.

### What the gates cover, and what is left to review

| Automatic | Review gate (MR consensus) |
|---|---|
| Every ban above, in alias, full-path and UFCS form, in every gated crate | That the float kernels, when they arrive, use only correctly rounded IEEE operations and `libm` |
| No binary floats in `types`, `core` and `tape`, whether named by type, inferred from a literal, or used in arithmetic or comparisons | An `f64` that a dependency returns and the code only casts, with no literal, type name or arithmetic. Each float kernel function has a golden test on both targets (CORE 2.4 rule 5) |
| No attribute can lift a ban (E0453), and `allow(warnings)` changes nothing | That agents declare their tier in their descriptor (CORE 5.6) |
| One toolchain pin, recorded as `xynthex_tape::RUST_TOOLCHAIN` for the run manifest | The determinism properties beyond the bans (CORE 9 items 2 to 12: golden scenarios, replay, cross-architecture hashes), which later slices add |

### Self tests (`scripts/lint-selftest.sh`)

1. **Layout.**
   - `types`, `core` and `tape` share the strict `clippy.toml`;
   - the agents' file is that file without the float type ban;
   - no other crate and no root config has one;
   - the workspace lints forbid both ban lints, and the float-free crates forbid the float lints.
2. **Bans, in the CI configuration.** The script makes a scratch copy of the workspace under `target/`. It adds the probe `scripts/fixtures/lint-probe/lint_probe.rs` to every core crate, the agents and the driver, with real `uuid`, `rand`, `dashmap`, `ahash` and `rust_decimal` dependencies, and runs the workspace clippy command (without `--locked`, because the probe dependencies change the lock file). It checks:
   - each crate reports every ban from its own `clippy.toml`;
   - the float-free crates also report `f64` and `f32`;
   - the agents accept `f64`;
   - the driver reports nothing;
   - `Decimal::exp` is accepted.
3. **Escapes.** A second scratch copy gets `lint_escape.rs` in the same crates. Each `allow`, `expect` and `cfg_attr` that tries to lift a ban, directly or through `clippy::all` or `clippy::style`, must fail with E0453. A third copy checks that `allow(warnings)` leaves the ban in force.
4. **Inferred floats.** A fourth scratch copy adds `lint_floats.rs` to the float-free crates: arithmetic and comparisons on floats that name no type, and a bare literal that is cast. Clippy must report the float lints, and the float literal gate must reject every literal.
5. **Textual gates.** The wrapping gate rejects every line of `scripts/fixtures/wrapping-gate/banned` and an unlisted file next to an allowlisted one, and accepts the allowlisted file. The f64 gate rejects the probe and every line of `scripts/fixtures/f64-gate/bad`, and accepts `good` and the annotated `Decimal` call. The float literal gate rejects every line of `scripts/fixtures/float-literal-gate/bad`, and accepts `good`: version strings, hex literals, ranges, tuple fields and methods on integers.
6. **Toolchain pin.** `rust-toolchain.toml` and `bench/rust-toolchain.toml` pin the same toolchain.

## The aarch64 macOS runner

`check:macos-aarch64` runs on a GitLab runner on an Apple silicon Mac (the M4):

- executor `shell`, tag `macos-arm64`;
- `rustup` installed for the runner user, and `make` from the Xcode command line tools.

Without an online runner with that tag, the job waits and the pipeline does not pass.

## Frontend (XM4-17, ADR 0015 decision 8)

`frontend:linux-x86_64` runs `scripts/frontend-ci.sh`, which `make frontend-ci` also runs: the Node pin check (`scripts/node-pin-check.sh`: `frontend/.nvmrc`, the `engines` field of `frontend/package.json` and the job's image name the same version), `npm ci` from the committed lockfile, then `npm run ci` in `frontend/`: Prettier check, ESLint with zero warnings (including the unit bans: no `parseFloat`, `Number()` or `toFixed`), the TypeScript check, the Vitest tests and the production build. The job runs on Linux only and carries no cross-architecture claim; it never uses the macOS runner, and its rules skip the nightly B4 schedule like every other job. `make ci` and `make pre-push` do not run it, so the Rust jobs need no Node; an MR that touches `frontend/` runs `make frontend-ci` locally. The npm download cache (`.npm-ci/`) is keyed on `frontend/package-lock.json`. `frontend/.npmrc` pins the public registry, turns off install scripts, audit, fund and update notices, so the only network access is the registry during `npm ci`.
