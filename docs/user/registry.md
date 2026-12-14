# The registry

The registry is a content addressed record of runs, in the repository
at `registry/`. Every entry is a sealed run (manifest, input tape,
results) identified by its `entry_id`; training runs and the benchmark
are records that cite entries by id. The full design is
[`docs/design/registry.md`](../design/registry.md).

All commands run through the binary:

```sh
xynthex registry <command> [--registry <dir>] [--store <dir>]
```

`--registry` defaults to `registry/`. `init` creates an empty
registry. `--store` names the content store,
where entries too large for the repository live.

## `add`

```sh
xynthex registry add <run-dir> [--form full|episode|tapeless]
```

Adds a sealed run directory. It checks the format, the seal, the
execution id, a clean build at the running binary's commit, the run
identity and a conforming replay, and refuses with a typed error on the
first failure; nothing is written on a refusal. Only a binary built
from a git work tree can add: a build from a packaged `.crate` (for
example `cargo install`) is refused, since its core fingerprint is
declared and not measured. `add-training` and `add-benchmark` add the
training and benchmark records.

## `verify`

```sh
xynthex registry verify [<id>...] [--gate [--require-pass]]
```

Needs no build and runs no simulation. It checks every file of the
registry: the format, the generated index, the gate list, every entry's
record and file hashes, every training record. With `--store` it checks
the store too. `--gate` adds the gate list checks and recomputes the
scores of the gate's training records and the benchmark record from
their summaries ([benchmark.md](benchmark.md)). One flipped byte in any
file fails it.

## `reproduce`

```sh
xynthex registry reproduce [<id>...] [--gate] [--commit <c>]
```

Replays, re-simulates and recomputes the results of entries. An entry
is reproduced by the binary of the commit that recorded it (the core
fingerprint changes with the core source), so the procedure builds one
binary per recording commit. `scripts/registry-reproduce.sh` does all
of it from a clean, full depth checkout:

```sh
scripts/registry-reproduce.sh
```

It verifies the gate with the binary of the checked out commit, checks
that every recording commit in `registry/index.txt` is an ancestor,
builds `xynthex` at each recording commit and reproduces its gate
entries there.

### The reproduce floor

The public repository starts at a snapshot of 0.1.0: one root commit
with the tree of the release, without the earlier history. The entries
recorded before 0.1.0 name commits that do not exist in it, so they
cannot be rebuilt there. In the public repository:

- entries recorded before 0.1.0 are **verifiable** (`registry verify`
  passes on them) but **not reproducible**;
- entries recorded on top of the snapshot are reproducible.

`scripts/registry-reproduce.sh` takes the floor in `REPRO_FLOOR`:

```sh
REPRO_FLOOR=<snapshot commit> scripts/registry-reproduce.sh
```

The floor must be the checked out commit or an ancestor of it. An entry
is below the floor when the floor commit already lists it in its own
`registry/index.txt` and its recording commit is not the floor or a
descendant of it (the commit may be missing from the repository): it
is verified only, by the `verify --gate` step, and the script reports
how many. Every other entry must be recorded at an ancestor of the
checked out commit and is reproduced, so an entry added after the
floor whose recording commit was lost still fails. Without
`REPRO_FLOOR` every entry is reproduced, which needs the full
history.

## `retire` and `repair`

`retire <id>` removes an entry, or a training record and its entries,
that the gate does not use, and leaves a line in `registry/retired.txt`
so a citation of the id reads "retired", not "unknown". `repair`
recovers from an interrupted `add`: it removes staging and temporary
files and unreferenced blobs, rewrites the indexes and runs `verify`;
it never alters an entry.
