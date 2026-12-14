# B4 raw output (provisional): aarch64 macOS, Apple M4 Max, 2026-11-11

XM3-18. Shortened R-FULL runs (no warm-up), `target/release/examples/b4` under `/usr/bin/time -l`, at the XM3-18 head. The host was not idle (load in each block header). See `docs/design/bench-1.md` section 11.

```
== base-1min 2026-11-10T23:42:13Z load: { 6.56 7.37 8.41 }
B4 round 0 sim 60 s wall 143.2 s (measured 143.2 s) N 0.419 inputs/s 509 outputs/s 1933 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 round 1 sim 60 s wall 144.2 s (measured 144.2 s) N 0.416 inputs/s 505 outputs/s 1920 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 round 2 sim 60 s wall 144.7 s (measured 144.7 s) N 0.415 inputs/s 503 outputs/s 1913 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 3 N median 0.416 p10 0.415 p90 0.416
            57491456  maximum resident set size
== end 2026-11-10T23:49:25Z load: { 10.68 7.44 7.74 }
== base-5min 2026-11-10T23:49:25Z load: { 10.68 7.44 7.74 }
B4 round 0 sim 300 s wall 680.4 s (measured 680.4 s) N 0.441 inputs/s 541 outputs/s 2054 accepted 31048 rejected 314 fills 29974 floor_fills 0 noise_sent 15275 late 0 requotes 301 tape_bytes_per_sim_s 383466 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(300000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.441 p10 0.441 p90 0.441
            71696384  maximum resident set size
== end 2026-11-11T00:00:46Z load: { 4.95 6.34 6.89 }
== requote-5s 2026-11-11T00:00:46Z load: { 4.95 6.34 6.89 }
B4 round 0 sim 60 s wall 43.3 s (measured 43.3 s) N 1.385 inputs/s 494 outputs/s 2826 accepted 7245 rejected 56 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 13 tape_bytes_per_sim_s 182572 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(5000000000), options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 1.385 p10 1.385 p90 1.385
            55230464  maximum resident set size
== end 2026-11-11T00:01:29Z load: { 3.92 5.87 6.69 }
== requote-100ms 2026-11-11T00:01:29Z load: { 3.92 5.87 6.69 }
B4 round 0 sim 60 s wall 152.6 s (measured 152.6 s) N 0.393 inputs/s 477 outputs/s 1813 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(100000000), options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.393 p10 0.393 p90 0.393
            56852480  maximum resident set size
== end 2026-11-11T00:04:02Z load: { 2.91 4.67 6.06 }
== omm-2 2026-11-11T00:04:02Z load: { 2.91 4.67 6.06 }
B4 round 0 sim 60 s wall 301.3 s (measured 301.3 s) N 0.199 inputs/s 468 outputs/s 1647 accepted 11194 rejected 57 fills 11432 floor_fills 0 noise_sent 3067 late 0 requotes 122 tape_bytes_per_sim_s 682230 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 2, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.199 p10 0.199 p90 0.199
            71778304  maximum resident set size
== end 2026-11-11T00:09:03Z load: { 2.99 3.60 5.14 }
== omm-4 2026-11-11T00:09:03Z load: { 2.99 3.60 5.14 }
B4 round 0 sim 60 s wall 609.7 s (measured 609.7 s) N 0.098 inputs/s 454 outputs/s 1525 accepted 18235 rejected 55 fills 20514 floor_fills 0 noise_sent 3067 late 0 requotes 244 tape_bytes_per_sim_s 1269979 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 4, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.098 p10 0.098 p90 0.098
            90161152  maximum resident set size
== end 2026-11-11T00:19:13Z load: { 3.07 3.12 4.04 }
== feeds-4 2026-11-11T00:19:13Z load: { 3.07 3.12 4.04 }
B4 round 0 sim 60 s wall 152.7 s (measured 152.7 s) N 0.393 inputs/s 477 outputs/s 1812 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 3, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.393 p10 0.393 p90 0.393
            58195968  maximum resident set size
== end 2026-11-11T00:21:46Z load: { 3.03 3.08 3.87 }
== feeds-16 2026-11-11T00:21:46Z load: { 3.03 3.08 3.87 }
B4 round 0 sim 60 s wall 153.1 s (measured 153.1 s) N 0.392 inputs/s 476 outputs/s 1808 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 15, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.392 p10 0.392 p90 0.392
            66224128  maximum resident set size
== end 2026-11-11T00:24:19Z load: { 3.27 3.12 3.75 }
== latency-10 2026-11-11T00:24:19Z load: { 3.27 3.12 3.75 }
B4 round 0 sim 60 s wall 152.9 s (measured 152.9 s) N 0.392 inputs/s 476 outputs/s 1810 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 0, latency_agents: 10, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.392 p10 0.392 p90 0.392
            63488000  maximum resident set size
== end 2026-11-11T00:26:52Z load: { 3.02 3.09 3.63 }
== latency-50 2026-11-11T00:26:52Z load: { 3.02 3.09 3.63 }
B4 round 0 sim 60 s wall 154.4 s (measured 154.4 s) N 0.389 inputs/s 472 outputs/s 1793 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 0, latency_agents: 50, noise_traders: 50, arbitrageur: true }
B4 rounds 1 N median 0.389 p10 0.389 p90 0.389
            86294528  maximum resident set size
== end 2026-11-11T00:29:26Z load: { 3.28 3.15 3.56 }
DONE
```

## After XM3-18b

```
load before: { 9.62 10.21 6.89 }
B4 round 0 sim 60 s wall 34.9 s (measured 34.9 s) N 1.719 inputs/s 2086 outputs/s 7928 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 round 1 sim 60 s wall 35.3 s (measured 35.3 s) N 1.699 inputs/s 2063 outputs/s 7838 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 round 2 sim 60 s wall 35.3 s (measured 35.3 s) N 1.700 inputs/s 2064 outputs/s 7842 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None
B4 config RFullConfig { seed: 7, warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true }
B4 rounds 3 N median 1.700 p10 1.699 p90 1.700
            84279296  maximum resident set size
load after: { 6.44 8.85 6.74 }
```
