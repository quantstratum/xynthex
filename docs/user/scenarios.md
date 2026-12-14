# Scenarios and manifests

A scenario is one underlying with its books (spot, dated futures, a
perpetual swap with funding, option chains), the agents that trade on
them and the fundamental process that drives them, run on one
deterministic clock.

## Library scenarios

Five scenarios ship with fixed seeds and an occurrence condition, a
check that the event the scenario is named after happened in the run:

| Name | What happens |
|---|---|
| `jump-crash` | one scheduled jump in the fundamental's log price |
| `vol-spike` | volatility raised for a while, then restored |
| `funding-squeeze` | every noise trader buys the perpetual; its maker sells into the flow |
| `expiry-pinning` | the fundamental is drawn to a listed strike before an expiry |
| `liquidity-withdrawal` | the market makers cancel their orders and stop quoting |

```sh
xynthex record scenario <name> <run-dir>
```

runs one and fails when its occurrence condition does not hold. Their
definitions are in [`docs/design/scenarios.md`](../design/scenarios.md)
section 7.

## The run directory and its manifest

A sealed run directory holds:

- `manifest.xm`: the manifest, binary, written at the seal; the start
  instant and the stop condition, the seed, and every configuration
  block (initial configuration, agents, fundamental);
- `manifest.json`: the same manifest as JSON, regenerated from
  `manifest.xm` and never read back;
- the input tape `inputs.xt`, the output tape `outputs.xt` when
  persisted and the checkpoint index `index.xt`; the results of the run
  (how it ended, the counts and the input and output hashes) are part
  of the manifest;
- `diag/`: wall times and the execution id, never part of any hash.

The **scenario hash** is BLAKE3 over the canonical bytes of the
manifest's configuration blocks and its start and stop; the seed is not
in it. The **run id** is a UUIDv5 over the scenario hash and the seed,
so two runs of one scenario and seed, live or re-simulated, have the
same run id. The exact form is
[`docs/design/scenarios.md`](../design/scenarios.md) section 6.

`xynthex resim <manifest.xm>` re-simulates from a manifest alone.
