# B4 raw output: aarch64 macOS, Apple M4 Max (m4-host), 2026-11-11

XM3-19. `bench/b4-reference.sh` in the manual CI job `bench:b4-macos-aarch64` (job 26734, runner `m4-runner`), commit `1340d19` (the B4 code of `8978ed4`). The host was not idle: see the load and the busiest processes in every block header, and `docs/adr/0007-performance-target.md`.

```
commit: 1340d19808f54251fb2d3432346c24a185a2acbf
date: 2026-11-11T12:32:03Z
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
    Updating crates.io index
    Finished `release` profile [optimized] target(s) in 17.88s
== short-base 2026-11-11T12:32:21Z load: { 13.02 11.46 8.35 }
 %CPU COMM
107.4 audiomxd
 39.8 configd
 32.2 Runner.Worker
  7.7 (user process)
  6.9 logd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 32.2 s (measured 32.2 s) N 1.861 inputs/s 2259 outputs/s 8584 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 32.7 s (measured 32.7 s) N 1.833 inputs/s 2225 outputs/s 8455 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 36.9 s (measured 36.9 s) N 1.626 inputs/s 1973 outputs/s 7499 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 31.8 s (measured 31.8 s) N 1.885 inputs/s 2288 outputs/s 8695 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 32.7 s (measured 32.7 s) N 1.835 inputs/s 2228 outputs/s 8466 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.835 p10 1.626 p90 1.861
            86097920  maximum resident set size
== end short-base 2026-11-11T12:35:08Z load: { 13.68 12.80 9.43 }
== refresh-100ms 2026-11-11T12:35:08Z load: { 13.68 12.80 9.43 }
 %CPU COMM
205.9 com.apple.Virtualization.VirtualMachine
107.1 audiomxd
 39.3 configd
  6.4 logd
  2.8 mds_stores
B4 round 0 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 0 sim 60 s wall 237.9 s (measured 237.9 s) N 0.252 inputs/s 3248 outputs/s 4145 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib None end Some(Stopped { seq: 772717 })
B4 round 1 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 1 sim 60 s wall 230.0 s (measured 230.0 s) N 0.261 inputs/s 3360 outputs/s 4289 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib None end Some(Stopped { seq: 772717 })
B4 round 2 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 2 sim 60 s wall 232.1 s (measured 232.1 s) N 0.258 inputs/s 3329 outputs/s 4249 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib None end Some(Stopped { seq: 772717 })
B4 round 3 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 3 sim 60 s wall 241.1 s (measured 241.1 s) N 0.249 inputs/s 3205 outputs/s 4091 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib None end Some(Stopped { seq: 772717 })
B4 round 4 input_hash d86759d1859b9b55770a4dd390044cc965d0cd205234985b24a159df478edc42 output_hash f072023edf54593ffb23ac682d526bf81f2909904f048266b9bd1a1ad7d69e23
B4 round 4 sim 60 s wall 237.2 s (measured 237.2 s) N 0.253 inputs/s 3258 outputs/s 4158 accepted 7391 rejected 74 fills 6128 floor_fills 0 noise_sent 3067 late 0 requotes 601 tape_bytes_per_sim_s 1872695 peak_rss_mib None end Some(Stopped { seq: 772717 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(100000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.253 p10 0.249 p90 0.258
            87425024  maximum resident set size
== end refresh-100ms 2026-11-11T12:54:46Z load: { 14.89 14.16 12.88 }
== refresh-1s 2026-11-11T12:54:46Z load: { 14.89 14.16 12.88 }
 %CPU COMM
106.6 audiomxd
103.5 com.apple.Virtualization.VirtualMachine
 52.1 rustc
 46.4 rustc
 41.2 configd
B4 round 0 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 0 sim 60 s wall 37.6 s (measured 37.6 s) N 1.597 inputs/s 2169 outputs/s 7596 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib None end Some(Stopped { seq: 81517 })
B4 round 1 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 1 sim 60 s wall 35.6 s (measured 35.6 s) N 1.687 inputs/s 2292 outputs/s 8024 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib None end Some(Stopped { seq: 81517 })
B4 round 2 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 2 sim 60 s wall 35.5 s (measured 35.5 s) N 1.688 inputs/s 2293 outputs/s 8030 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib None end Some(Stopped { seq: 81517 })
B4 round 3 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 3 sim 60 s wall 36.0 s (measured 36.0 s) N 1.664 inputs/s 2261 outputs/s 7918 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib None end Some(Stopped { seq: 81517 })
B4 round 4 input_hash 7737817638905b15d58dac6826926709ee96b9faae6585dd1e0e582904e2eece output_hash be07d3460956d33483786e296cbc3bf15e7e234b65ff3da88aa1bfa4d1c07965
B4 round 4 sim 60 s wall 35.1 s (measured 35.1 s) N 1.710 inputs/s 2323 outputs/s 8136 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 400763 peak_rss_mib None end Some(Stopped { seq: 81517 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.687 p10 1.597 p90 1.688
            85721088  maximum resident set size
== end refresh-1s 2026-11-11T12:57:46Z load: { 13.86 13.30 12.75 }
== refresh-5s 2026-11-11T12:57:46Z load: { 13.86 13.30 12.75 }
 %CPU COMM
298.7 (user process)
108.1 audiomxd
 38.1 configd
  6.8 logd
  0.3 (user process)
B4 round 0 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 0 sim 60 s wall 14.7 s (measured 14.7 s) N 4.087 inputs/s 1582 outputs/s 8463 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib None end Some(Stopped { seq: 23221 })
B4 round 1 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 1 sim 60 s wall 15.0 s (measured 15.0 s) N 3.992 inputs/s 1545 outputs/s 8266 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib None end Some(Stopped { seq: 23221 })
B4 round 2 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 2 sim 60 s wall 15.0 s (measured 15.0 s) N 4.009 inputs/s 1551 outputs/s 8301 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib None end Some(Stopped { seq: 23221 })
B4 round 3 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 3 sim 60 s wall 15.1 s (measured 15.1 s) N 3.979 inputs/s 1540 outputs/s 8240 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib None end Some(Stopped { seq: 23221 })
B4 round 4 input_hash 417421be0b3402a9731495d06b2982fe867d5043514f639f279e05a0cf7df64f output_hash faf6341cda0a5fec9d35db9d4637c7961ad059d64f71b59d8a81469124c12324
B4 round 4 sim 60 s wall 14.4 s (measured 14.4 s) N 4.170 inputs/s 1614 outputs/s 8635 accepted 7245 rejected 57 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 186474 peak_rss_mib None end Some(Stopped { seq: 23221 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(5000000000), requote_refresh: true, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 4.009 p10 3.979 p90 4.087
            79003648  maximum resident set size
== end refresh-5s 2026-11-11T12:59:00Z load: { 18.49 14.71 13.32 }
== omm-2 2026-11-11T12:59:00Z load: { 18.49 14.71 13.32 }
 %CPU COMM
167.7 com.apple.Virtualization.VirtualMachine
107.0 audiomxd
 39.5 configd
  8.8 (user process)
  6.4 logd
B4 round 0 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 0 sim 60 s wall 58.4 s (measured 58.4 s) N 1.027 inputs/s 2412 outputs/s 8494 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None end Some(Stopped { seq: 140941 })
B4 round 1 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 1 sim 60 s wall 58.4 s (measured 58.4 s) N 1.028 inputs/s 2415 outputs/s 8504 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None end Some(Stopped { seq: 140941 })
B4 round 2 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 2 sim 60 s wall 63.1 s (measured 63.1 s) N 0.950 inputs/s 2232 outputs/s 7860 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None end Some(Stopped { seq: 140941 })
B4 round 3 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 3 sim 60 s wall 60.3 s (measured 60.3 s) N 0.994 inputs/s 2336 outputs/s 8224 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None end Some(Stopped { seq: 140941 })
B4 round 4 input_hash b1ee0184b6de9afd518447aa0472063317ad101865501bc882d3d9fa74b8f3f7 output_hash ea333e1e7cff009100248d9caa2eaf2c82c5685c70b2d3d1bbc11cb14e424fce
B4 round 4 sim 60 s wall 57.6 s (measured 57.6 s) N 1.042 inputs/s 2447 outputs/s 8616 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None end Some(Stopped { seq: 140941 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 2, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.027 p10 0.950 p90 1.028
           103956480  maximum resident set size
== end omm-2 2026-11-11T13:03:58Z load: { 8.65 12.59 12.83 }
== omm-4 2026-11-11T13:03:58Z load: { 8.65 12.59 12.83 }
 %CPU COMM
104.0 audiomxd
103.3 com.apple.Virtualization.VirtualMachine
 39.2 configd
  6.7 logd
  6.6 (user process)
B4 round 0 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 0 sim 60 s wall 114.9 s (measured 114.9 s) N 0.522 inputs/s 2412 outputs/s 8092 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None end Some(Stopped { seq: 277071 })
B4 round 1 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 1 sim 60 s wall 115.9 s (measured 115.9 s) N 0.517 inputs/s 2390 outputs/s 8019 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None end Some(Stopped { seq: 277071 })
B4 round 2 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 2 sim 60 s wall 115.8 s (measured 115.8 s) N 0.518 inputs/s 2392 outputs/s 8028 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None end Some(Stopped { seq: 277071 })
B4 round 3 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 3 sim 60 s wall 112.6 s (measured 112.6 s) N 0.533 inputs/s 2460 outputs/s 8254 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None end Some(Stopped { seq: 277071 })
B4 round 4 input_hash 91ff8935d4554c161ae4c5d657ea1a9f9dc618160f202826a4772620b5e8e356 output_hash 2fc96624520c05418d11d04fd57c7f100383c7681f42a938e44787aa0cf54cd0
B4 round 4 sim 60 s wall 118.3 s (measured 118.3 s) N 0.507 inputs/s 2342 outputs/s 7858 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None end Some(Stopped { seq: 277071 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 4, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.518 p10 0.507 p90 0.522
           121405440  maximum resident set size
== end omm-4 2026-11-11T13:13:36Z load: { 4.11 6.23 9.14 }
== ladder-3 2026-11-11T13:13:36Z load: { 4.11 6.23 9.14 }
 %CPU COMM
107.3 audiomxd
 37.9 configd
  6.5 logd
  3.1 (user process)
  0.6 launchd
B4 round 0 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 0 sim 60 s wall 176.5 s (measured 176.5 s) N 0.340 inputs/s 1194 outputs/s 4101 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib None end Some(Stopped { seq: 210765 })
B4 round 1 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 1 sim 60 s wall 176.6 s (measured 176.6 s) N 0.340 inputs/s 1193 outputs/s 4098 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib None end Some(Stopped { seq: 210765 })
B4 round 2 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 2 sim 60 s wall 176.3 s (measured 176.3 s) N 0.340 inputs/s 1196 outputs/s 4106 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib None end Some(Stopped { seq: 210765 })
B4 round 3 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 3 sim 60 s wall 176.3 s (measured 176.3 s) N 0.340 inputs/s 1196 outputs/s 4107 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib None end Some(Stopped { seq: 210765 })
B4 round 4 input_hash ca91a15c45a7c1ca92164d5518af0755456cd092e3dbd83ea6abd60abd717cb5 output_hash 4daf62a82f4d8f9d37341f1f1fd3ea407ff34c680bc8b4dd8d319f660873ebba
B4 round 4 sim 60 s wall 176.5 s (measured 176.5 s) N 0.340 inputs/s 1194 outputs/s 4102 accepted 14882 rejected 53 fills 16256 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 988814 peak_rss_mib None end Some(Stopped { seq: 210765 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 3, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 0.340 p10 0.340 p90 0.340
           115228672  maximum resident set size
== end ladder-3 2026-11-11T13:28:18Z load: { 3.12 3.32 5.25 }
== b4-full 2026-11-11T13:28:18Z load: { 3.12 3.32 5.25 }
 %CPU COMM
107.5 audiomxd
 38.3 configd
  6.3 logd
  4.2 (user process)
  3.1 (user process)
B4 round 0 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 0 sim 3600 s wall 2690.4 s (measured 2516.7 s) N 1.430 inputs/s 1746 outputs/s 6633 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523 })
B4 round 1 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 1 sim 3600 s wall 2582.1 s (measured 2408.0 s) N 1.495 inputs/s 1825 outputs/s 6933 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523 })
B4 round 2 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 2 sim 3600 s wall 2449.0 s (measured 2306.1 s) N 1.561 inputs/s 1906 outputs/s 7239 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523 })
B4 round 3 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 3 sim 3600 s wall 2325.9 s (measured 2170.8 s) N 1.658 inputs/s 2024 outputs/s 7691 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523 })
B4 round 4 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 4 sim 3600 s wall 2444.9 s (measured 2286.4 s) N 1.575 inputs/s 1922 outputs/s 7302 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib None end Some(Stopped { seq: 4762523 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(300000000000), measured: SimDuration(3600000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.561 p10 1.430 p90 1.575
           237977600  maximum resident set size
== end b4-full 2026-11-11T16:56:31Z load: { 11.05 13.17 12.78 }
DONE 2026-11-11T16:56:31Z load: { 11.05 13.17 12.78 }
```
