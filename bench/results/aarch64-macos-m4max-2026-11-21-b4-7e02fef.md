# B4 raw output: aarch64 macOS, Apple M4 Max (m4-host), 2026-11-21, 7e02fef

Full B4 on the merged XM6-15 code (XM6-16; ADR 0018, section "Measurement (XM6-16)"). `bench/b4-reference.sh` with `ONLY=full`, unpinned, under `<work>/xm6-16`, a clone at `7e02fef0b722e7edf07cdfe574a96035f084ae5a` (main after !191), the same commit as the `linux-ref` run. Toolchain 1.99.1, AC power. The run started at 05:14:32Z after 10 straight minutes with the 1 minute load below 6, no CI job (`Runner.Worker` or a process under the runner's `builds` directory) and no other xynthex build session; the `-- sample` lines are the script's per-minute load and the four busiest processes.

## Rounds and host load

Round windows from the block start (05:14:32Z) and each round's wall time (warm-up included). A minute counts as busy when a process other than `b4` and the standing system daemons (`audiomxd` about 0.75 of a CPU, `configd` about 0.4, `logd`, as recorded in ADR 0007) is above 1 % of a CPU.

| Round | Window (UTC) | Minutes with other jobs | Load, mean / max | N |
|---|---|---|---|---|
| 0 | 05:14 to 05:36 | 7 of 22 | 6.82 / 20.22 | 2.879 |
| 1 | 05:36 to 05:58 | 0 of 22 | 2.97 / 3.21 | 2.881 |
| 2 | 05:58 to 06:21 | 0 of 22 | 2.87 / 3.19 | 2.882 |
| 3 | 06:21 to 06:43 | 0 of 22 | 2.82 / 3.36 | 2.883 |
| 4 | 06:43 to 07:05 | 0 of 22 | 2.93 / 3.35 | 2.882 |

The busy minutes of round 0 (05:17Z to 05:23Z, 1 minute load 13.5 to 20.22 from 05:18Z to 05:23Z, 7.39 at 05:24Z) are Spotlight indexing (`mds`, `mds_stores`, `mdworker_shared`, `mdsync`, up to 1.5 CPUs); no CI job and no build ran, and `b4` held 99 to 100 % of a CPU throughout. Rounds 1 to 4 are quiet. Round 0 (2.879) is 0.003 below the median of the other four (2.882), more than their own spread (2.881 to 2.883, 0.002): the disturbed round is slightly slow, and the median of 5 (2.882) equals that of the quiet four.

## Full B4 with the per-minute log

```
commit: 7e02fef0b722e7edf07cdfe574a96035f084ae5a
date: 2026-11-21T05:14:32Z
Darwin m4-host 27.2.0 Darwin Kernel Version 27.2.0: Wed Oct 14 23:44:56 PDT 2026; root:xnu-13432.41.4~25/RELEASE_ARM64_T6041 arm64
ProductName:		macOS
ProductVersion:		27.2
BuildVersion:		26B123
Apple M4 Max
16
12
4
68719476736
Now drawing from 'AC Power'
pin: none
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: aarch64-apple-darwin
release: 1.99.1
LLVM version: 23.1.1
    Finished `release` profile [optimized] target(s) in 0.05s
== b4-full 2026-11-21T05:14:32Z load: { 2.12 2.42 3.28 }
 %CPU COMM
 75.6 audiomxd
 42.5 configd
  3.3 logd
  1.9 com.apple.Virtualization.VirtualMachine
  1.5 sh
-- sample 2026-11-21T05:15:32Z load: { 3.00 2.63 3.29 } |  99.0 b4; 77.0 audiomxd; 41.5 configd; 2.9 logd
-- sample 2026-11-21T05:16:32Z load: { 2.93 2.67 3.26 } |  99.0 b4; 74.6 audiomxd; 44.1 configd; 3.0 logd
-- sample 2026-11-21T05:17:32Z load: { 3.41 2.82 3.27 } |  99.0 b4; 76.7 mds_stores; 70.6 audiomxd; 55.0 mdsync
-- sample 2026-11-21T05:18:32Z load: { 14.88 5.88 4.36 } |  99.0 b4; 66.8 audiomxd; 55.0 configd; 35.9 mds
-- sample 2026-11-21T05:19:32Z load: { 13.50 7.03 4.89 } |  99.0 b4; 66.7 audiomxd; 56.1 configd; 37.8 mdworker_shared
-- sample 2026-11-21T05:20:32Z load: { 20.22 10.22 6.24 } | 152.8 mds_stores; 99.1 b4; 67.2 audiomxd; 54.4 mds
-- sample 2026-11-21T05:21:32Z load: { 14.59 10.62 6.66 } |  99.0 b4; 90.6 mds; 64.2 audiomxd; 53.7 configd
-- sample 2026-11-21T05:22:32Z load: { 16.55 11.84 7.39 } | 100.0 b4; 64.6 audiomxd; 53.7 configd; 51.2 mds_stores
-- sample 2026-11-21T05:23:32Z load: { 14.65 12.56 7.98 } |  99.1 b4; 97.7 mds_stores; 72.4 audiomxd; 46.0 configd
-- sample 2026-11-21T05:24:32Z load: { 7.39 10.84 7.65 } | 100.0 b4; 77.5 audiomxd; 41.0 configd; 3.0 logd
-- sample 2026-11-21T05:25:32Z load: { 4.61 9.41 7.33 } | 100.0 b4; 76.5 audiomxd; 42.0 configd; 2.9 logd
-- sample 2026-11-21T05:26:32Z load: { 3.78 8.28 7.05 } |  99.0 b4; 76.2 audiomxd; 42.1 configd; 2.9 logd
-- sample 2026-11-21T05:27:33Z load: { 3.13 7.27 6.75 } | 100.0 b4; 77.1 audiomxd; 41.1 configd; 2.9 logd
-- sample 2026-11-21T05:28:33Z load: { 2.97 6.47 6.49 } |  99.0 b4; 76.6 audiomxd; 41.7 configd; 3.0 logd
-- sample 2026-11-21T05:29:33Z load: { 3.21 5.91 6.27 } | 100.0 b4; 72.6 audiomxd; 46.4 configd; 2.8 logd
-- sample 2026-11-21T05:30:33Z load: { 3.40 5.46 6.08 } | 100.0 b4; 74.7 audiomxd; 44.0 configd; 2.9 logd
-- sample 2026-11-21T05:31:33Z load: { 3.00 4.96 5.85 } | 100.0 b4; 74.7 audiomxd; 44.1 configd; 3.0 logd
-- sample 2026-11-21T05:32:33Z load: { 3.10 4.63 5.66 } |  99.0 b4; 74.5 audiomxd; 44.2 configd; 2.9 logd
-- sample 2026-11-21T05:33:33Z load: { 2.96 4.30 5.47 } | 100.0 b4; 75.6 audiomxd; 43.0 configd; 3.0 logd
-- sample 2026-11-21T05:34:33Z load: { 2.74 3.99 5.27 } | 100.0 b4; 75.7 audiomxd; 42.9 configd; 2.9 logd
-- sample 2026-11-21T05:35:33Z load: { 3.11 3.84 5.12 } | 100.0 b4; 76.0 audiomxd; 42.4 configd; 3.0 logd
-- sample 2026-11-21T05:36:33Z load: { 2.89 3.63 4.95 } | 100.0 b4; 76.0 audiomxd; 42.2 configd; 2.9 logd
-- sample 2026-11-21T05:37:33Z load: { 2.97 3.51 4.82 } | 100.0 b4; 76.6 audiomxd; 41.6 configd; 2.9 logd
-- sample 2026-11-21T05:38:33Z load: { 3.00 3.43 4.70 } | 100.0 b4; 75.8 audiomxd; 42.3 configd; 3.0 logd
-- sample 2026-11-21T05:39:33Z load: { 2.96 3.33 4.57 } | 100.0 b4; 76.2 audiomxd; 41.8 configd; 2.9 logd
-- sample 2026-11-21T05:40:33Z load: { 2.87 3.24 4.45 } |  99.0 b4; 76.6 audiomxd; 41.4 configd; 3.0 logd
-- sample 2026-11-21T05:41:33Z load: { 2.80 3.17 4.34 } |  99.4 b4; 76.0 audiomxd; 41.9 configd; 3.0 logd
-- sample 2026-11-21T05:42:33Z load: { 2.89 3.14 4.25 } | 100.0 b4; 76.4 audiomxd; 41.5 configd; 3.0 logd
-- sample 2026-11-21T05:43:33Z load: { 2.95 3.11 4.16 } |  99.0 b4; 76.8 audiomxd; 41.1 configd; 2.9 logd
-- sample 2026-11-21T05:44:33Z load: { 2.96 3.10 4.08 } | 100.0 b4; 77.5 audiomxd; 40.8 configd; 2.9 logd
-- sample 2026-11-21T05:45:33Z load: { 3.15 3.13 4.03 } |  99.0 b4; 73.9 audiomxd; 45.3 configd; 2.8 logd
-- sample 2026-11-21T05:46:33Z load: { 3.07 3.11 3.96 } |  99.0 b4; 77.5 audiomxd; 40.8 configd; 3.0 logd
-- sample 2026-11-21T05:47:33Z load: { 3.04 3.09 3.89 } |  99.0 b4; 77.6 audiomxd; 40.9 configd; 2.9 logd
-- sample 2026-11-21T05:48:33Z load: { 3.21 3.12 3.84 } |  99.0 b4; 77.6 audiomxd; 40.6 configd; 3.0 logd
-- sample 2026-11-21T05:49:33Z load: { 3.08 3.09 3.78 } |  99.0 b4; 77.5 audiomxd; 40.7 configd; 3.0 logd
-- sample 2026-11-21T05:50:33Z load: { 2.83 3.01 3.71 } |  97.9 b4; 77.6 audiomxd; 40.7 configd; 3.0 logd
-- sample 2026-11-21T05:51:33Z load: { 2.73 2.95 3.63 } |  99.0 b4; 76.7 audiomxd; 41.9 configd; 2.9 logd
-- sample 2026-11-21T05:52:33Z load: { 3.02 3.00 3.60 } |  99.0 b4; 76.5 audiomxd; 42.2 configd; 2.9 logd
-- sample 2026-11-21T05:53:33Z load: { 3.06 3.00 3.56 } |  99.0 b4; 76.6 audiomxd; 41.9 configd; 3.0 logd
-- sample 2026-11-21T05:54:33Z load: { 3.21 3.04 3.54 } |  99.0 b4; 77.4 audiomxd; 40.9 configd; 3.0 logd
-- sample 2026-11-21T05:55:33Z load: { 2.71 2.94 3.46 } | 100.0 b4; 76.6 audiomxd; 41.9 configd; 2.9 logd
-- sample 2026-11-21T05:56:33Z load: { 2.90 2.95 3.43 } |  99.0 b4; 76.7 audiomxd; 41.8 configd; 2.9 logd
-- sample 2026-11-21T05:57:33Z load: { 2.92 2.94 3.39 } |  99.0 b4; 76.4 audiomxd; 42.1 configd; 3.0 logd
-- sample 2026-11-21T05:58:33Z load: { 2.96 2.95 3.36 } |  99.0 b4; 76.8 audiomxd; 41.9 configd; 3.0 logd
-- sample 2026-11-21T05:59:33Z load: { 3.02 2.96 3.33 } |  97.9 b4; 75.5 audiomxd; 43.4 configd; 2.9 logd
-- sample 2026-11-21T06:00:33Z load: { 2.71 2.87 3.27 } | 100.0 b4; 76.7 audiomxd; 41.9 configd; 3.0 logd
-- sample 2026-11-21T06:01:33Z load: { 2.84 2.89 3.25 } |  99.0 b4; 75.8 audiomxd; 43.0 configd; 3.0 logd
-- sample 2026-11-21T06:02:33Z load: { 3.02 2.92 3.24 } |  99.0 b4; 76.3 audiomxd; 42.3 configd; 2.9 logd
-- sample 2026-11-21T06:03:33Z load: { 2.51 2.80 3.17 } |  99.0 b4; 75.8 audiomxd; 43.0 configd; 3.0 logd
-- sample 2026-11-21T06:04:33Z load: { 2.90 2.85 3.16 } |  99.0 b4; 75.5 audiomxd; 43.3 configd; 3.0 logd
-- sample 2026-11-21T06:05:33Z load: { 2.79 2.83 3.13 } | 100.0 b4; 76.1 audiomxd; 42.6 configd; 3.0 logd
-- sample 2026-11-21T06:06:33Z load: { 3.19 2.92 3.14 } |  99.0 b4; 77.5 audiomxd; 41.1 configd; 3.0 logd
-- sample 2026-11-21T06:07:33Z load: { 3.00 2.90 3.12 } |  99.0 b4; 77.0 audiomxd; 41.7 configd; 3.0 logd
-- sample 2026-11-21T06:08:33Z load: { 2.96 2.92 3.11 } |  99.0 b4; 75.2 audiomxd; 43.7 configd; 2.9 logd
-- sample 2026-11-21T06:09:33Z load: { 2.82 2.90 3.09 } |  99.0 b4; 76.8 audiomxd; 41.6 configd; 3.0 logd
-- sample 2026-11-21T06:10:33Z load: { 2.76 2.87 3.06 } | 100.0 b4; 77.1 audiomxd; 41.2 configd; 3.0 logd
-- sample 2026-11-21T06:11:33Z load: { 2.71 2.83 3.03 } | 100.0 b4; 77.5 audiomxd; 40.9 configd; 3.0 logd
-- sample 2026-11-21T06:12:33Z load: { 2.85 2.84 3.02 } |  99.0 b4; 75.3 audiomxd; 43.8 configd; 3.0 logd
-- sample 2026-11-21T06:13:33Z load: { 2.77 2.80 2.99 } | 100.0 b4; 74.8 audiomxd; 44.1 configd; 2.9 logd
-- sample 2026-11-21T06:14:33Z load: { 2.92 2.84 2.99 } |  99.0 b4; 75.0 audiomxd; 44.1 configd; 2.9 logd
-- sample 2026-11-21T06:15:34Z load: { 2.99 2.88 3.00 } | 100.0 b4; 77.2 audiomxd; 41.2 configd; 3.0 logd
-- sample 2026-11-21T06:16:34Z load: { 3.08 2.92 3.00 } | 100.0 b4; 75.0 audiomxd; 44.0 configd; 3.0 logd
-- sample 2026-11-21T06:17:34Z load: { 2.87 2.89 2.98 } |  99.0 b4; 74.9 audiomxd; 44.0 configd; 3.0 logd
-- sample 2026-11-21T06:18:34Z load: { 2.88 2.89 2.98 } |  99.0 b4; 77.2 audiomxd; 41.5 configd; 3.0 logd
-- sample 2026-11-21T06:19:34Z load: { 2.75 2.86 2.96 } |  99.0 b4; 76.1 audiomxd; 42.7 configd; 3.0 logd
-- sample 2026-11-21T06:20:34Z load: { 2.88 2.88 2.96 } | 100.0 b4; 75.8 audiomxd; 42.9 configd; 2.9 logd
-- sample 2026-11-21T06:21:34Z load: { 2.68 2.83 2.94 } | 100.0 b4; 73.4 audiomxd; 45.7 configd; 2.9 logd
-- sample 2026-11-21T06:22:34Z load: { 2.77 2.82 2.92 } |  99.0 b4; 75.0 audiomxd; 43.7 configd; 2.9 logd
-- sample 2026-11-21T06:23:34Z load: { 2.55 2.75 2.89 } |  99.0 b4; 76.0 audiomxd; 42.9 configd; 3.0 logd
-- sample 2026-11-21T06:24:34Z load: { 2.85 2.77 2.88 } |  99.0 b4; 75.7 audiomxd; 43.2 configd; 3.0 logd
-- sample 2026-11-21T06:25:34Z load: { 2.56 2.69 2.84 } | 100.0 b4; 75.9 audiomxd; 42.6 configd; 3.0 logd
-- sample 2026-11-21T06:26:34Z load: { 2.89 2.76 2.85 } | 100.0 b4; 75.4 audiomxd; 43.5 configd; 3.0 logd
-- sample 2026-11-21T06:27:34Z load: { 2.65 2.72 2.83 } | 100.0 b4; 75.6 audiomxd; 43.2 configd; 3.0 logd
-- sample 2026-11-21T06:28:34Z load: { 2.78 2.74 2.83 } | 100.0 b4; 75.2 audiomxd; 43.8 configd; 3.0 logd
-- sample 2026-11-21T06:29:34Z load: { 3.03 2.81 2.85 } | 100.0 b4; 76.7 audiomxd; 41.8 configd; 3.0 logd
-- sample 2026-11-21T06:30:34Z load: { 3.36 2.92 2.88 } | 100.0 b4; 76.0 audiomxd; 42.9 configd; 3.0 logd
-- sample 2026-11-21T06:31:34Z load: { 2.99 2.89 2.87 } | 100.0 b4; 75.0 audiomxd; 43.9 configd; 2.9 logd
-- sample 2026-11-21T06:32:34Z load: { 2.94 2.88 2.86 } |  99.1 b4; 77.8 audiomxd; 40.4 configd; 3.0 logd
-- sample 2026-11-21T06:33:34Z load: { 2.80 2.84 2.85 } |  99.0 b4; 74.8 audiomxd; 44.2 configd; 2.9 logd
-- sample 2026-11-21T06:34:34Z load: { 2.57 2.77 2.82 } | 100.0 b4; 75.3 audiomxd; 43.5 configd; 3.0 logd
-- sample 2026-11-21T06:35:34Z load: { 2.85 2.81 2.83 } | 100.0 b4; 75.8 audiomxd; 43.0 configd; 2.9 logd
-- sample 2026-11-21T06:36:34Z load: { 2.81 2.82 2.83 } |  96.0 b4; 74.1 audiomxd; 45.3 configd; 2.9 logd
-- sample 2026-11-21T06:37:34Z load: { 2.70 2.77 2.81 } |  98.3 b4; 76.8 audiomxd; 41.8 configd; 3.0 logd
-- sample 2026-11-21T06:38:34Z load: { 3.17 2.88 2.85 } |  99.0 b4; 73.5 audiomxd; 45.8 configd; 3.0 logd
-- sample 2026-11-21T06:39:34Z load: { 2.50 2.75 2.80 } |  99.0 b4; 74.9 audiomxd; 44.3 configd; 3.0 logd
-- sample 2026-11-21T06:40:34Z load: { 2.85 2.80 2.81 } | 100.0 b4; 77.2 audiomxd; 41.2 configd; 3.0 logd
-- sample 2026-11-21T06:41:34Z load: { 2.88 2.82 2.82 } | 100.0 b4; 74.1 audiomxd; 45.3 configd; 2.9 logd
-- sample 2026-11-21T06:42:34Z load: { 2.95 2.83 2.82 } |  99.0 b4; 74.4 audiomxd; 44.7 configd; 2.9 logd
-- sample 2026-11-21T06:43:34Z load: { 3.17 2.92 2.85 } | 100.0 b4; 76.1 audiomxd; 42.5 configd; 3.0 logd
-- sample 2026-11-21T06:44:34Z load: { 2.90 2.88 2.84 } |  99.0 b4; 74.2 audiomxd; 45.2 configd; 3.0 logd
-- sample 2026-11-21T06:45:34Z load: { 2.99 2.90 2.85 } |  99.0 b4; 74.9 audiomxd; 44.1 configd; 2.9 logd
-- sample 2026-11-21T06:46:34Z load: { 2.96 2.92 2.85 } | 100.0 b4; 74.1 audiomxd; 45.3 configd; 2.9 logd
-- sample 2026-11-21T06:47:34Z load: { 2.93 2.91 2.85 } | 100.0 b4; 75.0 audiomxd; 44.1 configd; 2.9 logd
-- sample 2026-11-21T06:48:34Z load: { 2.98 2.93 2.86 } |  99.0 b4; 74.5 audiomxd; 44.7 configd; 2.9 logd
-- sample 2026-11-21T06:49:34Z load: { 2.86 2.89 2.85 } |  99.0 b4; 76.7 audiomxd; 41.8 configd; 3.0 logd
-- sample 2026-11-21T06:50:34Z load: { 2.84 2.89 2.85 } |  99.0 b4; 76.3 audiomxd; 42.3 configd; 3.0 logd
-- sample 2026-11-21T06:51:34Z load: { 3.35 3.03 2.90 } | 100.0 b4; 76.2 audiomxd; 42.4 configd; 3.0 logd
-- sample 2026-11-21T06:52:34Z load: { 2.79 2.94 2.88 } | 100.0 b4; 74.8 audiomxd; 44.2 configd; 2.9 logd
-- sample 2026-11-21T06:53:34Z load: { 2.90 2.95 2.88 } | 100.0 b4; 77.8 audiomxd; 40.3 configd; 3.0 logd
-- sample 2026-11-21T06:54:34Z load: { 2.78 2.90 2.86 } | 100.0 b4; 76.5 audiomxd; 42.2 configd; 3.0 logd
-- sample 2026-11-21T06:55:34Z load: { 3.14 2.96 2.89 } | 100.0 b4; 74.3 audiomxd; 44.9 configd; 3.0 logd
-- sample 2026-11-21T06:56:34Z load: { 2.84 2.89 2.86 } |  99.0 b4; 75.5 audiomxd; 43.6 configd; 2.9 logd
-- sample 2026-11-21T06:57:34Z load: { 2.73 2.86 2.85 } |  99.0 b4; 74.1 audiomxd; 45.1 configd; 2.9 logd
-- sample 2026-11-21T06:58:34Z load: { 2.67 2.81 2.83 } |  98.8 b4; 74.8 audiomxd; 44.1 configd; 3.0 logd
-- sample 2026-11-21T06:59:34Z load: { 2.86 2.84 2.84 } | 100.0 b4; 75.8 audiomxd; 43.0 configd; 3.0 logd
-- sample 2026-11-21T07:00:34Z load: { 3.01 2.90 2.86 } |  99.0 b4; 77.3 audiomxd; 41.2 configd; 3.0 logd
-- sample 2026-11-21T07:01:34Z load: { 2.81 2.85 2.84 } |  99.1 b4; 77.3 audiomxd; 41.1 configd; 3.0 logd
-- sample 2026-11-21T07:02:34Z load: { 3.11 2.94 2.87 } | 100.0 b4; 75.2 audiomxd; 43.6 configd; 2.9 logd
-- sample 2026-11-21T07:03:35Z load: { 3.08 2.95 2.87 } | 100.0 b4; 73.6 audiomxd; 45.6 configd; 2.9 logd
-- sample 2026-11-21T07:04:35Z load: { 2.79 2.89 2.86 } |  99.0 b4; 75.3 audiomxd; 43.6 configd; 3.0 logd
B4 round 0 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 0 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 0 sim 3600 s wall 1330.2 s (measured 1250.2 s) N 2.879 inputs/s 3515 outputs/s 13353 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523, by_operator: false })
B4 round 1 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 1 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 1 sim 3600 s wall 1330.6 s (measured 1249.4 s) N 2.881 inputs/s 3517 outputs/s 13362 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523, by_operator: false })
B4 round 2 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 2 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 2 sim 3600 s wall 1330.4 s (measured 1249.2 s) N 2.882 inputs/s 3518 outputs/s 13364 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523, by_operator: false })
B4 round 3 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 3 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 3 sim 3600 s wall 1329.9 s (measured 1248.8 s) N 2.883 inputs/s 3519 outputs/s 13369 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523, by_operator: false })
B4 round 4 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 4 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 4 sim 3600 s wall 1330.3 s (measured 1249.1 s) N 2.882 inputs/s 3518 outputs/s 13365 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523, by_operator: false })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(300000000000), measured: SimDuration(3600000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false, calendar: Calendar { day: SimDuration(86400000000000), anchor_instant: SimTime(0), anchor_day: 0, expiry_time_of_day: SimDuration(28800000000000), min_listing_lead: SimDuration(3600000000000) }, window: SimDuration(1800000000000), funding: SimDuration(28800000000000), premium_interval: SimDuration(60000000000), strikes: StrikeParams { s0: 1000, count: 40, spacing_bps: [100, 250, 500], spacing_days: [7, 35], refresh_interval: Some(SimDuration(86400000000000)) }, margin_rule: M2, liquidation: None, fund: None, fundamental: GbmJumpParams { s0: 1000, mu: 0, sigma: 0.8, jump_rate: 50, jump_mean: 0, jump_std: 0.01 }, levered: None, noise_focus: None, external: [], external_feeds: [], library: None, feedback: Exogenous }
B4 rounds 5 N median 2.882 p10 2.879 p90 2.882
           245399552  maximum resident set size
bench/b4-reference.sh: line 67: 79030 Terminated: 15          sleep "$SAMPLE_SECONDS"
== end b4-full 2026-11-21T07:05:24Z load: { 2.79 2.89 2.86 }
DONE 2026-11-21T07:05:24Z load: { 2.79 2.89 2.86 }
EXIT=0
```
