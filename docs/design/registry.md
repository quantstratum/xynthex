# Registry: layout, identity, add, verify and reproduce

Status: proposed (X-M5, design slice XM5-05, DES-REG). Pending consensus
of the reviewers the owner names (`docs/plan/x-m5.md` section 3).

This document closes decision D11 of the X-M5 plan and records D12 as it
applies to the `xynthex` binary. Inputs: vision sections 4.2 and 6;
`docs/design/core-sequencer.md` (CORE) 7.1, 10.1, 10.2, 10.3 and 11;
ADR 0016 section 11 (the three evaluations on `E` share a `RunId` per
seed); the X-M5 plan sections 2, 3, 6 item 5 and 7;
`crates/xynthex-tape/src/manifest.rs` and
`crates/xynthex-scenarios/src/run_files.rs` on `main` at `7d2215eb`.

The CORE amendments that go with this document are in the same MR:
CORE 7.1 (the `ExecutionId` row) and 10.2 (the Lockstep row).

Amended by XM6-24 (X-M6): the benchmark records and the gate of
DES-BENCH (`docs/design/bench.md`), section 12. Sections 2.3, 3.1, 3.3,
3.4, 4.2, 4.3, 5, 7 and 8 carry the in place changes and point to it.

## 1. Purpose and terms

Vision 6: "config, tapes, results and hashes stored together so a paper
can cite exact runs". A paper cites an **entry id**. The registry keeps,
for each entry, everything needed to replay the run bit for bit
(CORE 11 item 1) and, when the tier allows it, to re-simulate it
(CORE 11 item 2), and the results file computed from the tape.

- **Run directory:** the files of CORE 10.1 written by one execution.
- **Execution:** one run of the driver, named by its `ExecutionId`. One
  run directory holds exactly one execution.
- **Entry:** a sealed run directory accepted by `add`, without `diag/`,
  plus its results file and an entry record.
- **Repository entry:** an entry stored in the repository, under
  `registry/entries/`.
- **Content store:** a directory outside the repository, addressed by
  BLAKE3 (section 5). The word "external" is kept for the tier
  `External` (CORE 11) and is never used for storage.
- **Stored entry:** an entry kept whole in the content store.
- **Training record:** a record that ties the episodes of one training
  run (plan section 6.1) to their entries (section 7).
- **Gate list:** the entries the X-M5 gate cites (section 8). Every gate
  entry is a repository entry.

## 2. Identity (closes D11)

### 2.1 What the ids mean

- `RunId` (CORE 7.1) is UUIDv5(root namespace, scenario hash, run seed).
  It names a scenario and a seed, not an execution. Two executions of one
  `CrossPlatform` run on two targets share it; so do two `External`
  executions of one scenario and seed whose tapes differ; so do the
  baseline, control and trained evaluations of one seed of `E`
  (ADR 0016 section 11), since the policy is not part of the scenario
  hash (DES-SCEN, XM5-04).
- `ExecutionId` (CORE 7.1) is random, written to the first line of
  `diag/driver.jsonl` and `diag/gateway.jsonl` (gateway.md 10), and never
  hashed. Two executions with byte equal files have different
  `ExecutionId`s.

Neither can be the entry id: `RunId` is not unique per content, and
`ExecutionId` is not a function of content, so a citation by it could
not be checked. Option (b) of D11 is rejected.

### 2.2 Entry id

Option (a) of D11, adopted. For a run entry:

```
entry_id = BLAKE3( "xynthex-registry/1 run" as xenc string
                 || manifest_hash
                 || input_hash
                 || output_hash
                 || results_hash )
```

- `manifest_hash` is the hash frame of `manifest.xm` (CORE 10.1). It
  covers the whole manifest, the results block included, so it already
  covers the build, the core fingerprint, the configuration groups and
  the tier.
- `input_hash` and `output_hash` are the results block's values. They
  are inside `manifest_hash` too; they are repeated so that the id's
  derivation names the tapes on its face and `verify` checks them
  without decoding the manifest first.
- `results_hash` is BLAKE3 of the results file (section 3.3).

The id is written as 64 lower case hex digits. A citation may shorten it
to its first 16 digits; `add` refuses an entry whose 16 digit prefix
collides with another entry's, repository or stored, so a short id is
unique in a registry.

### 2.3 Evaluation role and policy (the review condition on D11)

Two policies can produce identical tapes on one seed: an evaluation where
the controlled agent's decisions do not depend on the policy parameters
gives the same `input_hash` for the control and the trained policy. With
only the tapes in the id, those two entries would collide, and the gate
could count one run as two evaluations.

Rule: the role and the policy are in a hashed part of the manifest, the
lockstep group (CORE 10.2; `docs/design/lockstep.md` 8), which the tape
crate reads, so `xynthex-registry` reads them through `xynthex-tape`. Two
fields are per run, one is per controlled agent in ascending `AgentId`
order (DES-LOCK, XM5-01; XM5-08):

| Field | Level | Meaning |
|---|---|---|
| `role` | run | `Training`, `Baseline`, `Control`, `Trained`, `NoiseFloor` (the control on `E'`), `Tuning` (a baseline run on `U_s`, appended by XM6-24), or `None` for a library scenario; tags append only |
| `training_ref` | run | the hash of the declared part of the training block (section 7) the run belongs to; absent for `None` |
| `policy_hash` | each controlled agent | a sequence, one value per controlled agent in `AgentId` order: BLAKE3 of the policy parameters in the encoding ADR-ENV (XM5-02) fixes |

The policy hash each role carries:

| Role | `policy_hash` of the trained agent |
|---|---|
| `Control`, `NoiseFloor` | `policy_before` of the training record |
| `Trained` | `policy_after` of the training record |
| `Baseline`, `Tuning` | BLAKE3 of the baseline's declared parameter point; for a benchmark baseline the run has no lockstep group and the role, `training_ref` and point hash are in its benchmark group (12.2) |
| `Training` | the policy at the start of the episode, as the trainer declares it in the episode's manifest |
| `None` | a run with no controlled agent has no lockstep group, which reads as role `None` with no `training_ref` and an empty `policy_hash` sequence; a lockstep group with role `None` is what `add` refuses |

They enter `manifest_hash` and so the entry id, and they never enter
the scenario hash, so `RunId` stays equal across roles as
ADR 0016 section 11 requires. `add` also copies `role` into the index
(section 3.4), so a query by role needs no decoding. `add` refuses a
manifest whose lockstep group has role `None`, and a role other than
`None` with no `training_ref`.

### 2.4 Duplicates

Two executions with byte equal manifests, tapes and results have the
same entry id: a `CrossPlatform` run executed twice on one target and one
commit. Each is its own run directory with its own `ExecutionId`; `add`
of the second stores no new content and appends its `ExecutionId` to the
entry's `executions.txt`. `add` is idempotent: adding a run directory
whose `ExecutionId` is already recorded for the same entry is a no op
that succeeds and writes nothing. Two `ExecutionId`s on one entry
therefore always mean two executions.

The same run on the other reference target has a different
`target_triple`, so a different manifest and a different entry; that is
intended, since the job of XM5-17 shows both targets.

## 3. Layout

The registry lives in the repository at `registry/`. `verify` checks
every file in it (section 4.3).

```
registry/
  FORMAT                     "xynthex-registry/1\n"
  index.txt                  generated index (3.4)
  gate.txt                   the gate list (section 8)
  retired.txt                tombstones (4.5)
  entries/<entry_id>/
    entry.xm                 entry record and its hash (3.2)
    manifest.xm              as written at the seal (CORE 10.1)
    manifest.json            regenerated from manifest.xm
    inputs.xt                the input tape
    outputs.xt               when the run persisted outputs
    index.xt                 the checkpoints
    results.xr               the results file (3.3)
    executions.txt           its `ExecutionId`s (3.4)
  training/<training_id>/
    training.xm              training record and its hash (section 7)
```

`.gitattributes` marks `registry/**` binary except `FORMAT`,
`index.txt`, `gate.txt`, `retired.txt`, `executions.txt` and
`manifest.json`. Git LFS is not used: a clean checkout must hold every
gate entry with no other service.

`diag/` is never stored. It holds wall times and the `ExecutionId`
(CORE 10.1), and nothing in it is needed for replay or resim.

### 3.1 What an entry contains (vision 6)

| Vision 6 item | Where |
|---|---|
| config | `manifest.xm`: the run group, the three configuration blocks, the build, the dependencies and the core fingerprint |
| tapes | `inputs.xt`, `index.xt`, and `outputs.xt` when persisted; a run without `outputs.xt` is replayed to `output_hash` and the index checkpoints (CORE 10.1) |
| results | `results.xr`, or for a benchmark episode, baseline or tuning entry `results_hash` and `summary.xr` (12.3, amended by XM6-24) |
| hashes | `entry.xm`, and the hashes inside the manifest |

### 3.2 The entry record

`entry.xm` is two `xenc/1` frames, as `manifest.xm`: the record, then
its BLAKE3. The record:

| Field | Content |
|---|---|
| `format` | registry format version, 1 |
| `entry_id` | as section 2.2 |
| `manifest_hash`, `input_hash`, `output_hash`, `results_hash` | the four hashes of section 2.2 |
| `run_id` | copied from the run group; `add` checks it equals UUIDv5(root namespace, scenario hash, seed) |
| `tier` | copied from the run group |
| `role`, `training_ref`, `policy_hash` | copied from the lockstep group (2.3) |
| `git_commit` | copied from the build group |
| `files` | a sorted sequence of `(name, length u64, blake3)`, one per stored file but `entry.xm`, `manifest.json` and `executions.txt` |

Nothing in it is wall time and nothing is an `ExecutionId`, so two adds
of one content write byte equal records.

### 3.3 The results file

`results.xr` is the file `xynthex-metrics` (XM5-13) computes from the
tape, in the encoding DES-METRICS (XM5-03) fixes: framed `xenc/1`, exact
`Decimal`, with a header naming the metric schema version and the
`xynthex-metrics` version. `results_hash` is BLAKE3 over its frames, as
CORE 10.1 hashes a tape. It is a function of the tapes and the build:
the same tapes at the same commit give the same file on both targets
(plan section 2, the agent crate bans).

XM5-13 provides the file: `xynthex_metrics::results::write`, with the
layout of DES-METRICS section 10, computed from the steps of a run
(`xynthex_metrics::tape`, whose `journal_by_input` groups the journal
frames as the tape writer does). XM5-09b wires the run directory to it
(`xynthex_registry::results_of`): the inputs from `inputs.xt`, the
outputs and the journal from the replay that `add` and `reproduce` run
(whose `output_hash` covers the journal frames), the default horizons of
DES-METRICS 4 with each lane's `D_max` its reference price interval, and
one parity frame per option chain of the run: the gated chain of R-M2,
every chain of the R-FULL family, a library scenario's included
(DES-METRICS 6 and 10, schema 2; XM5-16b). The provisional file of XM5-09
is gone, and no entry carries it.

A benchmark entry (12.3) keeps `results_hash` and the summary file
`summary.xr` in place of `results.xr` (amended by XM6-24).

### 3.4 The index and the executions

`index.txt` is text, one line per `(repository entry, execution)`,
sorted by `run_id`, then `entry_id`, then `execution_id`:

```
<run_id> <entry_id> <execution_id> <role> <tier> <git_commit>
```

`<role>` and `<tier>` are stable names, never a debug rendering:
`training`, `baseline`, `control`, `trained`, `noise-floor`, `tuning`
(XM6-24), `none`; and
`cross-platform`, `same-platform`, `external`.

The content store keeps its own `index.txt` in the same form, over the
stored entries, and `verify` with `--store` checks it the same way. So a
flipped byte in a stored entry's `executions.txt` fails as well. The
store holds only `entries/`, `blake3/` and `index.txt`: a loose file, a
leftover `.staging/`, a blob not named by its BLAKE3, or a blob that is
not a file of a stored entry fails `verify`. Neither the repository nor
the store exempts `.staging/`: an `add` interrupted after staging leaves
a registry that fails `verify` until `xynthex registry repair` removes
the staging area and the temporary files, rewrites the indexes from the
entries and verifies.

`add` rewrites it whole. It is derived data: `verify` regenerates it
from the entries and their `executions.txt` and fails when it differs
by one byte. The `ExecutionId`s are its only content not derived from an
entry, so they live in the sidecar `executions.txt` (one UUID per line,
lower case, sorted, no duplicate, at least one line), outside every
hash. A flipped byte in `executions.txt` either breaks its form or
changes the regenerated index, so `verify` fails either way.

## 4. Commands

The commands are in `xynthex-registry` and reached through the
`xynthex` binary, `xynthex registry <command>` (section 9).

### 4.1 `add <run-dir> [--store <path>]`

Checks, in order; the first failure refuses with a typed error naming
the check, and nothing is written:

1. **Format.** `tape_format` and `xenc` supported, manifest hash and
   every frame CRC correct (CORE 10.3 step 1).
2. **Sealed.** The results block is present, every stream has its
   recorded byte length, and the end reason is `Completed` or
   `Stopped`. An unsealed run, a torn stream, `Fatal` or `Aborted` is
   refused. A lockstep end `Abandoned` (the controller gave up,
   `docs/design/lockstep.md` 6 and 8) is accepted only for role
   `Training`; for an evaluation role (`Baseline`, `Control`,
   `Trained`, `NoiseFloor`) it is refused. `Truncated` is a separate
   lockstep end (`max_steps` decisions) and is accepted for every role.
3. **Execution.** `diag/` exists and the first line of
   `diag/driver.jsonl` holds a well formed `ExecutionId`. A missing
   `diag/` or `ExecutionId` is refused.
4. **Clean build.** `build.dirty` is false (CORE 10.2). So is the running
   binary's own dirty flag, and its git commit equals
   `build.git_commit`; a different running commit is refused. The
   running binary is a git workspace build: a build from a packaged
   `.crate` (source trees `crate-<version>`, CORE 10.2 "Build outside
   git") is refused whatever its commit, and so is a running commit
   `unknown`. Its core set and sources are declared and not measured,
   and section 6 rebuilds every entry commit in a git work tree, whose
   core fingerprint never equals a packaged build's.
5. **Identity.** `run_id` equals UUIDv5(root namespace, scenario hash,
   seed), with the scenario hash recomputed from the manifest alone
   (section 8); a text id such as `rm2-<seed>` is refused. The role
   rules of 2.3 hold.
6. **Conforming replay.** `xynthex replay` steps 1 to 4 (CORE 10.3) run
   in process with an equal core fingerprint and reproduce
   `output_hash` and every checkpoint. `--allow-core-drift` does not
   exist on `add`; a non-conforming replay is refused. The frame CRCs
   of the tapes, and the binding of the sealed hashes to the stored
   streams, are read by this replay: a failure there is refused as the
   format refusal of step 1, though it is found at step 6. Step 1 itself
   checks the manifest's format and hash frame.
7. **Results.** The results file is computed from the replayed outputs.
   When the run directory has one, it must be byte equal.
8. **Size.** Without `--store`: no file over 16 MiB, the entry under
   32 MiB, and the repository total with the entry under 512 MiB
   (section 5). Each is its own refusal.
9. **Prefix.** The 16 digit prefix of the id collides with no other
   entry (2.2).

Then it writes the entry: without `--store` to
`registry/.staging/<entry_id>`, with `--store` to the content store's
staging directory. It writes `entry.xm` last, runs every check of
`verify` (4.3) on the staged entry, and only then renames the directory
into place and rewrites `index.txt` through a temporary file and a
rename. A staged entry that fails `verify` is deleted and the add is
refused.

**The write lock (XM6-28).** `add`, `add-training`, `add-benchmark`,
`retire` and `repair` hold an exclusive lock on the empty file
`registry/.lock` (made by `init`, or by the first writer of an older
registry) for their whole run, so writers on one registry run one at a
time: an add that clears `.staging/` or rewrites `index.txt` never does
so under another add. With a store they then also lock `<store>/.lock`
(creating the store directory and the file if absent), always after the
registry's lock, so two registries sharing a store serialize their
writes to it and the fixed order cannot deadlock: an `add --store` from
one registry never has its blobs pruned or its `.staging/` cleared by a
`repair` or an add from the other. `init` creates `.lock` as the writers
open it (create, never truncate or rename). `verify` accepts `.lock` at
the root and in the store only as an empty regular file. Before the lock, the benchmark end to end saw an add
lose its staged `results.xr` to a concurrent add on the same registry.

An entry whose id is already in the other place (in the content store
for an add to the repository, in the repository for an add with
`--store`) is refused. An existing entry with the same id in the same
place is compared byte for byte. Equal, the
`ExecutionId` is appended to its `executions.txt`, or nothing is written
when it is already there (2.4). Different, the add is refused as a
collision, which is a BLAKE3 failure or a bug.

`add` never re-simulates: a re-simulation is a property `reproduce`
checks, not a precondition (an `External` run has none).

### 4.2 `add-training <dir>`

`<dir>` is the trainer's output: the declared training block, the
policy hashes before and after, and the list of episodes as
`(role, seed, entry_id)`, every episode already added, in the file
`<dir>/training-input.xm`: one `xenc/1` frame, then its BLAKE3, as
`entry.xm` (XM5-09b; `xynthex_registry::training::TrainingInput`). The
declared block names the score as a metric id (`account.net` or
`account.ledger_net`, DES-METRICS 10, read from `results.xr`) and the
account it reads, which must be the controlled agent's account in every
episode (refused otherwise); an account with no activity is absent
from `results.xr` and scores 0 with 0 orders and 0 fills (XM6-11), so
it still fails a floor above 0; `n_act` and `n_fill` are checked on that
account's accepted orders and fills (plan 6.1). The episodes need not
share one commit.
The training seeds follow the declared rule `xynthex-rl/1
episode-seed` (ADR 0016 section 3), or, amended by XM6-24, `xynthex-rl/2
host-episode-seed` with the evaluation rule `xynthex-rl/2 host-direct`
(ADR 0016 16.3; section 12.1). The command
computes the scores (section 7), builds the training record, writes it
to `registry/.staging/training/<training_id>/training.xm`, runs the
checks of `verify` on it, and renames it into `registry/training/`.
Refusals, each typed, nothing written:

- a bad record: an input that does not decode, a missing field, a hash
  frame that does not match;
- an episode whose entry exists neither in the repository nor in the
  content store;
- an episode whose `role`, `training_ref` or `policy_hash` does not
  match the record (2.3);
- seed sets that are not the declared ones, or that overlap;
- counts under `n_train` or `n_eval`, or an evaluation role without
  exactly one episode per seed of its set;
- equal `policy_before` and `policy_after`;
- an evaluation episode that is not a repository entry (section 5) or
  that ended `Abandoned`;
- an evidence condition of plan 6.1 that the results files do not meet;
  `nu = 0` is not one: the criterion does not hold and the record is
  added with `passed` false (ADR 0016 section 7; XM6-11);
- a training record already present with different bytes.

### 4.3 `verify [<entry_id>...] [--store <path>] [--gate]`

Needs no build of the core and runs no simulation. Registry wide:

- `FORMAT` is byte equal to `xynthex-registry/1\n`;
- `index.txt` equals the one regenerated from the entries (3.4);
- `gate.txt` and `retired.txt` parse, are sorted and hold (4.5,
  section 8); the last line of `retired.txt` holds BLAKE3 of the bytes
  before it, and it recomputes;
- the size limits of section 5 hold.

For each repository entry:

- `entry.xm` decodes and its hash frame is right; the directory name is
  its `entry_id`, and the id recomputes from the four hashes;
- each file of `files` exists, has its length and its BLAKE3; no file is
  in the directory that the record does not list but `entry.xm`,
  `manifest.json` and `executions.txt`;
- the manifest hash is `manifest_hash`; BLAKE3 of `inputs.xt` is
  `input_hash`; of `outputs.xt`, when stored, `output_hash`; of
  `results.xr`, `results_hash`; the copied fields equal the manifest's;
- `manifest.json` is byte equal to the JSON regenerated from
  `manifest.xm`;
- `executions.txt` has the form of 3.4.

With `--store`, store wide:

- the store holds only `entries/`, `blake3/` and `index.txt`; a store
  with no `index.txt` reads as an empty index, so an empty store
  directory is valid;
- its `index.txt` equals the one regenerated from the stored entries
  (3.4);
- every blob is `blake3/<first 2 hex>/<hash>` with content whose BLAKE3
  is `<hash>`, and the blobs are exactly the files of the stored entries
  but `manifest.json` and `executions.txt`;
- no entry id is both a repository entry and a stored entry.

For each training record: `training.xm` decodes, its hash frame is
right, the directory name is its `training_id`, and the checks of
section 7 hold. Stored entries are checked as repository entries when
`--store` is given; without it they are reported as unchecked.

`--gate` adds the checks of section 8 and recomputes the scores of the
gate's training records as `reproduce` does (4.4), and, amended by
XM6-24, the benchmark record of section 12.5. One flipped byte in any file of
`registry/` fails at least one of these checks.

### 4.4 `reproduce [<entry_id>...] [--gate] [--commit <c>]`

**Readers take no lock (XM6-28).** `verify`, `gate-ids` and `reproduce`
read without the write lock. Run during an `add` (or another writer) on
the same registry or store, one of them can fail once, seeing a
`.staging/` directory, a temporary index or blobs whose entry is not yet
renamed into place; nothing is corrupted, and run again once the writer
is done it passes. Gating runs the readers with no writer in flight.

Runs `verify` first. Under `--commit <c>` it verifies only the selected
entries, those recorded at `<c>`, reading no file of `registry/` but
their own directories (ids resolve by directory name; `gate.txt`, the
indexes and the training and benchmark records are not read; amended by
XM6-24), since the registry wide checks were
already run by the binary of the commit under test (section 6). Under
`--commit <c>`, `--gate` only narrows the selection to the gate entries
recorded at `<c>`: the checks of section 8 are not run again, since
section 6 step 2 runs them once; section 6 step 4 no longer passes it
(XM6-24), since `--gate` reads `gate.txt`. Then,
for each selected entry, by tier (CORE 11):

| Tier | Replay | Re-simulation | Results |
|---|---|---|---|
| `CrossPlatform` | to `output_hash`, every checkpoint | to `input_hash` and `output_hash`, on any reference target | recomputed, to `results_hash` |
| `SamePlatform` | as above | only when the target triple and build equal the entry's; otherwise reported as not allowed, which is not a failure | as above |
| `External` (lockstep, paced) | as above | refused by `xynthex resim`, reported, not a failure | as above |

An entry recorded at another commit than the running binary's is not
run: the core fingerprint changes with the core source tree (CORE 10.2),
so its replay would be non-conforming. Without `--commit`, `reproduce`
lists those entries with their commit and exits nonzero.

For a training record it recomputes the score of every evaluation
episode from its `results.xr`, the noise figure and the criterion of
plan 6.1, and compares them with the record (section 7). It does not
train again. This needs no simulation and no build of the entries'
commit, so a run under `--commit` does not do it; in the procedure of
section 6 the run that recomputes the scores is `verify --gate` of
step 2, which does it for the gate's training record.

### 4.4b `repair [--store <path>]`

Recovers from an interrupted `add`. It removes `.staging/` and the
temporary files (`*.tmp`) of the registry and the content store, and
removes from `blake3/` every blob that no stored entry references, which
an `add --store` cut between its blobs and its rename leaves behind. It
then rewrites `index.txt`, and the store's, from the entries and runs
`verify`. An entry renamed into place before the crash is kept only if
it verifies. `repair` never alters an entry.

### 4.5 `retire <entry_id> | <training_id>`

Removes a non gate entry: its directory goes, and a line
`<entry_id> <git_commit>` is added to `retired.txt` (a training record's
line carries the commit of its first episode, the one with the lowest
`(role, seed, entry_id)` key; sorted, one line
per id, then the hash line of 4.3), so a citation of a removed id is
answered "retired", not "unknown". Given the `training_id` of a training
record that `gate.txt` does not name, it retires the record and every
entry it lists, each with its own line. `retire <entry_id>` refuses a
gate entry, an entry a training record lists, and an id already
retired; `verify` fails when a retired id has a
directory or is named by `gate.txt` or a training record. A gate entry
is never retired: it leaves the gate only when a reviewed MR replaces
`gate.txt`, after which it is a non gate entry like any other.

`retire` writes `retired.txt` first, then removes the directories and
rewrites the indexes. A retire cut in between leaves a retired id with a
directory, which `verify` refuses; a retry of the same id, or `repair`,
completes it. A training record that lists an entry another record also
lists is refused, so a shared entry is never removed.

## 5. Size limits and the content store

The limits are declared constants of registry format 1:

| Limit | Value |
|---|---|
| one repository file | 16 MiB |
| one entry, all its files | 32 MiB |
| `registry/` in the repository, all files | 512 MiB |

The limits bound the tree of `registry/` at a commit, not the git
history: a retired entry (4.5) leaves the tree and frees its share of
the total, though its blobs stay in the history.

An entry over the file or entry limit, or one that would take the
repository over its total, is either refused or added with
`--store <path>` as a stored entry. The content store keeps the whole
entry, in the layout of section 3, at `<store>/entries/<entry_id>/`,
and every file also at `<store>/blake3/<first 2 hex>/<hash>`. The store
is content addressed, so any copy (a disk, an object store mirrored to a
path) serves it.

**What goes where.** Every episode of the gate's training record, the
training episodes (role `Training`) and the evaluation episodes
(`Baseline`, `Control`, `Trained`, `NoiseFloor`), and the five scenario
goldens are repository entries and gate entries, so the
`registry:reproduce` job replays them all on both reference targets
(amended by XM5-18: the gate run's 24 training episodes take about
5 MiB). Training episodes of another training run may be stored
entries. A stored entry is never a gate entry, except the gate store
kinds of section 12.6 (amended by XM6-24).

**Arithmetic.** The gate entries are `4 * n_eval` evaluation episodes
(three evaluations on `E`, the control on `E'`, plan 6.1), the
`n_train` training episodes and 5 scenario goldens, all in the
repository. Without the training episodes:

| `n_eval` | Gate entries | Mean size that fits 512 MiB, rounded down |
|---|---|---|
| 10 (the plan 6.1 minimum) | 45 | 11.3 MiB |
| 20 | 85 | 6.0 MiB |
| 32 | 133 | 3.8 MiB |

The mean is `512 MiB / (4 * n_eval + 5)`, before any non gate repository
entry. D2 keeps `output_hash` only for episodes (CORE 10.1), so an
evaluation entry is its manifest, `inputs.xt`, `index.xt` and
`results.xr`. DES-ENV (XM5-02) records the measured size of an
evaluation entry next to `n_eval` and shows the gate fits. If the gate
does not fit, the fix is shorter episodes, a smaller `n_eval` above the
minimum, or a change to this table by an MR with consensus; never a
stored gate entry.

## 6. Reproducing from a clean checkout

`reproduce` is only meaningful at the entry's commit and with a clean
tree. The procedure, which the job of XM5-17 runs on each reference
target:

1. Clone at full depth (`GIT_DEPTH: 0` in CI), check out the commit
   under test, check that the tree is clean.
2. `xynthex registry verify --gate`, built at the commit under test.
3. Check that every gate entry's `git_commit` is an ancestor of the
   commit under test (`git merge-base --is-ancestor`); fail otherwise.
4. For each distinct `git_commit` among the gate entries: check out that
   commit in a worktree, build `xynthex` there with the `rustc` version,
   profile and features the entries' build group records (fail if that
   toolchain is not available), and run
   `xynthex registry reproduce --commit <c> --registry <path> <entry_id>...`,
   with `<path>` the `registry/` of the commit under test (step 1) and
   the ids the binary of the commit under test selected for `<c>` in
   step 2 (amended by XM6-24, 12.7). An entry can only be recorded at a
   commit whose `xynthex` binary reads registry format 1.

   The binary of the commit under test does all the selection and every
   registry wide check (steps 2 and 3). The binary of `<c>` gets explicit
   ids and no `--gate`, and reads only those entries' files: it resolves
   ids by directory name only, and under `--commit` runs only the entry
   checks of 4.3 and the replay or re simulation of the selected
   entries. So a `benchmark` line, a format 2 training record or a
   format 2 `entry.xm` of another entry, which an older binary cannot
   read, never reaches it.
5. Fail if any step fails or any gate entry was not reproduced.

## 7. The training record (plan 6.1)

A training run is many episodes, each its own run, `RunId` and entry
(D2). The training record ties them together:

| Field | Content |
|---|---|
| `training_block` | the part of the training block of plan 6.1 declared before the run, as recorded in the training manifest |
| `training_ref` | BLAKE3 of "xynthex-registry/1 training-block" as an `xenc` string followed by the `training_block` frame; every episode's lockstep group carries it (2.3) |
| `policy_before`, `policy_after` | the policy hashes; they differ (plan 6.1 evidence conditions). They are outputs of the training, so they are in the record only, never in `training_block` |
| `episodes` | a sorted sequence of `(role, seed, entry_id)` |
| `scores` | per evaluation episode its score; then the noise figure `nu`, `delta_learn` and the verdict, exact `Decimal` |

`training.xm` is two `xenc/1` frames: the record, then its BLAKE3.
`training_id` is BLAKE3 of "xynthex-registry/1 training" as an `xenc`
string followed by the record frame. `verify` checks the hash frame, the
directory name, that `training_ref` recomputes, that every listed entry
exists (a stored entry only with `--store`), that its `role`,
`training_ref` and `policy_hash` match the record and 2.3, that the
seeds of each role are the declared sets (`E`, `E'`, the training seeds
by the declared rule) and disjoint, that the counts meet `n_train` and
`n_eval`, and that every evaluation episode is a repository entry.

Amended by XM6-24: the `training_block` gains the fields of 12.1, the
scores read the summed score of several accounts, and the training
episodes of a benchmark, feedback or pilot run may be gate store
entries (12.6).

## 8. The gate list

`gate.txt` is text, one line per gate citation, sorted:

```
scenario <name> <entry_id>
training <training_id>
benchmark <benchmark_id>
```

(amended by XM6-24: one or more `training` lines and at most one
`benchmark` line; section 12.7.)

`verify --gate` and `reproduce --gate` fail when:

- the list is empty, or one of the five library scenarios of vision 6
  has no line, or a scenario name appears twice, or the training line
  is missing (with a `benchmark` line, the rules of 12.7);
- a line names an entry that is not a repository entry, or a retired
  one;
- a scenario line's entry is not the named scenario: its scenario hash,
  recomputed from its `manifest.xm` alone, differs from the scenario
  hash DES-SCEN (XM5-04) defines for that name at the commit under test;
- a scenario line's entry has tier `External`;
- an episode of the training record, training or evaluation, is not a
  repository entry, or is retired (amended by XM5-18).

The gate entries `gate-ids` prints, and `reproduce --gate` selects, are
the scenario lines' entries and every episode of the training record.

So the job of XM5-17 cannot pass on an empty or partial registry (plan
section 6 item 5).

**Requirement on XM5-04 and XM5-06.** The scenario hash is recomputable
from the manifest alone: the canonical scenario configuration is in the
manifest in full, and the hash is a function of it and of the controlled
agent ids of the lockstep group (an absent group hashing differently
from any present one), and of nothing else. `role`, `training_ref`,
`policy_hash` and `max_commands` never enter it. So a controlled run and
an in-process run of one scenario and seed never share a `RunId`, and
the evaluations of one seed under different roles do.
`add` (4.1 step 5) and `verify --gate` depend on it.

## 9. Crate layout (D12)

The `xynthex` binary moves from `xynthex-scenarios`
(`src/bin/xynthex.rs`) to a new crate `xynthex-cli`, which depends on
`xynthex-scenarios`, `xynthex-registry` and `xynthex-rl`.
`xynthex-registry` depends on `xynthex-tape`, `xynthex-metrics` and on
`xynthex-scenarios` for replay and resim; it does not depend on
`xynthex-cli` or `xynthex-rl`. `xynthex-rl` depends on `xynthex-registry`
and `xynthex-metrics` (XM5-16: the trainer harness reads and writes the
training record and reads `results.xr`); neither depends on it.
`xynthex-scenarios` has no dependency,
normal or dev, on `xynthex-registry`. No cycle: the edges go from the
binary down. `xynthex-cli` is outside the core set and the core
fingerprint.

**Amended by XM6-17a.** The baseline agents of DES-BENCH run inside
the run that `reproduce` re-simulates, and the re-simulation is
`xynthex-scenarios`' own (`run_files::resim_into`, from the R-FULL
configuration in the manifest). So their code sits below
`xynthex-scenarios`: the options mapping (`xynthex_agents::options`,
with the order bookkeeping of `xynthex_agents::orders` and the view
reports of `xynthex_agents::account`) and the baseline agents live in
`xynthex-agents`, which `xynthex-scenarios` already depends on and which
gains market-maker-rs (its strategies and its options spaces; the
crate's bans apply to it as to `xynthex-rl` and `xynthex-metrics`).
`xynthex-rl` re-exports the mapping unchanged, so the lockstep agents and
the baselines call the same code. `xynthex-bench` sits above
`xynthex-registry`: it builds the parameter points, the tuning choice
and the table, and never writes a tape.

The tests that run the binary through `CARGO_BIN_EXE_xynthex`
(`crates/xynthex-scenarios/tests/serve.rs`, `replay_cmd.rs` and
`rm3.rs`) move to `xynthex-cli/tests/`, with the `tests/support` modules
they use (`support/mod.rs` and `support/ws_client.rs` are copied, since
tests that stay in `xynthex-scenarios` use them too). The move was made by
XM5-07, which created `xynthex-cli`; `xynthex-registry` and `xynthex-rl`
become its dependencies when XM5-09 and the environment slice add them.

## 10. Tests

### 10.1 XM5-09 (`xynthex-registry`)

Fixtures are run directories of R-M2 short runs written by the test,
with a stubbed clean build where the test needs one.

- `add` round trip: an added entry verifies, and its id recomputes from
  the four hashes. Adding one run directory twice gives one entry, one
  `ExecutionId` and no second write. Two executions of one run give one
  entry and two `ExecutionId`s, and the second changes no stored byte
  but `executions.txt` and `index.txt`.
- Refusals of `add`, each with its typed error and nothing written:
  an unsupported `tape_format` or `xenc`; a bad manifest hash; a bad
  frame CRC; a dirty manifest; a dirty running build; a running commit
  that differs from `build.git_commit`; an unsealed run (no results
  block); a torn input stream; `Fatal` and `Aborted` ends; an
  `Abandoned` evaluation episode; a missing `diag/`; a missing
  `ExecutionId`; a text `run_id`; a `run_id` that is not the UUIDv5; a
  controlled agent with role `None`; a core fingerprint that differs
  (non-conforming replay); an `output_hash` that replay does not
  reproduce; a results file that is not the recomputed one; a file over
  16 MiB; an entry over 32 MiB; a repository total over 512 MiB; a 16
  digit prefix collision (a forged index of two ids); a staged entry
  that fails `verify` (a fault injected before the rename).
- Role condition: two evaluation runs with the same seed and the same
  tapes and different `role` or `policy_hash` give two entry ids and one
  `RunId`.
- `verify` flips each byte, in turn, at every offset of a small fixture
  registry (or, for files over 4 KiB, at offsets from a fixed seed),
  covering `FORMAT`, `index.txt`, `retired.txt`, `entry.xm`,
  `manifest.xm`, `manifest.json`, `inputs.xt`, `outputs.xt`,
  `index.xt`, `results.xr` and `executions.txt`, and fails every time.
  It also fails on a truncated file, a file with one appended byte, an
  extra file, a missing file, a renamed entry, a symbolic link, and on
  a stored entry's `executions.txt`, a loose file and a stray blob of
  the content store.
- An entry that `verify` passes and `reproduce` fails: an entry whose
  `output_hash` is wrong with every hash rewritten to match; an entry
  whose `results.xr` was altered and its `results_hash`, entry id and
  record rehashed.
- `reproduce` on a `CrossPlatform` entry replays and re-simulates it;
  on a `SamePlatform` entry with a different recorded target it replays
  and reports the resim as not allowed; on a lockstep entry (XM5-08) it
  replays it and its `resim` is refused; on an entry of another commit it
  runs nothing and exits nonzero without `--commit`.
- Content store: an entry over the limits added with `--store` verifies
  with `--store` and is unchecked without it; `gate.txt` naming it fails
  `verify --gate`.
- Gate list, the checks of this slice: an empty list, a duplicated name,
  a stored entry and a scenario entry of tier `External` each fail
  `verify --gate`.

### 10.1b XM5-09b

- `add-training`: each refusal of 4.2 has a test; a record whose stored
  score differs from the recomputed one fails `reproduce`.
- Gate list: a scenario line whose entry is another scenario fails
  `verify --gate`; a flipped byte in a scenario name of `gate.txt` fails.
- `retire`: a non gate entry leaves a tombstone and verifies; a gate
  entry, an entry a training record lists and a retired id are refused.
- `verify` fails on a flipped byte in `training.xm` and on a renamed
  training directory.

### 10.2 XM5-17 (`registry:reproduce`)

- The job runs section 6 from a clean full depth clone on both reference
  targets.
- Negative runs in the same job, on a scratch copy of the registry:
  an empty `gate.txt` fails; a `gate.txt` without one library scenario
  fails; one without the training line fails; a copy with one flipped
  byte in a gate entry's `inputs.xt` fails; a gate entry whose
  `git_commit` is not an ancestor of the commit under test fails.
- `docs/ci.md` names the job, its targets and its negative runs.

## 11. Amendments

- CORE 7.1, the `ExecutionId` row: "random, diagnostic only, never
  hashed; written to the first line of `diag/driver.jsonl` and
  `diag/gateway.jsonl`; the registry keeps it in an index outside every
  hash and cites entries by entry id, never by `RunId` or `ExecutionId`
  (`docs/design/registry.md` 2, 3.4)".
- CORE 10.2, the lockstep group (moved there from the Agents group by
  XM5-08): per run, the evaluation `role` and `training_ref`; for each
  controlled agent, its `policy_hash` (`docs/design/registry.md` 2.3);
  none of these three is part of the scenario hash.
- ADR 0016 section 7: `training_block` (section 7) is every field of
  the training block of ADR 0016 section 7 except the two policy hashes.
- X-M5 plan: D11 closed by this document; D12 gains `xynthex-cli`
  (section 9) in section 2.
- CORE 10.2: a Benchmark group row (12.2), added by XM6-24.
- XM6-24 (section 12): DES-REG 2.3 gains role `Tuning`; 3.1 and 3.3
  gain the benchmark entry form (DES-BENCH 10.1, "DES-REG amendment
  B"); 4.2 accepts the seed rules of ADR 0016 16.3; 5 admits the gate
  store kinds of DES-BENCH 10.3 as gate entries; 7 gains the training
  block fields of DES-MARL 7.4; 8 gains `benchmark` lines and several
  `training` lines. The size limits of section 5 do not change.

## 12. Benchmark records and the gate (XM6-24)

Inputs: DES-BENCH (`docs/design/bench.md`) sections 3 to 8 and 10;
DES-MARL (`docs/design/marl.md`) 7.3 and 7.4; ADR 0016 16.3 and 17; the
X-M6 plan (`docs/plan/x-m6.md`) rows XM6-24 and XM6-25, section 6 items
1 to 3. Code it changes: `TrainingBlock` (`training.rs:91`) holds one
scenario, one account and one baseline; `gate.txt` takes exactly one
training line (`training_ops.rs:606`). XM6-25 implements this section.

### 12.1 The training block (DES-MARL 7.4, ADR 0016 16.3)

`training_block` (section 7) is the declared block as before, with these
fields added. Every field is in `training_ref`; none is an output.

| Field | Content | Validation (before the first episode and at `add-training`) |
|---|---|---|
| `seed_rule` | `xynthex-rl/1 episode-seed` (format 1 only), or `xynthex-rl/2 host-episode-seed` (required by format 2) | an unknown id, or rule 1 in a format 2 block, fails |
| `eval_rule` | absent for rule 1; `xynthex-rl/2 host-direct` for rule 2 | any other value fails |
| `pool_seed`, `instances`, `episodes_per_instance` | rule 2 only, ADR 0016 16.3; `training_seed` is absent under rule 2 | missing under rule 2, present under rule 1, or `instances` or `episodes_per_instance` zero fails |
| `trainer` | `sb3-ppo-shared/2` (DES-MARL 7.1 and 7.3) | an unknown id fails |
| `packages` | sorted `(name, version, wheel hash)` for `stable-baselines3`, `pettingzoo`, `gymnasium` and `torch` from the lock, and `xynthex-rl-py` with the version, commit and wheel SHA-256 that `make python-check` prints for the recording checkout (it is never in the lock, XM6-09a) | a missing package or a duplicate name fails; the lock check is the trainer's (DES-MARL 9 item 6) and the record keeps what it declared |
| `ppo` | `learning_rate`, `n_steps`, `batch_size`, `n_epochs`, `gamma`, `gae_lambda`, `clip_range`, `ent_coef`, `vf_coef`, `max_grad_norm` as exact `Decimal` or `u32`, `net_arch` as a `u32` sequence; `n_envs` is not stored, it is `instances * A` | a value not positive (`ent_coef` may be 0), `gamma`, `gae_lambda` or `clip_range` above 1, or `batch_size` not dividing `n_steps * instances * A` fails |
| `agents` | `A` and the account of each slot, in slot order | `A = 0`, a repeated account, or `A` with no registered id (ADR 0016 16.1) fails |
| `profile` | the options profile id, its `SpecId`, `E_w`, `K_w`, `sigma_delta`, `step_ns`, `max_steps`, and the reward's `penalty` and `f32_unit` (ADR 0016 section 6), which the options `SpecId` does not fingerprint (XM6-10c) | `max_steps` above the bound of DES-MARL 5, a negative `penalty` or a `f32_unit` not positive fails |
| `score` | the metric id (`account.net`, `account.ledger_net` or, as amended by XM6-17d, `account.trading_net`: `account.net` less the net of the endowment's spot lane, refused for an account with a fill there) and its direction; the summed accounts are those of `agents` | an account of the score that is not a slot account fails |
| `fundamental` | the ADR 0006 mode and the feedback flag | a benchmark block with feedback on fails (12.4) |
| `bench` | absent for a training run that is not a benchmark row (the feedback run, a pilot); otherwise `m_bench` (at most 2 decimals), `U_s`, `P_s`, and the roster: per member its id, the market-maker-rs release, the 8 parameter points in DES-BENCH 5.1 order with each point's hash, the fixed parameters and `n_active` | a roster without `none`, a member outside DES-BENCH 5, a point count other than 8 for a tuned member (0 for `none`), or a duplicate point hash fails |

**Format 2 layout.** As encoded (`training2.rs`, `TrainingBlock2`), in
this order: `scenario_hash`, `seed_rule`, `eval_rule`, `pool_seed`,
`instances`, `episodes_per_instance`, `eval_seeds`, `noise_seeds`,
`score`, `direction`, `agents` (`(AgentId, account)` per slot),
`m_learn`, `n_act`, `n_fill`, `n_eval`, `n_train`, `target`, `profile`
(`id`, `spec_id`, `E_w`, `K_w`, `sigma_delta`, `step_ns`, `max_steps`,
`penalty`, `f32_unit`),
`trainer`, `packages`, `ppo` (in the order of the 12.1 table, then
`net_arch`), `fundamental` (`mode`, `feedback`), `bench` (`m_bench`,
`U_s`, `P_s`, the roster: per member `id`, `release`, the points with
their hashes, `fixed`, `n_active`). Each format 1 field (`training.rs:91`)
is kept, replaced or dropped:

| Format 1 field | Format 2 |
|---|---|
| `scenario_hash` | kept |
| `training_seed` | dropped: format 2 requires rule 2 and its `pool_seed` |
| `seed_rule` | kept, must be `xynthex-rl/2 host-episode-seed`; `eval_rule` follows it |
| `eval_seeds`, `noise_seeds` | kept (`E`, `E'`) |
| `baseline`, `baseline_hash` | dropped: a benchmark block declares the roster in `bench`; a block with no `bench` has no baseline (plan 6.1 reports a baseline but never gates it) |
| `score`, `direction` | kept, as `score` above |
| `account` | replaced by `agents` |
| `m_learn`, `n_act`, `n_fill`, `n_eval` | kept; `n_act` and `n_fill` hold per slot account |
| `n_train` | kept; at most `instances * episodes_per_instance` |
| `target` | kept |
| `profile`, `spec_id` | replaced by `profile` |
| `trainer` | kept, as the trainer id |
| `trainer_version` | replaced by `packages` |
| `trainer_params` | replaced by `ppo` |
| (new) | `eval_rule`, `pool_seed`, `instances`, `episodes_per_instance`, `fundamental`, `bench` |

**The `Baseline` role in section 7.** Under a format 1 block the
baseline is evaluated as lockstep episodes of role `Baseline` listed by
the training record (2.3, X-M5). Under a format 2 block it is not: the
training record lists only `Training`, `Control`, `Trained` and
`NoiseFloor` episodes, and baselines are tapeless entries with a
benchmark group, listed by the benchmark record (12.4). `add-training`
refuses a `Baseline` episode in a training record with a format 2
block; for a format 1 block section 7 is unchanged.

The seed checks of section 7 hold over every explicit set, `E`, `E'`,
`U_s` and `P_s` included: pairwise disjoint, and disjoint from the
training seeds, which under rule 2 are computed in advance for
`episode_index < episodes_per_instance` on each of the `instances`
pool seeds `pool_seed + i`. Under rule 2 each training episode's seed is
checked to be the one its `(instance, episode_index)` yields, and each
evaluation episode's seed is a member of `E` or `E'` as its role says.

The score of an episode is the sum, over the slot accounts, of the
metric of its `summary.xr` (or `results.xr`), each rounded half to even
to 6 decimals and scaled by `10^6` before the sum, checked `i128`
(DES-BENCH 6). `n_act` and `n_fill` of plan 6.1 are checked per slot
account and must hold on each. A block of one account reads as today.

A training record of format 1 (X-M5) keeps its bytes and its id: the new
fields are encoded in a second block version, `training_block` format 2,
and a format 1 block decodes as `A = 1` with rule 1 and no `bench`.

**Training record outputs.** Beside `scores`, a training record with a
format 2 block holds `aborted_unsealed`: the count of episodes aborted
with no sealed run (ADR 0016 16.2, abort codes 3 and 4), as the trainer
reports it. It is an output, in the record frame and so in
`training_id`, never in `training_block`. Episodes cut at the stop or
aborted with a sealed run are entries ending `Abandoned`, listed in
`episodes`, and are counted from there.

### 12.2 The benchmark group (DES-BENCH 10.1)

A baseline or tuning run is in process and has no lockstep group. Its
manifest carries a benchmark group, hashed, read through `xynthex-tape`:

| Field | Content |
|---|---|
| `role` | `Baseline` (on `E_s`) or `Tuning` (on `U_s`) |
| `training_ref` | of the scenario's training block |
| `baseline` | the roster id |
| `point` | the parameter point index (0 to 7; 0 for `none`) |
| `point_hash` | BLAKE3 of the point's declared parameters; `entry.xm` copies it as `policy_hash`, one value per slot |
| `fixed` | the fixed parameters, `n_active`, `step_ns` and `max_steps` among them |
| `agents` | the slot `AgentId`s and accounts |
| `spec_id` | the options mapping profile's `SpecId` as the training block records it (block version 2, XM6-17c; empty in a version 1 group) |

**As built (XM6-17c).** `bench::check_shared` checks a group's slots,
`step_ns`, `max_steps` and `spec_id` against the training block (12.5
item 4); `add-benchmark` calls it for every baseline and tuning entry.

`entry.xm` copies `role`, `training_ref` and the point hash from it as
from the lockstep group (2.3). The group enters `manifest_hash` and never
the scenario hash (section 8). A manifest with both a lockstep and a
benchmark group, a benchmark group with a role other than `Baseline` or
`Tuning`, or a `Baseline` or `Tuning` role from a lockstep group is
refused by `add`. Role `Tuning` from a lockstep group is always
refused. Role `Baseline` from a lockstep group is refused by `add` with
`--form episode`, and by `add-training` in a training record whose block
is format 2 (12.1); under format 1 it stays as section 7.

### 12.3 The benchmark entry form (DES-BENCH 10.1, amendment B)

Two forms join the full entry of section 3. The entry id formula of 2.2
does not change: `input_hash` and `output_hash` come from the manifest's
results block and `results_hash` is BLAKE3 of the full `results.xr`.

| Form | Roles | Stored files |
|---|---|---|
| episode | `Training`, `Control`, `Trained`, `NoiseFloor` of a training record with a format 2 block | `manifest.xm`, `manifest.json`, `inputs.xt`, `index.xt`, `summary.xr`, `entry.xm`, `executions.txt` |
| tapeless | `Baseline`, `Tuning` with a benchmark group | `manifest.xm`, `manifest.json`, `summary.xr`, `entry.xm`, `executions.txt` |

`entry.xm` becomes record format 2 for every new entry, with a field
`form` (`full`, `episode`, `tapeless`), so the record says what `files`
must list. A format 1 `entry.xm` (X-M5) is read as form `full` and keeps
its bytes and id. `FORMAT` stays `xynthex-registry/1`: a reader of
registry format 1 that meets a record of format 2 refuses it on the
record's `format` field and never misreads it, and the layout of
section 3 and every other file keep their meaning. `summary.xr` is the DES-BENCH 10.1
subset of DES-METRICS 10: frame kind 1, kind 2 for each slot account
(from the training block's `agents` or the benchmark group's), kind 3 for
every parity chain, in the order of `results.xr`; it is a pure function
of `results.xr` and the account list.

- **`add <run-dir> --form full|episode|tapeless`**, default `full`.
  The run directory holds the tapes as for any run. `add` replays it as
  step 6, computes `results.xr` (step 7), sets `results_hash`, derives
  `summary.xr`, and stores the files of the form only. `tapeless` needs
  a benchmark group and tier `CrossPlatform`, and a benchmark group needs
  `tapeless`; `episode` needs a lockstep group with a role other than
  `None`. `add-training` checks the form of every episode against the
  block: `episode` for a format 2 block, `full` for format 1. So one run
  has one form in a registry, and a second add of it with another form
  is refused as a collision of 4.1.
- **`verify`.** As 4.3 for the files the form lists; a missing
  `results.xr` is not checked against `results_hash`, and `summary.xr`
  must decode, hold exactly the frames above and match `files`. A
  tapeless entry has no `inputs.xt` to hash.
- **`reproduce`.** An episode entry is replayed to `output_hash`; a
  tapeless entry is re simulated from its manifest to `input_hash` and
  `output_hash` (its tier is `CrossPlatform`, so on any reference
  target); its baseline agents are part of the R-FULL configuration the
  manifest records and run in `xynthex-agents` (section 9 as amended by
  XM6-17a). Both then recompute `results.xr`, compare its BLAKE3 with
  `results_hash`, rederive `summary.xr` and compare it byte for byte.

**As built (XM6-25).** Four points the implementation fixes:

- An episode run is written with its outputs hashed only (no
  `outputs.xt`, `xynthex_scenarios::run_files::write_lockstep_episode`);
  `add --form episode` refuses a run that persisted its outputs, and
  `verify` refuses an episode entry whose manifest records persisted
  outputs or whose role is `Baseline`. The replay of such an entry takes
  the journal from the replay itself, which `output_hash` covers.
- The account frames of `summary.xr` are a subset of the slot accounts:
  an account with no frame in `results.xr` (no activity in the window)
  has none in the summary, and under a format 2 block it scores 0
  (`training_ops2.rs`, `summary_score`).
- The slot accounts of a summary are those of the manifest's controlled
  agents (lockstep group) or of the benchmark group's slots;
  under a format 2 block `add-training` checks that they agree with the
  block's `agents` (`training_ops2.rs`, `check_episode2`).
- The kind 2 frames are copied whole, the lane blocks included (about
  2.1 KB per lane); XM6-17 takes this into its measured entry sizes
  (DES-BENCH 10.2).

For both forms the scores `verify --gate` reads from `summary.xr` are
checked against the tapes only by `reproduce`: `verify` checks the files
and their hashes and never recomputes a summary. So every verdict of
12.5 rests on `reproduce --gate` passing on every entry it reads.

### 12.4 The benchmark record

`registry/benchmark/<benchmark_id>/benchmark.xm`, two `xenc/1` frames as
`training.xm`. `benchmark_id` is BLAKE3 of "xynthex-registry/1
benchmark" as an `xenc` string followed by the record frame. Fields:

| Field | Content |
|---|---|
| `format` | 1 |
| `rows` | five, sorted by DES-SCEN name; each as below |
| `feedback` | the `training_id` of the gate item 1 feedback run (DES-BENCH 2) |
| `pilots` | per row, the sorted `training_id`s of its pilot records (may be empty) |
| `store`, `store_root` | the gate store list and its root hash (12.6) |
| `table_hash` | BLAKE3 of the `xenc` table of DES-BENCH 9 |

A row:

| Field | Content |
|---|---|
| `scenario` | the DES-SCEN name; the scenario hash of its controlled runs and that of its in process runs |
| `training_id` | the scenario's training record; its block has `bench` |
| `tuning` | per tuned roster member, per point, per seed of `U_s`: `(seed, entry_id, score)`; then per member the chosen point |
| `baselines` | per roster member, per seed of `E_s`: `(seed, entry_id, score)` at the chosen point |
| `figures` | `S`, `S'`, `Q`, `T`, `V`, per member `B`, then `b*_s`, `d`, `SD`, `QD`, the three conditions and the row verdict, as checked `i128` and booleans |

The control, trained and noise floor scores are not repeated: they are
in the training record. Wall hours, the host and its load (DES-BENCH 8)
go in a report `xynthex-bench` writes beside the table, outside
`registry/` and every hash (so 4.3 holds: every file of `registry/` is
checked). No check of DES-REG reads it.

`xynthex registry add-benchmark <dir>` builds it from
`<dir>/benchmark-input.xm` (the rows' training ids, the tuning and
baseline entry ids, the pilots, the feedback id), computes every score
and figure from the summaries, writes it through `.staging/benchmark/`,
runs the checks of 12.5 and renames it into place. `retire` refuses an
entry or training record a benchmark record lists, and retires a
benchmark record that `gate.txt` does not name together with nothing
else. `retire` refuses a training record whose block has `bench`, gate
or not: a benchmark row's attempt is never removed (DES-BENCH 6), so a
second record of the same scenario is always visible to 12.5.

### 12.5 What `verify --gate` recomputes

For the benchmark record `gate.txt` names, from the summaries alone, no
simulation, every check a typed failure naming the row, member, point
or seed:

1. **Shape.** Five rows, one per library scenario of DES-SCEN 7, each
   scenario once; each row's training record exists, has a format 2
   block with `bench` and `m_bench = 2`, and its scenario hash is the one
   DES-SCEN defines for the name at the commit under test; `feedback`
   names a training record whose block has feedback on, mode
   `linear-impact`, `A >= 2` and no `bench`; the five rows declare the
   same roster (ids, releases, points and fixed parameters).
2. **Vacuity.** A row with a roster member missing, a tuned member with
   fewer than 8 points, a point with a `U_s` seed missing, a member with
   an `E_s` seed missing, a seed present twice, a seed outside its set,
   a training record without exactly one evaluation episode per seed of
   `E_s` (`Control`, `Trained`) and `E'_s` (`NoiseFloor`), `|E_s| < 20`,
   an empty `E_s` or `U_s`, or a listed entry that exists nowhere fails.
   The training episodes: the `Training` entries of the record plus
   `aborted_unsealed` are at most `instances * episodes_per_instance`;
   per instance, the `episode_index` values present form a prefix from 0
   in which the gaps, summed over all instances of the run, are at most
   `aborted_unsealed`; at least one instance reached
   `episodes_per_instance`; and the entries not ending `Abandoned` are at
   least `n_train`. A missing stored entry fails
   only where the store is read (12.6).
   A pilot record listed for a row passes the checks of section 7, and
   every one of its seeds is in that row's `P_s`.
3. **Entries.** Every listed baseline and tuning entry has the benchmark
   group of its row: role `Baseline` on `E_s` or `Tuning` on `U_s`, the
   row's `training_ref`, the member, the point and its hash as the
   block's roster declares, tier `CrossPlatform`, form `tapeless`.
4. **Shared items** (DES-BENCH 4.1, read from the two manifests). For
   each baseline or tuning entry and the row's controlled evaluation
   manifest: the scenario hash of the in process entry equals the row's
   in process hash, recomputed from its manifest alone (section 8); the
   slot `AgentId`s, accounts, endowment and initial positions equal;
   the latency and `think` profile descriptor equal; `step_ns`,
   `max_steps` and the decision instants equal; the options profile and
   its `SpecId` equal; the `xynthex-rl` version in the build group
   equals; the ADR 0006 mode is exogenous on both; and a `Baseline`
   entry's seed is the seed of the `Trained` entry it is paired with.
   Each mismatch names the item.
5. **Tuning.** Each member's chosen point is the one with the largest
   sum over `U_s`, ties to the first point; it equals the recorded one.
6. **Row.** `b*_s`, the noise floor condition, the paired condition and
   `T > 0` of DES-BENCH 6, recomputed and equal to `figures`; every
   recorded score equals the one read from its summary.
7. **Training.** Each row's and the feedback run's training record
   passes the checks of section 7 and recomputes its learning criterion.
   The feedback record's criterion must hold: gate item 1 (plan section
   6 item 1) fails `verify --gate` when it is false. A row record whose
   criterion is false makes that row negative (DES-BENCH 6, "each
   training run also meets the learning criterion"), not the gate.
8. **Table.** The table rebuilt from the record hashes to `table_hash`.

**As built (XM6-25).** What binds each item, and what waits for other
slices:

- Item 1, the controlled hash: the block's `scenario_hash` must equal the
  controlled (lockstep) hash of the row's name for its slots. Item 4, the
  in process side: each baseline and tuning entry's scenario hash,
  recomputed from its manifest, must equal the in process hash of the
  name's benchmark variant. Both hashes come from a per name binding that
  XM6-22 (the lockstep hash of a library scenario for given slots) and
  XM6-17 (the benchmark variant's in process hash) provide. Until they do,
  the binding is absent and `add-benchmark` and `verify --gate` refuse a
  benchmark ("scenario binding not available"): they fail closed.
- Endowment, initial positions, instruments and the ADR 0006 mode are
  bound through those two hashes, not compared byte for byte: the in
  process and lockstep families encode their configuration blocks
  differently. A block with `bench` has mode `exogenous` and feedback
  off, and a block whose mode and feedback contradict is refused (12.1).
- Item 4, read from the manifests: the slot `AgentId`s and accounts (the
  benchmark group's `agents` against the block's), `step_ns` and
  `max_steps` (the group's fixed parameters against the block's
  profile), the `xynthex-rl` version (the build's agent crates), and the
  paired seed. The latency and `think` descriptor and the decision
  instants wait for XM6-17's baseline manifests; XM6-23 brings the
  account view of the lifecycle the controlled side scores.
- `A = 2` per row, `n_active = 4` and one market-maker-rs release across
  the roster are checked by item 1.
- Two training records with a `bench` of one scenario name fail; a
  record belongs to the name whose controlled hash its block declares.
- An `Abandoned` training episode is exempt from `n_act` and `n_fill`.
- The feedback record's ADR 0006 mode and feedback flag are read from
  its episodes too (gate item 1, XM6-23): every episode of the feedback
  run at hand (the training episodes when the store is given, and the
  evaluation episodes, which are repository entries) must record
  `linear-impact` in its manifest (`run_files::feedback_of`: the R-M2
  fundamental block version 12, or the R-FULL version 7 block), and at
  least one must be read, or the check fails. Only the mode is compared,
  not `lambda`, the counted kinds or `c`.

**Verdict and negative result.** A row passes when the three conditions
of DES-BENCH 6 and its learning criterion hold. `verify --gate` fails
when a recomputed value differs from the record or the feedback
criterion is false, never because a row is negative: it exits 0 on a
faithful negative record, printing the per row verdicts and "item 2:
negative result" with the failing rows, or "item 2: pass".
`verify --gate --require-pass` adds one check: it exits nonzero unless
every item 2 row passes. The exit job of XM6-21 runs it; a failure there
sends the recorded negative result to the owner (plan section 6
item 2). A row is never
replaced by a second training record for the same scenario: two
training records with a `bench` of one scenario name fail.

Since baseline and tuning scores come from `summary.xr` without re
simulation, the verdict stands only when `reproduce --gate` passes on
every such entry at its commit (section 6 step 4), which re simulates
it (12.3).

### 12.6 The gate store (DES-BENCH 10.3)

Gate store kinds: the training episodes of the five row records and of
the feedback record, the tuning entries, and every episode of a pilot
record. They are stored entries (`--store`), the only stored entries
that may be gate entries. Every other gate entry, evaluation and
baseline episodes and the scenario goldens included, stays a repository
entry, and the 512 MiB, 32 MiB and 16 MiB limits of section 5 stay.

The benchmark record holds a field `store`: the sorted sequence of
`(entry_id, BLAKE3 of the entry's entry.xm)` over exactly the gate store
kinds the record and its training records list. `store_root` is BLAKE3
of "xynthex-registry/1 gate-store" as an `xenc` string followed by the
`store` frame. Then:

- `verify --gate` without `--store` recomputes `store_root` from
  `store`, checks that the ids of `store` are exactly the gate store
  kinds the records list, and reports the stored entries as unchecked;
- `verify --gate --store <path>` also checks every entry of `store` as
  in 4.3 and that its `entry.xm` hashes to the recorded value; a
  missing or altered entry fails;
- `reproduce --gate --store <path>` replays the stored episodes and re
  simulates the tuning entries. The exit run (XM6-21) and the nightly
  job run with `--store`; the per pipeline job runs without it
  (DES-BENCH 10.3).

### 12.7 `gate.txt` and `gate-ids`

```
scenario <name> <entry_id>
training <training_id>
benchmark <benchmark_id>
```

- Without a `benchmark` line, section 8 holds unchanged: exactly one
  `training` line (the X-M5 gate).
- With one: exactly one `benchmark` line; the `training` lines are the
  six records the benchmark record names (five rows and the feedback
  run), each present, plus any training record with a format 1 block
  (the X-M5 gate line stays, and section 8 keeps checking it). Any other
  `training` line fails; pilot records are listed by the benchmark
  record, not by `gate.txt`. Two `benchmark` lines fail.
- `gate-ids` and `reproduce --gate` select the scenario entries, every
  episode of every gate training record, every baseline entry of the
  benchmark record, and, with `--store`, the gate store entries.

### 12.8 Tests (XM6-25)

Each check of 12.1, 12.3, 12.5, 12.6 and 12.7 has a negative test with
its typed failure, among them: a block missing each field of 12.1; a
seed overlap between `U_s` and the rule 2 training seeds; a training
seed that is not its `(instance, episode_index)` seed; a row missing; a
roster member missing; a point missing; a `U_s` or `E_s` seed missing; a
baseline entry of another scenario, account set, `step_ns` or mode; a
recorded chosen point that is not the recomputed one; a recorded figure
off by one unit; a summary altered with its hashes rewritten (passes
`verify`, fails `reproduce`); a tapeless entry of tier `SamePlatform`; a
stored entry missing or altered under `--store`; a second `benchmark`
line; a `training` line of a format 2 record the benchmark does not
name; a missing feedback line; a false feedback criterion; a negative
row that passes `verify --gate` and fails `--require-pass`; `retire` of
a record with `bench`; a pilot seed outside `P_s`; and a format 1 training record that
still verifies with its id unchanged.

Section 6 step 4 (XM6-25): `scripts/registry-reproduce.sh` already maps
each gate id to its commit; it passes the ids of each commit to the
binary of that commit, with `--commit <c>` and without `--gate`. Test:
the X-M5 gate entries reproduce with their own binary (built at their
commit) in a registry that also holds a `benchmark` line, format 2
training records and format 2 entries.

### 12.9 Choices made here

- **A separate benchmark record**, not a widened training record: one
  training record per scenario stays one training run with its own
  control (DES-BENCH 3), and the cross scenario verdict lives in one
  record the gate names.
- **The roster and its points in the training block**, so the tuning
  space is declared and hashed before the first episode (DES-BENCH 6,
  one attempt).
- **`training_block` format 2** beside format 1, so X-M5 records keep
  their ids.
- **A negative row does not fail `verify --gate`**; a figure that does
  not recompute, or a false feedback criterion, does; `--require-pass`
  is the exit's check.
- **The stored entries' `entry.xm` hashes in the benchmark record**
  (about 7800 pairs, 0.5 MiB), so the per pipeline run binds the gate
  store without reading it.
