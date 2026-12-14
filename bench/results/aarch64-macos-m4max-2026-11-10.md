# BENCH-1 and B5 raw output: aarch64 macOS, Apple M4 Max (m4-host), 2026-11-10

XM3-02, at `b22d92f`. `make -C bench pre-push` (18 tests pass, the pinned `--quick` hashes among them; checked again after the run, since the capture below keeps only its last lines), `make -C bench bench`, then five invocations of `--example b5 -- 5`. See `docs/design/bench-1.md` section 10.

## B5

```
commit: b22d92f8d8c4e3e8e98ecc18af93cd904ab25265
ProductName:		macOS
ProductVersion:		27.2
BuildVersion:		26B123
Darwin m4-host 27.2.0 Darwin Kernel Version 27.2.0: Wed Oct 14 23:44:56 PDT 2026; root:xnu-13432.41.4~25/RELEASE_ARM64_T6041 arm64
Apple M4 Max
16
68719476736
rustc 1.99.1 (58cf8f9c3 2026-10-13)
Now drawing from 'AC Power'
before: 22:34  up 2 days,  9:13, 2 users, load averages: 8.63 6.38 6.12
 %CPU COMM
107.8 /usr/libexec/audiomxd
 39.6 /usr/libexec/configd
  6.5 /usr/libexec/logd
  5.5 (user process)
  2.6 (user process)
B5 rounds 5 inputs 26340 simulated 960 s wall median 1.678 s min 1.676 s max 1.688 s N 572.3 inputs/s 15702
B5 rounds 5 inputs 26340 simulated 960 s wall median 1.683 s min 1.679 s max 1.693 s N 570.3 inputs/s 15648
B5 rounds 5 inputs 26340 simulated 960 s wall median 1.689 s min 1.683 s max 1.697 s N 568.4 inputs/s 15594
B5 rounds 5 inputs 26340 simulated 960 s wall median 1.680 s min 1.675 s max 1.688 s N 571.4 inputs/s 15677
B5 rounds 5 inputs 26340 simulated 960 s wall median 1.680 s min 1.662 s max 1.689 s N 571.4 inputs/s 15678
wall seconds: 42
after: 22:34  up 2 days,  9:13, 2 users, load averages: 5.90 5.97 5.98
 %CPU COMM
106.0 /usr/libexec/audiomxd
 37.5 /usr/libexec/configd
  5.8 /usr/libexec/logd
  1.1 (user process)
  0.8 (user process)
```

## BENCH-1

```
before: 22:35  up 2 days,  9:14, 2 users, load averages: 5.04 5.77 5.91
 %CPU COMM
106.7 /usr/libexec/audiomxd
 39.3 /usr/libexec/configd
  9.0 (user process)
  6.3 /usr/libexec/logd

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

cargo run --release -- all --rounds 5
    Finished `release` profile [optimized] target(s) in 5.57s
     Running `target/release/xynthex-bench all --rounds 5`
# BENCH-1 raw output

rounds: 5, quick: false, seed: 1482247764

## System

- target: aarch64-macos
- timer overhead (Instant pair, p50): 1 ns

## B1: router plus books (647 books)

Batch: ns per step, no per-op timer, median [p10, p90] over 5 rounds. Steps per round: 1000000.

| variant | depth | ns/step median | p10 | p90 | book calls/step | errors | trades/round |
|---|---|---|---|---|---|---|---|
| raw | 5 | 1386 | 1385 | 1392 | 1.700 | 0 | 165582 |
| raw | 10 | 1642 | 1634 | 1670 | 1.702 | 0 | 165582 |
| raw | 20 | 1922 | 1918 | 1923 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 2367 | 2348 | 2431 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1779 | 1771 | 1785 | 1.702 | 0 | 165582 |
| leaf | 10 | 2590 | 2586 | 2623 | 1.702 | 0 | 165582 |
| leaf, tracking off | 10 | 1780 | 1772 | 1788 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 2625 | 2618 | 2647 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 2356 | 2348 | 2366 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2673 | 2662 | 2681 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2990 | 2981 | 3037 | 1.706 | 0 | 165582 |

Per-op latency, ns, timer overhead included (HDR p50 / p99 / mean, median over rounds):

| variant | depth | requote (cancel+add) | size-down | add (passive) | cancel | IOC cross | market / collar |
|---|---|---|---|---|---|---|---|
| raw | 5 | 1500 / 7711 / 1668 | 750 / 1209 / 760 | 709 / 5751 / 788 | 375 / 625 / 418 | 833 / 5835 / 883 | 708 / 6295 / 798 |
| raw | 10 | 1791 / 9087 / 1965 | 917 / 1500 / 957 | 875 / 6959 / 940 | 416 / 666 / 449 | 917 / 7167 / 1005 | 792 / 7459 / 909 |
| raw | 20 | 2125 / 10127 / 2312 | 1166 / 1750 / 1169 | 1000 / 7875 / 1093 | 417 / 708 / 481 | 1041 / 8003 / 1135 | 875 / 8255 / 1021 |
| raw+tracker | 10 | 2751 / 10543 / 2972 | 1041 / 1625 / 1054 | 1209 / 7751 / 1312 | 583 / 1875 / 681 | 1375 / 7919 / 1478 | 875 / 8043 / 1002 |
| raw+listeners | 10 | 1917 / 9375 / 2108 | 1000 / 1583 / 1028 | 958 / 7043 / 1019 | 458 / 708 / 498 | 1125 / 7335 / 1230 | 958 / 7751 / 1065 |
| leaf | 10 | 2959 / 10799 / 3149 | 1042 / 1625 / 1078 | 1500 / 8043 / 1566 | 666 / 2000 / 757 | 1750 / 8335 / 1842 | 1750 / 8423 / 1874 |
| leaf, tracking off | 10 | 1916 / 9423 / 2100 | 958 / 1542 / 987 | 959 / 7251 / 1047 | 416 / 666 / 459 | 1167 / 7503 / 1267 | 1208 / 7583 / 1296 |
| leaf+capture | 10 | 3001 / 10839 / 3177 | 1042 / 1625 / 1075 | 1500 / 8215 / 1585 | 667 / 2000 / 765 | 1833 / 8375 / 1931 | 1875 / 8591 / 1958 |
| leaf+capture+L2 reads | 5 | 2667 / 9591 / 2824 | 875 / 1459 / 929 | 1375 / 7295 / 1454 | 666 / 2333 / 758 | 1750 / 7627 / 1816 | 1750 / 7751 / 1845 |
| leaf+capture+L2 reads | 10 | 3041 / 10839 / 3207 | 1084 / 1708 / 1131 | 1542 / 8423 / 1631 | 708 / 2125 / 801 | 1875 / 8711 / 1988 | 1917 / 8711 / 2015 |
| leaf+capture+L2 reads | 20 | 3417 / 11751 / 3593 | 1292 / 1917 / 1326 | 1708 / 9007 / 1785 | 750 / 2251 / 857 | 2041 / 9463 / 2171 | 2083 / 9503 / 2200 |

Op counts per round (measured pass): requote (cancel+add) 600005; size-down 149784; add (passive) 100173; cancel 99591; IOC cross 100373; market / collar 50247;

## B2: scheduler (binary heap on (t, class, sub, ins))

One step = pop min + push; ns per step median [p10, p90] over 5 rounds; per-step HDR p50/p99 include the timer.

| pending | ns/step median | p10 | p90 | p50 | p99 |
|---|---|---|---|---|---|
| 1000 | 42.1 | 41.8 | 42.4 | 42 | 83 |
| 10000 | 62.6 | 61.6 | 63.5 | 42 | 125 |
| 100000 | 89.7 | 89.3 | 90.3 | 83 | 167 |
| 1000000 | 191.6 | 191.5 | 192.3 | 208 | 417 |

## B3: tape (xenc/1 frames, CRC32C, BLAKE3, page-cache writes without fsync)

ns per input including its outputs, median [p10, p90] over 5 rounds; 5000000 inputs per round; files in the system temp dir.

| mode | ns/input median | p10 | p90 | input bytes/input | output bytes/input |
|---|---|---|---|---|---|
| encode+crc | 52.7 | 51.9 | 52.7 | 65.3 | 95.7 |
| encode+crc+blake3 per input | 229.4 | 228.1 | 230.2 | 65.3 | 95.7 |
| encode+crc+blake3 per 64 KiB | 146.3 | 145.6 | 146.9 | 65.3 | 95.7 |
| write inputs+outputs, page cache, no fsync (64 KiB chunks) | 160.1 | 158.5 | 168.3 | 65.3 | 95.7 |
| write inputs, hash outputs, page cache, no fsync (64 KiB chunks) | 151.7 | 149.0 | 153.6 | 65.3 | 95.7 |

Hashes, equal in every hashing mode and every round (checked by the runner):

- input tape BLAKE3: `11cd76e5ad16cd4ce45ffc3e5b261331096804e015ae7a7e48ba6c40ca634a73`
- output tape BLAKE3: `8dd97a80615e22b7ca92823bbfe8c512c55ed5a2cdae2715266132503912bb94`
- written files read back and matched: write inputs+outputs, page cache, no fsync (64 KiB chunks); write inputs, hash outputs, page cache, no fsync (64 KiB chunks)

wall seconds: 358
after: 22:41  up 2 days,  9:20, 2 users, load averages: 3.20 3.91 4.96
 %CPU COMM
106.8 /usr/libexec/audiomxd
 38.5 /usr/libexec/configd
  9.4 /System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer
  6.2 /usr/libexec/logd
```
