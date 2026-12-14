# M4 diagnosis and B4 replica sweeps: aarch64 macOS, Apple M4 Max (m4-host), 2026-11-11

XM3-19. Manual CI job `bench:m4-diagnose` (job 26745, runner `m4-runner`), commit `c14e4df`. B1 with the harness and lock file of 2026-11-01 (`a1cd8e0`) against the current ones, back to back, then `ONLY=replicas sh bench/b4-reference.sh`. See bench-1 section 13.

## Diagnosis

```
commit: c14e4dfd32ea58f2ab24c6fd04f9c967c93888e8
ProductName:		macOS
ProductVersion:		27.2
BuildVersion:		26B123
Now drawing from 'AC Power'
job shell: 15902  31  0 sh
runner processes:
23565     1 user              31  0 /opt/homebrew/opt/gitlab-runner/bin/gitlab-runner
service: gui/501
service: user/501
service: system
concurrent = 1
  executor = "shell"
/tmp/xynthex-bench-old/bench/Cargo.lock:name = "option-chain-orderbook"
/tmp/xynthex-bench-old/bench/Cargo.lock-version = "0.14.0"
--
/tmp/xynthex-bench-old/bench/Cargo.lock:name = "orderbook-rs"
/tmp/xynthex-bench-old/bench/Cargo.lock-version = "0.15.0"
--
bench/Cargo.lock:name = "option-chain-orderbook"
bench/Cargo.lock-version = "0.15.0"
--
bench/Cargo.lock:name = "orderbook-rs"
bench/Cargo.lock-version = "0.15.4"
== old-1 2026-11-11T17:29:42Z load: { 10.00 12.62 14.81 }
 %CPU COMM
 77.9 audiomxd
 40.2 configd
  7.0 mds
  2.9 logd
  2.4 mds_stores
| raw | 5 | 1033 | 1013 | 1039 | 1.700 | 0 | 165582 |
| raw | 10 | 1202 | 1197 | 1278 | 1.702 | 0 | 165582 |
| raw | 20 | 1422 | 1421 | 1425 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 1776 | 1774 | 1839 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1294 | 1292 | 1303 | 1.702 | 0 | 165582 |
| leaf | 10 | 1997 | 1997 | 2108 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 2036 | 2023 | 2045 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 1797 | 1787 | 1847 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2060 | 2056 | 2079 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2325 | 2318 | 2336 | 1.706 | 0 | 165582 |
| raw | 5 | 1125 / 5959 / 1242 | 542 / 959 / 590 | 542 / 5083 / 627 | 250 / 417 / 299 | 583 / 5087 / 657 | 417 / 5043 / 504 |
| raw | 10 | 1292 / 7543 / 1456 | 667 / 1250 / 734 | 666 / 6543 / 737 | 292 / 459 / 340 | 666 / 6583 / 738 | 459 / 6503 / 584 |
| raw | 20 | 1542 / 8799 / 1717 | 875 / 1417 / 930 | 750 / 7627 / 856 | 333 / 459 / 364 | 708 / 7627 / 832 | 541 / 7543 / 673 |
| raw+tracker | 10 | 2042 / 8879 / 2234 | 750 / 1292 / 797 | 1000 / 7419 / 1080 | 458 / 1500 / 534 | 1000 / 7459 / 1122 | 500 / 7083 / 629 |
| raw+listeners | 10 | 1375 / 7751 / 1559 | 709 / 1292 / 785 | 708 / 6711 / 792 | 333 / 500 / 378 | 792 / 6795 / 905 | 583 / 6667 / 693 |
| leaf | 10 | 2251 / 9215 / 2446 | 791 / 1333 / 826 | 1166 / 7667 / 1242 | 541 / 1625 / 612 | 1250 / 7795 / 1364 | 1292 / 7875 / 1401 |
| leaf+capture | 10 | 2293 / 9255 / 2479 | 791 / 1333 / 830 | 1167 / 7667 / 1261 | 541 / 1625 / 619 | 1292 / 7795 / 1411 | 1333 / 7875 / 1453 |
| leaf+capture+L2 reads | 5 | 2000 / 7711 / 2194 | 625 / 1167 / 686 | 1083 / 6419 / 1145 | 500 / 1667 / 602 | 1250 / 6627 / 1333 | 1291 / 6627 / 1361 |
| leaf+capture+L2 reads | 10 | 2333 / 9215 / 2498 | 792 / 1375 / 869 | 1208 / 7751 / 1296 | 542 / 1708 / 648 | 1333 / 7875 / 1448 | 1375 / 7919 / 1485 |
| leaf+capture+L2 reads | 20 | 2625 / 10375 / 2803 | 1000 / 1583 / 1062 | 1333 / 8711 / 1427 | 583 / 1709 / 684 | 1417 / 8879 / 1575 | 1459 / 8879 / 1616 |
== new-1 2026-11-11T17:32:56Z load: { 2.74 7.80 12.31 }
 %CPU COMM
 78.4 audiomxd
 39.9 configd
  2.8 logd
  0.7 com.apple.Virtualization.VirtualMachine
  0.1 htop
| raw | 5 | 1039 | 1033 | 1080 | 1.700 | 0 | 165582 |
| raw | 10 | 1209 | 1204 | 1214 | 1.702 | 0 | 165582 |
| raw | 20 | 1434 | 1433 | 1440 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 1803 | 1801 | 1861 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1318 | 1309 | 1350 | 1.702 | 0 | 165582 |
| leaf | 10 | 1959 | 1955 | 1980 | 1.702 | 0 | 165582 |
| leaf, tracking off | 10 | 1306 | 1302 | 1308 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 1987 | 1980 | 2049 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 1766 | 1763 | 1773 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2020 | 2014 | 2029 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2287 | 2282 | 2380 | 1.706 | 0 | 165582 |
| raw | 5 | 1125 / 6083 / 1264 | 541 / 917 / 556 | 542 / 4959 / 616 | 292 / 459 / 327 | 625 / 4959 / 663 | 542 / 5127 / 608 |
| raw | 10 | 1291 / 7667 / 1462 | 666 / 1167 / 700 | 666 / 6295 / 730 | 292 / 459 / 348 | 667 / 6419 / 752 | 584 / 6583 / 690 |
| raw | 20 | 1542 / 8959 / 1731 | 875 / 1334 / 884 | 791 / 7503 / 856 | 292 / 459 / 358 | 750 / 7503 / 849 | 667 / 7627 / 776 |
| raw+tracker | 10 | 2083 / 9007 / 2265 | 750 / 1209 / 765 | 1000 / 7167 / 1067 | 458 / 1542 / 540 | 1042 / 7211 / 1131 | 666 / 7167 / 753 |
| raw+listeners | 10 | 1416 / 7875 / 1582 | 709 / 1250 / 758 | 708 / 6459 / 785 | 333 / 541 / 387 | 834 / 6627 / 924 | 708 / 6795 / 804 |
| leaf | 10 | 2209 / 9215 / 2406 | 750 / 1250 / 790 | 1125 / 7419 / 1199 | 500 / 1666 / 614 | 1250 / 7583 / 1362 | 1291 / 7627 / 1381 |
| leaf, tracking off | 10 | 1375 / 7835 / 1553 | 667 / 1208 / 728 | 708 / 6459 / 786 | 333 / 500 / 367 | 833 / 6627 / 906 | 834 / 6667 / 920 |
| leaf+capture | 10 | 2251 / 9255 / 2427 | 750 / 1250 / 793 | 1125 / 7503 / 1216 | 541 / 1667 / 622 | 1292 / 7667 / 1413 | 1333 / 7711 / 1426 |
| leaf+capture+L2 reads | 5 | 1959 / 7711 / 2146 | 625 / 1084 / 658 | 1042 / 6251 / 1104 | 541 / 1750 / 618 | 1250 / 6503 / 1329 | 1291 / 6503 / 1342 |
| leaf+capture+L2 reads | 10 | 2291 / 9255 / 2454 | 792 / 1333 / 837 | 1167 / 7587 / 1255 | 542 / 1750 / 653 | 1334 / 7791 / 1451 | 1375 / 7751 / 1467 |
| leaf+capture+L2 reads | 20 | 2585 / 10423 / 2787 | 1000 / 1500 / 1027 | 1292 / 8503 / 1384 | 542 / 1792 / 677 | 1458 / 8711 / 1582 | 1458 / 8671 / 1593 |
== old-2 2026-11-11T17:36:23Z load: { 3.11 5.45 10.32 }
 %CPU COMM
 78.2 audiomxd
 39.8 configd
  3.0 logd
  0.1 com.apple.Virtualization.VirtualMachine
  0.0 bash
| raw | 5 | 1013 | 1006 | 1029 | 1.700 | 0 | 165582 |
| raw | 10 | 1210 | 1205 | 1218 | 1.702 | 0 | 165582 |
| raw | 20 | 1434 | 1427 | 1435 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 1774 | 1772 | 1849 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1308 | 1302 | 1313 | 1.702 | 0 | 165582 |
| leaf | 10 | 2009 | 1997 | 2047 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 2026 | 2024 | 2044 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 1796 | 1791 | 1814 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2059 | 2057 | 2083 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2336 | 2328 | 3190 | 1.706 | 0 | 165582 |
| raw | 5 | 1084 / 5835 / 1226 | 542 / 959 / 578 | 542 / 5003 / 624 | 250 / 458 / 297 | 583 / 5003 / 645 | 417 / 5003 / 497 |
| raw | 10 | 1292 / 7503 / 1467 | 667 / 1250 / 732 | 667 / 6543 / 746 | 292 / 459 / 337 | 625 / 6503 / 732 | 459 / 6459 / 579 |
| raw | 20 | 1542 / 8839 / 1734 | 875 / 1417 / 930 | 791 / 7627 / 867 | 333 / 459 / 364 | 709 / 7627 / 833 | 541 / 7543 / 675 |
| raw+tracker | 10 | 2042 / 8879 / 2226 | 750 / 1291 / 795 | 1000 / 7419 / 1084 | 458 / 1500 / 536 | 1000 / 7459 / 1123 | 500 / 7083 / 630 |
| raw+listeners | 10 | 1375 / 7711 / 1572 | 709 / 1292 / 783 | 708 / 6667 / 795 | 333 / 500 / 375 | 833 / 6751 / 906 | 583 / 6667 / 692 |
| leaf | 10 | 2251 / 9215 / 2458 | 791 / 1333 / 828 | 1166 / 7667 / 1249 | 541 / 1625 / 612 | 1250 / 7795 / 1379 | 1292 / 7875 / 1419 |
| leaf+capture | 10 | 2293 / 9215 / 2471 | 791 / 1333 / 827 | 1167 / 7711 / 1262 | 541 / 1625 / 618 | 1333 / 7835 / 1430 | 1375 / 7875 / 1470 |
| leaf+capture+L2 reads | 5 | 2000 / 7711 / 2173 | 625 / 1167 / 685 | 1042 / 6419 / 1139 | 500 / 1666 / 598 | 1250 / 6587 / 1345 | 1292 / 6667 / 1373 |
| leaf+capture+L2 reads | 10 | 2333 / 9255 / 2512 | 792 / 1375 / 871 | 1208 / 7751 / 1302 | 542 / 2667 / 657 | 1375 / 7919 / 1477 | 1416 / 7959 / 1518 |
| leaf+capture+L2 reads | 20 | 2709 / 10503 / 2886 | 1042 / 1750 / 1100 | 1375 / 8799 / 1469 | 583 / 1792 / 693 | 1500 / 8959 / 1669 | 1542 / 9047 / 1712 |
== new-2 2026-11-11T17:39:40Z load: { 4.78 4.72 8.95 }
 %CPU COMM
 78.2 audiomxd
 39.7 configd
  3.0 logd
  2.2 dasd
  0.3 htop
| raw | 5 | 1041 | 1032 | 1081 | 1.700 | 0 | 165582 |
| raw | 10 | 1223 | 1213 | 1270 | 1.702 | 0 | 165582 |
| raw | 20 | 1437 | 1436 | 1441 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 1837 | 1808 | 1910 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1324 | 1316 | 1326 | 1.702 | 0 | 165582 |
| leaf | 10 | 2963 | 2012 | 3708 | 1.702 | 0 | 165582 |
| leaf, tracking off | 10 | 1710 | 1465 | 2942 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 2312 | 2261 | 2546 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 1999 | 1947 | 2234 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2372 | 2231 | 2797 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2614 | 2521 | 3832 | 1.706 | 0 | 165582 |
| raw | 5 | 1125 / 6083 / 1257 | 541 / 917 / 554 | 542 / 4959 / 608 | 292 / 459 / 334 | 584 / 4959 / 653 | 541 / 5087 / 598 |
| raw | 10 | 1292 / 7711 / 1482 | 667 / 1167 / 708 | 667 / 6295 / 729 | 292 / 500 / 356 | 667 / 6419 / 753 | 584 / 6587 / 689 |
| raw | 20 | 1542 / 8959 / 1737 | 875 / 1375 / 889 | 791 / 7459 / 852 | 292 / 459 / 364 | 750 / 7459 / 845 | 666 / 7627 / 768 |
| raw+tracker | 10 | 2083 / 9007 / 2280 | 750 / 1209 / 771 | 1000 / 7211 / 1062 | 458 / 1542 / 550 | 1041 / 7251 / 1130 | 625 / 7167 / 748 |
| raw+listeners | 10 | 1375 / 7875 / 1580 | 709 / 1250 / 758 | 708 / 6459 / 783 | 334 / 541 / 394 | 834 / 6627 / 924 | 708 / 6751 / 798 |
| leaf | 10 | 2833 / 10879 / 3172 | 1083 / 2417 / 1134 | 1416 / 8043 / 1566 | 583 / 2459 / 721 | 1625 / 8335 / 1822 | 1667 / 8127 / 1841 |
| leaf, tracking off | 10 | 1625 / 8879 / 1877 | 875 / 1709 / 904 | 875 / 7043 / 948 | 334 / 708 / 407 | 1000 / 7335 / 1105 | 1000 / 7375 / 1131 |
| leaf+capture | 10 | 2625 / 10127 / 2889 | 958 / 1542 / 972 | 1333 / 7919 / 1438 | 583 / 1916 / 686 | 1542 / 8215 / 1700 | 1583 / 8083 / 1725 |
| leaf+capture+L2 reads | 5 | 2209 / 8543 / 2443 | 709 / 1292 / 769 | 1167 / 6919 / 1262 | 583 / 3501 / 682 | 1417 / 7167 / 1520 | 1458 / 7167 / 1542 |
| leaf+capture+L2 reads | 10 | 2625 / 10167 / 2846 | 958 / 1666 / 999 | 1333 / 8255 / 1439 | 584 / 2083 / 726 | 1542 / 8463 / 1697 | 1583 / 8463 / 1719 |
| leaf+capture+L2 reads | 20 | 2959 / 11087 / 3182 | 1125 / 1833 / 1171 | 1458 / 8799 / 1558 | 625 / 3501 / 769 | 1666 / 9127 / 1819 | 1667 / 8959 / 1841 |
== end 2026-11-11T17:43:39Z load: { 8.80 7.37 9.07 }
 %CPU COMM
 77.6 audiomxd
 40.8 configd
  3.1 com.apple.Virtualization.VirtualMachine
  3.0 logd
  2.1 dasd
```

## Replica sweeps

```
commit: c14e4dfd32ea58f2ab24c6fd04f9c967c93888e8
date: 2026-11-11T17:43:39Z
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
    Finished `release` profile [optimized] target(s) in 14.91s
== short-base 2026-11-11T17:43:54Z load: { 9.64 7.66 9.14 }
 %CPU COMM
 75.6 audiomxd
 28.4 configd
 16.3 com.apple.Virtualization.VirtualMachine
  8.1 limactl
  2.1 logd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 30.1 s (measured 30.1 s) N 1.995 inputs/s 2422 outputs/s 9203 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 30.6 s (measured 30.6 s) N 1.964 inputs/s 2384 outputs/s 9058 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 31.1 s (measured 31.1 s) N 1.929 inputs/s 2342 outputs/s 8899 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 30.0 s (measured 30.0 s) N 1.997 inputs/s 2424 outputs/s 9213 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 30.2 s (measured 30.2 s) N 1.985 inputs/s 2410 outputs/s 9158 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.985 p10 1.929 p90 1.995
            85770240  maximum resident set size
== end short-base 2026-11-11T17:46:26Z load: { 11.76 9.79 9.77 }
== feeds-4 2026-11-11T17:46:26Z load: { 11.76 9.79 9.77 }
 %CPU COMM
100.0 com.apple.Virtualization.VirtualMachine
 76.6 audiomxd
 40.6 configd
  3.9 mds_stores
  3.5 logd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 29.7 s (measured 29.7 s) N 2.017 inputs/s 2448 outputs/s 9304 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 33.2 s (measured 33.2 s) N 1.807 inputs/s 2194 outputs/s 8337 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 29.6 s (measured 29.6 s) N 2.026 inputs/s 2459 outputs/s 9346 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 29.2 s (measured 29.2 s) N 2.057 inputs/s 2497 outputs/s 9487 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 29.6 s (measured 29.6 s) N 2.028 inputs/s 2462 outputs/s 9357 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 3, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 2.026 p10 1.807 p90 2.028
            87670784  maximum resident set size
== end feeds-4 2026-11-11T17:48:58Z load: { 13.72 13.86 11.57 }
== feeds-16 2026-11-11T17:48:58Z load: { 13.72 13.86 11.57 }
 %CPU COMM
100.0 (user process)
 75.7 audiomxd
 65.5 com.apple.Virtualization.VirtualMachine
 41.4 configd
 31.7 limactl
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 36.4 s (measured 36.4 s) N 1.647 inputs/s 2000 outputs/s 7598 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 30.7 s (measured 30.7 s) N 1.953 inputs/s 2370 outputs/s 9007 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 30.1 s (measured 30.1 s) N 1.995 inputs/s 2422 outputs/s 9202 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 29.5 s (measured 29.5 s) N 2.036 inputs/s 2472 outputs/s 9393 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 29.0 s (measured 29.0 s) N 2.069 inputs/s 2511 outputs/s 9543 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 15, latency_agents: 0, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.995 p10 1.647 p90 2.036
           101203968  maximum resident set size
== end feeds-16 2026-11-11T17:51:34Z load: { 8.82 14.07 12.24 }
== latency-10 2026-11-11T17:51:34Z load: { 8.82 14.07 12.24 }
 %CPU COMM
 97.4 mds_stores
 76.0 audiomxd
 41.1 configd
 17.9 Runner.Worker
  4.7 git-remote-https
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 31.4 s (measured 31.4 s) N 1.911 inputs/s 2320 outputs/s 8815 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 29.9 s (measured 29.9 s) N 2.009 inputs/s 2439 outputs/s 9269 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 30.2 s (measured 30.2 s) N 1.987 inputs/s 2412 outputs/s 9164 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 30.2 s (measured 30.2 s) N 1.987 inputs/s 2411 outputs/s 9163 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 32.1 s (measured 32.1 s) N 1.867 inputs/s 2266 outputs/s 8611 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 10, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.987 p10 1.867 p90 1.987
            91963392  maximum resident set size
== end latency-10 2026-11-11T17:54:07Z load: { 20.77 14.64 12.61 }
== latency-50 2026-11-11T17:54:07Z load: { 20.77 14.64 12.61 }
 %CPU COMM
289.0 (user process)
198.9 com.apple.Virtualization.VirtualMachine
 78.3 audiomxd
 39.9 configd
  3.0 logd
B4 round 0 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 0 sim 60 s wall 30.8 s (measured 30.8 s) N 1.949 inputs/s 2365 outputs/s 8989 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 1 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 1 sim 60 s wall 31.0 s (measured 31.0 s) N 1.935 inputs/s 2349 outputs/s 8928 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 2 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 2 sim 60 s wall 31.0 s (measured 31.0 s) N 1.936 inputs/s 2351 outputs/s 8932 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 3 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 3 sim 60 s wall 33.6 s (measured 33.6 s) N 1.785 inputs/s 2166 outputs/s 8232 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 round 4 input_hash 4e95f9c8f1a7ab7f43197cb726bc604c1604b260bbe0b9bbd90a06704e2d8967 output_hash b6fc4bc7cbd714496ac08857943149a2d5981094194f2c543066a7e4104226f8
B4 round 4 sim 60 s wall 31.7 s (measured 31.7 s) N 1.895 inputs/s 2301 outputs/s 8742 accepted 7245 rejected 60 fills 6024 floor_fills 0 noise_sent 3067 late 0 requotes 61 tape_bytes_per_sim_s 382380 peak_rss_mib None end Some(Stopped { seq: 72832 })
B4 config RFullConfig { seed: 7, start: SimTime(1799053200000000000), warm_up: SimDuration(0), measured: SimDuration(60000000000), step: SimDuration(100000000), requote_interval: SimDuration(1000000000), requote_refresh: false, ladder: Ladder { levels: 1, step: 1 }, options_mms: 1, extra_feeds: 0, latency_agents: 50, noise_traders: 50, arbitrageur: true, relation_arb: None, allow_roll: false }
B4 rounds 5 N median 1.935 p10 1.785 p90 1.936
           127582208  maximum resident set size
== end latency-50 2026-11-11T17:56:45Z load: { 12.10 12.44 11.98 }
DONE 2026-11-11T17:56:45Z load: { 12.10 12.44 11.98 }
```
