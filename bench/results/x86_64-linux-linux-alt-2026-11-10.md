# BENCH-1 and B5 raw output: x86_64 Linux, linux-alt, 2026-11-10

XM3-02. CI job `bench:linux-x86_64` (job 26600, pipeline 8328) at `b22d92f`, the job artifact with cargo build lines removed. See `docs/design/bench-1.md` section 10.

```
commit: b22d92f8d8c4e3e8e98ecc18af93cd904ab25265
runner: linux-alt (22)
Linux linux-alt 6.8.0-147-generic #147-Ubuntu SMP PREEMPT_DYNAMIC Thu Sep 24 11:33:16 UTC 2026 x86_64 x86_64 x86_64 GNU/Linux
Architecture:                            x86_64
CPU op-mode(s):                          32-bit, 64-bit
Address sizes:                           52 bits physical, 57 bits virtual
Byte Order:                              Little Endian
CPU(s):                                  12
On-line CPU(s) list:                     0-11
Vendor ID:                               AuthenticAMD
Model name:                              AMD EPYC 9645 96-Core Processor
CPU family:                              26
Model:                                   17
Thread(s) per core:                      1
Core(s) per socket:                      1
Socket(s):                               12
Stepping:                                0
BogoMIPS:                                4593.09
Hypervisor vendor:                       KVM
Virtualization type:                     full
L1d cache:                               768 KiB (12 instances)
L1i cache:                               768 KiB (12 instances)
L2 cache:                                6 MiB (12 instances)
L3 cache:                                192 MiB (12 instances)
NUMA node(s):                            1
NUMA node0 CPU(s):                       0-11
               total        used        free      shared  buff/cache   available
Mem:              31           3           5           0          23          28
Swap:              0           0           0
governor: unavailable
pinned core: 2
== before 2026-11-10T21:33:52Z
loadavg: 0.22 0.22 0.39 1/1000 1275516
containers running: 24
info: syncing channel updates for 1.99.1-x86_64-unknown-linux-gnu
info: latest update on 2026-10-15 for version 1.99.1 (58cf8f9c3 2026-10-13)
info: downloading 2 components
info: component rustfmt is up to date
info: component clippy is up to date
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: x86_64-unknown-linux-gnu
release: 1.99.1
LLVM version: 23.1.1
make: Entering directory '/work/bench'
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 14.38s
cargo test --release
    Finished `release` profile [optimized] target(s) in 44.12s
     Running unittests src/lib.rs (target/release/deps/xynthex_bench-8b4c573945d7f6c0)

running 18 tests

test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.09s

     Running unittests src/main.rs (target/release/deps/xynthex_bench-5f29561f41a2a31c)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests xynthex_bench

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

make: Leaving directory '/work/bench'
make: Entering directory '/work/bench'
cargo run --release -- all --rounds 5
    Finished `release` profile [optimized] target(s) in 9.30s
     Running `target/release/xynthex-bench all --rounds 5`
# BENCH-1 raw output

rounds: 5, quick: false, seed: 1482247764

## System

- target: x86_64-linux
- timer overhead (Instant pair, p50): 30 ns

## B1: router plus books (647 books)

Batch: ns per step, no per-op timer, median [p10, p90] over 5 rounds. Steps per round: 1000000.

| variant | depth | ns/step median | p10 | p90 | book calls/step | errors | trades/round |
|---|---|---|---|---|---|---|---|
| raw | 5 | 5676 | 5360 | 5793 | 1.700 | 0 | 165582 |
| raw | 10 | 6958 | 6598 | 7124 | 1.702 | 0 | 165582 |
| raw | 20 | 7963 | 7899 | 8510 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 10020 | 9462 | 11020 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 7096 | 6666 | 7380 | 1.702 | 0 | 165582 |
| leaf | 10 | 11222 | 10926 | 12095 | 1.702 | 0 | 165582 |
| leaf, tracking off | 10 | 7363 | 7299 | 7850 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 11586 | 11330 | 12020 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 11147 | 10355 | 11637 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 11252 | 10971 | 11764 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 12688 | 12212 | 13028 | 1.706 | 0 | 165582 |

Per-op latency, ns, timer overhead included (HDR p50 / p99 / mean, median over rounds):

| variant | depth | requote (cancel+add) | size-down | add (passive) | cancel | IOC cross | market / collar |
|---|---|---|---|---|---|---|---|
| raw | 5 | 5851 / 39935 / 6977 | 2995 / 8375 / 3219 | 3177 / 27695 / 3631 | 830 / 2715 / 1071 | 3105 / 27343 / 3564 | 2755 / 28895 / 3285 |
| raw | 10 | 7503 / 48703 / 8934 | 3905 / 11903 / 4230 | 4311 / 33439 / 4844 | 982 / 3395 / 1307 | 3797 / 34079 / 4445 | 3385 / 35167 / 4129 |
| raw | 20 | 8559 / 53375 / 10077 | 4467 / 12567 / 4833 | 4859 / 37183 / 5481 | 1151 / 3797 / 1469 | 4087 / 36383 / 4828 | 3667 / 37599 / 4554 |
| raw+tracker | 10 | 11695 / 52927 / 13287 | 4671 / 12487 / 5048 | 5919 / 36799 / 6796 | 1643 / 18047 / 2160 | 5691 / 36735 / 6518 | 4027 / 36671 / 4854 |
| raw+listeners | 10 | 7303 / 46719 / 8666 | 3847 / 10591 / 4147 | 4179 / 31823 / 4705 | 1061 / 3727 / 1345 | 4179 / 32495 / 4796 | 3675 / 33919 / 4382 |
| leaf | 10 | 11783 / 52863 / 13340 | 4687 / 12351 / 5025 | 6663 / 36799 / 7404 | 1863 / 17743 / 2309 | 6879 / 38015 / 7692 | 7095 / 38207 / 7890 |
| leaf, tracking off | 10 | 7975 / 50207 / 9385 | 4127 / 11439 / 4449 | 4647 / 34047 / 5181 | 1052 / 6219 / 1371 | 4751 / 35455 / 5430 | 4931 / 35007 / 5548 |
| leaf+capture | 10 | 12135 / 54175 / 13699 | 4819 / 12647 / 5165 | 6983 / 38143 / 7706 | 1903 / 18079 / 2377 | 7175 / 38655 / 8007 | 7335 / 38879 / 8123 |
| leaf+capture+L2 reads | 5 | 11639 / 50175 / 13105 | 4339 / 13031 / 4694 | 6531 / 35999 / 7265 | 1814 / 23039 / 2336 | 7191 / 37183 / 7861 | 7323 / 37279 / 7985 |
| leaf+capture+L2 reads | 10 | 12335 / 52863 / 13749 | 4899 / 14359 / 5304 | 7095 / 38495 / 7821 | 1984 / 20607 / 2501 | 7675 / 39647 / 8463 | 7815 / 39807 / 8593 |
| leaf+capture+L2 reads | 20 | 13431 / 56767 / 15021 | 5499 / 15007 / 5995 | 7783 / 40639 / 8522 | 2183 / 20703 / 2713 | 8135 / 41823 / 9090 | 8287 / 41791 / 9219 |

Op counts per round (measured pass): requote (cancel+add) 600005; size-down 149784; add (passive) 100173; cancel 99591; IOC cross 100373; market / collar 50247;

## B2: scheduler (binary heap on (t, class, sub, ins))

One step = pop min + push; ns per step median [p10, p90] over 5 rounds; per-step HDR p50/p99 include the timer.

| pending | ns/step median | p10 | p90 | p50 | p99 |
|---|---|---|---|---|---|
| 1000 | 52.4 | 51.3 | 53.8 | 70 | 110 |
| 10000 | 74.5 | 73.1 | 78.2 | 90 | 170 |
| 100000 | 132.7 | 124.3 | 140.9 | 111 | 701 |
| 1000000 | 693.8 | 668.5 | 740.8 | 771 | 1773 |

## B3: tape (xenc/1 frames, CRC32C, BLAKE3, page-cache writes without fsync)

ns per input including its outputs, median [p10, p90] over 5 rounds; 5000000 inputs per round; files in the system temp dir.

| mode | ns/input median | p10 | p90 | input bytes/input | output bytes/input |
|---|---|---|---|---|---|
| encode+crc | 79.4 | 77.0 | 86.3 | 65.3 | 95.7 |
| encode+crc+blake3 per input | 360.4 | 356.4 | 364.4 | 65.3 | 95.7 |
| encode+crc+blake3 per 64 KiB | 128.7 | 124.2 | 131.6 | 65.3 | 95.7 |
| write inputs+outputs, page cache, no fsync (64 KiB chunks) | 178.8 | 176.1 | 181.3 | 65.3 | 95.7 |
| write inputs, hash outputs, page cache, no fsync (64 KiB chunks) | 148.1 | 147.6 | 150.5 | 65.3 | 95.7 |

Hashes, equal in every hashing mode and every round (checked by the runner):

- input tape BLAKE3: `11cd76e5ad16cd4ce45ffc3e5b261331096804e015ae7a7e48ba6c40ca634a73`
- output tape BLAKE3: `8dd97a80615e22b7ca92823bbfe8c512c55ed5a2cdae2715266132503912bb94`
- written files read back and matched: write inputs+outputs, page cache, no fsync (64 KiB chunks); write inputs, hash outputs, page cache, no fsync (64 KiB chunks)

make: Leaving directory '/work/bench'
    Finished `release` profile [optimized] target(s) in 2m 37s
     Running `target/release/examples/b5 5`
B5 rounds 5 inputs 26340 simulated 960 s wall median 2.559 s min 2.488 s max 2.668 s N 375.2 inputs/s 10294
wall seconds: 1488
== after 2026-11-10T21:58:40Z
loadavg: 1.09 1.16 1.07 1/984 1292406
containers running: 24
```
