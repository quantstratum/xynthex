# B4 raw output: x86_64 Linux, Intel Core i7-12650H (linux-ref), 2026-11-19, 7e02fef

Full B4 on the merged XM6-15 code (XM6-16; ADR 0018, section "Measurement (XM6-16)"). `bench/b4-reference.sh` with `ONLY=full` and `PIN="taskset -c 2"` under `<work>/xynthex-xm6-16` on bare metal, a `git archive` of `7e02fef0b722e7edf07cdfe574a96035f084ae5a` (main after !191); the `commit:` line below is the local snapshot of it. Governor `performance`, toolchain 1.99.1, Docker off. The tessera-rl runner (`actions-runner-tessera-rl.service`, a user service) was stopped from 11:25:34Z to 15:07:13Z; another project's CI runner (system service) stayed on. The `-- sample` lines are the script's per-minute load and the four busiest processes.

## Rounds and host load

Round windows from the block start (11:26:38Z) and each round's wall time (warm-up included). A minute counts as busy by the rule of ADR 0007 (any process other than `b4` above 1 % of a CPU, the `systemd` wake-up excepted).

| Round | Window (UTC) | Minutes with other jobs | Load, mean / max | N |
|---|---|---|---|---|
| 0 | 11:26 to 12:10 | 0 of 43 | 1.11 / 3.92 | 1.454 |
| 1 | 12:10 to 12:54 | 0 of 44 | 1.01 / 1.10 | 1.444 |
| 2 | 12:54 to 13:38 | 0 of 45 | 1.00 / 1.04 | 1.442 |
| 3 | 13:38 to 14:22 | 0 of 44 | 1.05 / 2.87 | 1.444 |
| 4 | 14:22 to 15:07 | 1 of 44 | 1.31 / 3.21 | 1.444 |

The busy minute of round 4 is a `Runner.Worker` of another project. Rounds 0 to 3 are quiet; round 4 is quiet but for one minute.

## Full B4 with the per-minute log

```
source commit: 7e02fef0b722e7edf07cdfe574a96035f084ae5a
commit: 8d63a691c1877adf9ad3f3666d9c8c39ea3894d3
date: 2026-11-19T11:25:34Z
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
Mem:              30           1          11           0          17          29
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
 Downloading crates ...
  Downloaded block-buffer v0.12.1
  Downloaded async-trait v0.1.92
  Downloaded arrayvec v0.7.8
  Downloaded approx v0.5.1
  Downloaded atomic-waker v1.1.2
  Downloaded arbitrage-rs v0.3.4
  Downloaded cfg_aliases v0.2.2
  Downloaded hyper v1.12.0
  Downloaded blake3 v1.8.7
  Downloaded form_urlencoded v1.2.2
  Downloaded dashmap v6.2.1
  Downloaded crossbeam v0.8.5
  Downloaded crossbeam-deque v0.8.8
  Downloaded chrono v0.4.45
  Downloaded axum-core v0.5.6
  Downloaded crypto-common v0.2.2
  Downloaded borsh-derive v1.8.1
  Downloaded financial_types v0.3.2
  Downloaded data-encoding v2.11.1
  Downloaded base64 v0.22.1
  Downloaded crossbeam-queue v0.3.14
  Downloaded const-oid v0.10.2
  Downloaded crc32c v0.6.9
  Downloaded errno v0.3.15
  Downloaded foldhash v0.2.0
  Downloaded ppv-lite86 v0.2.21
  Downloaded quick-xml v0.42.0
  Downloaded crossbeam-utils v0.8.23
  Downloaded bytemuck v1.25.2
  Downloaded rand_core v0.9.5
  Downloaded scopeguard v1.2.0
  Downloaded getrandom v0.2.17
  Downloaded tokio-tungstenite v0.29.0
  Downloaded futures-task v0.3.34
  Downloaded digest v0.11.3
  Downloaded hybrid-array v0.4.15
  Downloaded constant_time_eq v0.4.2
  Downloaded parking_lot_core v0.10.0
  Downloaded matchit v0.8.4
  Downloaded rand_chacha v0.3.1
  Downloaded borsh v1.8.1
  Downloaded sha1_smol v1.0.1
  Downloaded tokio-macros v2.7.2
  Downloaded tower-service v0.3.3
  Downloaded rust_decimal_macros v1.40.0
  Downloaded sync_wrapper v1.0.2
  Downloaded serde_urlencoded v0.7.1
  Downloaded futures-sink v0.3.34
  Downloaded bytes v1.12.1
  Downloaded sha1 v0.10.7
  Downloaded utf-8 v0.7.6
  Downloaded slab v0.4.12
  Downloaded uuid v1.29.0
  Downloaded tower-layer v0.3.3
  Downloaded ulid v3.0.0
  Downloaded rand_core v0.6.4
  Downloaded http-body v1.1.0
  Downloaded percent-encoding v2.3.2
  Downloaded rand_chacha v0.9.0
  Downloaded serde_path_to_error v0.1.20
  Downloaded tokio-tungstenite v0.28.0
  Downloaded sha2 v0.11.1
  Downloaded signal-hook-registry v1.4.8
  Downloaded httpdate v1.0.3
  Downloaded tracing-attributes v0.1.31
  Downloaded ryu v1.0.23
  Downloaded futures-executor v0.3.34
  Downloaded ironfix-sofh v0.5.3
  Downloaded futures-core v0.3.34
  Downloaded simba v0.10.2
  Downloaded futures-macro v0.3.34
  Downloaded socket2 v0.6.5
  Downloaded futures-io v0.3.34
  Downloaded num-derive v0.5.1
  Downloaded rayon-core v1.13.0
  Downloaded tungstenite v0.29.0
  Downloaded tungstenite v0.28.0
  Downloaded ironfix-core v0.5.3
  Downloaded ironsbe-schema v0.8.0
  Downloaded lru v0.18.5
  Downloaded mime v0.3.18
  Downloaded rand v0.8.8
  Downloaded rand_distr v0.6.0
  Downloaded ironsbe-core v0.8.0
  Downloaded futures-channel v0.3.34
  Downloaded httparse v1.10.1
  Downloaded ironfix-transport v0.5.3
  Downloaded num-rational v0.4.2
  Downloaded option_type v0.6.0
  Downloaded parking_lot v0.12.5
  Downloaded crossbeam-epoch v0.9.21
  Downloaded crossbeam-skiplist v0.1.3
  Downloaded parking_lot_core v0.9.12
  Downloaded safe_arch v1.2.0
  Downloaded rand v0.9.5
  Downloaded tower v0.5.3
  Downloaded lock_api v0.4.14
  Downloaded ironsbe-codegen v0.8.0
  Downloaded memmap2 v0.9.12
  Downloaded tokio-util v0.7.20
  Downloaded http-body-util v0.1.5
  Downloaded lock_api v0.5.0
  Downloaded ironsbe-transport v0.8.0
  Downloaded parking_lot v0.13.0
  Downloaded expiration_date v0.6.0
  Downloaded rayon v1.12.0
  Downloaded getrandom v0.3.4
  Downloaded ironfix-tagvalue v0.5.3
  Downloaded rust_decimal v1.43.0
  Downloaded wide v1.7.1
  Downloaded statrs v0.19.1
  Downloaded futures v0.3.34
  Downloaded crossbeam-channel v0.5.17
  Downloaded mio v1.2.4
  Downloaded ironfix-fixp v0.5.3
  Downloaded http v1.5.0
  Downloaded num-bigint v0.4.8
  Downloaded pricelevel v0.10.2
  Downloaded ironfix-store v0.5.3
  Downloaded hyper-util v0.1.21
  Downloaded optionstratlib v0.24.1
  Downloaded ironfix-session v0.5.3
  Downloaded positive v0.8.0
  Downloaded tokio v1.54.1
  Downloaded cc v1.11.0
  Downloaded axum v0.8.9
  Downloaded optionstratlib-math v0.24.0
  Downloaded optionstratlib-core v0.24.0
  Downloaded futures-util v0.3.34
  Downloaded hashbrown v0.14.5
  Downloaded itertools v0.15.0
  Downloaded margin-rs v0.3.1
  Downloaded nalgebra v0.35.0
  Downloaded optionstratlib-pricing v0.24.1
  Downloaded option-chain-orderbook v0.15.0
  Downloaded ironfix-engine v0.5.3
  Downloaded glam v0.30.10
  Downloaded glam v0.32.1
  Downloaded glam v0.33.12
  Downloaded glam v0.31.1
  Downloaded orderbook-rs v0.15.2
  Downloaded ironfix-dictionary v0.5.3
  Downloaded market-maker-rs v0.9.0
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
   Compiling unicode-ident v1.0.27
   Compiling serde_core v1.0.229
   Compiling serde v1.0.229
   Compiling libc v0.2.191
   Compiling cfg-if v1.0.5
   Compiling thiserror v2.0.21
   Compiling autocfg v1.5.1
   Compiling libm v0.2.16
   Compiling pin-project-lite v0.2.17
   Compiling itoa v1.0.18
   Compiling smallvec v1.16.4
   Compiling memchr v2.8.3
   Compiling rust_decimal v1.43.0
   Compiling scopeguard v1.2.0
   Compiling crossbeam-utils v0.8.23
   Compiling typenum v1.20.1
   Compiling parking_lot_core v0.9.12
   Compiling lock_api v0.4.14
   Compiling once_cell v1.21.4
   Compiling cpufeatures v0.3.1
   Compiling rand_core v0.10.1
   Compiling getrandom v0.4.3
   Compiling zmij v1.0.23
   Compiling serde_json v1.0.154
   Compiling crossbeam-epoch v0.9.21
   Compiling futures-core v0.3.34
   Compiling tracing-core v0.1.36
   Compiling chacha20 v0.10.2
   Compiling crossbeam-deque v0.8.8
   Compiling log v0.4.35
   Compiling sha1_smol v1.0.1
   Compiling futures-sink v0.3.34
   Compiling bytemuck v1.25.2
   Compiling num-traits v0.2.19
   Compiling futures-channel v0.3.34
   Compiling matrixmultiply v0.3.11
   Compiling safe_arch v1.2.0
   Compiling either v1.19.0
   Compiling futures-io v0.3.34
   Compiling slab v0.4.12
   Compiling futures-task v0.3.34
   Compiling rayon-core v1.13.0
   Compiling rawpointer v0.2.1
   Compiling const-oid v0.10.2
   Compiling lazy_static v1.5.1
   Compiling portable-atomic v1.15.0
   Compiling thread_local v1.1.10
   Compiling nu-ansi-term v0.50.3
   Compiling sharded-slab v0.1.7
   Compiling hashbrown v0.14.5
   Compiling tracing-log v0.2.0
   Compiling syn v3.0.9
   Compiling syn v2.0.119
   Compiling crossbeam-queue v0.3.14
   Compiling crossbeam-channel v0.5.17
   Compiling errno v0.3.15
   Compiling socket2 v0.6.5
   Compiling signal-hook-registry v1.4.8
   Compiling mio v1.2.4
   Compiling parking_lot v0.12.5
   Compiling rand v0.10.3
   Compiling wide v1.7.1
   Compiling approx v0.5.1
   Compiling hybrid-array v0.4.15
   Compiling num-integer v0.1.47
   Compiling num-complex v0.4.6
   Compiling dashmap v6.2.1
   Compiling crossbeam-skiplist v0.1.3
   Compiling tracing-subscriber v0.3.23
   Compiling uuid v1.29.0
   Compiling crypto-common v0.2.2
   Compiling block-buffer v0.12.1
   Compiling num-rational v0.4.2
   Compiling rayon v1.12.0
   Compiling itertools v0.15.0
   Compiling shlex v2.0.1
   Compiling find-msvc-tools v0.1.15
   Compiling semver v1.0.28
   Compiling version_check v0.9.5
   Compiling cc v1.11.0
   Compiling rustc_version v0.4.1
   Compiling generic-array v0.14.7
   Compiling bitflags v2.13.2
   Compiling crossbeam v0.8.5
   Compiling crc32c v0.6.9
   Compiling getrandom v0.3.4
   Compiling digest v0.11.3
   Compiling zerocopy v0.8.63
   Compiling rand_distr v0.6.0
   Compiling httparse v1.10.1
   Compiling constant_time_eq v0.4.2
   Compiling sha2 v0.11.1
   Compiling rand_core v0.9.5
   Compiling parking_lot_core v0.10.0
   Compiling lock_api v0.5.0
   Compiling block-buffer v0.10.4
   Compiling crypto-common v0.1.7
   Compiling cpufeatures v0.2.17
   Compiling digest v0.10.7
   Compiling data-encoding v2.11.1
   Compiling tower-service v0.3.3
   Compiling foldhash v0.2.0
   Compiling parking_lot v0.13.0
   Compiling hashbrown v0.17.1
   Compiling sha1 v0.10.7
   Compiling percent-encoding v2.3.2
   Compiling httpdate v1.0.3
   Compiling tower-layer v0.3.3
   Compiling quick-xml v0.42.0
   Compiling atomic-waker v1.1.2
   Compiling sync_wrapper v1.0.2
   Compiling form_urlencoded v1.2.2
   Compiling memmap2 v0.9.12
   Compiling mime v0.3.18
   Compiling ryu v1.0.23
   Compiling serde_path_to_error v0.1.20
   Compiling lru v0.18.5
   Compiling matchit v0.8.4
   Compiling base64 v0.22.1
   Compiling xynthex-scenarios v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-scenarios)
   Compiling blake3 v1.8.7
   Compiling utf-8 v0.7.6
   Compiling tracing-attributes v0.1.31
   Compiling rust_decimal_macros v1.40.0
   Compiling serde_derive v1.0.229
   Compiling thiserror-impl v2.0.21
   Compiling tokio-macros v2.7.2
   Compiling futures-macro v0.3.34
   Compiling num-derive v0.5.1
   Compiling async-trait v0.1.92
   Compiling tracing v0.1.44
   Compiling futures-util v0.3.34
   Compiling ironsbe-core v0.8.0
   Compiling ironsbe-schema v0.8.0
   Compiling ironsbe-codegen v0.8.0
   Compiling ppv-lite86 v0.2.21
   Compiling xynthex-sbe v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-sbe)
   Compiling rand_chacha v0.9.0
   Compiling rand v0.9.5
   Compiling simba v0.10.2
   Compiling bytes v1.12.1
   Compiling arrayvec v0.7.8
   Compiling chrono v0.4.45
   Compiling financial_types v0.3.2
   Compiling ulid v3.0.0
   Compiling serde_urlencoded v0.7.1
   Compiling pricelevel v0.10.2
   Compiling positive v0.8.0
   Compiling xynthex-types v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-types)
   Compiling xynthex-kernels v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-kernels)
   Compiling margin-rs v0.3.1
   Compiling arbitrage-rs v0.3.4
   Compiling tokio v1.54.1
   Compiling http v1.5.0
   Compiling futures-executor v0.3.34
   Compiling futures v0.3.34
   Compiling ironfix-core v0.5.3
   Compiling xynthex-tape v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-tape)
   Compiling expiration_date v0.6.0
   Compiling option_type v0.6.0
   Compiling ironfix-tagvalue v0.5.3
   Compiling ironfix-fixp v0.5.3
   Compiling optionstratlib-core v0.24.0
   Compiling ironfix-dictionary v0.5.3
   Compiling http-body v1.1.0
   Compiling tungstenite v0.29.0
   Compiling http-body-util v0.1.5
   Compiling tungstenite v0.28.0
   Compiling axum-core v0.5.6
   Compiling nalgebra v0.35.0
   Compiling tokio-util v0.7.20
   Compiling ironfix-store v0.5.3
   Compiling ironfix-session v0.5.3
   Compiling hyper v1.12.0
   Compiling tokio-tungstenite v0.29.0
   Compiling tower v0.5.3
   Compiling tokio-tungstenite v0.28.0
   Compiling ironfix-transport v0.5.3
   Compiling ironfix-sofh v0.5.3
   Compiling hyper-util v0.1.21
   Compiling ironsbe-transport v0.8.0
   Compiling axum v0.8.9
   Compiling ironfix-engine v0.5.3
   Compiling orderbook-rs v0.15.2
   Compiling statrs v0.19.1
   Compiling xynthex-fix-client v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-fix-client)
   Compiling optionstratlib-math v0.24.0
   Compiling optionstratlib-pricing v0.24.1
   Compiling optionstratlib v0.24.1
   Compiling option-chain-orderbook v0.15.0
   Compiling market-maker-rs v0.9.0
   Compiling xynthex-core v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-core)
   Compiling xynthex-driver v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-driver)
   Compiling xynthex-gateway v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-gateway)
   Compiling xynthex-agents v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-agents)
   Compiling xynthex-metrics v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-metrics)
   Compiling xynthex-ws v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-ws)
   Compiling xynthex-fix v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-fix)
   Compiling xynthex-sbe-client v0.1.0 (<work>/xynthex-xm6-16/crates/xynthex-sbe-client)
    Finished `release` profile [optimized] target(s) in 1m 02s
== b4-full 2026-11-19T11:26:38Z load: 8.95 2.94 1.74 1/302 1063978
%CPU COMMAND
 0.0 sshd-session
 0.0 rcu_preempt
 0.0 kworker/u64:0-ext4-rsv-conversion
 0.0 kworker/u64:4-events_power_efficient
 0.0 kworker/2:0-events
-- sample 2026-11-19T11:27:38Z load: 3.92 2.58 1.69 2/305 1064526 | 99.9 b4; 0.0 sshd-session; 0.0 rcu_preempt; 0.0 kworker/u64:0-events_power_efficient
-- sample 2026-11-19T11:28:38Z load: 2.07 2.29 1.64 2/307 1065040 | 99.9 b4; 0.0 rcu_preempt; 0.0 sshd-session; 0.0 kworker/u64:0-events_power_efficient
-- sample 2026-11-19T11:29:38Z load: 1.39 2.05 1.60 2/306 1065612 | 99.9 b4; 0.0 rcu_preempt; 0.0 sshd-session; 0.0 kworker/u64:0-events_power_efficient
-- sample 2026-11-19T11:30:38Z load: 1.14 1.86 1.56 3/308 1066442 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/u64:0-events_power_efficient; 0.0 sshd-session
-- sample 2026-11-19T11:31:38Z load: 1.05 1.70 1.52 2/307 1066998 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/u64:0-events_power_efficient; 0.0 sshd-session
-- sample 2026-11-19T11:32:38Z load: 1.02 1.57 1.49 2/306 1067552 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/u64:0-events_power_efficient; 0.0 kworker/2:0-events
-- sample 2026-11-19T11:33:38Z load: 1.00 1.46 1.45 2/306 1068095 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/u64:0-events_power_efficient; 0.0 kworker/2:0-events_freezable
-- sample 2026-11-19T11:34:38Z load: 1.00 1.38 1.42 2/306 1068648 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/u64:4-events_power_efficient
-- sample 2026-11-19T11:35:38Z load: 1.00 1.31 1.39 2/301 1069181 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:36:38Z load: 1.00 1.25 1.37 2/299 1069756 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:37:38Z load: 1.00 1.20 1.34 2/299 1070314 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-mld
-- sample 2026-11-19T11:38:38Z load: 1.00 1.16 1.32 2/300 1070866 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:39:38Z load: 1.00 1.13 1.29 2/299 1071392 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:40:38Z load: 1.00 1.10 1.27 2/306 1072255 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:41:38Z load: 1.00 1.08 1.25 2/307 1072808 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:42:38Z load: 1.00 1.06 1.24 3/307 1073383 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:43:38Z load: 1.00 1.05 1.22 2/306 1073898 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T11:44:38Z load: 1.08 1.06 1.21 2/305 1074433 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:45:38Z load: 1.03 1.04 1.19 2/300 1075001 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:46:38Z load: 1.01 1.03 1.17 2/299 1075546 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T11:47:38Z load: 1.00 1.02 1.16 2/299 1076104 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:48:38Z load: 1.00 1.02 1.15 2/298 1076637 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:49:38Z load: 1.00 1.01 1.14 2/299 1077188 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:50:38Z load: 1.00 1.01 1.13 2/301 1078058 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:51:38Z load: 1.00 1.00 1.12 2/300 1078632 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:52:38Z load: 1.00 1.00 1.10 2/300 1079194 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:53:38Z load: 1.04 1.01 1.10 2/301 1079685 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:54:38Z load: 1.01 1.01 1.09 2/301 1080255 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:55:38Z load: 1.00 1.00 1.08 2/298 1080775 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:56:38Z load: 1.00 1.00 1.08 3/298 1081315 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:57:38Z load: 1.00 1.00 1.07 2/297 1081850 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T11:58:38Z load: 1.00 1.00 1.07 2/298 1082376 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T11:59:38Z load: 1.00 1.00 1.06 2/298 1082910 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:00:38Z load: 1.00 1.00 1.05 2/302 1084312 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:01:38Z load: 1.00 1.00 1.05 2/303 1084848 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:02:38Z load: 1.00 1.00 1.04 2/303 1085405 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:03:38Z load: 1.00 1.00 1.04 3/303 1085920 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:04:38Z load: 1.00 1.00 1.03 2/303 1086440 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:05:38Z load: 1.00 1.00 1.02 2/300 1086997 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:06:38Z load: 1.00 1.00 1.02 2/299 1087481 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:07:38Z load: 1.00 1.00 1.01 2/299 1087973 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mld; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:08:38Z load: 1.00 1.00 1.01 2/299 1088491 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:09:38Z load: 1.00 1.00 1.00 2/299 1089026 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
B4 round 0 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 0 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 0 sim 3600 s wall 2630.3 s (measured 2476.1 s) N 1.454 inputs/s 1775 outputs/s 6742 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(178.0) end Some(Stopped { seq: 4762523, by_operator: false })
-- sample 2026-11-19T12:10:38Z load: 1.00 1.00 1.00 2/303 1089853 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mld; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:11:38Z load: 1.00 1.00 1.00 2/303 1090398 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:12:38Z load: 1.00 1.00 1.00 2/304 1090958 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:13:38Z load: 1.00 1.00 1.00 2/304 1091495 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:14:38Z load: 1.00 1.00 1.00 2/304 1092072 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:15:38Z load: 1.00 1.00 1.00 2/301 1092630 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:16:38Z load: 1.00 1.00 1.00 2/299 1093143 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:17:38Z load: 1.00 1.00 1.00 2/298 1093702 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:18:38Z load: 1.00 1.00 1.00 2/298 1094218 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:19:38Z load: 1.00 1.00 1.00 2/299 1094756 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:20:38Z load: 1.00 1.00 1.00 2/303 1095591 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T12:21:38Z load: 1.00 1.00 1.00 2/304 1096145 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:22:38Z load: 1.00 1.00 1.00 2/304 1096675 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T12:23:38Z load: 1.00 1.00 1.00 2/304 1097237 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:24:39Z load: 1.00 1.00 1.00 2/304 1097761 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:25:39Z load: 1.00 1.00 1.00 2/299 1098250 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:26:39Z load: 1.00 1.00 1.00 2/299 1098786 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:27:39Z load: 1.00 1.00 1.00 2/299 1099354 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:28:39Z load: 1.00 1.00 1.00 2/298 1099932 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:29:39Z load: 1.00 1.00 1.00 2/298 1100465 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:30:39Z load: 1.00 1.00 1.00 2/302 1101291 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:31:39Z load: 1.00 1.00 1.00 2/303 1101799 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:32:39Z load: 1.00 1.00 1.00 2/303 1102309 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:33:39Z load: 1.04 1.01 1.00 2/303 1102881 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:34:39Z load: 1.06 1.02 1.00 2/303 1103451 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:35:39Z load: 1.02 1.02 1.00 2/300 1104014 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:36:39Z load: 1.00 1.01 1.00 2/300 1104558 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:37:39Z load: 1.00 1.01 1.00 2/298 1105105 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:38:39Z load: 1.00 1.00 1.00 2/299 1105651 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:39:39Z load: 1.00 1.00 1.00 2/300 1106175 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:40:39Z load: 1.00 1.00 1.00 2/304 1107007 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T12:41:39Z load: 1.10 1.03 1.01 2/302 1107573 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:42:39Z load: 1.04 1.02 1.00 3/302 1108090 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:43:39Z load: 1.01 1.02 1.00 2/302 1108628 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:44:39Z load: 1.00 1.01 1.00 2/302 1109168 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:45:39Z load: 1.00 1.01 1.00 2/300 1109723 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:46:39Z load: 1.04 1.02 1.00 2/299 1110290 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:47:39Z load: 1.01 1.01 1.00 2/299 1110788 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:48:39Z load: 1.00 1.00 1.00 2/299 1111347 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:49:39Z load: 1.00 1.00 1.00 2/299 1111900 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:50:39Z load: 1.00 1.00 1.00 2/303 1112682 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T12:51:39Z load: 1.00 1.00 1.00 2/304 1113253 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:52:39Z load: 1.00 1.00 1.00 2/304 1113835 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:53:39Z load: 1.00 1.00 1.00 2/304 1114309 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
B4 round 1 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 1 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 1 sim 3600 s wall 2648.7 s (measured 2493.5 s) N 1.444 inputs/s 1762 outputs/s 6695 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(180.0) end Some(Stopped { seq: 4762523, by_operator: false })
-- sample 2026-11-19T12:54:39Z load: 1.00 1.00 1.00 2/304 1114821 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:55:39Z load: 1.00 1.00 1.00 2/300 1115386 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:56:39Z load: 1.00 1.00 1.00 2/300 1115956 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:57:39Z load: 1.00 1.00 1.00 3/302 1116524 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:58:39Z load: 1.00 1.00 1.00 2/302 1117033 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T12:59:39Z load: 1.00 1.00 1.00 2/301 1117590 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T13:00:39Z load: 1.00 1.00 1.00 2/303 1118902 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:01:39Z load: 1.00 1.00 1.00 2/303 1119431 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:02:39Z load: 1.04 1.01 1.00 3/302 1119982 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:03:39Z load: 1.01 1.01 1.00 2/302 1120512 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:04:39Z load: 1.00 1.00 1.00 2/303 1121071 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:05:39Z load: 1.00 1.00 1.00 2/299 1121604 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:06:39Z load: 1.04 1.01 1.00 2/300 1122145 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:07:39Z load: 1.01 1.01 1.00 2/300 1122686 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:08:39Z load: 1.00 1.00 1.00 2/301 1123209 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:09:39Z load: 1.00 1.00 1.00 2/301 1123796 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:10:39Z load: 1.00 1.00 1.00 2/303 1124611 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:11:39Z load: 1.00 1.00 1.00 2/302 1125162 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:12:39Z load: 1.00 1.00 1.00 2/302 1125691 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:13:39Z load: 1.00 1.00 1.00 2/299 1126241 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:14:39Z load: 1.00 1.00 1.00 3/299 1126784 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:15:39Z load: 1.00 1.00 1.00 2/298 1127331 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:16:39Z load: 1.00 1.00 1.00 2/297 1127891 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:17:39Z load: 1.00 1.00 1.00 2/297 1128447 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:18:39Z load: 1.00 1.00 1.00 2/297 1128992 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:19:39Z load: 1.00 1.00 1.00 2/298 1129528 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:20:39Z load: 1.00 1.00 1.00 2/304 1130362 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:21:39Z load: 1.00 1.00 1.00 2/304 1130936 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:22:39Z load: 1.00 1.00 1.00 2/305 1131471 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:23:40Z load: 1.00 1.00 1.00 2/305 1132014 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:24:40Z load: 1.00 1.00 1.00 2/305 1132510 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:25:40Z load: 1.00 1.00 1.00 2/298 1133073 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:26:40Z load: 1.00 1.00 1.00 2/298 1133624 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:27:40Z load: 1.00 1.00 1.00 2/298 1134155 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:28:40Z load: 1.00 1.00 1.00 2/298 1134674 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:29:40Z load: 1.00 1.00 1.00 2/298 1135202 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:30:40Z load: 1.00 1.00 1.00 2/301 1136010 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:31:40Z load: 1.00 1.00 1.00 2/300 1136573 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:32:40Z load: 1.00 1.00 1.00 2/300 1137111 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:33:40Z load: 1.00 1.00 1.00 2/300 1137624 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:34:40Z load: 1.00 1.00 1.00 2/300 1138197 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:35:40Z load: 1.00 1.00 1.00 2/298 1138761 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:36:40Z load: 1.00 1.00 1.00 2/298 1139310 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T13:37:40Z load: 1.00 1.00 1.00 2/299 1139838 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:38:40Z load: 1.00 1.00 1.00 2/298 1140353 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
B4 round 2 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 2 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 2 sim 3600 s wall 2651.0 s (measured 2495.8 s) N 1.442 inputs/s 1761 outputs/s 6689 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(180.0) end Some(Stopped { seq: 4762523, by_operator: false })
-- sample 2026-11-19T13:39:40Z load: 1.00 1.00 1.00 2/298 1140875 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:2-events
-- sample 2026-11-19T13:40:40Z load: 1.00 1.00 1.00 2/305 1141668 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:41:40Z load: 1.00 1.00 1.00 2/305 1142201 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:2-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:42:40Z load: 1.00 1.00 1.00 2/305 1142746 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:43:40Z load: 1.00 1.00 1.00 2/305 1143291 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:1-events; 0.0 kworker/2:0-events
-- sample 2026-11-19T13:44:40Z load: 1.00 1.00 1.00 2/306 1143839 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T13:45:40Z load: 1.00 1.00 1.00 2/298 1144384 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:46:40Z load: 1.00 1.00 1.00 2/299 1144946 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:1-events; 0.0 kworker/2:0-events
-- sample 2026-11-19T13:47:40Z load: 1.00 1.00 1.00 2/300 1145510 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:48:40Z load: 1.00 1.00 1.00 3/299 1146086 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:49:40Z load: 1.00 1.00 1.00 2/299 1146604 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:50:40Z load: 1.04 1.01 1.00 2/305 1147445 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:51:40Z load: 1.01 1.01 1.00 2/304 1147974 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:52:40Z load: 1.08 1.02 1.01 3/303 1148554 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:53:40Z load: 1.03 1.01 1.00 2/303 1149071 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:54:40Z load: 1.01 1.01 1.00 2/302 1149640 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T13:55:40Z load: 1.00 1.00 1.00 2/298 1150164 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:56:40Z load: 1.00 1.00 1.00 2/299 1150739 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:57:40Z load: 1.06 1.01 1.00 2/299 1151298 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T13:58:40Z load: 1.02 1.01 1.00 2/299 1151838 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T13:59:40Z load: 1.00 1.00 1.00 2/299 1152373 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:00:40Z load: 1.00 1.00 1.00 2/306 1153692 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:01:40Z load: 1.00 1.00 1.00 2/305 1154224 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:02:40Z load: 1.00 1.00 1.00 3/305 1154763 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:03:40Z load: 1.00 1.00 1.00 2/305 1155302 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:04:40Z load: 1.00 1.00 1.00 3/304 1155849 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:05:40Z load: 1.00 1.00 1.00 2/299 1156406 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:06:40Z load: 1.00 1.00 1.00 2/299 1156978 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:07:40Z load: 1.00 1.00 1.00 2/300 1157562 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:08:40Z load: 1.00 1.00 1.00 2/300 1158070 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:09:40Z load: 1.00 1.00 1.00 2/300 1158638 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:10:40Z load: 1.00 1.00 1.00 3/303 1159559 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:11:40Z load: 1.00 1.00 1.00 2/301 1160105 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:12:40Z load: 1.00 1.00 1.00 3/301 1160657 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:13:40Z load: 1.00 1.00 1.00 3/302 1161192 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:14:40Z load: 1.00 1.00 1.00 2/302 1161714 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:15:40Z load: 1.00 1.00 1.00 3/300 1162238 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:16:40Z load: 1.00 1.00 1.00 2/300 1162796 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:17:40Z load: 1.00 1.00 1.00 2/299 1163343 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:18:40Z load: 1.00 1.00 1.00 2/299 1163867 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:19:40Z load: 1.00 1.00 1.00 2/299 1164412 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:20:40Z load: 1.00 1.00 1.00 2/304 1165247 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T14:21:41Z load: 1.00 1.00 1.00 2/304 1165829 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:22:41Z load: 2.87 1.62 1.22 2/304 1166335 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events_freezable
B4 round 3 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 3 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 3 sim 3600 s wall 2647.9 s (measured 2492.5 s) N 1.444 inputs/s 1763 outputs/s 6698 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(180.0) end Some(Stopped { seq: 4762523, by_operator: false })
-- sample 2026-11-19T14:23:41Z load: 1.69 1.50 1.20 2/304 1166888 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:24:41Z load: 3.21 2.06 1.41 2/304 1167423 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:25:41Z load: 2.00 1.92 1.40 2/298 1170354 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T14:26:41Z load: 1.36 1.75 1.37 2/298 1170871 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:27:41Z load: 1.13 1.61 1.35 2/299 1171416 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:28:41Z load: 1.05 1.50 1.32 2/299 1171940 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:29:41Z load: 1.02 1.41 1.30 2/330 1172505 | 99.9 b4;50.6 Runner.Worker; 0.0 rcu_preempt; 0.0 kworker/2:0-events
-- sample 2026-11-19T14:30:41Z load: 1.04 1.34 1.28 2/304 1174510 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:31:41Z load: 1.01 1.28 1.26 2/304 1175022 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:32:41Z load: 1.00 1.23 1.25 2/304 1175544 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:33:41Z load: 1.07 1.21 1.24 2/305 1176069 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events_freezable
-- sample 2026-11-19T14:34:41Z load: 1.16 1.21 1.24 2/305 1176629 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:35:41Z load: 1.06 1.17 1.22 2/300 1177190 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:36:41Z load: 1.96 1.45 1.31 3/300 1177719 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:37:41Z load: 1.35 1.36 1.29 2/300 1178263 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:38:41Z load: 1.26 1.34 1.28 2/300 1178819 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:39:41Z load: 1.09 1.28 1.26 2/298 1179350 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:40:41Z load: 1.03 1.22 1.24 2/305 1180198 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:41:41Z load: 1.14 1.22 1.24 2/305 1180732 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:42:41Z load: 1.05 1.18 1.23 2/305 1181247 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:43:41Z load: 1.15 1.19 1.22 2/305 1181783 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events_freezable; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:44:41Z load: 1.09 1.17 1.21 2/305 1182340 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:45:41Z load: 1.20 1.19 1.22 2/299 1182865 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:46:41Z load: 1.10 1.17 1.21 2/298 1183391 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:47:41Z load: 2.59 1.69 1.38 2/298 1183917 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:48:41Z load: 1.58 1.56 1.36 2/299 1184446 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:49:41Z load: 1.62 1.60 1.38 2/300 1184988 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:50:41Z load: 1.23 1.49 1.36 2/305 1185841 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:51:41Z load: 1.08 1.40 1.33 4/304 1186372 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:52:41Z load: 1.44 1.47 1.36 2/304 1186905 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:53:41Z load: 1.16 1.38 1.34 3/304 1187470 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:54:41Z load: 1.18 1.35 1.33 3/303 1188065 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T14:55:41Z load: 1.06 1.28 1.31 2/301 1188592 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:56:41Z load: 1.15 1.27 1.30 2/301 1189121 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:57:41Z load: 1.05 1.22 1.28 3/301 1189681 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:58:41Z load: 1.14 1.22 1.27 2/301 1190241 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T14:59:41Z load: 1.05 1.18 1.25 2/301 1190768 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-mm_percpu_wq; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:00:41Z load: 1.96 1.48 1.35 2/307 1192132 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-mm_percpu_wq
-- sample 2026-11-19T15:01:41Z load: 1.47 1.43 1.35 2/305 1192636 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:02:41Z load: 1.17 1.35 1.32 2/305 1193209 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:03:41Z load: 1.18 1.33 1.32 2/305 1193744 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:04:41Z load: 1.07 1.27 1.29 3/304 1194286 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:05:41Z load: 1.15 1.26 1.29 2/297 1194860 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
-- sample 2026-11-19T15:06:41Z load: 1.05 1.21 1.27 2/299 1195410 | 99.9 b4; 0.0 rcu_preempt; 0.0 kworker/2:0-events; 0.0 kworker/2:1-events
B4 round 4 input_hash 23442e192c4f85ad9865af1d0d3362d37e5d19e890e81030a9a8aedc28c6b1a1 output_hash 32ff42271ec7e78ab318d6379bcc18f94a1783d752d5c1910ea3f909d37eb4e1
B4 round 4 admission answered 4551289 fallbacks 0 deferred 152599 builds 58
B4 round 4 sim 3600 s wall 2652.0 s (measured 2493.6 s) N 1.444 inputs/s 1762 outputs/s 6695 accepted 351368 rejected 3660 fills 353128 floor_fills 0 noise_sent 195211 late 0 requotes 3901 tape_bytes_per_sim_s 381261 peak_rss_mib Some(180.0) end Some(Stopped { seq: 4762523, by_operator: false })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(300000000000), measured: SimDuration(3600000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false, calendar: Calendar { day: SimDuration(86400000000000), anchor_instant: SimTime(0), anchor_day: 0, expiry_time_of_day: SimDuration(28800000000000), min_listing_lead: SimDuration(3600000000000) }, window: SimDuration(1800000000000), funding: SimDuration(28800000000000), premium_interval: SimDuration(60000000000), strikes: StrikeParams { s0: 1000, count: 40, spacing_bps: [100, 250, 500], spacing_days: [7, 35], refresh_interval: Some(SimDuration(86400000000000)) }, margin_rule: M2, liquidation: None, fund: None, fundamental: GbmJumpParams { s0: 1000, mu: 0, sigma: 0.8, jump_rate: 50, jump_mean: 0, jump_std: 0.01 }, levered: None, noise_focus: None, external: [], external_feeds: [], library: None, feedback: Exogenous }
B4 rounds 5 N median 1.444 p10 1.442 p90 1.444
== end b4-full 2026-11-19T15:07:08Z load: 1.40 1.27 1.28 1/298 1195976
DONE 2026-11-19T15:07:08Z load: 1.40 1.27 1.28 1/298 1195979
EXIT=0
```
