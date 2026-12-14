# xynthex-bench

BENCH-1 harness: workloads B1 (router plus books), B2 (scheduler) and B3
(tape) of `docs/design/core-sequencer.md` section 14. Method, results and
the provisional N are in `docs/design/bench-1.md`.

```sh
make pre-push     # fmt --check, clippy -D warnings, tests
make bench        # full run, 5 rounds (about 4 minutes on an M4 Max)
make bench-quick  # 1 round, reduced sizes
```

Raw outputs go to `results/<arch>-<os>-<host>-<date>.md`.
