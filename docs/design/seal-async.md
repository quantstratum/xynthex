# Asynchronous seal verification (XM8-21)

Status: approved; implemented in XM8-21.

## 1. Before XM8-21

A paced run, as `serve` ran it, ended like this:

1. The driver thread returned. It set the `ended` flag and the phase
   `sealing`, and the paced clock took its last lag sample.
2. From then on the edges refused connections and subscribes with
   `RunEnded:sealing`; `/api/v1/status` and `runStatus` showed `sealing`.
3. `serve` joined the driver and called `write_rfull_run_paced`. That
   function opened a `RunWriter` in `Persist` mode and **replayed every
   recorded input through a fresh core** (`rfull::replay_into`). It then
   sealed the tape and compared the replay's output hash with the hash the
   live run computed. A difference was `OutputHashMismatch`, and the run
   was left unsealed.
4. Only after that came `set_ended`. The hub and the edges stopped, and
   `diag/` was moved into the run directory, the last step of a seal.
5. `xynthex serve` printed the hash and exited. The container restarted,
   the entrypoint classed each directory as sealed or aborted, pruned old
   ones, and `exec`ed the next run.

The replay in step 3 is the only writer of `inputs` and `outputs`: the
live run hashes its outputs (`RFullRun::tape` is a `SealSummary`) and keeps
its inputs in memory (`RFullRun::recorded`). The replay is therefore both the
persistence step and the determinism check. On the bench host it takes 646 to 1128 s,
and no run is live during that time.

## 2. Design

Split the seal in two: a short **close**, then a background **verify**.

**Close** (in `serve`, a few seconds; `seal_async::close` and `commit`):

- Create the run directory and sync its parent.
- Write the recorded inputs as `inputs.xt`, in the format the replay writes,
  with an inputs-only writer that does not run the core, and sync it once.
- Write `pending.xm`: the manifest with the live results (the input and
  output hashes to match, the end reason, the build fingerprint). It is the
  authoritative record. It goes to a temporary name, is synced, renamed,
  and the directory is synced.
- Stop the hub and the edges, and move `diag/` in.
- Last, write `pending.json`, the JSON view of `pending.xm` (run id,
  hashes, input count) that the status and the entrypoint read. It is the
  close's commit point: a run killed before it is an aborted run, one
  killed after is whole. `inputs.xt`, `pending.xm` and `pending.json` are
  then made read-only. `serve` prints `closed:` and exits.

**Verify** (`xynthex verify [--allow-core-drift] [--force] <run-dir>`,
`seal_async::verify`):

- It checks the build fingerprint recorded in `pending.xm` against its own,
  then replays the inputs through `replay_into`. The inputs are hashed, not
  written again; the outputs and the index go to `.verify/`, which a
  stopped verifier's leftovers are first removed from.
- **Match** (both the input and the output hash are the live run's): it
  syncs `outputs.xt` and `index.xt`, moves them into the run directory and
  syncs it, then writes `manifest.json` and `manifest.xm` (each to a
  temporary name, synced, renamed, the directory synced). The rename of
  `manifest.xm` is the commit point. Then `.verify/` goes, then
  `pending.xm` and `pending.json`.
- **Mismatch:** it keeps the replay's outputs as `outputs.mismatch`, writes
  `mismatch.json` (the reason, `outputs` or `inputs`, and the live and
  replay input and output hashes), keeps every other file and writes no
  manifest. Exit 3.
- **Unverifiable:** a run this build cannot replay (another build's core,
  inputs or a configuration that do not decode, a replay that fails) gets
  `unverifiable.json` (the reason, `build`, `inputs`, `config` or `replay`,
  the error and the running build's fingerprint). Exit 4. A closed run
  whose `pending.xm` is gone is unverifiable too (`inputs`). An IO error
  of the verifier's own writes (a full disk) is not terminal: `.verify/`
  is removed at once, so a failed replay keeps no disk space, and the run
  stays pending and is tried again.
- Both terminal states are kept, never pruned, and never taken again
  unless `--force` (which removes those files first). Without it the run
  is skipped with the code of its state (3 or 4). A run of an older build
  is verified with `--allow-core-drift --force`, or with the older image;
  the drift is recorded in the diag line. Exit 1 is an IO error or a
  directory that is not a closed run.
- `xynthex verify <run-dir>` takes the runs directory's lock before it
  touches anything, as `--next` does, and waits (saying so) while `serve`'s
  verifier holds it; `serve` starts none while the manual one holds it. So
  two verifications of one run never run at once, never share `.verify/`,
  and the override is not undone by `serve`'s verifier. A seal also
  removes any `mismatch.json` or `unverifiable.json` before its commit.
- Every outcome writes a line to `diag/verify.log` and stderr.

**The verifier.** `xynthex verify --next <runs-dir>` takes the runs
directory's lock (`runs/.verify.lock`, an exclusive file lock), or exits at
once if another verifier holds it, then verifies the oldest pending run
until none is left. An IO error of its own is retried after 2 s, doubling;
after the fifth failure on one run (30 s in all) the run is made
unverifiable (`io`) and the verifier goes on with the next, so one run
cannot hold the queue. `serve` keeps one alive: from its start to its end it looks
every 2 s, and starts the configured command (`"verifier"` in its
configuration; the image's is `nice -n 19 ionice -c3 xynthex verify
--next`; `ionice -c3` acts only under the BFQ IO scheduler, and is a no-op
under `none` or `mq-deadline`, the usual NVMe and virtio ones) when runs are pending and no verifier holds the lock, and again
if it ended. The verifier gets `oom_score_adj` 500, so under memory
pressure the kernel kills it before `serve`. It is a separate process, so
its crash cannot take the live run with it, and it outlives the `serve`
that started it, whether that run ended or was stopped while it held: a
long replay is not cut (in the container, the container's exit ends it).

The run loop is in the entrypoint, which no longer `exec`s `serve`. Each
pass it classes and prunes the run directories and runs the next `serve`
as a child. The compose `restart_policy` stays as the backstop for an
entrypoint that exits.

**Backlog cap.** At most `max_pending` (2) runs may be pending (with
`pending.json`, and neither `mismatch.json` nor `unverifiable.json`). With
that many, the next `serve` brings its edges up but holds in `starting`:
its status says `waitingFor: "verification"` and `waitingOn` (the run the
verifier takes next), and shows `previous` and the failure counts. Run
control over REST is refused with 503 and "waiting for verification of run
…"; a SIGTERM (or the console's stop) ends `serve` at once, with no run
directory. Terminal runs do not count, so a run the verifier cannot verify
never holds the service. Runs last about 20 min and a verification about
11 min, so the cap should rarely bite.

## 3. What each surface shows

A run's lifecycle becomes `starting`, `live`, `sealing` (now only the
close, seconds), then `ended`. Verification is a separate state of the
*previous* run, so it never blocks the current one.

- **`/api/v1/status`** (and `/api/v1/run`, which shares its view) gains
  `previous: { runId, verification: "verifying" | "verified" | "mismatch" |
  "unverifiable", outputHash?, reason? }`, the counts `verifyMismatch` (the
  run directories with `mismatch.json`) and `verifyUnverifiable` (those
  with `unverifiable.json`), and `waitingFor` and `waitingOn`
  while the backlog cap holds the run. The hash is given only once the run
  is verified, the reason only when it is unverifiable. `serve` reads the
  run directories on a thread of its own every 2 s and at its transitions;
  a request reads only memory. Each file is read once, in the order
  `mismatch.json`, `unverifiable.json`, `pending.json`, `manifest.json`,
  and the verifier commits the manifest before it removes `pending.json`,
  so a run read during its commit is verifying or verified, never absent.
- **WS `runStatus`** carries the same `previous` object and the two
  counts as optional fields, so older clients ignore them, and is sent
  again when they change.
- **The client** shows the current run as today. On the login card and in
  Portfolio, the previous run reads "Run 7f3a·0142 verifying: its results
  are provisional", then "verified". A mismatch ("failed verification") or
  an unverifiable run ("could not be verified: it was recorded by another
  build") is a polite banner, in the top bar and on the login card; so
  are earlier runs that failed ("1 earlier run failed verification"),
  from the counts. While the next run holds, its starting card and the
  login card say which run it waits for.
  Reports and exports do not wait for verification; the fills export is
  labelled provisional in Portfolio and in its file name
  (`fills-<run>-provisional.csv`).
- **Consumers of sealed runs** (`xynthex replay`, `rl-py sealed()` at
  `crates/xynthex-rl-py/src/lib.rs:600`) already require a sealed
  manifest, so they refuse a pending or failed run without any change.
  A test pins that.

## 4. Restart mid-verify

The verifier holds no state except its files. A verifier stopped half way
leaves `.verify/`, which the next one removes before it replays from the
first input; one stopped after moving the tapes in leaves them, and the
next one's renames replace them. Replay is deterministic, so a restart
gives the same result. Resuming from the last index checkpoint is possible
future work. If the process dies after the manifest rename, the next
verifier finds the run sealed and only removes `.verify/` and the pending
files.

## 5. Keeping and locking the artefacts

- A run directory is named `YYYYMMDDTHHMMSSZ`, with `-N` when the name
  was taken: the entrypoint, the status and the verifier take only those
  (a copy, a staging directory or `lost+found` is none).
- The entrypoint classes the run directories as sealed, **pending** (with
  `pending.json`, whatever else is beside it), **mismatch** or
  **unverifiable** (terminal, never pruned) and aborted. A pending run is
  never pruned and is not counted against `XYNTHEX_KEEP_RUNS`; nor is the
  previous run ever pruned. A `<name>.diag-staging` beside a pending run
  (an older build committed before moving it) is moved in.
- After close, `inputs.xt`, `pending.xm` and `pending.json` are read-only.
  The verifier writes only `.verify/`, the sealed tapes and manifest, the
  terminal files, `outputs.mismatch` and its diag line, and removes the
  pending files.
- A run killed during close (no `pending.json` yet) is aborted, as today.

## 6. Determinism and the output hash

The check is unchanged: the same `replay_into`, the same tape framing and
the same comparison with the live hashes. Only the timing moves. Three
guards keep it honest:

- The live hashes are recorded in `pending.xm` before `serve` exits, so
  the comparison cannot be skipped.
- A verified run's sealed manifest and tapes are byte-identical to the
  ones the synchronous path writes for the same inputs. A test pins this.
- The verifier runs the same build as the run: `pending.xm` records the
  build fingerprint, and a verifier with another one finds the run
  unverifiable (`build`) unless the operator passes `--allow-core-drift`,
  as `xynthex replay` already allows.

## 7. Tests

1. The inputs-only writer: `inputs.xt` is byte-identical to the one the
   replay writes.
2. Equivalence: one seed sealed synchronously and one closed then verified
   give identical `manifest.xm`, `manifest.json`, `inputs.xt`,
   `outputs.xt` and `index.xt`.
3. Mismatch: a forged live hash gives `mismatch.json` (with both hashes),
   `outputs.mismatch`, no manifest, every file kept; it is skipped
   afterwards unless forced. An input byte altered after the close, or
   another build, makes the run unverifiable (`inputs`, `build`); the
   status shows it and the cap does not count it; forced with the drift
   allowed, the other build's run seals and the drift is logged.
4. Restart: a verifier stopped with a partial `.verify/`, or after moving
   the tapes in, seals on the next try with the synchronous seal's bytes;
   a stray `.verify/` in a sealed run is removed. A replay that fails on
   a full disk (an injected write error) leaves no `.verify/` and seals on
   the next try. A run failing on IO every time (a `.verify/` it cannot
   remove) is made unverifiable (`io`) and the next run is verified; a
   closed run without `pending.xm` is unverifiable at once.
5. The crash window: the manifest is renamed while the pending files
   remain. The next verifier only removes them.
6. The entrypoint (`scripts/serve-entrypoint-selftest.sh`, a stub
   `xynthex`, under dash and bash): the classes and the pruning (pending,
   mismatch, unverifiable and the previous run kept; a staging `diag/`
   beside a pending run moved in), the configuration's fields, exit codes
   and `XYNTHEX_MAX_FAILURES`, SIGTERM (reaches the run, exits at once, no
   failure counted), a missing verifier tool refused at start.
7. e2e `serve`: the stop to `serve`'s return stays under 10 s;
   `/api/v1/status` and WS `runStatus` show `previous.verification`
   going from `verifying` to `verified`. The backlog cap: the status over
   the wire says why and for which run, with `previous`; a REST stop gets
   503 with the reason; the run goes live only once the oldest run is
   verified, by the verifier `serve` keeps alive. A run of another build,
   or with altered inputs, does not hold the cap; a verifier killed while
   the run holds is started again; a stop while it holds ends `serve`
   within a second.
8. `rl-py sealed()` and `xynthex replay` refuse a closed directory for
   want of its manifest. One verifier holds a runs directory at a time
   (`--next` exits at once while another holds the lock) and takes the
   oldest run first; an unverifiable run does not stop it. The forced,
   drift-allowed override run while `serve`'s verifier keeps looking ends
   sealed, with no terminal file, and that verifier never takes the run.
   Only the entrypoint's run names are runs.
9. Pacing: a 5 s paced run with a verifier at `nice 19` (and `ionice -c3`)
   running beside it for at least 80 % of the run adds at most 100 ms to
   the driver's maximum lag, against the lower of a run just before and
   one just after with nothing beside it. Up to 3 attempts, each judged on
   its own. In CI it is a smoke test: a shard has several cores, so the
   verifier and the driver rarely share one. The gate for the deployment
   is the same measurement on the deploy host with both pinned to one
   core (`taskset -c 0`).

## 8. Decisions

1. CPU: `nice 19` (and `ionice -c3`, which only BFQ honours) in the same
   container, no cpuset; test 9 is the gate.
2. Backlog: at most 2 pending runs; the next run waits, and says why.
   Terminal runs (mismatch, unverifiable) do not count.
3. Mismatch: a diag line, the `verifyMismatch` count, `previous.verification
   = mismatch` and a client banner. No external notifier.
4. Reports and exports do not wait for verification; they are labelled
   provisional.
5. No checkpoint resume for now: a restarted verifier replays from the start.
6. The run loop is in the entrypoint; compose's restart policy is the
   backstop. `serve` keeps the verifier alive.
7. A verification that cannot be done is terminal (`unverifiable.json`),
   kept and shown like a mismatch, and never counted against the cap; so
   is one that fails on IO five times in a row (`io`).
8. Every verification holds the runs directory's lock: the manual one
   waits for `serve`'s verifier rather than failing, so the documented
   override needs no retry.
