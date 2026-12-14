# B4 raw output: x86_64 Linux, Intel Core i7-12650H (linux-ref), 2026-11-11

XM3-19. `bench/b4-reference.sh` under `<work>/xynthex` on bare metal, a `git archive` of `8978ed4` (the `commit:` line below is the local snapshot of it), pinned with `taskset -c 2` (a P core). The host was not idle during full B4 rounds 0 to 2: see the interference log below and `docs/adr/0007-performance-target.md`. The line `l: not found` after the full B4 comes from the script being replaced on disk while it ran; nothing ran after it.

## Sweeps and full B4

```
source commit: 8978ed4c50c72d537a2fda72d9e3ff3aadd98b31
commit: 56ab58cf7274f3db3b750516d969086dbcdd0fb9
date: 2026-11-11T12:31:25Z
Linux linux-ref 7.0.0-43-generic #43-Ubuntu SMP PREEMPT_DYNAMIC Fri Oct 23 13:25:25 UTC 2026 x86_64 GNU/Linux
CPU(s):                                  16
Model name:                              12th Gen Intel(R) Core(TM) i7-12650H
Thread(s) per core:                      2
Core(s) per socket:                      10
Socket(s):                               1
CPU(s) scaling MHz:                      21%
CPU max MHz:                             4700.0000
CPU min MHz:                             400.0000
               total        used        free      shared  buff/cache   available
Mem:              30           1          26           0           3          29
governor: performance
pstate driver: intel_pstate
pin: taskset -c 2
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: x86_64-unknown-linux-gnu
release: 1.99.1
LLVM version: 23.1.1
    Updating crates.io index
    Finished `release` profile [optimized] target(s) in 34.61s
== short-base 2026-11-11T12:32:00Z load: 6.59 1.80 0.66 1/316 50873
%CPU COMMAND
 1.1 Runner.Listener
 0.0 Runner.Listener
 0.0 systemd
 0.0 rcu_preempt
 0.0 MainThread
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4460 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4462 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4462 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4462 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4462 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.967 p10 0.967 p90 0.967
== end short-base 2026-11-11T12:37:10Z load: 1.30 1.43 0.84 2/316 54322
== refresh-100ms 2026-11-11T12:37:10Z load: 1.30 1.43 0.84 1/316 54325
%CPU COMMAND
15.0 Runner.Listener
 0.3 MainThread
 0.0 Runner.Listener
 0.0 systemd
 0.0 rcu_preempt
B4 round 0 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 0 sim 60 s wall 560.9 s (measured 560.9 s) N 0.107 inputs/s 1378 outputs/s 1758 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib Some(48.0) end Some(Stopped { seq: 772717 })
B4 round 1 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 1 sim 60 s wall 646.5 s (measured 646.5 s) N 0.093 inputs/s 1195 outputs/s 1526 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib Some(48.0) end Some(Stopped { seq: 772717 })
B4 round 2 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 2 sim 60 s wall 583.0 s (measured 583.0 s) N 0.103 inputs/s 1325 outputs/s 1692 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib Some(48.0) end Some(Stopped { seq: 772717 })
B4 round 3 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 3 sim 60 s wall 542.2 s (measured 542.2 s) N 0.111 inputs/s 1425 outputs/s 1819 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib Some(48.0) end Some(Stopped { seq: 772717 })
B4 round 4 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 4 sim 60 s wall 538.8 s (measured 538.8 s) N 0.111 inputs/s 1434 outputs/s 1830 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib Some(48.0) end Some(Stopped { seq: 772717 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(100000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.107 p10 0.093 p90 0.111
== end refresh-100ms 2026-11-11T13:25:02Z load: 1.01 1.11 1.52 1/305 112193
== refresh-1s 2026-11-11T13:25:02Z load: 1.01 1.11 1.52 1/304 112196
%CPU COMMAND
 0.1 Runner.Listener
 0.0 rcu_preempt
 0.0 systemd
 0.0 kworker/2:1-events
 0.0 kworker/2:0-events
B4 round 0 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 0 sim 60 s wall 68.0 s (measured 68.0 s) N 0.883 inputs/s 1199 outputs/s 4200 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib Some(50.0) end Some(Stopped { seq: 81517 })
B4 round 1 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 1 sim 60 s wall 68.0 s (measured 68.0 s) N 0.883 inputs/s 1200 outputs/s 4201 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib Some(50.0) end Some(Stopped { seq: 81517 })
B4 round 2 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 2 sim 60 s wall 68.0 s (measured 68.0 s) N 0.882 inputs/s 1198 outputs/s 4197 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib Some(50.0) end Some(Stopped { seq: 81517 })
B4 round 3 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 3 sim 60 s wall 68.0 s (measured 68.0 s) N 0.882 inputs/s 1198 outputs/s 4196 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib Some(50.0) end Some(Stopped { seq: 81517 })
B4 round 4 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 4 sim 60 s wall 68.0 s (measured 68.0 s) N 0.882 inputs/s 1198 outputs/s 4196 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib Some(50.0) end Some(Stopped { seq: 81517 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.882 p10 0.882 p90 0.883
== end refresh-1s 2026-11-11T13:30:42Z load: 1.19 1.17 1.41 1/304 115167
== refresh-5s 2026-11-11T13:30:42Z load: 1.19 1.17 1.41 1/304 115170
%CPU COMMAND
 0.1 Runner.Listener
 0.0 rcu_preempt
 0.0 systemd
 0.0 kworker/2:1-events
 0.0 kworker/2:0-events
B4 round 0 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 0 sim 60 s wall 24.3 s (measured 24.3 s) N 2.467 inputs/s 955 outputs/s 5109 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib Some(42.0) end Some(Stopped { seq: 23221 })
B4 round 1 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 1 sim 60 s wall 24.2 s (measured 24.2 s) N 2.479 inputs/s 959 outputs/s 5133 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib Some(43.0) end Some(Stopped { seq: 23221 })
B4 round 2 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 2 sim 60 s wall 24.2 s (measured 24.2 s) N 2.480 inputs/s 960 outputs/s 5135 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib Some(43.0) end Some(Stopped { seq: 23221 })
B4 round 3 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 3 sim 60 s wall 24.3 s (measured 24.3 s) N 2.464 inputs/s 954 outputs/s 5103 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib Some(43.0) end Some(Stopped { seq: 23221 })
B4 round 4 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 4 sim 60 s wall 24.2 s (measured 24.2 s) N 2.480 inputs/s 960 outputs/s 5135 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib Some(43.0) end Some(Stopped { seq: 23221 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(5000000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 2.479 p10 2.464 p90 2.480
== end refresh-5s 2026-11-11T13:32:43Z load: 1.18 1.16 1.37 1/305 116239
== omm-2 2026-11-11T13:32:43Z load: 1.18 1.16 1.37 1/305 116242
%CPU COMMAND
 0.1 Runner.Listener
 0.0 rcu_preempt
 0.0 systemd
 0.0 kworker/2:1-events
 0.0 kworker/2:0-events
B4 round 0 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 0 sim 60 s wall 117.5 s (measured 117.5 s) N 0.511 inputs/s 1200 outputs/s 4225 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib Some(63.0) end Some(Stopped { seq: 140941 })
B4 round 1 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 1 sim 60 s wall 117.9 s (measured 117.9 s) N 0.509 inputs/s 1196 outputs/s 4211 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib Some(64.0) end Some(Stopped { seq: 140941 })
B4 round 2 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 2 sim 60 s wall 117.9 s (measured 117.9 s) N 0.509 inputs/s 1195 outputs/s 4208 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib Some(65.0) end Some(Stopped { seq: 140941 })
B4 round 3 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 3 sim 60 s wall 118.0 s (measured 118.0 s) N 0.508 inputs/s 1194 outputs/s 4205 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib Some(64.0) end Some(Stopped { seq: 140941 })
B4 round 4 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 4 sim 60 s wall 118.4 s (measured 118.4 s) N 0.507 inputs/s 1190 outputs/s 4192 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib Some(64.0) end Some(Stopped { seq: 140941 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 2, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.509 p10 0.507 p90 0.509
== end omm-2 2026-11-11T13:42:33Z load: 1.16 1.13 1.23 1/302 122265
== omm-4 2026-11-11T13:42:33Z load: 1.16 1.13 1.23 2/302 122268
%CPU COMMAND
 0.1 Runner.Listener
 0.0 rcu_preempt
 0.0 systemd
 0.0 kworker/2:1-events
 0.0 kworker/2:0-events
B4 round 0 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 0 sim 60 s wall 253.5 s (measured 253.5 s) N 0.237 inputs/s 1093 outputs/s 3668 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib Some(73.0) end Some(Stopped { seq: 277071 })
B4 round 1 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 1 sim 60 s wall 284.7 s (measured 284.7 s) N 0.211 inputs/s 973 outputs/s 3265 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib Some(74.0) end Some(Stopped { seq: 277071 })
B4 round 2 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 2 sim 60 s wall 275.6 s (measured 275.6 s) N 0.218 inputs/s 1006 outputs/s 3374 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib Some(74.0) end Some(Stopped { seq: 277071 })
B4 round 3 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 3 sim 60 s wall 240.5 s (measured 240.5 s) N 0.249 inputs/s 1152 outputs/s 3866 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib Some(74.0) end Some(Stopped { seq: 277071 })
B4 round 4 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 4 sim 60 s wall 237.2 s (measured 237.2 s) N 0.253 inputs/s 1168 outputs/s 3920 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib Some(74.0) end Some(Stopped { seq: 277071 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 4, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.237 p10 0.211 p90 0.249
== end omm-4 2026-11-11T14:04:04Z load: 1.00 1.48 1.87 2/307 152179
== ladder-3 2026-11-11T14:04:04Z load: 1.00 1.48 1.87 1/307 152182
%CPU COMMAND
 0.0 Runner.Listener
 0.0 rcu_preempt
 0.0 kworker/2:1-events
 0.0 systemd
 0.0 kworker/2:0-events
B4 round 0 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 0 sim 60 s wall 279.7 s (measured 279.7 s) N 0.215 inputs/s 754 outputs/s 2588 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib Some(79.0) end Some(Stopped { seq: 210765 })
B4 round 1 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 1 sim 60 s wall 280.5 s (measured 280.5 s) N 0.214 inputs/s 751 outputs/s 2580 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib Some(79.0) end Some(Stopped { seq: 210765 })
B4 round 2 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 2 sim 60 s wall 280.4 s (measured 280.4 s) N 0.214 inputs/s 752 outputs/s 2582 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib Some(79.0) end Some(Stopped { seq: 210765 })
B4 round 3 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 3 sim 60 s wall 280.6 s (measured 280.6 s) N 0.214 inputs/s 751 outputs/s 2580 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib Some(79.0) end Some(Stopped { seq: 210765 })
B4 round 4 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 4 sim 60 s wall 330.3 s (measured 330.3 s) N 0.182 inputs/s 638 outputs/s 2191 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib Some(79.0) end Some(Stopped { seq: 210765 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 3, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.214 p10 0.182 p90 0.214
== end ladder-3 2026-11-11T14:28:16Z load: 1.97 2.27 1.79 1/306 172990
== b4-full 2026-11-11T14:28:16Z load: 1.97 2.27 1.79 1/306 172993
%CPU COMMAND
 0.0 Runner.Listener
 0.0 rcu_preempt
 0.0 kworker/2:1-events
 0.0 systemd
 0.0 kworker/2:0-events
B4 round 0 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 0 sim 3600 s wall 6104.1 s (measured 5752.5 s) N 0.626 inputs/s 764 outputs/s 2902 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(170.0) end Some(Stopped { seq: 4762523 })
B4 round 1 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 1 sim 3600 s wall 5898.9 s (measured 5417.6 s) N 0.664 inputs/s 811 outputs/s 3082 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(172.0) end Some(Stopped { seq: 4762523 })
B4 round 2 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 2 sim 3600 s wall 5715.0 s (measured 5276.0 s) N 0.682 inputs/s 833 outputs/s 3164 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(172.0) end Some(Stopped { seq: 4762523 })
B4 round 3 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 3 sim 3600 s wall 5105.1 s (measured 4739.8 s) N 0.760 inputs/s 927 outputs/s 3522 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(172.0) end Some(Stopped { seq: 4762523 })
B4 round 4 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 4 sim 3600 s wall 5071.3 s (measured 4737.4 s) N 0.760 inputs/s 928 outputs/s 3524 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(172.0) end Some(Stopped { seq: 4762523 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(300000000000), measured: SimDuration(3600000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.682 p10 0.626 p90 0.760
== end b4-full 2026-11-11T22:13:10Z load: 1.00 1.00 1.00 1/317 847921
DONE 2026-11-11T22:13:10Z load: 1.00 1.00 1.00 1/317 847924
bench/b4-reference.sh: 81: l: not found
```

## Feeds and latency agent sweeps

```
commit: 56ab58cf7274f3db3b750516d969086dbcdd0fb9
date: 2026-11-11T22:13:58Z
Linux linux-ref 7.0.0-43-generic #43-Ubuntu SMP PREEMPT_DYNAMIC Fri Oct 23 13:25:25 UTC 2026 x86_64 GNU/Linux
CPU(s):                                  16
Model name:                              12th Gen Intel(R) Core(TM) i7-12650H
Thread(s) per core:                      2
Core(s) per socket:                      10
Socket(s):                               1
CPU(s) scaling MHz:                      29%
CPU max MHz:                             4700.0000
CPU min MHz:                             400.0000
               total        used        free      shared  buff/cache   available
Mem:              30           1          17           0          12          29
governor: performance
pstate driver: intel_pstate
pin: taskset -c 2
rustc 1.99.1 (58cf8f9c3 2026-10-13)
binary: rustc
commit-hash: 58cf8f9c35b355199727627d07ae34a4e2846d67
commit-date: 2026-10-13
host: x86_64-unknown-linux-gnu
release: 1.99.1
LLVM version: 23.1.1
    Updating crates.io index
    Finished `release` profile [optimized] target(s) in 3.91s
== short-base 2026-11-11T22:14:02Z load: 0.51 0.86 0.95 1/315 848506
%CPU COMMAND
 0.0 rcu_preempt
 0.0 Runner.Listener
 0.0 kworker/2:2-events
 0.0 kworker/2:1-events
 0.0 systemd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 61.7 s (measured 61.7 s) N 0.972 inputs/s 1180 outputs/s 4484 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 61.8 s (measured 61.8 s) N 0.971 inputs/s 1179 outputs/s 4481 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 61.8 s (measured 61.8 s) N 0.971 inputs/s 1178 outputs/s 4477 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 61.9 s (measured 61.9 s) N 0.970 inputs/s 1177 outputs/s 4473 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(51.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 61.9 s (measured 61.9 s) N 0.969 inputs/s 1176 outputs/s 4469 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(51.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.971 p10 0.969 p90 0.971
== end short-base 2026-11-11T22:19:11Z load: 1.00 0.96 0.98 2/310 851641
== feeds-4 2026-11-11T22:19:11Z load: 1.00 0.96 0.98 1/310 851644
%CPU COMMAND
 0.0 rcu_preempt
 0.0 Runner.Listener
 0.0 kworker/2:2-events
 0.0 kworker/2:1-events
 0.0 systemd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4462 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 62.0 s (measured 62.0 s) N 0.967 inputs/s 1174 outputs/s 4461 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(51.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 62.1 s (measured 62.1 s) N 0.966 inputs/s 1173 outputs/s 4458 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(51.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 62.1 s (measured 62.1 s) N 0.967 inputs/s 1174 outputs/s 4460 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(52.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 62.1 s (measured 62.1 s) N 0.967 inputs/s 1174 outputs/s 4460 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(51.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 3, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.967 p10 0.966 p90 0.967
== end feeds-4 2026-11-11T22:24:21Z load: 1.00 1.00 1.00 1/316 854664
== feeds-16 2026-11-11T22:24:21Z load: 1.00 1.00 1.00 1/316 854667
%CPU COMMAND
 0.0 rcu_preempt
 0.0 Runner.Listener
 0.0 kworker/2:2-events
 0.0 kworker/2:1-events
 0.0 systemd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 62.8 s (measured 62.8 s) N 0.956 inputs/s 1160 outputs/s 4409 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(56.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 63.0 s (measured 63.0 s) N 0.953 inputs/s 1157 outputs/s 4395 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(56.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 62.9 s (measured 62.9 s) N 0.953 inputs/s 1157 outputs/s 4398 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(57.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 63.0 s (measured 63.0 s) N 0.952 inputs/s 1156 outputs/s 4392 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(57.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 63.0 s (measured 63.0 s) N 0.953 inputs/s 1157 outputs/s 4396 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(57.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 15, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.953 p10 0.952 p90 0.953
== end feeds-16 2026-11-11T22:29:36Z load: 1.00 1.00 1.00 1/308 857456
== latency-10 2026-11-11T22:29:36Z load: 1.00 1.00 1.00 1/308 857459
%CPU COMMAND
 0.0 rcu_preempt
 0.0 Runner.Listener
 0.0 kworker/2:2-events
 0.0 kworker/2:1-events
 0.0 systemd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 62.6 s (measured 62.6 s) N 0.958 inputs/s 1163 outputs/s 4419 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(54.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 62.7 s (measured 62.7 s) N 0.957 inputs/s 1162 outputs/s 4415 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(54.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 62.8 s (measured 62.8 s) N 0.956 inputs/s 1160 outputs/s 4409 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(54.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 62.7 s (measured 62.7 s) N 0.956 inputs/s 1161 outputs/s 4411 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(55.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 62.7 s (measured 62.7 s) N 0.956 inputs/s 1161 outputs/s 4412 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(55.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 10, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.956 p10 0.956 p90 0.957
== end latency-10 2026-11-11T22:34:50Z load: 1.00 1.00 1.00 1/311 860467
== latency-50 2026-11-11T22:34:50Z load: 1.00 1.00 1.00 2/311 860470
%CPU COMMAND
 0.0 rcu_preempt
 0.0 Runner.Listener
 0.0 kworker/2:2-events
 0.0 kworker/2:1-events
 0.0 systemd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 65.7 s (measured 65.7 s) N 0.913 inputs/s 1109 outputs/s 4214 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(74.0) end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 66.0 s (measured 66.0 s) N 0.910 inputs/s 1104 outputs/s 4196 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(75.0) end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 66.1 s (measured 66.1 s) N 0.908 inputs/s 1103 outputs/s 4190 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(75.0) end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 66.0 s (measured 66.0 s) N 0.910 inputs/s 1104 outputs/s 4196 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(75.0) end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 66.0 s (measured 66.0 s) N 0.909 inputs/s 1103 outputs/s 4191 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(75.0) end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 50, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.910 p10 0.908 p90 0.910
== end latency-50 2026-11-11T22:40:19Z load: 1.44 1.11 1.04 1/314 864069
DONE 2026-11-11T22:40:19Z load: 1.44 1.11 1.04 1/314 864072
```

## Profile: one 1 minute base run, perf record -F 499, self time

```
B4 round 0 sim 60 s wall 62.1 s (measured 62.1 s) N 0.966 inputs/s 1172 outputs/s 4455 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib Some(50.0) end Some(Stopped { seq: 72832 })
    16.05%  [.] <xynthex_core::risk::Gate>::check::<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::step::{closure#1}>>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       -      -            
    10.01%  [.] <xynthex_core::ledger::memo::Memo>::cash::<xynthex_core::ledger::LedgerError, <xynthex_core::ledger::Ledger>::order_cash::{closure#0}>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     -      -            
     9.47%  [.] <xynthex_core::ledger::memo::Memo>::value::<xynthex_core::ledger::LedgerError, <xynthex_core::ledger::Ledger>::value::{closure#0}>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         -      -            
     8.13%  [.] <xynthex_core::ledger::Ledger>::pre_trade::<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::step::{closure#1}>>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               -      -            
     7.67%  [.] <alloc::collections::btree::node::NodeRef<alloc::collections::btree::node::marker::Immut, (xynthex_types::ids::InstrumentId, i64, core::option::Option<rust_decimal::decimal::Decimal>, rust_decimal::decimal::Decimal), (i128, i128), alloc::collections::btree::node::marker::LeafOrInternal>>::search_tree::<(xynthex_types::ids::InstrumentId, i64, core::option::Option<rust_decimal::decimal::Decimal>, rust_decimal::decimal::Decimal)>                                                                                                                                                                                                                                                                                                                                                                                                                             -      -            
     5.90%  [.] <rust_decimal::ops::common::Buf24>::rescale                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                -      -            
     4.87%  [.] <xynthex_core::ledger::memo::Memo>::fee::<xynthex_core::ledger::LedgerError, <xynthex_core::ledger::Ledger>::max_fee::{closure#0}>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         -      -            
     3.21%  [.] rust_decimal::ops::cmp::cmp_impl                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           -      -            
     3.02%  [.] rust_decimal::ops::div::div_remainder_64                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   -      -            
     2.82%  [.] <xynthex_core::ledger::Ledger>::collateral_view::<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::step::{closure#1}>>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         -      -            
     2.77%  [.] <xynthex_core::ledger::Ledger>::margins::<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::step::{closure#1}>>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 -      -            
     2.68%  [.] <arbitrage_rs::wide::U768>::checked_mul                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    -      -            
     1.72%  [.] <xynthex_core::reference::Fixings>::tau_eff                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                -      -            
     1.62%  [.] <alloc::vec::Vec<(xynthex_types::ids::InstrumentId, i64)> as alloc::vec::spec_from_iter::SpecFromIter<(xynthex_types::ids::InstrumentId, i64), core::iter::adapters::map::Map<core::iter::adapters::filter::Filter<alloc::collections::btree::map::Iter<(xynthex_types::ids::AccountId, xynthex_types::ids::InstrumentId), xynthex_core::ledger::Position>, <xynthex_core::ledger::Ledger>::account_positions::{closure#0}>, <xynthex_core::ledger::Ledger>::account_positions::{closure#1}>>>::from_iter                                                                                                                                                                                                                                                                                                                                                                  -      -            
     1.45%  [.] rust_decimal::ops::cmp::cmp_internal                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       -      -            
     1.38%  [.] rust_decimal::ops::add::unaligned_add                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      -      -            
     1.14%  [.] rust_decimal::ops::div::div_impl                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           -      -            
     0.79%  [.] <rust_decimal::ops::common::Buf16>::partial_divide_64                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      -      -            
     0.76%  [.] <xynthex_core::ledger::memo::Memo>::margin::<xynthex_core::ledger::LedgerError, <xynthex_core::ledger::Ledger>::position_margin<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::step::{closure#1}>>::{closure#0}>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             -      -            
     0.71%  [.] <alloc::vec::Vec<xynthex_core::orders::OrderEntry> as alloc::vec::spec_from_iter::SpecFromIter<xynthex_core::orders::OrderEntry, core::iter::adapters::copied::Copied<core::iter::adapters::filter::Filter<alloc::collections::btree::map::Values<xynthex_types::ids::OrderId, xynthex_core::orders::OrderEntry>, <xynthex_core::posting::LedgeredExchange<xynthex_core::risk::Gate>>::verdict<xynthex_core::risk::Published<&<xynthex_core::venue::Venue>::submit::{closure#0}>>::{closure#0}>>>>::from_iter                                                                                                                                                                                                                                                                                                                                                              -      -            
     0.60%  [.] <core::iter::adapters::GenericShunt<core::iter::adapters::map::Map<core::ops::range::RangeInclusive<u64>, <xynthex_core::reference::Fixings>::open_taus::{closure#0}>, core::result::Result<core::convert::Infallible, xynthex_core::reference::ReferenceError>> as core::iter::traits::iterator::Iterator>::next                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          -      -            
     0.58%  [.] <alloc::collections::btree::node::NodeRef<alloc::collections::btree::node::marker::Immut, (xynthex_types::ids::InstrumentId, xynthex_core::orders::Side, xynthex_types::units::Ticks), xynthex_types::units::Lots, alloc::collections::btree::node::marker::LeafOrInternal>>::find_leaf_edges_spanning_range::<(xynthex_types::ids::InstrumentId, xynthex_core::orders::Side, xynthex_types::units::Ticks), core::ops::range::RangeInclusive<(xynthex_types::ids::InstrumentId, xynthex_core::orders::Side, xynthex_types::units::Ticks)>>                                                                                                                                                                                                                                                                                                                                 -      -            
     0.52%  [.] <alloc::collections::btree::map::Values<xynthex_types::ids::OrderId, xynthex_core::orders::OrderEntry> as core::iter::traits::iterator::Iterator>::next                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    -      -            
     0.47%  [.] <arbitrage_rs::units::Quantity>::floor_to_lot                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              -      -            
     0.43%  [.] <xynthex_types::wide::U768>::checked_mul                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   -      -            
     0.43%  [.] rust_decimal::ops::div::unscale                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            -      -            
     0.42%  [.] <alloc::vec::Vec<rust_decimal::decimal::Decimal> as alloc::vec::spec_from_iter::SpecFromIter<rust_decimal::decimal::Decimal, core::iter::adapters::GenericShunt<core::iter::adapters::map::Map<core::ops::range::RangeInclusive<u64>, <xynthex_core::reference::Fixings>::open_taus::{closure#0}>, core::result::Result<core::convert::Infallible, xynthex_core::reference::ReferenceError>>>>::from_iter                                                                                                                                                                                                                                                                                                                                                                                                                                                                  -      -            
     0.41%  [.] <rust_decimal::decimal::Decimal>::normalize                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                -      -            
     0.38%  [.] <rust_decimal::decimal::Decimal as rust_decimal::maths::MathematicalOps>::checked_exp_with_tolerance                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       -      -            
     0.37%  [.] <xynthex_core::ledger::collateral::MarginParams as core::cmp::PartialEq>::eq                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               -      -            
```

## Host interference log (one line a minute, from 14:52Z; load, then the four busiest processes)

```
2026-11-11T14:52:54Z load 2.72 4.09 3.43 |  172998 99.9 24:38 b4; 205832 15.2 08:28 pytest; 57146 0.0 02:11:57 Runner.Listener; 15 0.0 03:26:03 rcu_preempt
2026-11-11T14:53:54Z load 5.87 4.84 3.73 |  172998 99.9 25:38 b4; 231891 97.7 00:01 cc1plus; 231871 87.5 00:03 python; 229380 77.8 00:38 uv
2026-11-11T14:54:54Z load 3.86 4.44 3.66 |  234077 201 00:02 python; 172998 99.9 26:38 b4; 233873 43.9 00:04 Runner.Worker; 229380 31.2 01:38 uv
2026-11-11T14:55:54Z load 4.70 4.44 3.70 |  236364 456 00:00 rustc; 236355 371 00:01 rustc; 172998 99.9 27:38 b4; 235656 1.9 00:10 cargo
2026-11-11T14:56:54Z load 2.36 3.81 3.53 |  172998 99.9 28:38 b4; 57146 0.0 02:15:57 Runner.Listener; 15 0.0 03:30:03 rcu_preempt; 150992 0.0 54:22 kworker/u64:2-flush-252:0
2026-11-11T14:57:54Z load 1.58 3.31 3.37 |  172998 99.9 29:38 b4; 57146 0.0 02:16:57 Runner.Listener; 15 0.0 03:31:03 rcu_preempt; 150992 0.0 55:22 kworker/u64:2-events_power_efficient
2026-11-11T14:58:54Z load 2.42 3.25 3.35 |  172998 99.9 30:38 b4; 241160 98.0 00:01 python; 241130 38.5 00:07 pytest; 57146 0.0 02:17:57 Runner.Listener
2026-11-11T14:59:54Z load 2.15 3.02 3.26 |  241821 100 00:00 python; 172998 99.9 31:38 b4; 241817 94.8 00:01 python; 241789 36.9 00:07 pytest
2026-11-11T15:00:54Z load 2.20 2.88 3.20 |  172998 99.9 32:38 b4; 243318 98.3 00:01 python; 243288 37.4 00:07 pytest; 57146 0.0 02:19:57 Runner.Listener
2026-11-11T15:01:54Z load 4.10 3.45 3.38 |  172998 99.9 33:38 b4; 247511 97.3 00:00 python; 247483 11.1 00:13 pytest; 57146 0.0 02:20:57 Runner.Listener
2026-11-11T15:02:54Z load 3.51 3.36 3.35 |  172998 99.9 34:38 b4; 249219 98.4 00:00 python; 248418 11.7 00:13 pytest; 57146 0.0 02:21:57 Runner.Listener
2026-11-11T15:03:54Z load 2.62 3.13 3.27 |  249988 370 00:00 python; 250005 103 00:00 Runner.Worker; 172998 99.9 35:38 b4; 57146 0.0 02:22:57 Runner.Listener
2026-11-11T15:04:54Z load 7.42 4.64 3.80 |  252926 528 00:33 tessera_rl_engi; 172998 99.9 36:38 b4; 250005 6.2 01:00 Runner.Worker; 250192 1.0 00:58 cargo
2026-11-11T15:05:54Z load 5.49 4.54 3.81 |  255193 100 00:00 python; 172998 99.9 37:38 b4; 255141 76.7 00:03 pytest; 255157 58.9 00:02 python
2026-11-11T15:06:54Z load 6.90 5.31 4.13 |  172998 99.9 38:38 b4; 260923 99.0 00:01 rustc; 260910 3.7 00:01 cargo; 260876 3.1 00:01 maturin
2026-11-11T15:07:54Z load 5.70 5.27 4.19 |  172998 99.9 39:38 b4; 264692 98.4 00:00 python; 264691 51.1 00:01 python; 261525 43.6 00:52 pytest
2026-11-11T15:08:54Z load 3.44 4.68 4.06 |  172998 99.9 40:38 b4; 265340 99.2 00:01 python; 265350 43.4 00:00 MainThread; 265309 43.1 00:01 Runner.Worker
2026-11-11T15:09:54Z load 5.53 5.13 4.25 |  271365 100 00:00 python; 172998 99.9 41:38 b4; 261525 27.8 02:52 pytest; 57146 0.0 02:28:57 Runner.Listener
2026-11-11T15:10:54Z load 6.40 5.25 4.33 |  274481 144 00:05 rustc; 274587 102 00:03 rustc; 274747 100 00:00 rustc; 172998 99.9 42:38 b4
2026-11-11T15:11:54Z load 8.57 6.23 4.74 |  275925 474 00:45 tessera_rl_engi; 172998 99.9 43:38 b4; 275177 99.7 00:54 python; 276141 96.9 00:00 python
2026-11-11T15:12:55Z load 4.82 5.59 4.61 |  172998 99.9 44:38 b4; 276947 98.0 00:00 python; 276946 57.3 00:01 python; 276944 53.8 00:01 python
2026-11-11T15:13:55Z load 3.08 4.96 4.46 |  277691 100 00:00 python; 172998 99.9 45:38 b4; 277685 54.6 00:01 python; 261525 13.2 06:52 pytest
2026-11-11T15:14:55Z load 9.43 6.24 4.91 |  280703 623 00:08 tessera_rl_engi; 280766 100 00:00 python; 280768 100 00:00 python; 172998 99.9 46:38 b4
2026-11-11T15:15:55Z load 6.17 5.97 4.91 |  280703 333 01:08 tessera_rl_engi; 172998 99.9 47:38 b4; 261525 13.2 08:52 pytest; 278307 5.2 01:34 Runner.Worker
2026-11-11T15:16:55Z load 5.06 5.67 4.87 |  172998 99.9 48:38 b4; 290255 66.6 00:00 MainThread; 288139 8.3 00:16 Runner.Worker; 15 0.0 03:50:04 rcu_preempt
2026-11-11T15:17:55Z load 2.56 4.83 4.63 |  172998 99.9 49:38 b4; 15 0.0 03:51:04 rcu_preempt; 57146 0.0 02:36:58 Runner.Listener; 159323 0.0 01:00:22 kworker/u64:1-ext4-rsv-conversion
2026-11-11T15:18:55Z load 2.94 4.49 4.52 |  172998 99.9 50:38 b4; 295300 19.6 00:12 Runner.Worker; 15 0.0 03:52:04 rcu_preempt; 57146 0.0 02:37:58 Runner.Listener
2026-11-11T15:19:55Z load 1.71 3.85 4.30 |  172998 99.9 51:38 b4; 15 0.0 03:53:04 rcu_preempt; 57146 0.0 02:38:58 Runner.Listener; 159323 0.0 01:02:22 kworker/u64:1-ext4-rsv-conversion
2026-11-11T15:20:55Z load 7.10 4.97 4.65 |  303580 598 00:01 tessera_rl_engi; 172998 99.9 52:39 b4; 301215 14.5 00:25 Runner.Worker; 301391 2.8 00:22 cargo
2026-11-11T15:21:55Z load 5.19 4.94 4.67 |  303580 332 01:01 tessera_rl_engi; 172998 99.9 53:39 b4; 301215 4.6 01:25 Runner.Worker; 301391 0.7 01:22 cargo
2026-11-11T15:22:55Z load 2.57 4.24 4.44 |  172998 99.9 54:39 b4; 15 0.0 03:56:04 rcu_preempt; 57146 0.0 02:41:58 Runner.Listener; 159323 0.0 01:05:22 kworker/u64:1-events_unbound
2026-11-11T15:23:55Z load 3.29 4.10 4.38 |  308098 100 00:00 rustc; 308133 100 00:00 rustc; 308135 100 00:00 rustc; 172998 99.9 55:39 b4
2026-11-11T15:24:55Z load 1.97 3.59 4.18 |  172998 99.9 56:39 b4; 15 0.0 03:58:04 rcu_preempt; 57146 0.0 02:43:58 Runner.Listener; 159323 0.0 01:07:22 kworker/u64:1-events_power_efficient
2026-11-11T15:25:55Z load 3.95 3.92 4.26 |  172998 99.9 57:39 b4; 15 0.0 03:59:04 rcu_preempt; 57146 0.0 02:44:58 Runner.Listener; 159323 0.0 01:08:22 kworker/u64:1-events_power_efficient
2026-11-11T15:26:55Z load 5.44 4.15 4.31 |  315888 104 00:01 rustc; 315907 100 00:01 rustc; 315988 100 00:00 rustc; 316005 100 00:00 rustc
2026-11-11T15:27:55Z load 5.55 4.61 4.47 |  316723 362 00:52 tessera_rl_engi; 172998 99.9 59:39 b4; 313800 6.1 01:18 Runner.Worker; 313982 0.8 01:14 cargo
2026-11-11T15:28:55Z load 3.02 4.06 4.29 |  172998 99.9 01:00:39 b4; 15 0.0 04:02:04 rcu_preempt; 57146 0.0 02:47:58 Runner.Listener; 159323 0.0 01:11:22 kworker/u64:1-iou_exit
2026-11-11T15:29:55Z load 6.06 4.56 4.43 |  321384 567 00:01 tessera_rl_engi; 172998 99.9 01:01:39 b4; 319013 12.6 00:25 Runner.Worker; 319197 2.8 00:23 cargo
2026-11-11T15:30:55Z load 4.91 4.63 4.47 |  321384 330 01:01 tessera_rl_engi; 172998 99.9 01:02:39 b4; 319013 4.0 01:25 Runner.Worker; 319197 0.7 01:23 cargo
2026-11-11T15:31:55Z load 7.93 5.55 4.80 |  328170 248 00:05 rustc; 328039 106 00:06 rustc; 328685 100 00:02 rustc; 172998 99.9 01:03:39 b4
2026-11-11T15:32:55Z load 7.08 5.93 4.99 |  329958 404 00:45 tessera_rl_engi; 172998 99.9 01:04:39 b4; 327101 5.3 01:09 Runner.Worker; 327282 0.9 01:07 cargo
2026-11-11T15:33:55Z load 3.47 5.11 4.77 |  172998 99.9 01:05:39 b4; 15 0.0 04:07:04 rcu_preempt; 57146 0.0 02:52:58 Runner.Listener; 159323 0.0 01:16:22 kworker/u64:1-events_power_efficient
2026-11-11T15:34:55Z load 5.55 5.27 4.83 |  333725 868 00:06 rustc; 172998 99.9 01:06:39 b4; 332639 14.1 00:16 Runner.Worker; 332965 1.2 00:12 cargo
2026-11-11T15:35:55Z load 3.76 4.86 4.72 |  172998 99.9 01:07:39 b4; 333823 7.8 00:57 python; 332639 3.3 01:16 Runner.Worker; 333795 0.8 00:58 uv
2026-11-11T15:36:55Z load 3.40 4.48 4.59 |  339437 178 00:01 rustc; 172998 99.9 01:08:39 b4; 337416 11.2 00:16 Runner.Worker; 337985 5.6 00:09 cargo
2026-11-11T15:37:55Z load 1.88 3.84 4.37 |  172998 99.9 01:09:39 b4; 15 0.0 04:11:04 rcu_preempt; 57146 0.0 02:56:58 Runner.Listener; 159323 0.0 01:20:22 kworker/u64:1-events_power_efficient
2026-11-11T15:38:55Z load 1.47 3.38 4.17 |  172998 99.9 01:10:39 b4; 15 0.0 04:12:04 rcu_preempt; 57146 0.0 02:57:58 Runner.Listener; 278491 0.0 24:33 kworker/u64:2-events_power_efficient
2026-11-11T15:39:55Z load 3.40 3.64 4.21 |  172998 99.9 01:11:39 b4; 15 0.0 04:13:04 rcu_preempt; 57146 0.0 02:58:58 Runner.Listener; 278491 0.0 25:33 kworker/u64:2-events_power_efficient
2026-11-11T15:40:55Z load 1.88 3.15 4.01 |  172998 99.9 01:12:39 b4; 15 0.0 04:14:04 rcu_preempt; 57146 0.0 02:59:58 Runner.Listener; 278491 0.0 26:33 kworker/u64:2-events_power_efficient
2026-11-11T15:41:55Z load 1.32 2.76 3.82 |  172998 99.9 01:13:39 b4; 15 0.0 04:15:04 rcu_preempt; 57146 0.0 03:00:58 Runner.Listener; 278491 0.0 27:33 kworker/u64:2-events_power_efficient
2026-11-11T15:42:55Z load 1.12 2.44 3.64 |  172998 99.9 01:14:39 b4; 15 0.0 04:16:04 rcu_preempt; 57146 0.0 03:01:58 Runner.Listener; 278491 0.0 28:33 kworker/u64:2-events_power_efficient
2026-11-11T15:43:55Z load 1.04 2.17 3.47 |  172998 99.9 01:15:39 b4; 15 0.0 04:17:05 rcu_preempt; 57146 0.0 03:02:58 Runner.Listener; 278491 0.0 29:33 kworker/u64:2-events_unbound
2026-11-11T15:44:55Z load 1.01 1.96 3.31 |  172998 99.9 01:16:39 b4; 15 0.0 04:18:05 rcu_preempt; 57146 0.0 03:03:58 Runner.Listener; 159323 0.0 01:27:23 kworker/u64:1-events_power_efficient
2026-11-11T15:45:55Z load 1.00 1.78 3.16 |  172998 99.9 01:17:39 b4; 15 0.0 04:19:05 rcu_preempt; 57146 0.0 03:04:58 Runner.Listener; 159323 0.0 01:28:23 kworker/u64:1-events_power_efficient
2026-11-11T15:46:55Z load 1.00 1.64 3.03 |  172998 99.9 01:18:39 b4; 15 0.0 04:20:05 rcu_preempt; 57146 0.0 03:05:58 Runner.Listener; 159323 0.0 01:29:23 kworker/u64:1-events_power_efficient
2026-11-11T15:47:55Z load 1.00 1.52 2.90 |  172998 99.9 01:19:39 b4; 15 0.0 04:21:05 rcu_preempt; 57146 0.0 03:06:58 Runner.Listener; 47610 0.0 03:17:41 kworker/2:1-events
2026-11-11T15:48:55Z load 1.00 1.42 2.77 |  172998 99.9 01:20:39 b4; 15 0.0 04:22:05 rcu_preempt; 57146 0.0 03:07:58 Runner.Listener; 47610 0.0 03:18:41 kworker/2:1-events
2026-11-11T15:49:55Z load 1.00 1.34 2.66 |  172998 99.9 01:21:39 b4; 15 0.0 04:23:05 rcu_preempt; 57146 0.0 03:08:58 Runner.Listener; 47610 0.0 03:19:41 kworker/2:1-events
2026-11-11T15:50:55Z load 1.00 1.28 2.55 |  172998 99.9 01:22:39 b4; 15 0.0 04:24:05 rcu_preempt; 57146 0.0 03:09:58 Runner.Listener; 47610 0.0 03:20:41 kworker/2:1-events
2026-11-11T15:51:56Z load 1.00 1.22 2.45 |  172998 99.9 01:23:39 b4; 15 0.0 04:25:05 rcu_preempt; 57146 0.0 03:10:58 Runner.Listener; 47610 0.0 03:21:41 kworker/2:1-events
2026-11-11T15:52:56Z load 1.00 1.18 2.36 |  172998 99.9 01:24:39 b4; 15 0.0 04:26:05 rcu_preempt; 57146 0.0 03:11:58 Runner.Listener; 47610 0.0 03:22:41 kworker/2:1-events
2026-11-11T15:53:56Z load 1.00 1.14 2.27 |  172998 99.9 01:25:39 b4; 15 0.0 04:27:05 rcu_preempt; 57146 0.0 03:12:58 Runner.Listener; 47610 0.0 03:23:41 kworker/2:1-events
2026-11-11T15:54:56Z load 1.00 1.12 2.19 |  172998 99.9 01:26:39 b4; 15 0.0 04:28:05 rcu_preempt; 57146 0.0 03:13:58 Runner.Listener; 47610 0.0 03:24:41 kworker/2:1-events
2026-11-11T15:55:56Z load 1.00 1.09 2.11 |  172998 99.9 01:27:39 b4; 15 0.0 04:29:05 rcu_preempt; 57146 0.0 03:14:59 Runner.Listener; 47610 0.0 03:25:41 kworker/2:1-events
2026-11-11T15:56:56Z load 1.15 1.11 2.05 |  172998 99.9 01:28:39 b4; 15 0.0 04:30:05 rcu_preempt; 57146 0.0 03:15:59 Runner.Listener; 47610 0.0 03:26:42 kworker/2:1-events
2026-11-11T15:57:56Z load 1.05 1.08 1.98 |  172998 99.9 01:29:39 b4; 15 0.0 04:31:05 rcu_preempt; 57146 0.0 03:16:59 Runner.Listener; 47610 0.0 03:27:42 kworker/2:1-events
2026-11-11T15:58:56Z load 2.64 1.48 2.06 |  172998 99.9 01:30:39 b4; 360063 56.1 00:00 Runner.Worker; 15 0.0 04:32:05 rcu_preempt; 57146 0.0 03:17:59 Runner.Listener
2026-11-11T15:59:56Z load 3.29 1.90 2.17 |  172998 99.9 01:31:39 b4; 366450 59.7 00:00 Runner.Worker; 15 0.0 04:33:05 rcu_preempt; 57146 0.0 03:18:59 Runner.Listener
2026-11-11T16:00:56Z load 7.47 3.60 2.76 |  370124 501 00:35 tessera_rl_engi; 172998 99.9 01:32:40 b4; 366450 5.7 01:00 Runner.Worker; 366642 1.1 00:58 cargo
2026-11-11T16:01:56Z load 3.61 3.21 2.67 |  172998 99.9 01:33:40 b4; 15 0.0 04:35:05 rcu_preempt; 57146 0.0 03:20:59 Runner.Listener; 47610 0.0 03:31:42 kworker/2:1-events
2026-11-11T16:02:56Z load 2.08 2.84 2.58 |  172998 99.9 01:34:40 b4; 15 0.0 04:36:05 rcu_preempt; 57146 0.0 03:21:59 Runner.Listener; 47610 0.0 03:32:42 kworker/2:1-events
2026-11-11T16:03:56Z load 3.23 2.90 2.60 |  374743 100 00:00 rustc; 374760 100 00:00 rustc; 374817 100 00:00 rustc; 374853 100 00:00 ps
2026-11-11T16:04:56Z load 7.83 4.36 3.13 |  378438 550 00:28 tessera_rl_engi; 172998 99.9 01:36:40 b4; 376074 6.1 00:52 Runner.Worker; 376250 1.2 00:49 cargo
2026-11-11T16:05:56Z load 4.58 4.04 3.09 |  172998 99.9 01:37:40 b4; 379121 14.7 00:16 Runner.Worker; 15 0.0 04:39:05 rcu_preempt; 57146 0.0 03:24:59 Runner.Listener
2026-11-11T16:06:56Z load 5.16 4.36 3.27 |  386769 121 00:00 rustc; 386775 100 00:00 rustc; 172998 99.9 01:38:40 b4; 386273 35.1 00:03 Runner.Worker
2026-11-11T16:07:56Z load 8.91 5.51 3.73 |  391657 686 00:08 tessera_rl_engi; 172998 99.9 01:39:40 b4; 389289 10.9 00:32 Runner.Worker; 389471 2.3 00:29 cargo
2026-11-11T16:08:56Z load 5.27 5.16 3.72 |  172998 99.9 01:40:40 b4; 389289 4.3 01:32 Runner.Worker; 15 0.0 04:42:05 rcu_preempt; 57146 0.0 03:27:59 Runner.Listener
2026-11-11T16:09:56Z load 6.87 5.42 3.89 |  398047 740 00:02 rustc; 172998 99.9 01:41:40 b4; 395782 14.6 00:21 Runner.Worker; 395961 3.5 00:18 cargo
2026-11-11T16:10:56Z load 5.48 5.41 3.99 |  398160 364 00:56 tessera_rl_engi; 172998 99.9 01:42:40 b4; 395782 4.2 01:21 Runner.Worker; 395961 0.8 01:18 cargo
2026-11-11T16:11:56Z load 3.35 4.80 3.87 |  172998 99.9 01:43:40 b4; 402021 35.7 00:02 Runner.Worker; 402060 20.0 00:00 MainThread; 402196 3.5 00:00 git-remote-http
2026-11-11T16:12:56Z load 4.50 4.77 3.91 |  408102 100 00:00 rustc; 172998 99.9 01:44:40 b4; 406088 8.6 00:14 Runner.Worker; 406650 5.1 00:08 cargo
2026-11-11T16:13:56Z load 4.53 4.74 3.95 |  172998 99.9 01:45:40 b4; 413439 78.1 00:00 Runner.Worker; 15 0.0 04:47:05 rcu_preempt; 57146 0.0 03:32:59 Runner.Listener
2026-11-11T16:14:56Z load 9.08 5.97 4.42 |  419544 683 00:13 tessera_rl_engi; 172998 99.9 01:46:40 b4; 417178 10.3 00:37 Runner.Worker; 417357 1.8 00:35 cargo
2026-11-11T16:15:56Z load 5.02 5.43 4.34 |  172998 99.9 01:47:40 b4; 420238 46.4 00:00 Runner.Worker; 15 0.0 04:49:05 rcu_preempt; 57146 0.0 03:34:59 Runner.Listener
2026-11-11T16:16:56Z load 10.31 6.77 4.86 |  428773 203 00:07 rustc; 428922 161 00:04 rustc; 429275 100 00:00 ps; 172998 99.9 01:48:40 b4
2026-11-11T16:17:56Z load 7.57 6.81 5.01 |  430093 381 00:50 tessera_rl_engi; 172998 99.9 01:49:40 b4; 427195 5.4 01:15 Runner.Worker; 427372 0.9 01:12 cargo
2026-11-11T16:18:56Z load 3.52 5.79 4.77 |  172998 99.9 01:50:40 b4; 15 0.0 04:52:05 rcu_preempt; 57146 0.0 03:37:59 Runner.Listener; 400988 0.0 07:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:19:56Z load 1.92 4.91 4.53 |  172998 99.9 01:51:40 b4; 15 0.0 04:53:05 rcu_preempt; 57146 0.0 03:38:59 Runner.Listener; 400988 0.0 08:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:20:56Z load 1.34 4.20 4.31 |  172998 99.9 01:52:40 b4; 15 0.0 04:54:05 rcu_preempt; 57146 0.0 03:39:59 Runner.Listener; 400988 0.0 09:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:21:56Z load 1.12 3.61 4.10 |  172998 99.9 01:53:40 b4; 15 0.0 04:55:06 rcu_preempt; 57146 0.0 03:40:59 Runner.Listener; 400988 0.0 10:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:22:56Z load 1.04 3.14 3.90 |  172998 99.9 01:54:40 b4; 15 0.0 04:56:06 rcu_preempt; 57146 0.0 03:41:59 Runner.Listener; 400988 0.0 11:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:23:56Z load 1.01 2.74 3.72 |  172998 99.9 01:55:40 b4; 15 0.0 04:57:06 rcu_preempt; 57146 0.0 03:42:59 Runner.Listener; 400988 0.0 12:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:24:56Z load 1.00 2.42 3.54 |  172998 99.9 01:56:40 b4; 15 0.0 04:58:06 rcu_preempt; 57146 0.0 03:43:59 Runner.Listener; 400988 0.0 13:25 kworker/u64:5-ext4-rsv-conversion
2026-11-11T16:25:56Z load 1.00 2.16 3.38 |  172998 99.9 01:57:40 b4; 15 0.0 04:59:06 rcu_preempt; 57146 0.0 03:44:59 Runner.Listener; 47610 0.0 03:55:42 kworker/2:1-events
2026-11-11T16:26:56Z load 1.00 1.95 3.23 |  172998 99.9 01:58:40 b4; 15 0.0 05:00:06 rcu_preempt; 57146 0.0 03:45:59 Runner.Listener; 47610 0.0 03:56:42 kworker/2:1-events
2026-11-11T16:27:56Z load 1.00 1.77 3.09 |  172998 99.9 01:59:40 b4; 15 0.0 05:01:06 rcu_preempt; 57146 0.0 03:46:59 Runner.Listener; 47610 0.0 03:57:42 kworker/2:1-events
2026-11-11T16:28:56Z load 1.00 1.63 2.95 |  172998 99.9 02:00:40 b4; 15 0.0 05:02:06 rcu_preempt; 57146 0.0 03:47:59 Runner.Listener; 47610 0.0 03:58:42 kworker/2:1-events
2026-11-11T16:29:56Z load 1.00 1.51 2.83 |  172998 99.9 02:01:40 b4; 15 0.0 05:03:06 rcu_preempt; 57146 0.0 03:48:59 Runner.Listener; 47610 0.0 03:59:42 kworker/2:1-events
2026-11-11T16:30:57Z load 1.00 1.42 2.71 |  172998 99.9 02:02:40 b4; 15 0.0 05:04:06 rcu_preempt; 57146 0.0 03:49:59 Runner.Listener; 47610 0.0 04:00:42 kworker/2:1-events
2026-11-11T16:31:57Z load 1.00 1.34 2.60 |  172998 99.9 02:03:40 b4; 15 0.0 05:05:06 rcu_preempt; 57146 0.0 03:50:59 Runner.Listener; 47610 0.0 04:01:42 kworker/2:1-events
2026-11-11T16:32:57Z load 1.00 1.27 2.50 |  172998 99.9 02:04:40 b4; 15 0.0 05:06:06 rcu_preempt; 57146 0.0 03:51:59 Runner.Listener; 47610 0.0 04:02:42 kworker/2:1-events_freezable
2026-11-11T16:33:57Z load 1.00 1.22 2.40 |  172998 99.9 02:05:40 b4; 15 0.0 05:07:06 rcu_preempt; 57146 0.0 03:52:59 Runner.Listener; 47610 0.0 04:03:42 kworker/2:1-events
2026-11-11T16:34:57Z load 1.00 1.18 2.31 |  172998 99.9 02:06:40 b4; 15 0.0 05:08:06 rcu_preempt; 57146 0.0 03:54:00 Runner.Listener; 47610 0.0 04:04:42 kworker/2:1-events
2026-11-11T16:35:57Z load 1.00 1.14 2.23 |  172998 99.9 02:07:40 b4; 15 0.0 05:09:06 rcu_preempt; 57146 0.0 03:55:00 Runner.Listener; 47610 0.0 04:05:43 kworker/2:1-events
2026-11-11T16:36:57Z load 1.00 1.11 2.15 |  172998 99.9 02:08:40 b4; 15 0.0 05:10:06 rcu_preempt; 57146 0.0 03:56:00 Runner.Listener; 47610 0.0 04:06:43 kworker/2:1-events
2026-11-11T16:37:57Z load 1.05 1.11 2.08 |  172998 99.9 02:09:40 b4; 15 0.0 05:11:06 rcu_preempt; 57146 0.0 03:57:00 Runner.Listener; 47610 0.0 04:07:43 kworker/2:1-events
2026-11-11T16:38:57Z load 1.02 1.08 2.01 |  172998 99.9 02:10:40 b4; 15 0.0 05:12:06 rcu_preempt; 57146 0.0 03:58:00 Runner.Listener; 47610 0.0 04:08:43 kworker/2:1-events
2026-11-11T16:39:57Z load 2.67 1.49 2.08 |  172998 99.9 02:11:41 b4; 445609 31.5 00:03 Runner.Worker; 15 0.0 05:13:06 rcu_preempt; 57146 0.0 03:59:00 Runner.Listener
2026-11-11T16:40:57Z load 5.99 2.67 2.45 |  449068 535 00:30 tessera_rl_engi; 172998 99.9 02:12:41 b4; 446439 5.9 00:54 Runner.Worker; 446863 1.2 00:52 cargo
2026-11-11T16:41:57Z load 4.50 2.80 2.51 |  451347 100 00:00 rustc; 451360 100 00:00 rustc; 451497 100 00:00 rustc; 172998 99.9 02:13:41 b4
2026-11-11T16:42:57Z load 2.72 2.64 2.48 |  172998 99.9 02:14:41 b4; 15 0.0 05:16:06 rcu_preempt; 57146 0.0 04:02:00 Runner.Listener; 47610 0.0 04:12:43 kworker/2:1-events
2026-11-11T16:43:57Z load 3.46 2.85 2.55 |  458624 103 00:00 rustc; 458634 100 00:00 rustc; 172998 99.9 02:15:41 b4; 458591 98.5 00:00 rustc
2026-11-11T16:44:57Z load 7.20 3.87 2.92 |  463312 571 00:03 tessera_rl_engi; 172998 99.9 02:16:41 b4; 460947 12.7 00:27 Runner.Worker; 461125 2.5 00:25 cargo
2026-11-11T16:45:57Z load 5.03 3.96 3.01 |  463312 321 01:03 tessera_rl_engi; 172998 99.9 02:17:41 b4; 460947 4.2 01:27 Runner.Worker; 461125 0.7 01:25 cargo
2026-11-11T16:46:57Z load 7.34 4.69 3.32 |  468252 583 00:04 tessera_rl_engi; 172998 99.9 02:18:41 b4; 465890 13.4 00:28 Runner.Worker; 466065 2.5 00:26 cargo
2026-11-11T16:47:57Z load 5.07 4.62 3.38 |  468252 319 01:04 tessera_rl_engi; 172998 99.9 02:19:41 b4; 465890 4.5 01:28 Runner.Worker; 466065 0.7 01:26 cargo
2026-11-11T16:48:57Z load 5.69 4.80 3.52 |  475762 100 00:01 rustc; 475777 100 00:00 rustc; 475870 100 00:00 rustc; 475871 100 00:00 rustc
2026-11-11T16:49:57Z load 5.73 4.95 3.65 |  172998 99.9 02:21:41 b4; 15 0.0 05:23:06 rcu_preempt; 57146 0.0 04:09:00 Runner.Listener; 441004 0.0 14:26 kworker/u64:2-flush-252:0
2026-11-11T16:50:57Z load 2.73 4.23 3.48 |  172998 99.9 02:22:41 b4; 484060 45.3 00:02 Runner.Worker; 484093 12.3 00:00 MainThread; 484227 1.8 00:00 git-remote-http
2026-11-11T16:51:57Z load 3.49 4.37 3.59 |  172998 99.9 02:23:41 b4; 15 0.0 05:25:06 rcu_preempt; 57146 0.0 04:11:00 Runner.Listener; 484084 0.0 01:01 kworker/0:2-events
2026-11-11T16:52:57Z load 2.42 3.88 3.46 |  491274 133 00:00 rustc; 491257 100 00:00 rustc; 491263 100 00:00 rustc; 491280 100 00:00 rustc
2026-11-11T16:53:57Z load 4.45 4.31 3.65 |  497254 1012 00:00 python; 172998 99.9 02:25:41 b4; 496977 78.6 00:05 python; 495803 8.9 00:23 Runner.Worker
2026-11-11T16:54:57Z load 4.58 4.58 3.79 |  172998 99.9 02:26:41 b4; 496977 6.9 01:05 python; 495803 2.7 01:23 Runner.Worker; 496949 0.6 01:05 uv
2026-11-11T16:55:57Z load 4.19 4.46 3.80 |  172998 99.9 02:27:41 b4; 15 0.0 05:29:06 rcu_preempt; 57146 0.0 04:15:00 Runner.Listener; 441004 0.0 20:26 kworker/u64:2-ext4-rsv-conversion
2026-11-11T16:56:57Z load 4.70 4.37 3.80 |  504220 210 00:07 rustc; 172998 99.9 02:28:41 b4; 504809 99.1 00:01 rustc; 504739 98.9 00:01 rustc
2026-11-11T16:57:57Z load 3.16 4.08 3.74 |  172998 99.9 02:29:41 b4; 15 0.0 05:31:06 rcu_preempt; 57146 0.0 04:17:00 Runner.Listener; 441004 0.0 22:26 kworker/u64:2-flush-252:0
2026-11-11T16:58:57Z load 3.78 4.03 3.74 |  172998 99.9 02:30:41 b4; 510941 34.0 00:04 Runner.Worker; 15 0.0 05:32:06 rcu_preempt; 57146 0.0 04:18:00 Runner.Listener
2026-11-11T16:59:57Z load 2.02 3.48 3.56 |  172998 99.9 02:31:41 b4; 15 0.0 05:33:06 rcu_preempt; 57146 0.0 04:19:00 Runner.Listener; 441004 0.0 24:26 kworker/u64:2-events_unbound
2026-11-11T17:00:57Z load 5.93 4.09 3.75 |  517833 100 00:00 rustc; 172998 99.9 02:32:41 b4; 517596 96.4 00:03 rustc; 517750 96.2 00:01 rustc
2026-11-11T17:01:57Z load 5.98 4.63 3.97 |  518593 370 00:51 tessera_rl_engi; 172998 99.9 02:33:41 b4; 515750 4.9 01:15 Runner.Worker; 515927 0.8 01:13 cargo
2026-11-11T17:02:57Z load 2.93 4.01 3.80 |  172998 99.9 02:34:41 b4; 15 0.0 05:36:07 rcu_preempt; 57146 0.0 04:22:00 Runner.Listener; 441004 0.0 27:26 kworker/u64:2-events_unbound
2026-11-11T17:03:57Z load 3.26 3.89 3.77 |  172998 99.9 02:35:41 b4; 523429 26.6 00:06 Runner.Worker; 15 0.0 05:37:07 rcu_preempt; 57146 0.0 04:23:00 Runner.Listener
2026-11-11T17:04:57Z load 5.16 4.31 3.92 |  526065 433 00:00 python; 172998 99.9 02:36:41 b4; 524904 11.8 00:38 python; 523739 3.9 00:57 Runner.Worker
2026-11-11T17:05:58Z load 6.74 4.78 4.10 |  529886 120 00:00 rustc; 529862 105 00:00 rustc; 529544 100 00:01 rustc; 529859 100 00:00 rustc
2026-11-11T17:06:58Z load 7.49 5.26 4.30 |  533095 178 00:01 pytest; 172998 99.9 02:38:41 b4; 531351 5.8 00:49 Runner.Worker; 15 0.0 05:40:07 rcu_preempt
2026-11-11T17:07:58Z load 4.03 4.68 4.16 |  172998 99.9 02:39:41 b4; 534998 66.6 00:00 python; 533095 37.2 01:01 pytest; 531351 2.7 01:49 Runner.Worker
2026-11-11T17:08:58Z load 2.74 4.19 4.02 |  535652 100 00:01 python; 172998 99.9 02:40:41 b4; 533095 39.0 02:01 pytest; 531351 1.8 02:49 Runner.Worker
2026-11-11T17:09:58Z load 2.27 3.79 3.89 |  172998 99.9 02:41:41 b4; 536325 98.3 00:00 python; 536322 68.0 00:01 python; 536321 26.5 00:02 python
2026-11-11T17:10:58Z load 2.11 3.46 3.77 |  538655 100 00:00 python; 172998 99.9 02:42:41 b4; 538657 95.8 00:00 python; 533095 22.5 04:01 pytest
2026-11-11T17:11:58Z load 2.15 3.22 3.67 |  172998 99.9 02:43:41 b4; 539367 99.0 00:01 python; 539364 54.7 00:02 python; 539361 21.6 00:03 python
2026-11-11T17:12:58Z load 2.03 3.00 3.56 |  540091 100 00:00 python; 172998 99.9 02:44:41 b4; 540075 19.8 00:03 python; 533095 15.1 06:01 pytest
2026-11-11T17:13:58Z load 2.05 2.83 3.46 |  172998 99.9 02:45:42 b4; 540845 93.7 00:00 python; 533095 13.8 07:01 pytest; 531351 0.7 07:49 Runner.Worker
2026-11-11T17:14:58Z load 1.73 2.60 3.34 |  172998 99.9 02:46:42 b4; 544016 57.5 00:00 Runner.Worker; 15 0.0 05:48:07 rcu_preempt; 57146 0.0 04:34:01 Runner.Listener
2026-11-11T17:15:58Z load 3.43 2.89 3.40 |  546393 190 00:02 python; 172998 99.9 02:47:42 b4; 545231 11.2 00:40 python; 544016 3.6 01:00 Runner.Worker
2026-11-11T17:16:58Z load 4.87 3.21 3.46 |  549457 196 00:07 rustc; 549648 113 00:03 rustc; 549800 104 00:01 rustc; 172998 99.9 02:48:42 b4
2026-11-11T17:17:58Z load 5.83 3.97 3.72 |  550823 387 00:49 tessera_rl_engi; 172998 99.9 02:49:42 b4; 547934 4.6 01:14 Runner.Worker; 548111 0.9 01:12 cargo
2026-11-11T17:18:58Z load 7.05 4.42 3.87 |  554236 173 00:07 rustc; 554398 136 00:06 rustc; 554663 100 00:03 rustc; 554926 100 00:00 ps
2026-11-11T17:19:58Z load 6.93 5.08 4.15 |  555833 390 00:48 tessera_rl_engi; 172998 99.9 02:51:42 b4; 552964 5.6 01:12 Runner.Worker; 553144 0.9 01:10 cargo
2026-11-11T17:20:58Z load 3.32 4.39 3.97 |  172998 99.9 02:52:42 b4; 15 0.1 05:54:07 rcu_preempt; 57146 0.0 04:40:01 Runner.Listener; 441004 0.0 45:27 kworker/u64:2-ext4-rsv-conversion
2026-11-11T17:21:58Z load 2.41 3.94 3.84 |  172998 99.9 02:53:42 b4; 559337 33.0 00:04 Runner.Worker; 559522 20.0 00:01 MainThread; 15 0.1 05:55:07 rcu_preempt
2026-11-11T17:22:58Z load 3.47 4.05 3.89 |  172998 99.9 02:54:42 b4; 15 0.1 05:56:07 rcu_preempt; 57146 0.0 04:42:01 Runner.Listener; 441004 0.0 47:27 kworker/u64:2-iou_exit
2026-11-11T17:23:58Z load 1.91 3.49 3.71 |  172998 99.9 02:55:42 b4; 15 0.1 05:57:07 rcu_preempt; 57146 0.0 04:43:01 Runner.Listener; 441004 0.0 48:27 kworker/u64:2-events_unbound
2026-11-11T17:24:58Z load 1.33 3.04 3.53 |  172998 99.9 02:56:42 b4; 15 0.1 05:58:07 rcu_preempt; 57146 0.0 04:44:01 Runner.Listener; 441004 0.0 49:27 kworker/u64:2-flush-252:0
2026-11-11T17:25:58Z load 1.12 2.66 3.37 |  172998 99.9 02:57:42 b4; 15 0.1 05:59:07 rcu_preempt; 57146 0.0 04:45:01 Runner.Listener; 441004 0.0 50:27 kworker/u64:2-flush-252:0
2026-11-11T17:26:58Z load 1.04 2.36 3.22 |  172998 99.9 02:58:42 b4; 15 0.1 06:00:07 rcu_preempt; 57146 0.0 04:46:01 Runner.Listener; 441004 0.0 51:27 kworker/u64:2-events_power_efficient
2026-11-11T17:27:58Z load 6.39 3.47 3.54 |  566130 161 00:02 python; 172998 99.9 02:59:42 b4; 565131 21.0 00:21 python; 564453 4.7 00:43 Runner.Worker
2026-11-11T17:28:58Z load 3.07 3.06 3.39 |  172998 99.9 03:00:42 b4; 15 0.1 06:02:07 rcu_preempt; 57146 0.0 04:48:01 Runner.Listener; 441004 0.0 53:27 kworker/u64:2-events_power_efficient
2026-11-11T17:29:58Z load 1.76 2.68 3.24 |  172998 99.9 03:01:42 b4; 15 0.1 06:03:07 rcu_preempt; 57146 0.0 04:49:01 Runner.Listener; 441004 0.0 54:27 kworker/u64:2-events_power_efficient
2026-11-11T17:30:58Z load 1.28 2.37 3.10 |  172998 99.9 03:02:42 b4; 15 0.1 06:04:07 rcu_preempt; 57146 0.0 04:50:01 Runner.Listener; 47610 0.0 05:00:44 kworker/2:1-events
2026-11-11T17:31:58Z load 1.10 2.12 2.96 |  172998 99.9 03:03:42 b4; 15 0.0 06:05:07 rcu_preempt; 57146 0.0 04:51:01 Runner.Listener; 47610 0.0 05:01:44 kworker/2:1-events
2026-11-11T17:32:58Z load 1.04 1.91 2.84 |  172998 99.9 03:04:42 b4; 15 0.0 06:06:07 rcu_preempt; 57146 0.0 04:52:01 Runner.Listener; 47610 0.0 05:02:44 kworker/2:1-events
2026-11-11T17:33:58Z load 1.01 1.74 2.72 |  172998 99.9 03:05:42 b4; 15 0.0 06:07:07 rcu_preempt; 57146 0.0 04:53:01 Runner.Listener; 47610 0.0 05:03:44 kworker/2:1-events_freezable
2026-11-11T17:34:58Z load 1.00 1.60 2.61 |  172998 99.9 03:06:42 b4; 15 0.0 06:08:07 rcu_preempt; 57146 0.0 04:54:01 Runner.Listener; 47610 0.0 05:04:44 kworker/2:1-events
2026-11-11T17:35:58Z load 1.00 1.49 2.51 |  172998 99.9 03:07:42 b4; 15 0.0 06:09:08 rcu_preempt; 57146 0.0 04:55:01 Runner.Listener; 47610 0.0 05:05:44 kworker/2:1-events
2026-11-11T17:36:58Z load 1.00 1.40 2.41 |  172998 99.9 03:08:42 b4; 15 0.0 06:10:08 rcu_preempt; 57146 0.0 04:56:01 Runner.Listener; 47610 0.0 05:06:44 kworker/2:1-events
2026-11-11T17:37:58Z load 1.00 1.32 2.32 |  172998 99.9 03:09:42 b4; 15 0.0 06:11:08 rcu_preempt; 57146 0.0 04:57:01 Runner.Listener; 47610 0.0 05:07:44 kworker/2:1-events
2026-11-11T17:38:58Z load 1.00 1.26 2.23 |  172998 99.9 03:10:42 b4; 15 0.0 06:12:08 rcu_preempt; 57146 0.0 04:58:01 Runner.Listener; 47610 0.0 05:08:44 kworker/2:1-mm_percpu_wq
2026-11-11T17:39:58Z load 1.00 1.21 2.15 |  172998 99.9 03:11:42 b4; 15 0.0 06:13:08 rcu_preempt; 57146 0.0 04:59:01 Runner.Listener; 47610 0.0 05:09:44 kworker/2:1-events
2026-11-11T17:40:58Z load 1.00 1.17 2.08 |  172998 99.9 03:12:42 b4; 15 0.0 06:14:08 rcu_preempt; 57146 0.0 05:00:01 Runner.Listener; 47610 0.0 05:10:44 kworker/2:1-events
2026-11-11T17:41:58Z load 5.20 2.15 2.34 |  578320 415 00:01 rustc; 172998 99.9 03:13:42 b4; 576009 13.7 00:21 Runner.Worker; 576189 3.2 00:19 cargo
2026-11-11T17:42:58Z load 4.62 2.64 2.51 |  578387 340 00:58 tessera_rl_engi; 172998 99.9 03:14:42 b4; 576009 4.0 01:21 Runner.Worker; 576189 0.8 01:19 cargo
2026-11-11T17:43:59Z load 3.55 2.70 2.54 |  172998 99.9 03:15:42 b4; 15 0.0 06:17:08 rcu_preempt; 57146 0.0 05:03:01 Runner.Listener; 47610 0.0 05:13:44 kworker/2:1-events
2026-11-11T17:44:59Z load 1.94 2.39 2.44 |  583666 100 00:00 rustc; 172998 99.9 03:16:42 b4; 583472 99.2 00:01 rustc; 583634 97.7 00:00 rustc
2026-11-11T17:45:59Z load 3.73 2.99 2.65 |  172998 99.9 03:17:42 b4; 15 0.0 06:19:08 rcu_preempt; 57146 0.0 05:05:01 Runner.Listener; 47610 0.0 05:15:44 kworker/2:1-events
2026-11-11T17:46:59Z load 2.08 2.64 2.55 |  172998 99.9 03:18:42 b4; 589793 95.4 00:00 rustc; 589205 17.6 00:10 Runner.Worker; 589525 1.6 00:03 cargo
2026-11-11T17:47:59Z load 3.80 3.17 2.74 |  591731 214 00:01 python; 172998 99.9 03:19:42 b4; 590427 8.8 00:51 python; 589205 3.0 01:10 Runner.Worker
2026-11-11T17:48:59Z load 2.56 2.95 2.69 |  172998 99.9 03:20:42 b4; 15 0.0 06:22:08 rcu_preempt; 57146 0.0 05:08:02 Runner.Listener; 47610 0.0 05:18:45 kworker/2:1-events
2026-11-11T17:49:59Z load 5.42 3.51 2.89 |  596147 600 00:00 tessera_rl_engi; 172998 99.9 03:21:42 b4; 593774 14.1 00:24 Runner.Worker; 593958 2.9 00:22 cargo
2026-11-11T17:50:59Z load 4.92 3.86 3.06 |  596147 344 01:00 tessera_rl_engi; 172998 99.9 03:22:42 b4; 593774 4.4 01:24 Runner.Worker; 593958 0.7 01:22 cargo
2026-11-11T17:51:59Z load 7.89 4.89 3.46 |  600021 566 00:25 tessera_rl_engi; 172998 99.9 03:23:43 b4; 597654 5.5 00:49 Runner.Worker; 597835 1.4 00:46 cargo
2026-11-11T17:52:59Z load 4.19 4.41 3.39 |  601562 100 00:00 rustc; 172998 99.9 03:24:43 b4; 601031 30.5 00:04 Runner.Worker; 601550 10.2 00:00 cargo
2026-11-11T17:53:59Z load 6.05 4.92 3.63 |  606443 236 00:01 python; 172998 99.9 03:25:43 b4; 605776 33.3 00:13 python; 605107 6.6 00:31 Runner.Worker
2026-11-11T17:54:59Z load 3.97 4.51 3.57 |  607956 350 00:00 python; 172998 99.9 03:26:43 b4; 605776 7.4 01:13 python; 605107 2.4 01:31 Runner.Worker
2026-11-11T17:55:59Z load 4.42 4.67 3.69 |  172998 99.9 03:27:43 b4; 15 0.1 06:29:08 rcu_preempt; 57146 0.0 05:15:02 Runner.Listener; 47610 0.0 05:25:45 kworker/2:1-events
2026-11-11T17:56:59Z load 2.26 4.00 3.52 |  172998 99.9 03:28:43 b4; 15 0.1 06:30:08 rcu_preempt; 57146 0.0 05:16:02 Runner.Listener; 47610 0.0 05:26:45 kworker/2:1-events
2026-11-11T17:57:59Z load 1.46 3.45 3.36 |  172998 99.9 03:29:43 b4; 15 0.1 06:31:08 rcu_preempt; 57146 0.0 05:17:02 Runner.Listener; 47610 0.0 05:27:45 kworker/2:1-events
2026-11-11T17:58:59Z load 1.17 3.00 3.21 |  172998 99.9 03:30:43 b4; 15 0.1 06:32:08 rcu_preempt; 57146 0.0 05:18:02 Runner.Listener; 47610 0.0 05:28:45 kworker/2:1-events
2026-11-11T17:59:59Z load 1.06 2.64 3.07 |  172998 99.9 03:31:43 b4; 15 0.1 06:33:08 rcu_preempt; 57146 0.0 05:19:02 Runner.Listener; 47610 0.0 05:29:45 kworker/2:1-events_freezable
2026-11-11T18:00:59Z load 1.02 2.34 2.93 |  172998 99.9 03:32:43 b4; 15 0.1 06:34:08 rcu_preempt; 57146 0.0 05:20:02 Runner.Listener; 47610 0.0 05:30:45 kworker/2:1-mm_percpu_wq
2026-11-11T18:01:59Z load 1.01 2.09 2.81 |  172998 99.9 03:33:43 b4; 15 0.1 06:35:08 rcu_preempt; 57146 0.0 05:21:02 Runner.Listener; 47610 0.0 05:31:45 kworker/2:1-events
2026-11-11T18:02:59Z load 1.00 1.89 2.69 |  172998 99.9 03:34:43 b4; 15 0.1 06:36:08 rcu_preempt; 57146 0.0 05:22:02 Runner.Listener; 47610 0.0 05:32:45 kworker/2:1-events
2026-11-11T18:03:59Z load 1.00 1.72 2.59 |  172998 99.9 03:35:43 b4; 15 0.0 06:37:08 rcu_preempt; 57146 0.0 05:23:02 Runner.Listener; 47610 0.0 05:33:45 kworker/2:1-events
2026-11-11T18:04:59Z load 1.00 1.59 2.48 |  172998 99.9 03:36:43 b4; 15 0.0 06:38:08 rcu_preempt; 57146 0.0 05:24:02 Runner.Listener; 47610 0.0 05:34:45 kworker/2:1-events_freezable
2026-11-11T18:05:59Z load 1.00 1.48 2.39 |  172998 99.9 03:37:43 b4; 15 0.0 06:39:08 rcu_preempt; 57146 0.0 05:25:02 Runner.Listener; 47610 0.0 05:35:45 kworker/2:1-events
2026-11-11T18:06:59Z load 1.00 1.39 2.30 |  172998 99.9 03:38:43 b4; 15 0.0 06:40:08 rcu_preempt; 57146 0.0 05:26:02 Runner.Listener; 47610 0.0 05:36:45 kworker/2:1-events
2026-11-11T18:07:59Z load 1.00 1.32 2.21 |  172998 99.9 03:39:43 b4; 15 0.0 06:41:08 rcu_preempt; 57146 0.0 05:27:02 Runner.Listener; 47610 0.0 05:37:45 kworker/2:1-events_freezable
2026-11-11T18:08:59Z load 1.00 1.26 2.14 |  172998 99.9 03:40:43 b4; 15 0.0 06:42:08 rcu_preempt; 57146 0.0 05:28:02 Runner.Listener; 47610 0.0 05:38:45 kworker/2:1-events
2026-11-11T18:09:59Z load 1.03 1.22 2.07 |  172998 99.9 03:41:43 b4; 15 0.0 06:43:08 rcu_preempt; 57146 0.0 05:29:02 Runner.Listener; 47610 0.0 05:39:45 kworker/2:1-events
2026-11-11T18:10:59Z load 2.29 1.48 2.10 |  172998 99.9 03:42:43 b4; 15 0.0 06:44:08 rcu_preempt; 57146 0.0 05:30:02 Runner.Listener; 47610 0.0 05:40:45 kworker/2:1-mm_percpu_wq
2026-11-11T18:11:59Z load 1.55 1.41 2.03 |  172998 99.9 03:43:43 b4; 623140 26.6 00:06 Runner.Worker; 623325 16.6 00:03 MainThread; 15 0.0 06:45:08 rcu_preempt
2026-11-11T18:12:59Z load 2.81 1.85 2.15 |  172998 99.9 03:44:43 b4; 625620 90.0 00:00 python; 624356 9.6 00:46 python; 623140 3.2 01:06 Runner.Worker
2026-11-11T18:13:59Z load 2.10 1.82 2.11 |  629255 200 00:00 rustc; 629257 200 00:00 ps; 629233 120 00:00 rustc; 629234 110 00:00 rustc
2026-11-11T18:14:59Z load 3.19 2.36 2.29 |  172998 99.9 03:46:43 b4; 15 0.0 06:48:08 rcu_preempt; 57146 0.0 05:34:02 Runner.Listener; 621586 0.0 04:27 kworker/u64:1-events_unbound
2026-11-11T18:15:59Z load 5.83 3.09 2.53 |  636099 566 00:01 rustc; 172998 99.9 03:47:43 b4; 633786 13.7 00:23 Runner.Worker; 633968 2.9 00:20 cargo
2026-11-11T18:16:59Z load 4.83 3.41 2.69 |  636166 338 00:58 tessera_rl_engi; 172998 99.9 03:48:43 b4; 633786 4.2 01:23 Runner.Worker; 633968 0.7 01:20 cargo
2026-11-11T18:17:59Z load 3.39 3.27 2.68 |  639092 508 00:00 python; 172998 99.9 03:49:43 b4; 638013 15.6 00:29 python; 637340 4.5 00:48 Runner.Worker
2026-11-11T18:18:59Z load 3.02 3.16 2.68 |  172998 99.9 03:50:43 b4; 15 0.1 06:52:09 rcu_preempt; 57146 0.0 05:38:02 Runner.Listener; 621586 0.0 08:27 kworker/u64:1-events_unbound
2026-11-11T18:19:59Z load 1.74 2.76 2.57 |  641674 300 00:00 rust-lld; 641672 200 00:00 rustc; 641620 112 00:00 rustc; 641624 100 00:00 rustc
2026-11-11T18:21:00Z load 1.95 2.71 2.57 |  172998 99.9 03:52:43 b4; 15 0.0 06:54:09 rcu_preempt; 57146 0.0 05:40:02 Runner.Listener; 621586 0.0 10:28 kworker/u64:1-events_unbound
2026-11-11T18:22:00Z load 1.77 2.49 2.50 |  172998 99.9 03:53:43 b4; 647210 97.4 00:00 rustc; 646704 27.6 00:04 Runner.Worker; 646888 3.7 00:02 cargo
2026-11-11T18:23:00Z load 1.66 2.37 2.46 |  172998 99.9 03:54:43 b4; 15 0.0 06:56:09 rcu_preempt; 57146 0.0 05:42:02 Runner.Listener; 621586 0.0 12:28 kworker/u64:1-events_unbound
2026-11-11T18:24:00Z load 1.24 2.12 2.37 |  172998 99.9 03:55:43 b4; 15 0.0 06:57:09 rcu_preempt; 57146 0.0 05:43:02 Runner.Listener; 47610 0.0 05:53:45 kworker/2:1-events
2026-11-11T18:25:00Z load 1.12 1.93 2.29 |  172998 99.9 03:56:43 b4; 15 0.0 06:58:09 rcu_preempt; 57146 0.0 05:44:03 Runner.Listener; 47610 0.0 05:54:45 kworker/2:1-events
2026-11-11T18:26:00Z load 1.04 1.76 2.20 |  172998 99.9 03:57:43 b4; 15 0.0 06:59:09 rcu_preempt; 57146 0.0 05:45:03 Runner.Listener; 47610 0.0 05:55:46 kworker/2:1-events
2026-11-11T18:27:00Z load 1.01 1.62 2.12 |  172998 99.9 03:58:43 b4; 15 0.0 07:00:09 rcu_preempt; 57146 0.0 05:46:03 Runner.Listener; 47610 0.0 05:56:46 kworker/2:1-mm_percpu_wq
2026-11-11T18:28:00Z load 1.00 1.50 2.05 |  172998 99.9 03:59:43 b4; 15 0.0 07:01:09 rcu_preempt; 57146 0.0 05:47:03 Runner.Listener; 47610 0.0 05:57:46 kworker/2:1-events
2026-11-11T18:29:00Z load 1.00 1.41 1.98 |  172998 99.9 04:00:43 b4; 15 0.0 07:02:09 rcu_preempt; 57146 0.0 05:48:03 Runner.Listener; 47610 0.0 05:58:46 kworker/2:1-events
2026-11-11T18:30:00Z load 1.46 1.45 1.96 |  172998 99.9 04:01:43 b4; 15 0.0 07:03:09 rcu_preempt; 57146 0.0 05:49:03 Runner.Listener; 47610 0.0 05:59:46 kworker/2:1-mm_percpu_wq
2026-11-11T18:31:00Z load 1.17 1.37 1.90 |  172998 99.9 04:02:44 b4; 15 0.0 07:04:09 rcu_preempt; 57146 0.0 05:50:03 Runner.Listener; 47610 0.0 06:00:46 kworker/2:1-events
2026-11-11T18:32:00Z load 1.06 1.30 1.84 |  172998 99.9 04:03:44 b4; 15 0.0 07:05:09 rcu_preempt; 57146 0.0 05:51:03 Runner.Listener; 47610 0.0 06:01:46 kworker/2:1-events
2026-11-11T18:33:00Z load 1.02 1.24 1.78 |  172998 99.9 04:04:44 b4; 15 0.0 07:06:09 rcu_preempt; 57146 0.0 05:52:03 Runner.Listener; 47610 0.0 06:02:46 kworker/2:1-events
2026-11-11T18:34:00Z load 1.01 1.20 1.73 |  172998 99.9 04:05:44 b4; 15 0.0 07:07:09 rcu_preempt; 57146 0.0 05:53:03 Runner.Listener; 47610 0.0 06:03:46 kworker/2:1-events
2026-11-11T18:35:00Z load 1.00 1.16 1.68 |  172998 99.9 04:06:44 b4; 15 0.0 07:08:09 rcu_preempt; 57146 0.0 05:54:03 Runner.Listener; 47610 0.0 06:04:46 kworker/2:1-events
2026-11-11T18:36:00Z load 1.00 1.13 1.64 |  172998 99.9 04:07:44 b4; 15 0.0 07:09:09 rcu_preempt; 57146 0.0 05:55:03 Runner.Listener; 47610 0.0 06:05:46 kworker/2:1-events
2026-11-11T18:37:00Z load 1.00 1.10 1.60 |  172998 99.9 04:08:44 b4; 15 0.0 07:10:09 rcu_preempt; 57146 0.0 05:56:03 Runner.Listener; 47610 0.0 06:06:46 kworker/2:1-events
2026-11-11T18:38:00Z load 1.00 1.08 1.55 |  172998 99.9 04:09:44 b4; 15 0.0 07:11:09 rcu_preempt; 57146 0.0 05:57:03 Runner.Listener; 47610 0.0 06:07:46 kworker/2:1-events
2026-11-11T18:39:00Z load 1.00 1.06 1.52 |  172998 99.9 04:10:44 b4; 15 0.0 07:12:09 rcu_preempt; 57146 0.0 05:58:03 Runner.Listener; 47610 0.0 06:08:46 kworker/2:1-events
2026-11-11T18:40:00Z load 1.00 1.05 1.48 |  172998 99.9 04:11:44 b4; 15 0.0 07:13:09 rcu_preempt; 57146 0.0 05:59:03 Runner.Listener; 47610 0.0 06:09:46 kworker/2:1-events
2026-11-11T18:41:00Z load 1.00 1.04 1.45 |  172998 99.9 04:12:44 b4; 15 0.0 07:14:09 rcu_preempt; 57146 0.0 06:00:03 Runner.Listener; 47610 0.0 06:10:46 kworker/2:1-events
2026-11-11T18:42:00Z load 2.73 1.46 1.56 |  172998 99.9 04:13:44 b4; 15 0.0 07:15:09 rcu_preempt; 57146 0.0 06:01:03 Runner.Listener; 47610 0.0 06:11:46 kworker/2:1-events_freezable
2026-11-11T18:43:00Z load 1.63 1.37 1.53 |  665136 100 00:00 rustc; 665147 100 00:00 rustc; 172998 99.9 04:14:44 b4; 665009 98.9 00:00 rustc
2026-11-11T18:44:00Z load 1.49 1.41 1.53 |  172998 99.9 04:15:44 b4; 15 0.0 07:17:09 rcu_preempt; 57146 0.0 06:03:03 Runner.Listener; 47610 0.0 06:13:46 kworker/2:1-events
2026-11-11T18:45:00Z load 4.76 2.32 1.83 |  668575 227 00:01 python; 172998 99.9 04:16:44 b4; 667471 13.7 00:32 python; 666800 4.0 00:51 Runner.Worker
2026-11-11T18:46:00Z load 3.93 2.56 1.95 |  670724 103 00:03 rustc; 671530 102 00:00 rustc; 671501 101 00:00 rustc; 671531 100 00:00 rustc
2026-11-11T18:47:00Z load 2.70 2.54 1.98 |  172998 99.9 04:18:44 b4; 15 0.0 07:20:09 rcu_preempt; 57146 0.0 06:06:03 Runner.Listener; 47610 0.0 06:16:46 kworker/2:1-events
2026-11-11T18:48:00Z load 4.41 2.95 2.15 |  676291 113 00:05 rustc; 172998 99.9 04:19:44 b4; 677377 97.5 00:01 rustc; 676600 97.5 00:05 rustc
2026-11-11T18:49:00Z load 6.45 4.00 2.58 |  678910 421 00:43 tessera_rl_engi; 172998 99.9 04:20:44 b4; 676059 5.3 01:07 Runner.Worker; 676239 1.0 01:05 cargo
2026-11-11T18:50:00Z load 3.19 3.52 2.50 |  172998 99.9 04:21:44 b4; 15 0.0 07:23:09 rcu_preempt; 57146 0.0 06:09:03 Runner.Listener; 661109 0.0 09:28 kworker/u64:0-events_power_efficient
2026-11-11T18:51:00Z load 1.80 3.06 2.41 |  172998 99.9 04:22:44 b4; 15 0.0 07:24:09 rcu_preempt; 57146 0.0 06:10:03 Runner.Listener; 661109 0.0 10:28 kworker/u64:0-events_power_efficient
2026-11-11T18:52:00Z load 1.29 2.68 2.31 |  172998 99.9 04:23:44 b4; 15 0.0 07:25:09 rcu_preempt; 57146 0.0 06:11:03 Runner.Listener; 661109 0.0 11:28 kworker/u64:0-events_power_efficient
2026-11-11T18:53:00Z load 1.10 2.37 2.23 |  172998 99.9 04:24:44 b4; 15 0.0 07:26:09 rcu_preempt; 57146 0.0 06:12:03 Runner.Listener; 47610 0.0 06:22:46 kworker/2:1-mm_percpu_wq
2026-11-11T18:54:00Z load 2.63 2.62 2.33 |  684969 102 00:00 cc1plus; 684960 100 00:00 cc1plus; 684977 100 00:00 cc1plus; 684981 100 00:00 cc1plus
2026-11-11T18:55:00Z load 7.40 4.09 2.85 |  688210 569 00:27 tessera_rl_engi; 172998 99.9 04:26:44 b4; 685840 5.8 00:51 Runner.Worker; 686021 1.2 00:48 cargo
2026-11-11T18:56:00Z load 4.47 3.97 2.90 |  172998 99.9 04:27:44 b4; 15 0.0 07:29:10 rcu_preempt; 57146 0.0 06:15:03 Runner.Listener; 661109 0.0 15:28 kworker/u64:0-flush-252:0
2026-11-11T18:57:00Z load 2.34 3.44 2.78 |  172998 99.9 04:28:44 b4; 15 0.0 07:30:10 rcu_preempt; 57146 0.0 06:16:03 Runner.Listener; 661109 0.0 16:28 kworker/u64:0-iou_exit
2026-11-11T18:58:00Z load 1.57 3.01 2.67 |  690681 100 00:00 rustc; 690734 100 00:00 rustc; 690735 100 00:00 rustc; 172998 99.9 04:29:44 b4
2026-11-11T18:59:01Z load 4.08 3.71 2.95 |  692861 494 00:00 python; 172998 99.9 04:30:44 b4; 691595 9.4 00:47 python; 690339 3.3 01:06 Runner.Worker
2026-11-11T19:00:01Z load 3.20 3.58 2.96 |  172998 99.9 04:31:44 b4; 694669 27.6 00:08 Runner.Worker; 15 0.0 07:33:10 rcu_preempt; 57146 0.0 06:19:03 Runner.Listener
2026-11-11T19:01:01Z load 6.85 4.61 3.35 |  699727 542 00:31 tessera_rl_engi; 172998 99.9 04:32:44 b4; 697342 4.4 00:56 Runner.Worker; 697523 1.2 00:54 cargo
2026-11-11T19:02:01Z load 6.15 4.84 3.51 |  172998 99.9 04:33:44 b4; 15 0.0 07:35:10 rcu_preempt; 57146 0.0 06:21:03 Runner.Listener; 661109 0.0 21:28 kworker/u64:0-events_power_efficient
2026-11-11T19:03:01Z load 4.90 4.85 3.61 |  707406 263 00:00 go; 707407 254 00:00 go; 707413 250 00:00 go; 172998 99.9 04:34:44 b4
2026-11-11T19:04:01Z load 2.58 4.21 3.46 |  172998 99.9 04:35:44 b4; 15 0.0 07:37:10 rcu_preempt; 57146 0.0 06:23:04 Runner.Listener; 661109 0.0 23:28 kworker/u64:0-events_power_efficient
2026-11-11T19:05:01Z load 3.44 4.02 3.43 |  711815 116 00:00 go; 711817 116 00:00 go; 711820 116 00:00 go; 710471 100 00:05 rustc
2026-11-11T19:06:01Z load 6.32 4.93 3.80 |  713114 443 00:43 tessera_rl_engi; 172998 99.9 04:37:45 b4; 710241 5.3 01:07 Runner.Worker; 710420 0.9 01:05 cargo
2026-11-11T19:07:01Z load 3.85 4.59 3.76 |  172998 99.9 04:38:45 b4; 15 0.0 07:40:10 rcu_preempt; 57146 0.0 06:26:04 Runner.Listener; 661109 0.0 26:29 kworker/u64:0-writeback
2026-11-11T19:08:01Z load 3.95 4.37 3.73 |  172998 99.9 04:39:45 b4; 15 0.0 07:41:10 rcu_preempt; 57146 0.0 06:27:04 Runner.Listener; 661109 0.0 27:29 kworker/u64:0-flush-252:0
2026-11-11T19:09:01Z load 2.54 3.93 3.62 |  172998 99.9 04:40:45 b4; 15 0.0 07:42:10 rcu_preempt; 57146 0.0 06:28:04 Runner.Listener; 661109 0.0 28:29 kworker/u64:0-flush-252:0
2026-11-11T19:10:01Z load 3.93 3.99 3.65 |  172998 99.9 04:41:45 b4; 721012 23.9 00:18 python; 720340 5.2 00:37 Runner.Worker; 720984 2.2 00:18 uv
2026-11-11T19:11:01Z load 2.99 3.72 3.58 |  723704 331 00:02 python; 723790 147 00:00 go; 723792 135 00:00 go; 723788 117 00:00 go
2026-11-11T19:12:01Z load 2.30 3.47 3.51 |  172998 99.9 04:43:45 b4; 15 0.0 07:45:10 rcu_preempt; 57146 0.0 06:31:04 Runner.Listener; 661109 0.0 31:29 kworker/u64:0-flush-252:0
2026-11-11T19:13:01Z load 3.79 3.79 3.62 |  172998 99.9 04:44:45 b4; 15 0.0 07:46:10 rcu_preempt; 57146 0.0 06:32:04 Runner.Listener; 661109 0.0 32:29 kworker/u64:0-flush-252:0
2026-11-11T19:14:01Z load 3.14 3.56 3.55 |  730260 105 00:00 link; 730261 105 00:00 link; 729825 103 00:00 go; 729821 100 00:00 go
2026-11-11T19:15:01Z load 4.74 3.75 3.60 |  731349 234 00:07 rustc; 731527 155 00:06 rustc; 732088 122 00:01 rustc; 732206 100 00:00 rustc
2026-11-11T19:16:01Z load 5.16 4.17 3.76 |  733258 403 00:47 tessera_rl_engi; 172998 99.9 04:47:45 b4; 730354 4.1 01:11 Runner.Worker; 730534 0.9 01:09 cargo
2026-11-11T19:17:01Z load 3.12 3.76 3.65 |  734387 105 00:00 link; 734374 104 00:00 link; 734362 100 00:00 link; 172998 99.9 04:48:45 b4
2026-11-11T19:18:01Z load 3.25 3.58 3.59 |  735557 630 00:04 rustc; 172998 99.9 04:49:45 b4; 734467 13.7 00:13 Runner.Worker; 734795 1.7 00:09 cargo
2026-11-11T19:19:01Z load 4.45 3.94 3.71 |  737983 220 00:00 go; 737979 218 00:00 go; 737975 212 00:00 go; 738400 200 00:00 link
2026-11-11T19:20:01Z load 3.18 3.65 3.62 |  172998 99.9 04:51:45 b4; 736856 45.2 01:26 pytest; 734467 1.9 02:13 Runner.Worker; 15 0.1 07:53:10 rcu_preempt
2026-11-11T19:21:01Z load 2.43 3.35 3.52 |  739739 275 00:00 go; 739740 250 00:00 go; 739746 225 00:00 go; 172998 99.9 04:52:45 b4
2026-11-11T19:22:01Z load 2.34 3.13 3.43 |  742655 106 00:00 link; 742644 106 00:00 link; 742669 103 00:00 link; 172998 99.9 04:53:45 b4
2026-11-11T19:23:01Z load 2.30 2.97 3.36 |  743044 100 00:00 python; 172998 99.9 04:54:45 b4; 736856 19.5 04:26 pytest; 734467 0.9 05:13 Runner.Worker
2026-11-11T19:24:01Z load 2.46 2.87 3.30 |  744199 105 00:00 link; 744170 105 00:00 link; 743725 100 00:01 python; 743748 100 00:00 go
2026-11-11T19:25:01Z load 2.48 2.77 3.23 |  744926 100 00:00 python; 172998 99.9 04:56:45 b4; 744928 96.7 00:00 python; 736856 13.5 06:26 pytest
2026-11-11T19:26:01Z load 2.02 2.59 3.14 |  745652 250 00:00 go; 745647 226 00:00 go; 745645 213 00:00 go; 746052 100 00:00 link
2026-11-11T19:27:01Z load 3.26 2.88 3.21 |  172998 99.9 04:58:45 b4; 15 0.1 08:00:11 rcu_preempt; 57146 0.0 06:46:04 Runner.Listener; 47610 0.0 06:56:47 kworker/2:1-events
2026-11-11T19:28:01Z load 2.02 2.59 3.08 |  750265 350 00:00 go; 750263 300 00:00 go; 750270 300 00:00 go; 172998 99.9 04:59:45 b4
2026-11-11T19:29:01Z load 2.25 2.48 3.01 |  751265 116 00:00 link; 751266 106 00:00 link; 751286 100 00:00 link; 172998 99.9 05:00:45 b4
2026-11-11T19:30:01Z load 1.70 2.26 2.90 |  172998 99.9 05:01:45 b4; 15 0.1 08:03:11 rcu_preempt; 57146 0.0 06:49:04 Runner.Listener; 47610 0.0 06:59:47 kworker/2:1-events_freezable
2026-11-11T19:31:02Z load 1.25 2.03 2.77 |  752619 109 00:00 link; 752618 104 00:00 link; 752601 104 00:00 link; 172998 99.9 05:02:45 b4
2026-11-11T19:32:02Z load 1.57 1.94 2.69 |  172998 99.9 05:03:45 b4; 15 0.1 08:05:11 rcu_preempt; 57146 0.0 06:51:04 Runner.Listener; 47610 0.0 07:01:47 kworker/2:1-events
2026-11-11T19:33:02Z load 1.21 1.76 2.58 |  753254 110 00:00 go; 753246 106 00:00 go; 753652 105 00:00 link; 753663 105 00:00 link
2026-11-11T19:34:02Z load 1.31 1.67 2.50 |  172998 99.9 05:05:45 b4; 15 0.1 08:07:11 rcu_preempt; 57146 0.0 06:53:04 Runner.Listener; 47610 0.0 07:03:47 kworker/2:1-events
2026-11-11T19:35:02Z load 1.11 1.55 2.40 |  754420 117 00:00 go; 754421 117 00:00 go; 754422 117 00:00 go; 754827 106 00:00 link
2026-11-11T19:36:02Z load 1.28 1.50 2.33 |  172998 99.9 05:07:45 b4; 15 0.1 08:09:11 rcu_preempt; 57146 0.0 06:55:05 Runner.Listener; 47610 0.0 07:05:48 kworker/2:1-events
2026-11-11T19:37:02Z load 1.10 1.40 2.24 |  755484 128 00:00 go; 755483 124 00:00 go; 755475 123 00:00 go; 755895 108 00:00 link
2026-11-11T19:38:02Z load 1.28 1.38 2.18 |  172998 99.9 05:09:45 b4; 15 0.1 08:11:11 rcu_preempt; 57146 0.0 06:57:05 Runner.Listener; 47610 0.0 07:07:48 kworker/2:1-events
2026-11-11T19:39:02Z load 1.13 1.32 2.11 |  172998 99.9 05:10:45 b4; 15 0.0 08:12:11 rcu_preempt; 57146 0.0 06:58:05 Runner.Listener; 47610 0.0 07:08:48 kworker/2:1-events
2026-11-11T19:40:02Z load 2.81 1.63 2.15 |  757593 104 00:00 link; 172998 99.9 05:11:46 b4; 757151 61.8 00:00 go; 15 0.0 08:13:11 rcu_preempt
2026-11-11T19:41:02Z load 3.02 1.79 2.17 |  172998 99.9 05:12:46 b4; 15 0.0 08:14:11 rcu_preempt; 57146 0.0 07:00:05 Runner.Listener; 47610 0.0 07:10:48 kworker/2:1-events
2026-11-11T19:42:02Z load 1.74 1.64 2.09 |  758953 103 00:00 link; 758958 103 00:00 link; 758935 107 00:00 link; 172998 99.9 05:13:46 b4
2026-11-11T19:43:02Z load 1.51 1.58 2.04 |  172998 99.9 05:14:46 b4; 15 0.0 08:16:11 rcu_preempt; 57146 0.0 07:02:05 Runner.Listener; 47610 0.0 07:12:48 kworker/2:1-events
2026-11-11T19:44:02Z load 1.19 1.47 1.97 |  760055 104 00:00 link; 760027 100 00:00 link; 760040 100 00:00 link; 172998 99.9 05:15:46 b4
2026-11-11T19:45:02Z load 1.31 1.43 1.92 |  172998 99.9 05:16:46 b4; 15 0.0 08:18:11 rcu_preempt; 57146 0.0 07:04:05 Runner.Listener; 47610 0.0 07:14:48 kworker/2:1-events
2026-11-11T19:46:02Z load 1.11 1.35 1.86 |  172998 99.9 05:17:46 b4; 15 0.0 08:19:11 rcu_preempt; 57146 0.0 07:05:05 Runner.Listener; 47610 0.0 07:15:48 kworker/2:1-events
2026-11-11T19:47:02Z load 1.28 1.33 1.82 |  172998 99.9 05:18:46 b4; 15 0.0 08:20:11 rcu_preempt; 57146 0.0 07:06:05 Runner.Listener; 47610 0.0 07:16:48 kworker/2:1-events
2026-11-11T19:48:02Z load 1.10 1.27 1.77 |  172998 99.9 05:19:46 b4; 15 0.0 08:21:11 rcu_preempt; 57146 0.0 07:07:05 Runner.Listener; 47610 0.0 07:17:48 kworker/2:1-events
2026-11-11T19:49:02Z load 2.80 1.58 1.84 |  172998 99.9 05:20:46 b4; 15 0.0 08:22:11 rcu_preempt; 57146 0.0 07:08:05 Runner.Listener; 47610 0.0 07:18:48 kworker/2:1-events
2026-11-11T19:50:02Z load 1.74 1.49 1.79 |  172998 99.9 05:21:46 b4; 15 0.0 08:23:11 rcu_preempt; 57146 0.0 07:09:05 Runner.Listener; 47610 0.0 07:19:48 kworker/2:1-events
2026-11-11T19:51:02Z load 1.27 1.40 1.74 |  172998 99.9 05:22:46 b4; 15 0.0 08:24:11 rcu_preempt; 57146 0.0 07:10:05 Runner.Listener; 47610 0.0 07:20:48 kworker/2:1-events
2026-11-11T19:52:02Z load 1.66 1.44 1.73 |  172998 99.9 05:23:46 b4; 15 0.0 08:25:11 rcu_preempt; 57146 0.0 07:11:05 Runner.Listener; 47610 0.0 07:21:48 kworker/2:1-events
2026-11-11T19:53:02Z load 1.24 1.36 1.68 |  172998 99.9 05:24:46 b4; 15 0.0 08:26:11 rcu_preempt; 57146 0.0 07:12:05 Runner.Listener; 47610 0.0 07:22:48 kworker/2:1-events
2026-11-11T19:54:02Z load 1.33 1.34 1.65 |  172998 99.9 05:25:46 b4; 15 0.0 08:27:11 rcu_preempt; 57146 0.0 07:13:05 Runner.Listener; 47610 0.0 07:23:48 kworker/2:1-events
2026-11-11T19:55:02Z load 1.12 1.28 1.61 |  172998 99.9 05:26:46 b4; 15 0.0 08:28:11 rcu_preempt; 57146 0.0 07:14:05 Runner.Listener; 47610 0.0 07:24:48 kworker/2:1-mm_percpu_wq
2026-11-11T19:56:02Z load 1.28 1.27 1.58 |  172998 99.9 05:27:46 b4; 15 0.0 08:29:11 rcu_preempt; 57146 0.0 07:15:05 Runner.Listener; 47610 0.0 07:25:48 kworker/2:1-events
2026-11-11T19:57:02Z load 1.10 1.22 1.54 |  172998 99.9 05:28:46 b4; 15 0.0 08:30:11 rcu_preempt; 57146 0.0 07:16:05 Runner.Listener; 47610 0.0 07:26:48 kworker/2:1-events
2026-11-11T19:58:02Z load 1.42 1.27 1.54 |  172998 99.9 05:29:46 b4; 15 0.0 08:31:11 rcu_preempt; 57146 0.0 07:17:05 Runner.Listener; 47610 0.0 07:27:48 kworker/2:1-mm_percpu_wq
2026-11-11T19:59:02Z load 1.15 1.22 1.50 |  172998 99.9 05:30:46 b4; 15 0.0 08:32:11 rcu_preempt; 57146 0.0 07:18:05 Runner.Listener; 47610 0.0 07:28:48 kworker/2:1-events
2026-11-11T20:00:02Z load 3.70 1.73 1.65 |  172998 99.9 05:31:46 b4; 15 0.0 08:33:11 rcu_preempt; 57146 0.0 07:19:05 Runner.Listener; 47610 0.0 07:29:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:01:02Z load 2.23 1.64 1.62 |  172998 99.9 05:32:46 b4; 15 0.0 08:34:11 rcu_preempt; 57146 0.0 07:20:05 Runner.Listener; 47610 0.0 07:30:48 kworker/2:1-events
2026-11-11T20:02:02Z load 1.45 1.52 1.58 |  172998 99.9 05:33:46 b4; 15 0.0 08:35:11 rcu_preempt; 57146 0.0 07:21:05 Runner.Listener; 47610 0.0 07:31:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:03:02Z load 1.32 1.46 1.55 |  172998 99.9 05:34:46 b4; 15 0.0 08:36:11 rcu_preempt; 57146 0.0 07:22:05 Runner.Listener; 47610 0.0 07:32:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:04:02Z load 1.12 1.37 1.51 |  172998 99.9 05:35:46 b4; 15 0.0 08:37:11 rcu_preempt; 57146 0.0 07:23:05 Runner.Listener; 47610 0.0 07:33:48 kworker/2:1-events
2026-11-11T20:05:02Z load 1.28 1.35 1.50 |  172998 99.9 05:36:46 b4; 15 0.0 08:38:11 rcu_preempt; 57146 0.0 07:24:05 Runner.Listener; 47610 0.0 07:34:48 kworker/2:1-events
2026-11-11T20:06:02Z load 1.18 1.30 1.47 |  172998 99.9 05:37:46 b4; 15 0.0 08:39:12 rcu_preempt; 57146 0.0 07:25:05 Runner.Listener; 47610 0.0 07:35:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:07:02Z load 1.07 1.25 1.43 |  172998 99.9 05:38:46 b4; 15 0.0 08:40:12 rcu_preempt; 57146 0.0 07:26:05 Runner.Listener; 47610 0.0 07:36:48 kworker/2:1-events
2026-11-11T20:08:02Z load 1.90 1.38 1.47 |  172998 99.9 05:39:46 b4; 15 0.0 08:41:12 rcu_preempt; 57146 0.0 07:27:05 Runner.Listener; 47610 0.0 07:37:48 kworker/2:1-events
2026-11-11T20:09:02Z load 1.33 1.31 1.43 |  172998 99.9 05:40:46 b4; 15 0.0 08:42:12 rcu_preempt; 57146 0.0 07:28:05 Runner.Listener; 47610 0.0 07:38:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:10:02Z load 1.36 1.30 1.42 |  172998 99.9 05:41:46 b4; 15 0.0 08:43:12 rcu_preempt; 57146 0.0 07:29:05 Runner.Listener; 47610 0.0 07:39:48 kworker/2:1-events
2026-11-11T20:11:02Z load 1.13 1.24 1.39 |  172998 99.9 05:42:46 b4; 15 0.0 08:44:12 rcu_preempt; 57146 0.0 07:30:05 Runner.Listener; 47610 0.0 07:40:48 kworker/2:1-events
2026-11-11T20:12:02Z load 1.29 1.25 1.38 |  172998 99.9 05:43:46 b4; 15 0.0 08:45:12 rcu_preempt; 57146 0.0 07:31:05 Runner.Listener; 47610 0.0 07:41:48 kworker/2:1-events
2026-11-11T20:13:02Z load 1.10 1.20 1.35 |  172998 99.9 05:44:46 b4; 15 0.0 08:46:12 rcu_preempt; 57146 0.0 07:32:05 Runner.Listener; 47610 0.0 07:42:48 kworker/2:1-events
2026-11-11T20:14:03Z load 1.28 1.21 1.35 |  172998 99.9 05:45:46 b4; 15 0.0 08:47:12 rcu_preempt; 57146 0.0 07:33:05 Runner.Listener; 47610 0.0 07:43:48 kworker/2:1-events
2026-11-11T20:15:03Z load 1.10 1.17 1.32 |  172998 99.9 05:46:46 b4; 15 0.0 08:48:12 rcu_preempt; 57146 0.0 07:34:05 Runner.Listener; 47610 0.0 07:44:48 kworker/2:1-mm_percpu_wq
2026-11-11T20:16:03Z load 1.04 1.14 1.30 |  172998 99.9 05:47:46 b4; 15 0.0 08:49:12 rcu_preempt; 57146 0.0 07:35:05 Runner.Listener; 47610 0.0 07:45:48 kworker/2:1-events
2026-11-11T20:17:03Z load 1.01 1.11 1.28 |  172998 99.9 05:48:46 b4; 15 0.0 08:50:12 rcu_preempt; 57146 0.0 07:36:05 Runner.Listener; 47610 0.0 07:46:48 kworker/2:1-events
2026-11-11T20:18:03Z load 1.00 1.09 1.26 |  172998 99.9 05:49:46 b4; 15 0.0 08:51:12 rcu_preempt; 57146 0.0 07:37:06 Runner.Listener; 47610 0.0 07:47:48 kworker/2:1-events
2026-11-11T20:19:03Z load 1.24 1.12 1.26 |  172998 99.9 05:50:46 b4; 15 0.0 08:52:12 rcu_preempt; 57146 0.0 07:38:06 Runner.Listener; 47610 0.0 07:48:48 kworker/2:1-events
2026-11-11T20:20:03Z load 1.09 1.09 1.24 |  172998 99.9 05:51:46 b4; 15 0.0 08:53:12 rcu_preempt; 57146 0.0 07:39:06 Runner.Listener; 47610 0.0 07:49:49 kworker/2:1-events
2026-11-11T20:21:03Z load 1.27 1.13 1.24 |  172998 99.9 05:52:46 b4; 15 0.0 08:54:12 rcu_preempt; 57146 0.0 07:40:06 Runner.Listener; 47610 0.0 07:50:49 kworker/2:1-events
2026-11-11T20:22:03Z load 1.10 1.10 1.22 |  172998 99.9 05:53:46 b4; 15 0.0 08:55:12 rcu_preempt; 57146 0.0 07:41:06 Runner.Listener; 47610 0.0 07:51:49 kworker/2:1-events
2026-11-11T20:23:03Z load 1.27 1.13 1.22 |  172998 99.9 05:54:46 b4; 15 0.0 08:56:12 rcu_preempt; 57146 0.0 07:42:06 Runner.Listener; 47610 0.0 07:52:49 kworker/2:1-events
2026-11-11T20:24:03Z load 1.10 1.10 1.20 |  172998 99.9 05:55:47 b4; 15 0.0 08:57:12 rcu_preempt; 57146 0.0 07:43:06 Runner.Listener; 47610 0.0 07:53:49 kworker/2:1-mm_percpu_wq
2026-11-11T20:25:03Z load 1.03 1.08 1.18 |  172998 99.9 05:56:47 b4; 15 0.0 08:58:12 rcu_preempt; 57146 0.0 07:44:06 Runner.Listener; 47610 0.0 07:54:49 kworker/2:1-events
2026-11-11T20:26:03Z load 1.01 1.06 1.17 |  172998 99.9 05:57:47 b4; 15 0.0 08:59:12 rcu_preempt; 57146 0.0 07:45:06 Runner.Listener; 47610 0.0 07:55:49 kworker/2:1-events
2026-11-11T20:27:03Z load 1.00 1.05 1.16 |  172998 99.9 05:58:47 b4; 15 0.0 09:00:12 rcu_preempt; 57146 0.0 07:46:06 Runner.Listener; 47610 0.0 07:56:49 kworker/2:1-events
2026-11-11T20:28:03Z load 1.00 1.04 1.15 |  172998 99.9 05:59:47 b4; 15 0.0 09:01:12 rcu_preempt; 57146 0.0 07:47:06 Runner.Listener; 47610 0.0 07:57:49 kworker/2:1-events
2026-11-11T20:29:03Z load 1.00 1.03 1.14 |  172998 99.9 06:00:47 b4; 15 0.0 09:02:12 rcu_preempt; 57146 0.0 07:48:06 Runner.Listener; 47610 0.0 07:58:49 kworker/2:1-events
2026-11-11T20:30:03Z load 1.00 1.02 1.12 |  172998 99.9 06:01:47 b4; 15 0.0 09:03:12 rcu_preempt; 57146 0.0 07:49:06 Runner.Listener; 47610 0.0 07:59:49 kworker/2:1-events
2026-11-11T20:31:03Z load 1.00 1.02 1.11 |  172998 99.9 06:02:47 b4; 15 0.0 09:04:12 rcu_preempt; 57146 0.0 07:50:06 Runner.Listener; 47610 0.0 08:00:49 kworker/2:1-mm_percpu_wq
2026-11-11T20:32:03Z load 1.24 1.06 1.12 |  172998 99.9 06:03:47 b4; 15 0.0 09:05:12 rcu_preempt; 57146 0.0 07:51:06 Runner.Listener; 47610 0.0 08:01:49 kworker/2:1-events
2026-11-11T20:33:03Z load 1.09 1.05 1.11 |  172998 99.9 06:04:47 b4; 15 0.0 09:06:12 rcu_preempt; 57146 0.0 07:52:06 Runner.Listener; 47610 0.0 08:02:49 kworker/2:1-events
2026-11-11T20:34:03Z load 1.03 1.04 1.09 |  172998 99.9 06:05:47 b4; 15 0.0 09:07:12 rcu_preempt; 57146 0.0 07:53:06 Runner.Listener; 47610 0.0 08:03:49 kworker/2:1-events
2026-11-11T20:35:03Z load 1.01 1.03 1.09 |  172998 99.9 06:06:47 b4; 15 0.0 09:08:12 rcu_preempt; 57146 0.0 07:54:06 Runner.Listener; 47610 0.0 08:04:49 kworker/2:1-mm_percpu_wq
2026-11-11T20:36:03Z load 1.00 1.02 1.08 |  172998 99.9 06:07:47 b4; 15 0.0 09:09:12 rcu_preempt; 57146 0.0 07:55:06 Runner.Listener; 47610 0.0 08:05:49 kworker/2:1-events
2026-11-11T20:37:03Z load 1.00 1.02 1.07 |  172998 99.9 06:08:47 b4; 15 0.0 09:10:12 rcu_preempt; 57146 0.0 07:56:06 Runner.Listener; 47610 0.0 08:06:49 kworker/2:1-events
2026-11-11T20:38:03Z load 1.00 1.01 1.07 |  172998 99.9 06:09:47 b4; 15 0.0 09:11:12 rcu_preempt; 57146 0.0 07:57:06 Runner.Listener; 47610 0.0 08:07:49 kworker/2:1-events
2026-11-11T20:39:03Z load 1.00 1.00 1.06 |  172998 99.9 06:10:47 b4; 15 0.0 09:12:12 rcu_preempt; 57146 0.0 07:58:06 Runner.Listener; 47610 0.0 08:08:49 kworker/2:1-events
2026-11-11T20:40:03Z load 1.06 1.03 1.07 |  172998 99.9 06:11:47 b4; 15 0.0 09:13:12 rcu_preempt; 57146 0.0 07:59:06 Runner.Listener; 47610 0.0 08:09:49 kworker/2:1-events
2026-11-11T20:41:03Z load 1.02 1.02 1.06 |  172998 99.9 06:12:47 b4; 15 0.0 09:14:12 rcu_preempt; 57146 0.0 08:00:06 Runner.Listener; 47610 0.0 08:10:49 kworker/2:1-events
2026-11-11T20:42:03Z load 1.01 1.02 1.06 |  172998 99.9 06:13:47 b4; 15 0.0 09:15:12 rcu_preempt; 57146 0.0 08:01:06 Runner.Listener; 47610 0.0 08:11:49 kworker/2:1-events
2026-11-11T20:43:03Z load 1.16 1.04 1.06 |  172998 99.9 06:14:47 b4; 15 0.0 09:16:12 rcu_preempt; 57146 0.0 08:02:06 Runner.Listener; 47610 0.0 08:12:49 kworker/2:1-events
2026-11-11T20:44:03Z load 1.06 1.03 1.06 |  172998 99.9 06:15:47 b4; 15 0.0 09:17:12 rcu_preempt; 57146 0.0 08:03:06 Runner.Listener; 47610 0.0 08:13:49 kworker/2:1-events
2026-11-11T20:45:03Z load 1.02 1.02 1.05 |  172998 99.9 06:16:47 b4; 15 0.0 09:18:12 rcu_preempt; 57146 0.0 08:04:06 Runner.Listener; 47610 0.0 08:14:49 kworker/2:1-events
2026-11-11T20:46:03Z load 1.00 1.02 1.04 |  172998 99.9 06:17:47 b4; 15 0.0 09:19:12 rcu_preempt; 57146 0.0 08:05:06 Runner.Listener; 47610 0.0 08:15:49 kworker/2:1-events
2026-11-11T20:47:03Z load 1.00 1.01 1.04 |  172998 99.9 06:18:47 b4; 15 0.0 09:20:12 rcu_preempt; 57146 0.0 08:06:06 Runner.Listener; 47610 0.0 08:16:49 kworker/2:1-mm_percpu_wq
2026-11-11T20:48:03Z load 1.00 1.01 1.03 |  172998 99.9 06:19:47 b4; 15 0.0 09:21:12 rcu_preempt; 57146 0.0 08:07:06 Runner.Listener; 47610 0.0 08:17:49 kworker/2:1-events_freezable
2026-11-11T20:49:03Z load 1.00 1.00 1.03 |  172998 99.9 06:20:47 b4; 15 0.0 09:22:12 rcu_preempt; 57146 0.0 08:08:06 Runner.Listener; 47610 0.0 08:18:49 kworker/2:1-events
2026-11-11T20:50:03Z load 1.00 1.00 1.02 |  172998 99.9 06:21:47 b4; 15 0.0 09:23:12 rcu_preempt; 57146 0.0 08:09:06 Runner.Listener; 47610 0.0 08:19:49 kworker/2:1-events
2026-11-11T20:51:03Z load 1.00 1.00 1.02 |  172998 99.9 06:22:47 b4; 15 0.0 09:24:12 rcu_preempt; 57146 0.0 08:10:06 Runner.Listener; 47610 0.0 08:20:49 kworker/2:1-events
2026-11-11T20:52:03Z load 1.00 1.00 1.01 |  172998 99.9 06:23:47 b4; 15 0.0 09:25:13 rcu_preempt; 57146 0.0 08:11:06 Runner.Listener; 47610 0.0 08:21:49 kworker/2:1-events
2026-11-11T20:53:03Z load 1.00 1.00 1.00 |  172998 99.9 06:24:47 b4; 15 0.0 09:26:13 rcu_preempt; 57146 0.0 08:12:06 Runner.Listener; 47610 0.0 08:22:49 kworker/2:1-events
2026-11-11T20:54:03Z load 1.00 1.00 1.00 |  172998 99.9 06:25:47 b4; 15 0.0 09:27:13 rcu_preempt; 57146 0.0 08:13:06 Runner.Listener; 47610 0.0 08:23:49 kworker/2:1-events
2026-11-11T20:55:03Z load 1.00 1.00 1.00 |  172998 99.9 06:26:47 b4; 15 0.0 09:28:13 rcu_preempt; 57146 0.0 08:14:06 Runner.Listener; 47610 0.0 08:24:49 kworker/2:1-events
2026-11-11T20:56:03Z load 1.00 1.00 1.00 |  172998 99.9 06:27:47 b4; 15 0.0 09:29:13 rcu_preempt; 57146 0.0 08:15:06 Runner.Listener; 47610 0.0 08:25:49 kworker/2:1-events
2026-11-11T20:57:03Z load 1.00 1.00 1.00 |  172998 99.9 06:28:47 b4; 15 0.0 09:30:13 rcu_preempt; 57146 0.0 08:16:06 Runner.Listener; 47610 0.0 08:26:49 kworker/2:1-events
2026-11-11T20:58:03Z load 1.00 1.00 1.00 |  172998 99.9 06:29:47 b4; 15 0.0 09:31:13 rcu_preempt; 57146 0.0 08:17:06 Runner.Listener; 47610 0.0 08:27:49 kworker/2:1-events
2026-11-11T20:59:03Z load 1.00 1.00 1.00 |  172998 99.9 06:30:47 b4; 15 0.0 09:32:13 rcu_preempt; 57146 0.0 08:18:06 Runner.Listener; 47610 0.0 08:28:49 kworker/2:1-events
2026-11-11T21:00:04Z load 1.00 1.00 1.00 |  172998 99.9 06:31:47 b4; 15 0.0 09:33:13 rcu_preempt; 57146 0.0 08:19:06 Runner.Listener; 47610 0.0 08:29:49 kworker/2:1-events
2026-11-11T21:01:04Z load 1.00 1.00 1.00 |  172998 99.9 06:32:47 b4; 15 0.0 09:34:13 rcu_preempt; 57146 0.0 08:20:06 Runner.Listener; 47610 0.0 08:30:49 kworker/2:1-events_freezable
2026-11-11T21:02:04Z load 1.00 1.00 1.00 |  172998 99.9 06:33:47 b4; 15 0.0 09:35:13 rcu_preempt; 57146 0.0 08:21:06 Runner.Listener; 47610 0.0 08:31:49 kworker/2:1-events
2026-11-11T21:03:04Z load 1.06 1.02 1.00 |  172998 99.9 06:34:47 b4; 15 0.0 09:36:13 rcu_preempt; 57146 0.0 08:22:06 Runner.Listener; 47610 0.0 08:32:49 kworker/2:1-events
2026-11-11T21:04:04Z load 1.02 1.01 1.00 |  172998 99.9 06:35:47 b4; 15 0.0 09:37:13 rcu_preempt; 57146 0.0 08:23:07 Runner.Listener; 47610 0.0 08:33:49 kworker/2:1-events
2026-11-11T21:05:04Z load 1.01 1.00 1.00 |  172998 99.9 06:36:47 b4; 15 0.0 09:38:13 rcu_preempt; 57146 0.0 08:24:07 Runner.Listener; 47610 0.0 08:34:50 kworker/2:1-events
2026-11-11T21:06:04Z load 1.00 1.00 1.00 |  172998 99.9 06:37:47 b4; 15 0.0 09:39:13 rcu_preempt; 57146 0.0 08:25:07 Runner.Listener; 47610 0.0 08:35:50 kworker/2:1-events
2026-11-11T21:07:04Z load 1.00 1.00 1.00 |  172998 99.9 06:38:47 b4; 15 0.0 09:40:13 rcu_preempt; 57146 0.0 08:26:07 Runner.Listener; 47610 0.0 08:36:50 kworker/2:1-events
2026-11-11T21:08:04Z load 1.00 1.00 1.00 |  172998 99.9 06:39:47 b4; 15 0.0 09:41:13 rcu_preempt; 57146 0.0 08:27:07 Runner.Listener; 47610 0.0 08:37:50 kworker/2:1-events
2026-11-11T21:09:04Z load 1.00 1.00 1.00 |  172998 99.9 06:40:47 b4; 15 0.0 09:42:13 rcu_preempt; 57146 0.0 08:28:07 Runner.Listener; 47610 0.0 08:38:50 kworker/2:1-events
2026-11-11T21:10:04Z load 1.00 1.00 1.00 |  172998 99.9 06:41:48 b4; 810885 11.7 00:00 systemd; 15 0.0 09:43:13 rcu_preempt; 57146 0.0 08:29:07 Runner.Listener
2026-11-11T21:11:04Z load 1.00 1.00 1.00 |  172998 99.9 06:42:48 b4; 15 0.0 09:44:13 rcu_preempt; 57146 0.0 08:30:07 Runner.Listener; 47610 0.0 08:40:50 kworker/2:1-events
2026-11-11T21:12:04Z load 1.00 1.00 1.00 |  172998 99.9 06:43:48 b4; 15 0.0 09:45:13 rcu_preempt; 57146 0.0 08:31:07 Runner.Listener; 47610 0.0 08:41:50 kworker/2:1-events
2026-11-11T21:13:04Z load 1.00 1.00 1.00 |  172998 99.9 06:44:48 b4; 15 0.0 09:46:13 rcu_preempt; 57146 0.0 08:32:07 Runner.Listener; 47610 0.0 08:42:50 kworker/2:1-events
2026-11-11T21:14:04Z load 1.00 1.00 1.00 |  172998 99.9 06:45:48 b4; 15 0.0 09:47:13 rcu_preempt; 57146 0.0 08:33:07 Runner.Listener; 47610 0.0 08:43:50 kworker/2:1-events
2026-11-11T21:15:04Z load 1.00 1.00 1.00 |  172998 99.9 06:46:48 b4; 15 0.0 09:48:13 rcu_preempt; 57146 0.0 08:34:07 Runner.Listener; 47610 0.0 08:44:50 kworker/2:1-events
2026-11-11T21:16:04Z load 1.00 1.00 1.00 |  172998 99.9 06:47:48 b4; 15 0.0 09:49:13 rcu_preempt; 57146 0.0 08:35:07 Runner.Listener; 47610 0.0 08:45:50 kworker/2:1-events
2026-11-11T21:17:04Z load 1.00 1.00 1.00 |  172998 99.9 06:48:48 b4; 15 0.0 09:50:13 rcu_preempt; 57146 0.0 08:36:07 Runner.Listener; 47610 0.0 08:46:50 kworker/2:1-events
2026-11-11T21:18:04Z load 1.00 1.00 1.00 |  172998 99.9 06:49:48 b4; 15 0.0 09:51:13 rcu_preempt; 57146 0.0 08:37:07 Runner.Listener; 47610 0.0 08:47:50 kworker/2:1-events
2026-11-11T21:19:04Z load 1.00 1.00 1.00 |  172998 99.9 06:50:48 b4; 15 0.0 09:52:13 rcu_preempt; 57146 0.0 08:38:07 Runner.Listener; 47610 0.0 08:48:50 kworker/2:1-events
2026-11-11T21:20:04Z load 1.07 1.03 1.01 |  172998 99.9 06:51:48 b4; 816791 14.2 00:00 systemd; 15 0.0 09:53:13 rcu_preempt; 57146 0.0 08:39:07 Runner.Listener
2026-11-11T21:21:04Z load 1.02 1.02 1.00 |  172998 99.9 06:52:48 b4; 15 0.0 09:54:13 rcu_preempt; 57146 0.0 08:40:07 Runner.Listener; 47610 0.0 08:50:50 kworker/2:1-events
2026-11-11T21:22:04Z load 1.01 1.01 1.00 |  172998 99.9 06:53:48 b4; 15 0.0 09:55:13 rcu_preempt; 57146 0.0 08:41:07 Runner.Listener; 47610 0.0 08:51:50 kworker/2:1-events
2026-11-11T21:23:04Z load 1.00 1.01 1.00 |  172998 99.9 06:54:48 b4; 15 0.0 09:56:13 rcu_preempt; 57146 0.0 08:42:07 Runner.Listener; 47610 0.0 08:52:50 kworker/2:1-events
2026-11-11T21:24:04Z load 1.00 1.00 1.00 |  172998 99.9 06:55:48 b4; 15 0.0 09:57:13 rcu_preempt; 57146 0.0 08:43:07 Runner.Listener; 47610 0.0 08:53:50 kworker/2:1-events
2026-11-11T21:25:04Z load 1.00 1.00 1.00 |  172998 99.9 06:56:48 b4; 15 0.0 09:58:13 rcu_preempt; 57146 0.0 08:44:07 Runner.Listener; 47610 0.0 08:54:50 kworker/2:1-events
2026-11-11T21:26:04Z load 1.00 1.00 1.00 |  172998 99.9 06:57:48 b4; 15 0.0 09:59:13 rcu_preempt; 57146 0.0 08:45:07 Runner.Listener; 47610 0.0 08:55:50 kworker/2:1-mm_percpu_wq
2026-11-11T21:27:04Z load 1.04 1.01 1.00 |  172998 99.9 06:58:48 b4; 15 0.0 10:00:13 rcu_preempt; 57146 0.0 08:46:07 Runner.Listener; 47610 0.0 08:56:50 kworker/2:1-mm_percpu_wq
2026-11-11T21:28:04Z load 1.01 1.01 1.00 |  172998 99.9 06:59:48 b4; 15 0.0 10:01:13 rcu_preempt; 57146 0.0 08:47:07 Runner.Listener; 47610 0.0 08:57:50 kworker/2:1-events
2026-11-11T21:29:04Z load 1.00 1.00 1.00 |  172998 99.9 07:00:48 b4; 15 0.0 10:02:13 rcu_preempt; 57146 0.0 08:48:07 Runner.Listener; 47610 0.0 08:58:50 kworker/2:1-events
2026-11-11T21:30:04Z load 1.00 1.00 1.00 |  172998 99.9 07:01:48 b4; 822412 7.6 00:00 systemd; 15 0.0 10:03:13 rcu_preempt; 57146 0.0 08:49:07 Runner.Listener
2026-11-11T21:31:04Z load 1.00 1.00 1.00 |  172998 99.9 07:02:48 b4; 15 0.0 10:04:13 rcu_preempt; 57146 0.0 08:50:07 Runner.Listener; 47610 0.0 09:00:50 kworker/2:1-events
2026-11-11T21:32:04Z load 1.00 1.00 1.00 |  172998 99.9 07:03:48 b4; 15 0.0 10:05:13 rcu_preempt; 57146 0.0 08:51:07 Runner.Listener; 47610 0.0 09:01:50 kworker/2:1-events
2026-11-11T21:33:04Z load 1.00 1.00 1.00 |  172998 99.9 07:04:48 b4; 15 0.0 10:06:13 rcu_preempt; 57146 0.0 08:52:07 Runner.Listener; 47610 0.0 09:02:50 kworker/2:1-events
2026-11-11T21:34:04Z load 1.00 1.00 1.00 |  172998 99.9 07:05:48 b4; 15 0.0 10:07:13 rcu_preempt; 57146 0.0 08:53:07 Runner.Listener; 47610 0.0 09:03:50 kworker/2:1-events
2026-11-11T21:35:04Z load 1.00 1.00 1.00 |  172998 99.9 07:06:48 b4; 15 0.0 10:08:13 rcu_preempt; 57146 0.0 08:54:07 Runner.Listener; 47610 0.0 09:04:50 kworker/2:1-events
2026-11-11T21:36:04Z load 1.07 1.02 1.00 |  172998 99.9 07:07:48 b4; 15 0.0 10:09:14 rcu_preempt; 57146 0.0 08:55:07 Runner.Listener; 47610 0.0 09:05:50 kworker/2:1-events
2026-11-11T21:37:04Z load 1.10 1.03 1.00 |  172998 99.9 07:08:48 b4; 15 0.0 10:10:14 rcu_preempt; 57146 0.0 08:56:07 Runner.Listener; 47610 0.0 09:06:50 kworker/2:1-events
2026-11-11T21:38:04Z load 1.11 1.04 1.00 |  172998 99.9 07:09:48 b4; 15 0.0 10:11:14 rcu_preempt; 57146 0.0 08:57:07 Runner.Listener; 47610 0.0 09:07:50 kworker/2:1-events
2026-11-11T21:39:04Z load 1.04 1.03 1.00 |  172998 99.9 07:10:48 b4; 15 0.0 10:12:14 rcu_preempt; 57146 0.0 08:58:07 Runner.Listener; 47610 0.0 09:08:50 kworker/2:1-events
2026-11-11T21:40:04Z load 1.01 1.02 1.00 |  172998 99.9 07:11:48 b4; 828351 6.3 00:01 systemd; 15 0.0 10:13:14 rcu_preempt; 57146 0.0 08:59:07 Runner.Listener
2026-11-11T21:41:04Z load 1.00 1.02 1.00 |  172998 99.9 07:12:48 b4; 15 0.0 10:14:14 rcu_preempt; 57146 0.0 09:00:07 Runner.Listener; 47610 0.0 09:10:50 kworker/2:1-events
2026-11-11T21:42:04Z load 1.00 1.01 1.00 |  172998 99.9 07:13:48 b4; 15 0.0 10:15:14 rcu_preempt; 57146 0.0 09:01:07 Runner.Listener; 829133 0.0 00:37 kworker/2:2-events
2026-11-11T21:43:04Z load 1.00 1.00 1.00 |  172998 99.9 07:14:48 b4; 15 0.0 10:16:14 rcu_preempt; 57146 0.0 09:02:07 Runner.Listener; 47610 0.0 09:12:50 kworker/2:1-events
2026-11-11T21:44:05Z load 1.00 1.00 1.00 |  172998 99.9 07:15:48 b4; 15 0.0 10:17:14 rcu_preempt; 57146 0.0 09:03:07 Runner.Listener; 829133 0.0 02:37 kworker/2:2-events
2026-11-11T21:45:05Z load 1.00 1.00 1.00 |  172998 99.9 07:16:48 b4; 15 0.0 10:18:14 rcu_preempt; 57146 0.0 09:04:07 Runner.Listener; 829133 0.0 03:37 kworker/2:2-events
2026-11-11T21:46:05Z load 1.00 1.00 1.00 |  172998 99.9 07:17:48 b4; 15 0.0 10:19:14 rcu_preempt; 57146 0.0 09:05:07 Runner.Listener; 829133 0.0 04:37 kworker/2:2-events
2026-11-11T21:47:05Z load 1.00 1.00 1.00 |  172998 99.9 07:18:48 b4; 15 0.0 10:20:14 rcu_preempt; 57146 0.0 09:06:08 Runner.Listener; 829133 0.0 05:38 kworker/2:2-events
2026-11-11T21:48:05Z load 1.00 1.00 1.00 |  172998 99.9 07:19:48 b4; 15 0.0 10:21:14 rcu_preempt; 57146 0.0 09:07:08 Runner.Listener; 829133 0.0 06:38 kworker/2:2-events
2026-11-11T21:49:05Z load 1.00 1.00 1.00 |  172998 99.9 07:20:48 b4; 15 0.0 10:22:14 rcu_preempt; 57146 0.0 09:08:08 Runner.Listener; 829133 0.0 07:38 kworker/2:2-events
2026-11-11T21:50:05Z load 1.00 1.00 1.00 |  172998 99.9 07:21:48 b4; 834001 6.2 00:01 systemd; 15 0.0 10:23:14 rcu_preempt; 57146 0.0 09:09:08 Runner.Listener
2026-11-11T21:51:05Z load 1.00 1.00 1.00 |  172998 99.9 07:22:48 b4; 15 0.0 10:24:14 rcu_preempt; 57146 0.0 09:10:08 Runner.Listener; 829133 0.0 09:38 kworker/2:2-events
2026-11-11T21:52:05Z load 1.00 1.00 1.00 |  172998 99.9 07:23:48 b4; 15 0.0 10:25:14 rcu_preempt; 57146 0.0 09:11:08 Runner.Listener; 829133 0.0 10:38 kworker/2:2-events
2026-11-11T21:53:05Z load 1.00 1.00 1.00 |  172998 99.9 07:24:49 b4; 15 0.0 10:26:14 rcu_preempt; 57146 0.0 09:12:08 Runner.Listener; 829133 0.0 11:38 kworker/2:2-events
2026-11-11T21:54:05Z load 1.00 1.00 1.00 |  172998 99.9 07:25:49 b4; 15 0.0 10:27:14 rcu_preempt; 57146 0.0 09:13:08 Runner.Listener; 829133 0.0 12:38 kworker/2:2-events
2026-11-11T21:55:05Z load 1.00 1.00 1.00 |  172998 99.9 07:26:49 b4; 15 0.0 10:28:14 rcu_preempt; 57146 0.0 09:14:08 Runner.Listener; 829133 0.0 13:38 kworker/2:2-events
2026-11-11T21:56:05Z load 1.00 1.00 1.00 |  172998 99.9 07:27:49 b4; 15 0.0 10:29:14 rcu_preempt; 57146 0.0 09:15:08 Runner.Listener; 829133 0.0 14:38 kworker/2:2-events
2026-11-11T21:57:05Z load 1.00 1.00 1.00 |  172998 99.9 07:28:49 b4; 15 0.0 10:30:14 rcu_preempt; 57146 0.0 09:16:08 Runner.Listener; 829133 0.0 15:38 kworker/2:2-events
2026-11-11T21:58:05Z load 1.00 1.00 1.00 |  172998 99.9 07:29:49 b4; 15 0.0 10:31:14 rcu_preempt; 57146 0.0 09:17:08 Runner.Listener; 829133 0.0 16:38 kworker/2:2-events
2026-11-11T21:59:05Z load 1.00 1.00 1.00 |  172998 99.9 07:30:49 b4; 15 0.0 10:32:14 rcu_preempt; 57146 0.0 09:18:08 Runner.Listener; 829133 0.0 17:38 kworker/2:2-events
2026-11-11T22:00:05Z load 1.00 1.00 1.00 |  172998 99.9 07:31:49 b4; 840296 4.6 00:01 systemd; 839509 0.2 00:04 kworker/12:2-mm_percpu_wq; 15 0.0 10:33:14 rcu_preempt
2026-11-11T22:01:05Z load 1.00 1.00 1.00 |  172998 99.9 07:32:49 b4; 15 0.0 10:34:14 rcu_preempt; 57146 0.0 09:20:08 Runner.Listener; 839509 0.0 01:04 kworker/12:2-events
2026-11-11T22:02:05Z load 1.00 1.00 1.00 |  172998 99.9 07:33:49 b4; 15 0.0 10:35:14 rcu_preempt; 57146 0.0 09:21:08 Runner.Listener; 829133 0.0 20:38 kworker/2:2-events
2026-11-11T22:03:05Z load 1.00 1.00 1.00 |  172998 99.9 07:34:49 b4; 15 0.0 10:36:14 rcu_preempt; 57146 0.0 09:22:08 Runner.Listener; 829133 0.0 21:38 kworker/2:2-events_freezable
2026-11-11T22:04:05Z load 1.00 1.00 1.00 |  172998 99.9 07:35:49 b4; 15 0.0 10:37:14 rcu_preempt; 57146 0.0 09:23:08 Runner.Listener; 829133 0.0 22:38 kworker/2:2-events
2026-11-11T22:05:05Z load 1.00 1.00 1.00 |  172998 99.9 07:36:49 b4; 15 0.0 10:38:14 rcu_preempt; 57146 0.0 09:24:08 Runner.Listener; 829133 0.0 23:38 kworker/2:2-events
2026-11-11T22:06:05Z load 1.00 1.00 1.00 |  172998 99.9 07:37:49 b4; 15 0.0 10:39:14 rcu_preempt; 57146 0.0 09:25:08 Runner.Listener; 829133 0.0 24:38 kworker/2:2-events_freezable
2026-11-11T22:07:05Z load 1.00 1.00 1.00 |  172998 99.9 07:38:49 b4; 15 0.0 10:40:14 rcu_preempt; 57146 0.0 09:26:08 Runner.Listener; 829133 0.0 25:38 kworker/2:2-events
2026-11-11T22:08:05Z load 1.00 1.00 1.00 |  172998 99.9 07:39:49 b4; 15 0.0 10:41:14 rcu_preempt; 57146 0.0 09:27:08 Runner.Listener; 829133 0.0 26:38 kworker/2:2-mm_percpu_wq
2026-11-11T22:09:05Z load 1.00 1.00 1.00 |  172998 99.9 07:40:49 b4; 15 0.0 10:42:14 rcu_preempt; 57146 0.0 09:28:08 Runner.Listener; 829133 0.0 27:38 kworker/2:2-events
2026-11-11T22:10:05Z load 1.00 1.00 1.00 |  172998 99.9 07:41:49 b4; 845976 4.4 00:01 systemd; 15 0.0 10:43:14 rcu_preempt; 57146 0.0 09:29:08 Runner.Listener
2026-11-11T22:11:05Z load 1.00 1.00 1.00 |  172998 99.9 07:42:49 b4; 15 0.0 10:44:14 rcu_preempt; 57146 0.0 09:30:08 Runner.Listener; 829133 0.0 29:38 kworker/2:2-mm_percpu_wq
2026-11-11T22:12:05Z load 1.00 1.00 1.00 |  172998 99.9 07:43:49 b4; 15 0.0 10:45:14 rcu_preempt; 57146 0.0 09:31:08 Runner.Listener; 829133 0.0 30:38 kworker/2:2-events
2026-11-11T22:13:05Z load 1.00 1.00 1.00 |  172998 99.9 07:44:49 b4; 15 0.0 10:46:14 rcu_preempt; 57146 0.0 09:32:08 Runner.Listener; 829133 0.0 31:38 kworker/2:2-events
2026-11-11T22:14:05Z load 0.55 0.86 0.95 |  848511 99.6 00:03 b4; 15 0.0 10:47:14 rcu_preempt; 57146 0.0 09:33:08 Runner.Listener; 829133 0.0 32:38 kworker/2:2-events
2026-11-11T22:15:05Z load 0.84 0.89 0.96 |  848511 99.9 01:03 b4; 15 0.0 10:48:14 rcu_preempt; 57146 0.0 09:34:08 Runner.Listener; 829133 0.0 33:38 kworker/2:2-events
2026-11-11T22:16:05Z load 0.94 0.91 0.96 |  848511 99.9 02:03 b4; 15 0.0 10:49:14 rcu_preempt; 57146 0.0 09:35:08 Runner.Listener; 829133 0.0 34:38 kworker/2:2-events
2026-11-11T22:17:05Z load 0.98 0.93 0.97 |  848511 99.9 03:03 b4; 15 0.0 10:50:14 rcu_preempt; 57146 0.0 09:36:08 Runner.Listener; 829133 0.0 35:38 kworker/2:2-events
2026-11-11T22:18:05Z load 1.00 0.95 0.98 |  848511 99.9 04:03 b4; 15 0.0 10:51:14 rcu_preempt; 57146 0.0 09:37:08 Runner.Listener; 829133 0.0 36:38 kworker/2:2-mm_percpu_wq
2026-11-11T22:19:05Z load 1.00 0.96 0.98 |  848511 99.9 05:03 b4; 15 0.0 10:52:14 rcu_preempt; 57146 0.0 09:38:08 Runner.Listener; 829133 0.0 37:38 kworker/2:2-events
2026-11-11T22:20:05Z load 1.16 1.00 1.00 |  851649 99.9 00:54 b4; 852204 3.3 00:02 systemd; 15 0.0 10:53:14 rcu_preempt; 57146 0.0 09:39:08 Runner.Listener
2026-11-11T22:21:05Z load 1.06 1.00 1.00 |  851649 99.9 01:54 b4; 15 0.0 10:54:15 rcu_preempt; 57146 0.0 09:40:08 Runner.Listener; 829133 0.0 39:38 kworker/2:2-events
2026-11-11T22:22:05Z load 1.02 1.00 1.00 |  851649 99.9 02:54 b4; 15 0.0 10:55:15 rcu_preempt; 57146 0.0 09:41:08 Runner.Listener; 829133 0.0 40:38 kworker/2:2-events
2026-11-11T22:23:05Z load 1.00 1.00 1.00 |  851649 99.9 03:54 b4; 15 0.0 10:56:15 rcu_preempt; 57146 0.0 09:42:08 Runner.Listener; 829133 0.0 41:38 kworker/2:2-events
2026-11-11T22:24:05Z load 1.00 1.00 1.00 |  851649 99.9 04:54 b4; 15 0.0 10:57:15 rcu_preempt; 57146 0.0 09:43:08 Runner.Listener; 829133 0.0 42:38 kworker/2:2-events
2026-11-11T22:25:05Z load 1.00 1.00 1.00 |  854672 99.9 00:43 b4; 15 0.0 10:58:15 rcu_preempt; 57146 0.0 09:44:08 Runner.Listener; 829133 0.0 43:38 kworker/2:2-events
2026-11-11T22:26:05Z load 1.00 1.00 1.00 |  854672 99.9 01:43 b4; 15 0.0 10:59:15 rcu_preempt; 57146 0.0 09:45:08 Runner.Listener; 829133 0.0 44:38 kworker/2:2-events
2026-11-11T22:27:05Z load 1.00 1.00 1.00 |  854672 99.9 02:43 b4; 15 0.0 11:00:15 rcu_preempt; 57146 0.0 09:46:08 Runner.Listener; 829133 0.0 45:38 kworker/2:2-events
2026-11-11T22:28:06Z load 1.00 1.00 1.00 |  854672 99.9 03:44 b4; 15 0.0 11:01:15 rcu_preempt; 57146 0.0 09:47:08 Runner.Listener; 829133 0.0 46:38 kworker/2:2-events
2026-11-11T22:29:06Z load 1.00 1.00 1.00 |  854672 99.9 04:44 b4; 15 0.0 11:02:15 rcu_preempt; 57146 0.0 09:48:08 Runner.Listener; 829133 0.0 47:38 kworker/2:2-events
2026-11-11T22:30:06Z load 1.00 1.00 1.00 |  857464 99.9 00:29 b4; 858023 2.7 00:02 systemd; 15 0.0 11:03:15 rcu_preempt; 57146 0.0 09:49:08 Runner.Listener
2026-11-11T22:31:06Z load 1.00 1.00 1.00 |  857464 99.9 01:29 b4; 15 0.0 11:04:15 rcu_preempt; 57146 0.0 09:50:08 Runner.Listener; 829133 0.0 49:38 kworker/2:2-events
2026-11-11T22:32:06Z load 1.00 1.00 1.00 |  857464 99.9 02:29 b4; 15 0.0 11:05:15 rcu_preempt; 57146 0.0 09:51:09 Runner.Listener; 829133 0.0 50:39 kworker/2:2-events
2026-11-11T22:33:06Z load 1.00 1.00 1.00 |  857464 99.9 03:29 b4; 15 0.0 11:06:15 rcu_preempt; 57146 0.0 09:52:09 Runner.Listener; 829133 0.0 51:39 kworker/2:2-events
2026-11-11T22:34:06Z load 1.00 1.00 1.00 |  857464 99.9 04:29 b4; 15 0.0 11:07:15 rcu_preempt; 57146 0.0 09:53:09 Runner.Listener; 829133 0.0 52:39 kworker/2:2-events
2026-11-11T22:35:06Z load 1.00 1.00 1.00 |  860475 99.9 00:15 b4; 15 0.0 11:08:15 rcu_preempt; 57146 0.0 09:54:09 Runner.Listener; 829133 0.0 53:39 kworker/2:2-events
2026-11-11T22:36:06Z load 1.00 1.00 1.00 |  860475 99.9 01:15 b4; 15 0.0 11:09:15 rcu_preempt; 57146 0.0 09:55:09 Runner.Listener; 829133 0.0 54:39 kworker/2:2-events
2026-11-11T22:37:06Z load 1.00 1.00 1.00 |  860475 99.9 02:15 b4; 15 0.0 11:10:15 rcu_preempt; 57146 0.0 09:56:09 Runner.Listener; 829133 0.0 55:39 kworker/2:2-events
2026-11-11T22:38:06Z load 1.00 1.00 1.00 |  860475 99.9 03:15 b4; 15 0.0 11:11:15 rcu_preempt; 57146 0.0 09:57:09 Runner.Listener; 829133 0.0 56:39 kworker/2:2-events
2026-11-11T22:39:06Z load 1.00 1.00 1.00 |  860475 99.9 04:15 b4; 15 0.0 11:12:15 rcu_preempt; 57146 0.0 09:58:09 Runner.Listener; 829133 0.0 57:39 kworker/2:2-events
2026-11-11T22:40:06Z load 1.56 1.12 1.04 |  860475 99.9 05:16 b4; 863741 2.5 00:02 systemd; 15 0.0 11:13:15 rcu_preempt; 57146 0.0 09:59:09 Runner.Listener
2026-11-11T22:41:06Z load 0.68 0.95 0.98 |  15 0.0 11:14:15 rcu_preempt; 57146 0.0 10:00:09 Runner.Listener; 829133 0.0 59:39 kworker/2:2-events; 47610 0.0 10:10:52 kworker/2:1-events
2026-11-11T22:42:06Z load 0.25 0.78 0.92 |  15 0.0 11:15:15 rcu_preempt; 57146 0.0 10:01:09 Runner.Listener; 829133 0.0 01:00:39 kworker/2:2-mm_percpu_wq; 47610 0.0 10:11:52 kworker/2:1-cgroup_release
2026-11-11T22:43:06Z load 0.66 0.79 0.91 |  865165 99.6 00:48 b4; 865164 0.6 00:48 perf; 15 0.0 11:16:15 rcu_preempt; 57146 0.0 10:02:09 Runner.Listener
2026-11-11T22:44:06Z load 0.35 0.69 0.87 |  15 0.0 11:17:15 rcu_preempt; 57146 0.0 10:03:09 Runner.Listener; 829133 0.0 01:02:39 kworker/2:2-events; 47610 0.0 10:13:52 kworker/2:1-events
2026-11-11T22:45:06Z load 0.12 0.56 0.81 |  15 0.0 11:18:15 rcu_preempt; 57146 0.0 10:04:09 Runner.Listener; 829133 0.0 01:03:39 kworker/2:2-events; 47610 0.0 10:14:52 kworker/2:1-events
2026-11-11T22:46:06Z load 0.04 0.46 0.76 |  15 0.0 11:19:15 rcu_preempt; 57146 0.0 10:05:09 Runner.Listener; 829133 0.0 01:04:39 kworker/2:2-events; 47610 0.0 10:15:52 kworker/2:1-events
2026-11-11T22:47:06Z load 0.01 0.37 0.71 |  15 0.0 11:20:15 rcu_preempt; 57146 0.0 10:06:09 Runner.Listener; 829133 0.0 01:05:39 kworker/2:2-mm_percpu_wq; 47610 0.0 10:16:52 kworker/2:1-events
2026-11-11T22:48:06Z load 0.00 0.30 0.66 |  15 0.0 11:21:15 rcu_preempt; 57146 0.0 10:07:09 Runner.Listener; 47610 0.0 10:17:52 kworker/2:1-events; 829133 0.0 01:06:39 kworker/2:2-mm_percpu_wq
2026-11-11T22:49:06Z load 0.03 0.26 0.62 |  15 0.0 11:22:15 rcu_preempt; 57146 0.0 10:08:09 Runner.Listener; 47610 0.0 10:18:52 kworker/2:1-events; 829133 0.0 01:07:39 kworker/2:2-mm_percpu_wq
2026-11-11T22:50:06Z load 0.25 0.26 0.60 |  869553 2.9 00:02 systemd; 15 0.0 11:23:15 rcu_preempt; 57146 0.0 10:09:09 Runner.Listener; 47610 0.0 10:19:52 kworker/2:1-events
2026-11-11T22:51:06Z load 0.09 0.21 0.56 |  15 0.0 11:24:15 rcu_preempt; 57146 0.0 10:10:09 Runner.Listener; 47610 0.0 10:20:52 kworker/2:1-events; 829133 0.0 01:09:39 kworker/2:2-mm_percpu_wq
2026-11-11T22:52:06Z load 0.03 0.17 0.52 |  15 0.0 11:25:15 rcu_preempt; 57146 0.0 10:11:09 Runner.Listener; 47610 0.0 10:21:52 kworker/2:1-events; 829133 0.0 01:10:39 kworker/2:2-events
2026-11-11T22:53:06Z load 0.01 0.13 0.48 |  15 0.0 11:26:15 rcu_preempt; 57146 0.0 10:12:09 Runner.Listener; 47610 0.0 10:22:52 kworker/2:1-events; 829133 0.0 01:11:39 kworker/2:2-events
2026-11-11T22:54:06Z load 0.00 0.11 0.45 |  15 0.0 11:27:15 rcu_preempt; 57146 0.0 10:13:09 Runner.Listener; 47610 0.0 10:23:52 kworker/2:1-events; 829133 0.0 01:12:39 kworker/2:2-events
2026-11-11T22:55:06Z load 0.00 0.08 0.42 |  15 0.0 11:28:15 rcu_preempt; 57146 0.0 10:14:09 Runner.Listener; 47610 0.0 10:24:52 kworker/2:1-events; 829133 0.0 01:13:39 kworker/2:2-events
2026-11-11T22:56:06Z load 0.00 0.07 0.39 |  15 0.0 11:29:15 rcu_preempt; 57146 0.0 10:15:09 Runner.Listener; 829133 0.0 01:14:39 kworker/2:2-events; 1 0.0 11:29:15 systemd
2026-11-11T22:57:06Z load 0.00 0.05 0.36 |  15 0.0 11:30:15 rcu_preempt; 57146 0.0 10:16:09 Runner.Listener; 829133 0.0 01:15:39 kworker/2:2-events; 1 0.0 11:30:15 systemd
2026-11-11T22:58:06Z load 0.00 0.04 0.34 |  15 0.0 11:31:15 rcu_preempt; 57146 0.0 10:17:09 Runner.Listener; 829133 0.0 01:16:39 kworker/2:2-events; 1 0.0 11:31:15 systemd
2026-11-11T22:59:06Z load 0.00 0.03 0.32 |  15 0.0 11:32:15 rcu_preempt; 57146 0.0 10:18:09 Runner.Listener; 829133 0.0 01:17:39 kworker/2:2-events; 1 0.0 11:32:15 systemd
```
