# X-M7 plan: release 0.1.0

Status: for review, 2026-11-27 (main at 0037f99, after X-M6 closed).
It is built from the X-M6 plan (`docs/plan/x-m6.md`, sections 6.1 and
6.2), `docs/design/bench.md` (DES-BENCH 6) and the owner decision of
2026-11-26: X-M6 closes with a negative exit gate and 0.1.0 is published
anyway. Milestones use the prefixes of ADR 0013.

This plan only says what is published and how. Nothing is published by
the MR that merges it; every public step in section 5 stops for an
explicit owner authorization.

## 1. Scope

Exit criteria: "Xynthex 0.1.0 is public: the approved crates on
crates.io, the `xynthex-rl-py` wheels on PyPI, a public GitHub repository
with no private references, and release notes that present the X-M6
benchmark as a negative result citable from the registry" (if D6 is
refused: "a negative result identified by its record and training ids").

### 1.1 Built in X-M7

| Block | Content |
|---|---|
| 1 | LICENSE (MIT), crate metadata and `publish = true` only on the approved crates (section 2.1), and the build identity outside git (XM7-02b) |
| 2 | README, CHANGELOG and user docs |
| 3 | Audit of private references over everything that becomes public |
| 4 | `cargo publish --dry-run` of every approved crate; wheels with sha256 |
| 5 | A release CI job that checks blocks 1 to 4 on every branch pipeline and on the tag |
| 6 | The public steps of section 5, each behind its own stop |

### 1.2 Not in X-M7

- No new features beyond what publication needs (XM7-02b), and no change
  to the X-M6 verdict. The benchmark is not rerun to look for a
  positive result.
- No 1.0 API promise: 0.1.0 is a lab release; the CHANGELOG says so.
- No Windows and no Linux aarch64 wheel; no source distribution on PyPI
  in 0.1.0 (it needs the whole Rust workspace to build).

## 2. What is published

### 2.1 Crates on crates.io

All workspace crates are version 0.1.0 (`[workspace.package]`), MIT, and
today all have `publish = false`. Internal edges are `path` only, with
no external `path` or `git` dependency.

Proposed: publish the 16 crates needed by the `xynthex` binary and by
the RL crate, in this order (leaves to root; each crate's normal
`xynthex-*` dependencies are all earlier in the list):

| # | Crate | Normal internal dependencies |
|---|---|---|
| 1 | `xynthex-types` | none |
| 2 | `xynthex-kernels` | none |
| 3 | `xynthex-tape` | types |
| 4 | `xynthex-core` | kernels, types |
| 5 | `xynthex-driver` | core, kernels, tape, types |
| 6 | `xynthex-gateway` | core, driver, tape, types |
| 7 | `xynthex-agents` | core, driver, kernels, tape, types |
| 8 | `xynthex-fix` | core, driver, gateway, types |
| 9 | `xynthex-sbe` | core, driver, gateway, types |
| 10 | `xynthex-ws` | core, driver, gateway, types |
| 11 | `xynthex-metrics` | agents, core, tape, types |
| 12 | `xynthex-scenarios` | agents, core, driver, fix, gateway, kernels, metrics, sbe, tape, types, ws |
| 13 | `xynthex-registry` | kernels, metrics, scenarios, tape, types |
| 14 | `xynthex-rl` | agents, core, driver, kernels, metrics, registry, scenarios, tape, types |
| 15 | `xynthex-bench` | agents, metrics, registry, scenarios, tape, types |
| 16 | `xynthex-cli` | agents, bench, driver, gateway, registry, rl, scenarios, tape, types |

Stay `publish = false`:

| Crate | Why |
|---|---|
| `xynthex-fix-client`, `xynthex-sbe-client` | test clients; only dev dependencies of the published crates (cargo strips path only dev dependencies on publish) |
| `xynthex-rl-py` | shipped as a wheel on PyPI (2.2), not as a crate |
| `bench/` (BENCH-1 harness) | outside the workspace, its own lock, internal measurement only |

The 15 entries of `[workspace.dependencies]` that name a crate of the
list gain `version = "0.1"` next to `path`; `xynthex-fix-client` and
`xynthex-sbe-client` stay `path` only, so cargo strips them from the
published manifests of `xynthex-scenarios` and `xynthex-cli`. The 16
names are checked free on crates.io, and the package name on PyPI and
the repository name on GitHub, before XM7-02 merges (read only); a taken
name stops the plan for an owner decision.

### 2.2 The wheel `xynthex-rl-py` on PyPI

Version 0.1.0 (dynamic, from the workspace), MIT, `requires-python >=
3.12`, runtime dependency: numpy, built with maturin from the hash
pinned `requirements.lock`, with `locked = true`. Two wheels:

- Linux x86_64 (`manylinux_2_28_x86_64`), built in the release CI inside
  `quay.io/pypa/manylinux_2_28_x86_64` (pinned by digest) with toolchain
  1.99.1 and `maturin build --release --locked --compatibility
  manylinux_2_28`; the job fails if the file name carries another tag;
- macOS arm64 (`macosx_11_0_arm64`), built on the macOS runner.

Each wheel's sha256 is computed in CI, written to `SHA256SUMS` in the
job artifacts, checked by a fresh install and the parity episode test,
and copied into the release notes. The bytes uploaded to PyPI are the
artifacts of the `v0.1.0` tag pipeline, kept with `expire_in: never`,
never a rebuild.

The PyPI wheels are new builds; the X-M6 records name the sha256 of the
wheel used in the benchmark, which is not the published one.

### 2.3 The public GitHub repository

Two options:

| | Full history (943 commits) | Snapshot at 0.1.0 |
|---|---|---|
| What is public | every commit, message, author and diff since the start | one root commit with the tree at the 0.1.0 tag |
| Author metadata | 930 commits carry the owner's work address and 13 a bot address of the private GitLab host; needs a rewrite (`git filter-repo` mailmap) | one author, chosen at release (D8) |
| Private references in diffs | the audit finds internal host names (build hosts, runner names), internal paths and handles in diffs and in merge commit messages (private MR links); every one needs a rewrite in history | only the 0.1.0 tree has to be clean (XM7-04) |
| Signatures | a rewrite drops every GPG signature; the public history would not match the GitLab one anyway | one signed commit and a signed tag |
| Provenance | full, but rewritten | the GitLab history stays the record; the snapshot commit message names the source commit of the tag |
| Registry reproduce | works: every entry commit is an ancestor | fails: index.txt names 74 entries recorded at commits that do not exist in the snapshot (scripts/registry-reproduce.sh:150) |
| Cost and risk | audit and rewrite of 943 commits; any miss is public for good | audit of one tree |

**Recommendation: snapshot.** The history holds private references in
metadata, messages and diffs; a rewrite costs the signatures and its
risk grows with every commit, while the snapshot needs only one clean
tree, which XM7-04 already has to give. Later releases are pushed as
normal commits on top of the snapshot, each after the same audit of its
diff.

In the public repository the entries recorded before 0.1.0 are
verifiable (`registry verify`) but not reproducible; `reproduce` works
for entries recorded on top of the snapshot. The user docs say so and
`scripts/registry-reproduce.sh` takes a floor commit below which entries
are verified only (XM7-03).

The crates are published from a checkout of the snapshot commit (same
tree as the GitLab tag), so `repository` and `.cargo_vcs_info.json`
resolve in public (section 5, step 2).

### 2.4 Version, license and docs

- Version 0.1.0 everywhere (workspace, wheel, tag `v0.1.0`).
- MIT: a `LICENSE` file at the root with the copyright holder chosen by
  the owner (D4); `license = "MIT"` already in every manifest.
- `README.md`: what Xynthex is, what 0.1.0 holds, install (`cargo
  install xynthex-cli --locked`, `pip install xynthex-rl-py`), a quick
  start, the supported targets (x86_64 Linux, aarch64 macOS) and the
  negative benchmark result with a link to section 3.
- `CHANGELOG.md`: Keep a Changelog form, one 0.1.0 entry by area
  (core, edges, registry, RL, benchmark).
- User docs under `docs/user/`: quick start, scenario manifests, the
  registry (`add`, `verify`, `reproduce`, and the reproduce floor of
  2.3), the RL environment from Python, the benchmark and how to read
  its record. Design documents and plans stay as they are, after the
  audit.
- Crate metadata on the 16 crates: `description` (rewritten without
  internal ids such as `XM4-14`, `D12`, `DES-BENCH` or "X-M2 exit gate"),
  `repository` (the public GitHub URL), `readme`, `keywords`,
  `categories`, `rust-version` from the workspace (including
  `xynthex-sbe`, which lacks it today).

## 3. The benchmark as a negative result

The release notes, the README and `docs/user/benchmark.md` carry this
table, reduced to the columns that decide the row, with the heading
"negative result": the trained policy does not beat the best baseline of
the roster (`none` included) by the declared margin (D10, DES-BENCH 6)
on any of the five scenarios.

Benchmark record
`b6b044d53a8bff0a02487962b7971af6be4e9406d21db6fff8d48be932565c0d`
(`m_bench = 2`, `n = 20`, margin `2 * nu`):

| Row | `T` | Best baseline | `d = T - B` | Margin | Paired | Beats |
|---|---|---|---|---|---|---|
| jump-crash | 102.643758 | mm-depth: 73.315889 | 29.327868 | 26.465540 | fails | no |
| vol-spike | -0.054346 | none: 0 | -0.054346 | 1.270366 | fails | no |
| funding-squeeze | -0.018139 | none: 0 | -0.018139 | 0.147604 | fails | no |
| expiry-pinning | -0.686018 | none: 0 | -0.686018 | 4.536056 | fails | no |
| liquidity-withdrawal | -0.078737 | mm-grid: 0.002281 | -0.081019 | 0.167022 | fails | no |

Training ids (X-M6 6.1): jump-crash
`d8dfe269fc24639cfc9cc3ed4293ae4d78b43d9cece0fffa8aaf53833eae8223`,
vol-spike `2e81c5f57fc0cb419b32ebed0ea0cac2b04f99a958fc740a4a18e95dfcaeeabf`,
funding-squeeze `c8b2ed69f8c7251539dd5e0986908081f7cba31f15c9e49f904c7ed9d14b81d0`,
expiry-pinning `3c7ddffe7c002269171e97a5bf1a8544a7c431a68e42b03f64097d7ea6335097`,
liquidity-withdrawal `6493e69c7334e9277428b32cce89066a7044d7a81f460b9a472a2eff6a0a0d43`,
and feedback-jump-crash
`bbc3022f43ece998cce575c68e00759df11a8688c411b93df093591b614d05cc`,
the sixth training run of X-M6 6.1 (feedback on), not a benchmark row.

The benchmark record holds sums: the funding-squeeze `T` is -362792
millionths over 20 seeds, -0.0181396 per episode. The table above cuts
every mean to 6 decimals (`-0.018139`); X-M6 6.1 shows the mean stored
in the training record, rounded half to even (`-0.018140`). Both stay
as they are; `docs/user/benchmark.md` states the convention.

The text says what holds (jump-crash beats the margin in mean but fails
the paired condition; three scenarios have no profitable baseline) and
what does not, and how to recompute it with `xynthex registry verify --gate` on
the release asset of XM7-03b. The public docs cite records by id only:
no host, no path of the build machines (the paths of X-M6 6.2 are not
copied).

The redaction of comments in xynthex-core and xynthex-kernels (XM7-04,
XM7-08) moves the core fingerprint: the one of 0.1.0 differs from the
one of the X-M6 records (built at
`1be0c7b`): the records are checked with `registry verify`, while a
`xynthex replay` of an X-M6 run or a `bench row` on its stored
evaluations with the 0.1.0 binary is not conforming (core drift). The
acceptance of XM7-03b runs with a binary built after XM7-08.

## 4. Preparation tasks

Each is a normal MR with one exhaustive review round, merged on green
CI.

| Id | Task | Done when |
|---|---|---|
| XM7-01 | `LICENSE` (MIT) at the root | file present; holder confirmed by the owner (D4) |
| XM7-02 | `publish = true` and metadata (2.4) only on the 16 crates of 2.1; `version = "0.1"` on the 15 internal workspace dependencies of the list, the two `*-client` entries stay `path` only; the other crates keep `publish = false`; external requirements in the 16 manifests are MAJOR.MINOR (`hyper-util = "0.1"`, `tokio` in `xynthex-fix` from the workspace, `bytes = "1.12"`, `ironsbe-*` `"0.8"`), exceptions are listed here with their reason; `xynthex-e2e-serve` gets `required-features = ["e2e"]` and its CI job passes `--features e2e` | `cargo metadata` shows exactly the 16 publishable; names free on crates.io, PyPI and GitHub |
| XM7-02b | Build identity outside the git workspace (amendment to CORE 10.2 and registry.md 4.1, then code): xynthex-scenarios/build.rs and run_files.rs:5164 read the workspace Cargo.lock when it exists and the package's own Cargo.lock otherwise; with no git work tree the build records the commit of .cargo_vcs_info.json, dirty = false and a declared marker for the source trees; what registry add accepts from such a build is stated | the 16 crates build from their .crate; a workspace build at the release commit gives the same fingerprint as before the change (golden test) |
| XM7-03 | README (with a `## License` section: "MIT; see [LICENSE](LICENSE)", except `crates/xynthex-fix/dict/`, derived from FIX Orchestra under Apache-2.0), CHANGELOG, `docs/user/` with section 3 and the reproduce floor of 2.3; `scripts/registry-reproduce.sh` takes the floor commit; the display convention of the table stated in `docs/user/benchmark.md` | review accepts the text; links resolve |
| XM7-03b | Publish the benchmark record: the gate registry of X-M6 6.2 (benchmark record, six training records, 730 entries; no store), plus the five scenario entries of the repository's `registry/gate.txt` with their `index.txt` lines, and a `gate.txt` of 12 lines (`benchmark`, six `training`, five `scenario`) as the release asset xynthex-0.1.0-benchmark-registry.tar.zst with its sha256 in the release notes, after the private references gate with grep -a | `registry verify --gate` passes on the unpacked asset and prints five negative rows with the released binary (built after XM7-08; the redaction of comments in xynthex-core and xynthex-kernels (XM7-04, XM7-08) moves the core fingerprint); the notes state that the 6.5 GB store is not published and what verify can and cannot recompute without it |
| XM7-04 | Audit of private references: host names, runner names, home and build paths, email addresses, tokens, person names and handles, team role names, reviewer tool names, sibling private projects, private MR or issue links; in file contents, in **file names**, in files marked binary (`grep -a`), in the 16 unpacked `.crate` files and in the two wheels; raw host captures under `bench/results/` are redacted or dropped; the CI config is cleaned or left out; fix every hit; add `scripts/private-refs-gate.sh` with the deny list kept outside the public tree | the gate passes on the tree, the crates and the wheels; zero hits in the reviewer's own search |
| XM7-05 | `cargo publish --dry-run` of the 16 crates in the order of 2.1 (`cargo package` with a local registry overlay for the not yet published dependencies); tests that include files from outside the crate get `exclude = ["tests/"]` or are accepted here in writing. Accepted here: tests that add a run to a registry from the `xynthex` binary are excluded too, since `registry add` refuses a packaged build by design (`PackagedRunningBuild`, registry.md 4.1 step 4), and so are the `xynthex-cli` tests that use the path-only test clients, which cargo strips on publish. The excluded files are listed, with their reason, in the `exclude` of each manifest; all of them run in the git workspace. Four tests that add an episode of the RL environment or of training to a registry (`xynthex-rl` `options_env`, `refused_registry`, `tessera`; `xynthex-cli` `training`) stay in the package and, built from a `.crate`, return early with a message, for the same reason; `xynthex-registry/tests/packaged_build.rs` checks the refusal itself from the `.crate`. Out of scope of XM7-02b, to fix here: `cargo test` from an unpacked `.crate` does not compile in `xynthex-tape` (`src/lib.rs:65-66`, `include_str!` of the workspace `rust-toolchain.toml`) nor, by reading, in `xynthex-registry` (`src/record.rs:258`, `include_bytes!` of `registry/entries/...`); both are in `src/`, so `exclude = ["tests/"]` does not cover them. A test of the package mode values (trees `crate-0.1.0`, commit of `.cargo_vcs_info.json`) is added here too | all 16 package and build from their `.crate`; `cargo package --list` of each of the 16 shows `LICENSE`; no packaged manifest names a `*-client` crate |
| XM7-06 | Wheels for Linux x86_64 (2.2 container) and macOS arm64 with `SHA256SUMS`, built with `RUSTFLAGS=--remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$CI_PROJECT_DIR=/src`; the private references gate runs on the unpacked wheels (strings of the `.so`, `METADATA`, SBOM) and fails on any `/Users/`, `/home/` or deny list hit; `pyproject.toml` declares `dependencies = ["numpy>=2.5"]` (the lock has 2.5.5) and the extras `gym`, `pettingzoo`, `sb3`, plus readme, URLs and authors; the wheel ships `LICENSE` (symlink `crates/xynthex-rl-py/LICENSE` and `license-files = ["LICENSE"]`, checked with `unzip -l` for `xynthex_rl_py-0.1.0.dist-info/licenses/LICENSE` in both wheels) and the third party notices, which include the Apache-2.0 notice of FIX Orchestra (its XML is embedded through ironfix-dictionary) besides the dependencies with a required notice (BSD-3-Clause, BSL-1.0, Zlib, Unicode-3.0); the test is `pip install <wheel>` in an empty venv, `import xynthex_rl_py` and the parity episode (`python/tests/test_parity.py`) | both wheels built in CI; sums in the artifacts; zero hits in both wheels |
| XM7-07 | Release CI: a `release-check` stage running XM7-04, XM7-05, XM7-06 and the metadata checks (versions equal, licenses present (`license = "MIT"`, or `MIT AND Apache-2.0` for `xynthex-fix`, and `LICENSE` inside each `.crate` and each wheel), external requirements MAJOR.MINOR; on tags `v*`, `git grep -n -e PUBLIC_REPO_URL -e '\] - unreleased' -- ':!docs/plan/x-m7.md'` finds nothing) on every branch pipeline and on tags `v*`; it never publishes | stage green on `main` |
| XM7-08 | No merge request references in what the crates publish: every file under `crates/` and the root `README.md` (the `readme` of every manifest); comments say the idea, not the number; `scripts/mr-refs-gate.sh` and its self test in `make ci` | the gate passes on the tree; the self test passes |

XM7-01 to XM7-04 are independent; XM7-05 and XM7-06 need XM7-02 and
XM7-02b; XM7-07 needs XM7-04 to XM7-06.

## 5. Public steps

Each step **STOPS** and needs an explicit owner authorization for that
step; one authorization does not cover the next. Each authorization is
recorded in the X-M7 release issue, one comment per step, before the
step runs. All run from the commit where `release-check` is green.

1. **Signed tag.** PARAR: owner authorizes. `git tag -s v0.1.0` on the
   release commit, pushed to GitLab; the step ends when `release-check`
   is green on the tag pipeline.
2. **Public repository.** PARAR: owner authorizes. In a new empty
   repository (git init, no remote and no object of the private clone),
   commit the tree of the GitLab tag v0.1.0 as one signed root commit
   whose message names the source commit; check that git rev-parse
   HEAD^{tree} equals the tree of the GitLab tag and that git rev-list
   --all --count is 1; rerun XM7-04 on it; create a new signed tag
   v0.1.0 on that commit; push the branch and that tag to the public
   GitHub repository. The GitLab tag object is never pushed to GitHub.
   It comes before the irreversible steps so `repository` resolves
   (D9).
3. **Crates.** PARAR: owner authorizes. `cargo publish` of the 16 crates
   in the order of 2.1 from a checkout of the snapshot commit, one by
   one, waiting for each to be indexed before the next. The new crate
   rate limit is expected (about two hours for 16): a 429 is a wait, not
   a failure. Any other failure stops the sequence; no yank without the
   owner.
4. **Wheels.** PARAR: owner authorizes. Upload the two wheels of the tag
   pipeline with `twine`, after checking their sha256 against
   `SHA256SUMS`.
5. **Release notes.** PARAR: owner authorizes. Release on `v0.1.0` on
   GitLab and on GitHub with the CHANGELOG entry, the section 3 table,
   the sha256 of the wheels, the crate list and the benchmark registry
   asset of XM7-03b with its sha256.

## 6. Exit gate

X-M7 is done when all of the following hold:

1. XM7-01 to XM7-07 are merged and `release-check` is green on the tag
   pipeline.
2. The tag `v0.1.0` is signed in both repositories: on GitLab it points
   to the release commit, on GitHub to the snapshot commit; both commits
   have the same tree.
3. The 16 crates of 2.1 are on crates.io at 0.1.0 and
   `cargo install xynthex-cli --version 0.1.0 --locked` builds on x86_64
   Linux and aarch64 macOS; `xynthex-fix-client`, `xynthex-sbe-client`
   and `xynthex-rl-py` are not on crates.io.
4. `xynthex-rl-py` 0.1.0 is on PyPI with the two wheels, whose sha256
   match the release notes, and `pip install` plus import and the parity
   episode work on both targets.
5. The public GitHub repository holds the snapshot (`git rev-list --all
   --count` is 1 and the snapshot tree equals the tree of the GitLab
   tag), the private references gate passes on it, `xynthex registry
   verify` passes on the public tree, and its release notes present the
   benchmark as a negative result with the record and training ids of
   section 3.
6. Every public step ran after its own owner authorization, recorded in
   the X-M7 release issue, one comment per step, before the step ran.

## 7. Decisions

Open for the owner; each row gives the recommendation, not a decision.

| Id | Question | Recommendation |
|---|---|---|
| D1 | Which crates | the 16 of 2.1; test clients, the wheel crate and BENCH-1 stay unpublished |
| D2 | History or snapshot | snapshot at 0.1.0 (2.3) |
| D3 | sdist on PyPI | not in 0.1.0 |
| D4 | Copyright holder in LICENSE | the owner's name, as already in the MIT notice of `crates/xynthex-kernels/src/rng/splitmix.rs`; owner decides (XM7-01) |
| D5 | Reproduce in the public repository | verify only for entries before 0.1.0; reproduce from the snapshot onwards |
| D6 | Benchmark registry | release asset without the store (XM7-03b); if refused, section 1 uses the fallback wording and section 3 drops the recompute sentence |
| D7 | Is the owner's name public | yes, as copyright holder (D4); otherwise list where it must go. The public GitHub handle is decided with D10, since the URL of the public repository shows it |
| D8 | Public identity and signing key | an author address and a signing key whose UID is not the work address; owner decides before step 1. **Decided (owner):** author as written in `[workspace.package] authors` of the root `Cargo.toml`, in the 16 manifests; the release tag is signed with the owner GitHub GPG key `5782A6A9361489B6` by the coordinator at release time |
| D9 | Order of the public steps | public repository before crates (section 5, step 2), so crate metadata and `.cargo_vcs_info.json` resolve in public; the alternative keeps the brief's order with an empty public repository created first and the Provenance row noting that crates and wheels carry the GitLab commit id |
| D10 | Accounts | crates.io owners, the PyPI account and the GitHub organization and repository name; owner decides before XM7-02. **Decided (owner):** GitHub repository `https://github.com/joaquinbejar/xynthex` (`repository` and `homepage`; `documentation` is the docs.rs page of each crate); crates.io owner `joaquinbejar`; PyPI account `joaquinbejar` |
