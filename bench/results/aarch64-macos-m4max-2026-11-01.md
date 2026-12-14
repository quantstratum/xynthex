22:14  up 1 day, 12:50, 12 users, load averages: 2.28 2.55 2.43
# BENCH-1 raw output

rounds: 5, quick: false, seed: 1482247764

## System

- target: aarch64-macos
- timer overhead (Instant pair, p50): 1 ns

## B1: router plus books (647 books)

Batch: ns per step, no per-op timer, median [p10, p90] over 5 rounds. Steps per round: 1000000.

| variant | depth | ns/step median | p10 | p90 | book calls/step | errors | trades/round |
|---|---|---|---|---|---|---|---|
| raw | 5 | 1000 | 996 | 1006 | 1.700 | 0 | 165582 |
| raw | 10 | 1217 | 1212 | 1252 | 1.702 | 0 | 165582 |
| raw | 20 | 1456 | 1455 | 1478 | 1.706 | 0 | 165582 |
| raw+tracker | 10 | 1861 | 1807 | 1872 | 1.702 | 0 | 165582 |
| raw+listeners | 10 | 1297 | 1293 | 1318 | 1.702 | 0 | 165582 |
| leaf | 10 | 2053 | 2044 | 2061 | 1.702 | 0 | 165582 |
| leaf+capture | 10 | 2073 | 2052 | 2101 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 5 | 1832 | 1807 | 1835 | 1.700 | 0 | 165582 |
| leaf+capture+L2 reads | 10 | 2116 | 2098 | 2128 | 1.702 | 0 | 165582 |
| leaf+capture+L2 reads | 20 | 2367 | 2349 | 2383 | 1.706 | 0 | 165582 |

Per-op latency, ns, timer overhead included (HDR p50 / p99 / mean, median over rounds):

| variant | depth | requote (cancel+add) | size-down | add (passive) | cancel | IOC cross | market / collar |
|---|---|---|---|---|---|---|---|
| raw | 5 | 1084 / 5919 / 1230 | 542 / 1042 / 584 | 583 / 5043 / 629 | 250 / 417 / 294 | 583 / 5083 / 650 | 416 / 5003 / 495 |
| raw | 10 | 1333 / 7587 / 1495 | 708 / 1375 / 756 | 667 / 6583 / 764 | 292 / 459 / 338 | 666 / 6583 / 753 | 459 / 6543 / 594 |
| raw | 20 | 1583 / 8839 / 1756 | 875 / 1500 / 941 | 792 / 7667 / 881 | 333 / 500 / 364 | 709 / 7627 / 847 | 542 / 7583 / 681 |
| raw+tracker | 10 | 2085 / 9007 / 2303 | 750 / 1416 / 823 | 1000 / 7459 / 1106 | 458 / 1500 / 542 | 1041 / 7503 / 1152 | 500 / 7127 / 644 |
| raw+listeners | 10 | 1375 / 7751 / 1573 | 709 / 1334 / 792 | 709 / 6711 / 803 | 333 / 500 / 371 | 792 / 6795 / 905 | 583 / 6667 / 695 |
| leaf | 10 | 2333 / 9255 / 2515 | 792 / 1417 / 853 | 1167 / 7627 / 1270 | 541 / 1625 / 617 | 1291 / 7791 / 1395 | 1292 / 7835 / 1435 |
| leaf+capture | 10 | 2335 / 9295 / 2522 | 792 / 1375 / 855 | 1208 / 7711 / 1283 | 541 / 1584 / 620 | 1333 / 7835 / 1436 | 1375 / 7875 / 1474 |
| leaf+capture+L2 reads | 5 | 2042 / 7795 / 2215 | 625 / 1209 / 707 | 1083 / 6503 / 1165 | 500 / 1667 / 600 | 1250 / 6667 / 1343 | 1292 / 6711 / 1379 |
| leaf+capture+L2 reads | 10 | 2375 / 9295 / 2562 | 833 / 1541 / 901 | 1209 / 7751 / 1327 | 542 / 1708 / 651 | 1375 / 7875 / 1485 | 1416 / 7959 / 1521 |
| leaf+capture+L2 reads | 20 | 2667 / 10335 / 2862 | 1041 / 1709 / 1077 | 1333 / 8583 / 1442 | 583 / 1750 / 687 | 1458 / 8791 / 1598 | 1500 / 8791 / 1638 |

Op counts per round (measured pass): requote (cancel+add) 600005; size-down 149784; add (passive) 100173; cancel 99591; IOC cross 100373; market / collar 50247;

## B2: scheduler (binary heap on (t, class, sub, ins))

One step = pop min + push; ns per step median [p10, p90] over 5 rounds; per-step HDR p50/p99 include the timer.

| pending | ns/step median | p10 | p90 | p50 | p99 |
|---|---|---|---|---|---|
| 1000 | 35.1 | 35.0 | 35.2 | 41 | 42 |
| 10000 | 50.5 | 50.2 | 51.1 | 42 | 84 |
| 100000 | 72.0 | 71.7 | 72.2 | 42 | 166 |
| 1000000 | 144.5 | 143.7 | 150.5 | 166 | 333 |

## B3: tape (xenc/1 frames, CRC32C, BLAKE3, page-cache writes without fsync)

ns per input including its outputs, median [p10, p90] over 5 rounds; 5000000 inputs per round; files in the system temp dir.

| mode | ns/input median | p10 | p90 | input bytes/input | output bytes/input |
|---|---|---|---|---|---|
| encode+crc | 44.8 | 44.6 | 45.6 | 65.3 | 95.7 |
| encode+crc+blake3 per input | 189.2 | 188.8 | 190.2 | 65.3 | 95.7 |
| encode+crc+blake3 per 64 KiB | 116.1 | 115.5 | 116.5 | 65.3 | 95.7 |
| write inputs+outputs, page cache, no fsync (64 KiB chunks) | 134.8 | 134.0 | 135.6 | 65.3 | 95.7 |
| write inputs, hash outputs, page cache, no fsync (64 KiB chunks) | 124.3 | 123.4 | 127.0 | 65.3 | 95.7 |

Hashes, equal in every hashing mode and every round (checked by the runner):

- input tape BLAKE3: `11cd76e5ad16cd4ce45ffc3e5b261331096804e015ae7a7e48ba6c40ca634a73`
- output tape BLAKE3: `8dd97a80615e22b7ca92823bbfe8c512c55ed5a2cdae2715266132503912bb94`
- written files read back and matched: write inputs+outputs, page cache, no fsync (64 KiB chunks); write inputs, hash outputs, page cache, no fsync (64 KiB chunks)

./target/release/xynthex-bench all --rounds 5  229.78s user 1.51s system 99% cpu 3:51.44 total
exit 0
22:18  up 1 day, 12:54, 12 users, load averages: 2.97 2.71 2.51
