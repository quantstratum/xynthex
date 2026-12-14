# The benchmark: a negative result

Xynthex 0.1.0 ships one benchmark of a trained reinforcement learning
policy against a roster of market making baselines on the five library
scenarios. **The result is negative**: the trained policy does not beat
the best baseline of the roster (`none`, the agent that does nothing,
included) by the declared margin on any of the five scenarios. 0 of 5
rows beat the baseline.

The margin and the test are declared before the runs, in
[`docs/design/bench.md`](../design/bench.md) section 6: a row beats
when `d = T - B` is at least `2 * nu` (`nu` is the noise figure of the
row's training record), the paired condition over the same evaluation
seeds holds, and the row's training run meets its own learning
criterion.

## The table

Benchmark record
`b6b044d53a8bff0a02487962b7971af6be4e9406d21db6fff8d48be932565c0d`
(`m_bench = 2`, `n = 20` evaluation episodes per row, margin `2 * nu`).
`T`, the baseline mean and `d` are the record's sums over the 20
evaluation seeds divided by 20 and cut to 6 decimals, not rounded; the
record holds the exact sums (for example `T` of funding-squeeze is
-0.0181396 and the mm-depth mean of jump-crash is 73.31588995). The
margin is `delta_learn` of the row's training record: twice `nu`, with
`nu` rounded down to 6 decimals. The verdicts are computed on the
integer sums, never on these decimals.

| Row | `T` | Best baseline | `d = T - B` | Margin | Paired | Beats |
|---|---|---|---|---|---|---|
| jump-crash | 102.643758 | mm-depth: 73.315889 | 29.327868 | 26.465540 | fails | no |
| vol-spike | -0.054346 | none: 0 | -0.054346 | 1.270366 | fails | no |
| funding-squeeze | -0.018139 | none: 0 | -0.018139 | 0.147604 | fails | no |
| expiry-pinning | -0.686018 | none: 0 | -0.686018 | 4.536056 | fails | no |
| liquidity-withdrawal | -0.078737 | mm-grid: 0.002281 | -0.081019 | 0.167022 | fails | no |

## What holds and what does not

- **jump-crash** is the closest row: `d` exceeds the margin in mean, but
  the paired condition fails. The per seed differences over the same 20
  seeds spread too wide, so the row does not beat.
- **vol-spike, funding-squeeze and expiry-pinning** have no profitable
  baseline: every market maker of the roster scores negative, so the
  best baseline is `none` with score 0, and the trained policy scores
  below it too.
- **liquidity-withdrawal**: the best baseline is mm-grid with a small
  positive mean; the trained policy is negative.
- The learning criterion of each training run (the trained policy
  against its own untrained control) passed on jump-crash, vol-spike and
  funding-squeeze and failed on expiry-pinning and liquidity-withdrawal.
  Learning something is not the same as beating a baseline.

The benchmark is not rerun to look for a positive result. The result is
reported as recorded.

## The training records

Each row cites one training record by id:

| Row | Training id |
|---|---|
| jump-crash | `d8dfe269fc24639cfc9cc3ed4293ae4d78b43d9cece0fffa8aaf53833eae8223` |
| vol-spike | `2e81c5f57fc0cb419b32ebed0ea0cac2b04f99a958fc740a4a18e95dfcaeeabf` |
| funding-squeeze | `c8b2ed69f8c7251539dd5e0986908081f7cba31f15c9e49f904c7ed9d14b81d0` |
| expiry-pinning | `3c7ddffe7c002269171e97a5bf1a8544a7c431a68e42b03f64097d7ea6335097` |
| liquidity-withdrawal | `6493e69c7334e9277428b32cce89066a7044d7a81f460b9a472a2eff6a0a0d43` |

The sixth training run, feedback-jump-crash
`bbc3022f43ece998cce575c68e00759df11a8688c411b93df093591b614d05cc`,
runs jump-crash with market impact feedback on. The benchmark record
names it as its feedback run; it is not a benchmark row.

## How to read and recompute the record

The benchmark registry is a release asset of 0.1.0,
`xynthex-0.1.0-benchmark-registry.tar.zst`, with its sha256 in the
release notes. It holds the benchmark record, the six training
records, their evaluation and baseline entries, the five library
scenario entries the gate list needs and a `gate.txt` with the
`benchmark` line, the six `training` lines and the five `scenario`
lines. It does not hold the content store. Unpack it and run:

```sh
xynthex registry verify --gate --registry <unpacked>/registry
```

It prints `verify ok`, one `row <name>: negative` line per scenario
and `item 2: negative result` with the five names, and exits 0: a
faithful negative record passes. With `--require-pass` it exits 1.

The asset of 0.1.0 (about 23 MB) has the sha256

```
0870cce4f9cba903979a6fd05d69418497488b69c2969c0d7a73831eb5c0bc57  xynthex-0.1.0-benchmark-registry.tar.zst
```

Check it before unpacking:

```sh
echo "0870cce4f9cba903979a6fd05d69418497488b69c2969c0d7a73831eb5c0bc57  xynthex-0.1.0-benchmark-registry.tar.zst" | sha256sum -c -
# macOS: the same line piped to `shasum -a 256 -c -`
mkdir -p <unpacked>
zstd -d -c xynthex-0.1.0-benchmark-registry.tar.zst | tar -x -C <unpacked>
```

It unpacks to `registry/` alone: `FORMAT`, `retired.txt`,
`index.txt` (735 lines), `gate.txt` (12 lines), `benchmark/` (one
record), `training/` (six records) and `entries/` (735 entries: the
730 of the benchmark registry and the five scenario entries).

`scripts/benchmark-asset.sh` builds the asset from the benchmark
registry and checks it. The archive is deterministic (entries sorted by
name, mtime 0, owner and group 0, fixed modes, GNU tar 1.35 in pax format,
zstd 1.5.7 at level 19 on one thread); the script packs twice and fails
if the two differ. It then unpacks the asset into an empty directory
and fails unless `scripts/private-refs-gate.sh` passes on it and
`registry verify --gate` prints `verify ok`, the five negative rows and
the item 2 line with a binary built from this repository. The benchmark
registry it reads is the one of the release build machines and is not
published; only the asset is.

`verify --gate` needs no simulation. From the entries' summaries it
recomputes the shape of the record (five rows, the roster, the seeds),
every evaluation and baseline score, the sums behind `T`, the baseline
means and `d`, the noise floor condition, the paired condition and the
verdict of each row, and each training record's means, `nu` and
learning criterion, and fails on any difference.

Without the content store (about 6.5 GB, not published) it does not
check the stored entries: the training episodes and the tuning runs
that chose each baseline's parameter point. Their scores and the hashes
of their records are taken as recorded; only the choice of each point
is recomputed, from the recorded tuning scores. Replaying or
re-simulating a run is `registry reproduce`, which needs the binary of
the recording commit; that commit is not in the public repository (see
[registry.md](registry.md), the reproduce floor).

The 0.1.0 binary has a different core fingerprint from the build that
recorded the benchmark (comments in xynthex-core and xynthex-kernels
changed before release: XM7-04, XM7-08).
`registry verify` does not depend on the fingerprint. `xynthex replay`
of a benchmark episode with the 0.1.0 binary is refused for the
fingerprint; with `--allow-core-drift` it replays and reports
`non-conforming`, which certifies nothing. `xynthex resim` of a
baseline run is refused.

The record and the training records are cited by id only. The design of
the record is in [`docs/design/registry.md`](../design/registry.md)
section 12; the benchmark protocol in
[`docs/design/bench.md`](../design/bench.md).
