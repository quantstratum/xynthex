# IronSBE

Pinned at `origin/main` SHA `d769d1d` ("chore(release): bump workspace to v0.8.0", 2026-10-25). All `file:line` references are relative to the repo root at that SHA unless another repo is named.

## Purpose and intended role in Xynthex (gateway edge only)

IronSBE is a Rust implementation of FIX Simple Binary Encoding with a schema parser, a build time code generator, lock-free channels, pluggable transports, a generic TCP server and client, and a small market data helper crate (`README.md:25-40`). It is schema agnostic: it ships no exchange schema and no exchange session protocol.

In Xynthex it should sit only at the external edge: (a) encode the venue's market data (incremental, snapshot, instrument definitions) as SBE frames for external subscribers, and (b) decode and answer binary order entry from external clients. Internal agents keep calling the matching core in process on the simulated clock. What IronSBE gives today is the codec layer plus raw framed TCP; the CME MDP 3.0 and iLink 3 shaped protocol layers (packet headers, SOFH, FIXP session, recovery channels, CME schema compatibility) are not present and are listed in the gap sections below.

## Version and crates.io status

- Workspace version `0.8.0` (`Cargo.toml:41`), edition `2024` (`Cargo.toml:42`), license `MIT` (`Cargo.toml:44`). No `rust-version` key (not found); `rust-toolchain.toml` pins `stable`. README contradicts itself on MSRV: "Rust 1.75+" (`README.md:623`) vs "Rust 1.85+ (Edition 2024)" (`README.md:662`).
- 14 workspace members (`Cargo.toml:3-24`); `ironsbe-transport-dpdk` and `ironsbe-transport-rdma` are excluded from `default-members` (`Cargo.toml:25-38`) because they need system libraries.
- crates.io (queried 2026-11-01, `max_stable_version`, `updated_at`):

| Crate | crates.io | updated_at |
|---|---|---|
| ironsbe | 0.8.0 | 2026-10-25T05:35:52Z |
| ironsbe-core | 0.8.0 | 2026-10-25T05:29:51Z |
| ironsbe-schema | 0.8.0 | 2026-10-25T05:30:58Z |
| ironsbe-codegen | 0.8.0 | 2026-10-25T05:31:32Z |
| ironsbe-derive | 0.8.0 | 2026-10-25T05:30:24Z |
| ironsbe-channel | 0.8.0 | 2026-10-25T05:32:06Z |
| ironsbe-transport | 0.8.0 | 2026-10-25T05:32:44Z |
| ironsbe-server | 0.8.0 | 2026-10-25T05:33:19Z |
| ironsbe-client | 0.8.0 | 2026-10-25T05:33:56Z |
| ironsbe-marketdata | 0.8.0 | 2026-10-25T05:34:29Z |
| ironsbe-bench | 0.8.0 | 2026-10-25T05:35:16Z |
| ironsbe-codegen-tests | not published (`publish = false`, `ironsbe-codegen-tests/Cargo.toml:4`) | |
| ironsbe-transport-dpdk | not published | |
| ironsbe-transport-rdma | not published | |

The pinned SHA is the published 0.8.0. `make publish-all` publishes 11 crates in dependency order (`Makefile:135-160`).

## Workspace layout and public API

- `ironsbe` facade: re-exports every crate as a module (`ironsbe/src/lib.rs:42-96`) plus a `prelude` (`ironsbe/src/prelude.rs:10-35`). Examples: `server`, `client`, `benchmark_report`, `uring_*`, `xdp_*` (`ironsbe/Cargo.toml:29-53`).
- `ironsbe-core`: `ReadBuffer` / `WriteBuffer` traits with `get_*_le` / `put_*_le` accessors (`ironsbe-core/src/buffer.rs:15`, `191`), `AlignedBuffer<N>` (`buffer.rs:389`), `BufferPool` (`buffer.rs:465`); `MessageHeader` fixed at 8 bytes (`ironsbe-core/src/header.rs:25-40`), `GroupHeader` fixed at 4 bytes (`header.rs:111-120`), `VarDataHeader` / `VarDataHeader8` / `VarDataHeader32` (`header.rs:189`, `249`, `283`); traits `SbeEncoder` (`ironsbe-core/src/encoder.rs:24`), `SbeDecoder` with `validate_header` and `decode` (`ironsbe-core/src/decoder.rs:177`, `250`, `282`), `MessageDispatch` (`decoder.rs:326`); `Decimal` (mantissa i64 plus exponent i8, `ironsbe-core/src/types.rs:163`), `Timestamp(u64 nanos)` (`types.rs:230`). No `unsafe` in core, schema, codegen, server, client or marketdata (grep); `unsafe` appears only in transport IPC/XDP and the DPDK/RDMA FFI crates.
- `ironsbe-schema`: `parse_schema` (quick-xml), `Schema` model, `SchemaIr` (`ironsbe-schema/src/ir.rs:11`; built by `from_schema` at `:27`), validation (`ironsbe-schema/src/validation.rs:19`).
- `ironsbe-codegen`: `generate_from_xml`, `generate_from_xml_with_options`, `generate_from_file`, `generate_from_file_with_options` (`ironsbe-codegen/src/lib.rs:32`, `57`, `77`, `89`), `Generator` (`ironsbe-codegen/src/generator.rs:18-36`), `GeneratorOptions::with_panicking_setters` (`ironsbe-codegen/src/options.rs:18-28`). The README `build.rs` snippet calls `ironsbe_codegen::generate(in, out)` (`README.md:121-128`); that function does not exist at the crate root (doc drift).
- `ironsbe-derive`: placeholder. `#[derive(SbeMessage)]` emits `template_id() -> 0` and `SbeField` emits nothing (`ironsbe-derive/src/lib.rs:30-41`, `50-53`), yet it is published as 0.8.0.
- `ironsbe-channel`: SPSC (rtrb), MPSC (crossbeam), broadcast, async bridge (`ironsbe-channel/src/lib.rs:1-9`).
- `ironsbe-transport`: traits `Transport` / `Listener` / `Connection` (`ironsbe-transport/src/traits.rs:34`, `102`, `128`) and `!Send` `LocalTransport` family (`traits.rs:192-300`); TCP (tokio), TCP io_uring, UDP unicast and multicast, shared memory IPC, AF_XDP (`ironsbe-transport/src/lib.rs:26-60`).
- `ironsbe-server`: `ServerBuilder` / `Server` / `ServerHandle` (`ironsbe-server/src/builder.rs:33`, `195`, `436`), `MessageHandler` and `Responder` (`ironsbe-server/src/handler.rs:6`, `43`), `MessageDispatcher` by template id (`ironsbe-server/src/dispatcher.rs:9-30`), `LocalServerBuilder` for io_uring.
- `ironsbe-client`: `ClientBuilder` / `ClientHandle` / `ClientEvent` (`ironsbe-client/src/builder.rs:22`, `320`, `421`), exponential backoff reconnect (`ironsbe-client/src/reconnect.rs:7-90`).
- `ironsbe-marketdata`: `OrderBook`, `MarketDataHandler`, `RecoveryManager`, `InstrumentArbitrator`, `InstrumentManager` (section 5).
- Feature flags: `ironsbe-transport` `tcp-tokio` (default), `tcp-uring`, `xdp-stacks`, `xdp` (`ironsbe-transport/Cargo.toml:13-28`); server and client forward `tcp-tokio`, `tcp-uring`, `xdp` (`ironsbe-server/Cargo.toml:13-19`, `ironsbe-client/Cargo.toml:13-19`); facade forwards `tcp-uring`, `xdp` (`ironsbe/Cargo.toml:56-71`).

## SBE support: spec version, schema features, codegen, encoders/decoders

- Spec version: the code cites SBE 1.0 (`ironsbe-codegen/src/rust/fields.rs:16`, `ironsbe-codegen/src/rust/groups.rs:7`); all test schemas use the 1.0 namespace `http://fixprotocol.io/2016/sbe` (for example `ironsbe-codegen-tests/build.rs:17`). The parser matches `messageSchema` or `sbe:messageSchema` by name and does not check the namespace (`ironsbe-schema/src/parser.rs:38-44`). No mention of SBE 2.0 RC found.
- Codegen model: build time only. A consumer `build.rs` calls `generate_from_file` and `include!`s the output (pattern in `ironsbe-codegen-tests/build.rs` and `ironsbe-bench/build.rs`). No proc macro path (derive is a stub).
- Supported and tested: primitive fields, fixed arrays with `_as_str` helpers (`fields.rs:129-152`), enums, sets (`fields.rs:159-178`), composites as wrapped sub-codecs (`fields.rs:179-185`, `290-302`), repeating groups including nested groups, `<data>` at message and group entry level with `uint8` / `uint16` / `uint32` length headers (`ironsbe-codegen/src/rust/var_data.rs:102-112`), write cursor encoders with `finish()` that fills unwritten parts (`README.md:196-230`), a single pass `<Message>Reader` (`ironsbe-codegen/src/rust/readers.rs:75-116`).
- Versioning: `sinceVersion` is honored for fields; `required_block_length(acting_version)` validates the root block (`ironsbe-schema/src/ir.rs:347-351`, `412`; `ironsbe-core/src/decoder.rs:190-200`); versioned getters return `Option` (`fields.rs:56-69`); group entries gate on wire block length too (`fields.rs:22-40`). Tested in `ironsbe-codegen-tests/tests/schema_evolution.rs:32-38`. Group strides come from the wire block length, so newer, longer entries are skipped correctly.
- Zero copy: decoders borrow `&'a [u8]` and read at compile time offsets; encoders write in place into `&mut [u8]`. `decode` checks template id, schema id and block length (`decoder.rs:250-300`). Generated codecs are panic free on untrusted input since 0.8.0 (`README.md:203-209`; `ironsbe-codegen-tests/tests/panic_free.rs:1-27`).
- Parsed but ignored or broken (by reading the code; no test covers these):
  - `byteOrder` is parsed (`parser.rs:91`) but codegen emits only `_le` accessors, so big endian schemas are encoded little endian. README still claims big endian support (`README.md:614`).
  - `headerType` and group `dimensionType` are parsed (`parser.rs:95`, `733`) but codegen hardcodes the 8 byte `MessageHeader` and the 4 byte `GroupHeader(u16 blockLength, u16 numInGroup)` (`fields.rs:211`, `groups.rs:563-565`, `var_parts.rs:184-187`). README claims header customization (`README.md:615`).
  - Composites accept only `<type>` children with a `primitiveType`; `length`, `presence="constant"` values and `nullValue` on members are dropped (`parser.rs:303-350`, `constant_value = None` at `parser.rs:313`, constant ignored at `parser.rs:336`). The composite loop breaks on the first `End` event (`parser.rs:281-293`), so a non empty member such as `<type name="exponent" presence="constant">-9</type>` or a nested `<enum>` / `<ref>` would end the composite early.
  - Field `presence` and `valueRef` are parsed (`parser.rs:674`, `682`) but codegen does not use presence or null values (no match in `ironsbe-codegen/src`); optional fields read as raw values and the user compares against `ironsbe_core::types::null_values` (`types.rs:123-155`). Constant fields: no codegen path found.

## Market data: incremental, snapshot, recovery, book building, CME MDP3 compatibility

- No CME schemas or templates ship or are tested: no XML files in the repo, and no `MDIncrementalRefreshBook`, `SnapshotFullRefresh`, `SecurityDefinition`, `NewOrderSingle514` or `ExecutionReport` (grep for `mdp`, `ilink`, `cme`). The only CME mentions are a doc comment (`ironsbe-marketdata/src/handler.rs:33`) and a test fixture string (`ironsbe-marketdata/src/instruments.rs:135`).
- Given the parser and codegen limits in section 4 (3 byte `groupSize`, constant exponent composites such as `PRICE9`), the real CME MDP 3.0 and iLink 3 schemas are not expected to generate correct code today. Not verified by running codegen (read only task).
- `ironsbe-marketdata` is consumer side and works on plain Rust structs, not on SBE messages:
  - `OrderBook` with `BTreeMap<i64, PriceLevel>` per side (`ironsbe-marketdata/src/book.rs:27-28`, `111-121`); updates are "set level, qty 0 deletes" (`book.rs:44-56`). `BookUpdate` has instrument, seq, side, price, qty, order count only (`book.rs:213-226`): no MDP3 update action (New/Change/Delete/DeleteThru/DeleteFrom/Overlay), no price level index, no entry type (trade, settlement, open interest, implied).
  - `MarketDataHandler` state machine Initializing / Active / Recovering / Stale (`handler.rs:8-18`); per instrument expected sequence, queues incrementals before the first snapshot and after a gap (`handler.rs:76-150`); `on_snapshot` replaces the book and replays queued updates with `seq >= snapshot.seq` without rechecking contiguity (`handler.rs:156-187`). Sequence is per instrument only; there is no channel level packet sequence.
  - `RecoveryManager` tracks pending gap ranges with `Instant` based timeouts (`ironsbe-marketdata/src/recovery.rs:20-84`); it does not fetch anything.
  - `InstrumentArbitrator` dedups by per instrument seq (`ironsbe-marketdata/src/arbitration.rs:6-59`).
- A/B feeds: `MulticastReceiver` joins two groups (`ironsbe-transport/src/udp/multicast.rs:14-25`, `153-162`) and dedups with an LRU `FeedArbitrator` (`multicast.rs:54-128`). Its packet format is an 8 byte little endian sequence prefix, and the payload is copied (`multicast.rs:198-217`). This is not the MDP3 packet header (u32 MsgSeqNum plus u64 SendingTime, then u16 message size per message). There is no multicast publisher type; `UdpSender` sends to a single address (`ironsbe-transport/src/udp/unicast.rs:7-37`) with no TTL or interface options found.
- Snapshot loop channels, instrument definition channels, TCP replay recovery: not found.

## Order entry and session layer: iLink3 style, SOFH, FIXP negotiation, sequencing

- Framing: every TCP backend uses a 4 byte little endian length prefix (`ironsbe-transport/src/tcp/framing.rs:8-10`, `docs/transport-backends.md:13-15`, `ironsbe-transport/src/tcp_uring/mod.rs:19`). SOFH (big endian length plus encoding type) is not implemented (grep `sofh`: not found).
- Session: a "session" is one TCP connection. `SessionManager` stores id, peer address and wall clock timestamps (`ironsbe-server/src/session.rs:8-17`, `40`, `69`). The server reads each frame, wraps the 8 byte header and calls `MessageHandler::on_message(session_id, header, bytes, responder)` (`ironsbe-server/src/builder.rs:686-691`); replies go through `Responder::send` / `send_to` (`handler.rs:43-61`) or `ServerHandle::broadcast` / `send_to` (`builder.rs:487-502`).
- FIXP Negotiate / Establish / Sequence / RetransmitRequest / Terminate, session level sequence numbers, retransmission store, heartbeats, idle timeout, authentication: not found. The client offers reconnect with backoff only (`ironsbe-client/src/reconnect.rs:7-90`).
- iLink 3 business messages (NewOrderSingle514, ExecutionReport family): not found; the sample schema in `README.md:83-115` is a toy `NewOrderSingle`.

## Transport, clock and performance

- Real and tested in CI: tokio TCP, UDP unicast and multicast receive, IPC shared memory (memmap2). `tcp-uring`: real backend on Linux 5.10 or later (`docs/transport-backends.md:150-200`), single reactor (`docs/transport-backends.md:243-249`), integration test in `ironsbe-server/tests/local_server_uring.rs`. AF_XDP: pure Rust stacks tested everywhere; the datapath (`ironsbe-transport/src/xdp/datapath.rs`) exists but its end to end test is `#[ignore]` (`ironsbe-transport/tests/xdp_end_to_end.rs:34`), docs still mark `xdp` as TBD (`docs/transport-backends.md:302`), zero copy mode not exposed (`docs/transport-backends.md:386-387`).
- DPDK: real bindgen FFI against libdpdk 23.11 or later via pkg-config (`ironsbe-transport-dpdk/build.rs:1-28`), TCP via smoltcp (`ironsbe-transport-dpdk/Cargo.toml:20`); Linux only (`ironsbe-transport-dpdk/src/lib.rs:35-41`); not in CI, not published. RDMA: real ibverbs/rdmacm FFI with SoftRoCE loopback tests that skip without a device (`ironsbe-transport-rdma/tests/loopback.rs:1-13`); the burst test is ignored pending a multi buffer refactor (`loopback.rs:239-242`).
- Clock: generated codecs never read time; timestamp fields such as TransactTime or SendingTime are plain `u64` setters, so a simulated clock can be injected at encode time without changes. Wall clock appears only in edge bookkeeping: `Timestamp::now` uses `SystemTime` but no crate calls it (`ironsbe-core/src/types.rs:250-257`); `SessionManager` (`session.rs:40`, `69`); `RecoveryManager` (`recovery.rs:48`, `67`); multicast `recv_time` (`multicast.rs:216`); server drain timeouts (`builder.rs:635`) and client reconnect sleeps (`ironsbe-client/src/builder.rs:245`). No clock trait exists.
- Performance figures written in the repo:
  - `README.md:46-56` (Apple M4 Max): encode NewOrderSingle 3 ns p50 / 4 ns p99, decode 1 ns / 1 ns, encode MarketData 10 entries 6 ns / 8 ns, decode 0 ns / 1 ns, SPSC send 2 ns, MPSC send 7 ns / 9 ns, TCP localhost round trip 16.8 us / 23.7 us (60K msg/s). These benches use hand written "simulated" codecs on `MessageHeader` and buffer primitives, not generated code (`ironsbe-bench/benches/performance.rs:1-60`, `ironsbe/examples/benchmark_report.rs:1-10`).
  - `README.md:271-274`: generated codecs, 256 variable entries plus 8 var data fields, sequential reader 375 ns p50 vs random access 2583 ns (`ironsbe-bench/benches/sequential_decode.rs`).
  - `docs/transport-backends.md:265-273`: tcp-tokio vs tcp-uring table is all "TBD". No committed bench result files found.

## Tests and gate state

- About 626 `#[test]` / `#[tokio::test]` functions (grep). Per crate (unit / integration): core 102/0, codegen 96/0, codegen-tests 0/93, transport 61/13, schema 60/0, server 56/3, channel 39/0, marketdata 33/0, ironsbe facade 0/29, client 18/0, rdma 8/5, bench 7/0, dpdk 3/0, derive 0/0.
- Kinds: generated code round trips (`ironsbe-codegen-tests/tests/group_var_data_roundtrip.rs`, `var_data_roundtrip.rs`, `sequential_reader.rs`, `schema_evolution.rs`, `reserved_names.rs`), panic freedom with every prefix, 10,000 deterministic mutations per message and every buffer size (`panic_free.rs:1-27`), server lifecycle, shutdown, reconnect, multi client over localhost TCP (`ironsbe/tests/integration_*.rs`).
- Fuzzing: no cargo-fuzz, proptest or quickcheck (not found); `panic_free.rs` is the closest substitute.
- Makefile: `pre-push: fix fmt lint-fix test readme doc` (`Makefile:110`); note it runs `cargo fix` and `clippy --fix`, so it mutates the tree. `test` is `cargo test` on default members (`Makefile:69-70`); `lint` is `clippy --all-targets --all-features -D warnings` (`Makefile:84-85`); `doc` is `clippy -W missing-docs` (`Makefile:113-114`).
- CI workflows (`.github/workflows/`): Build (`make build`, ubuntu-22.04 and ubuntu-latest, `build.yml:17-38`), Run Tests (`make test`, `tests.yml:33-34`), Lint (`lint.yml:34-35`), Format Check (`format_check.yml:30-31`), Code Coverage via tarpaulin excluding dpdk and rdma (`code_coverage.yml:36-45`), SEMVER via cargo-semver-checks on 9 crates (`semver.yml:30-87`). No macOS job; DPDK and RDMA are never built in CI.
- CI on main (`gh run list --branch main --limit 5`): Code Coverage, Format Check, Build, Run Tests, Lint and SEMVER all `success` on head `d769d1d`. The last 30 runs on main are all `success` (Build, Coverage, Format, Lint, Tests, SEMVER, 5 each).
- No open GitHub issues (`gh issue list --state open`: empty).

## Dependencies on the other repos

- IronSBE depends on no other local repo (all non internal dependencies are crates.io crates, `Cargo.toml:64-94`).
- IronFix (the local checkout, workspace 0.5.1, `IronFix/Cargo.toml:21`): depends on `ironsbe-core = "0.7.1"` (`IronFix/Cargo.toml:79`), used by `ironfix-fixp` (`IronFix/ironfix-fixp/Cargo.toml:22`). `ironfix-fixp` implements a sans IO FIXP 1.1 session core (client and server roles) whose SBE session messages are hand written on `ironsbe-core` primitives, not generated by `ironsbe-codegen` (`IronFix/ironfix-fixp/src/lib.rs:7-35`). `ironfix-sofh` is a SOFH codec "to frame SBE and other encodings on a byte stream" (`IronFix/ironfix-sofh/Cargo.toml:3`). Both are 0.5.1 on crates.io. This is the direct overlap: SOFH plus FIXP for an iLink 3 style edge already exist in IronFix, including the TCP driver `FixpAcceptor::serve` in `ironfix-engine` behind feature `fixp` (`IronFix/ironfix-engine/src/fixp/acceptor.rs:117`), while IronSBE has none. IronFix pins IronSBE 0.7, one minor behind.
- hft-clob-core: declares `ironsbe-*` `0.7` for all nine library crates (`hft-clob-core/Cargo.toml:38-46`), used by `crates/gateway`, `crates/engine`, `crates/marketdata`; no `ironsbe` identifier found in `crates/*/src` (grep), so usage is unclear.
- otc-rfq: `ironsbe-core` / `-schema` `0.2.0` and `ironsbe-codegen` `0.2.1` (`otc-rfq/Cargo.toml:186-188`), far behind.
- fauxchange: no `ironsbe` reference found.
- A local decoder crate, not published: it does not depend on IronSBE.

## What Xynthex could reuse as is

1. `ironsbe-codegen` plus `ironsbe-core` for a Xynthex authored schema, provided the schema uses the standard 8 byte header, the 4 byte `groupSizeEncoding`, little endian, composites made of plain primitive members only, and no reliance on `presence="constant"`. Groups, nested groups, var data, enums, sets and `sinceVersion` evolution all work and are tested.
2. Panic free, bounds checked decoders for untrusted external order entry frames (`README.md:203-209`).
3. `ironsbe-server` as a raw framed TCP acceptor with per template dispatch (`dispatcher.rs:25`) and server push (`ServerHandle::send_to` / `broadcast`), if Xynthex adds its own session layer on top; `ironsbe-client` for test clients and conformance harnesses.
4. `FeedArbitrator` and `MarketDataHandler` as references for an external sample client, not for the venue side.
5. Encode side clock injection needs no change: every timestamp is a caller supplied `u64`.

## Gaps to expose Xynthex instruments and run behind a deterministic venue

- No CME MDP 3.0 / iLink 3 schema compatibility. MDP 3.0 and iLink 3 are little endian with the standard 8 byte message header, so the ignored `byteOrder` and `headerType` are not the blockers for them. The real blockers are `dimensionType` (`groupSize`, `groupSize8Byte`), constant composite members, `nullValue` / presence handling and constant fields (section 4). Either Xynthex writes a CME shaped but IronSBE compatible schema, or these are fixed upstream first.
- No publisher side market data: no MDP3 packet header, no multi message packets, no multicast sender, no snapshot loop, no instrument definition channel, no TCP replay. Per channel packet sequence vs per instrument RptSeq is not modeled.
- Book model is level set only: no update actions, no level index, no entry types for trade, settlement price, open interest, session high/low, implied levels.
- Instruments: `SecurityType` has Equity, Future, Option, Forex, Index, Other (`instruments.rs:28-41`); no perpetual, no spread or multileg, and `Instrument` lacks expiry, strike, put/call, underlying id, contract size per leg, settlement method (`instruments.rs:7-24`). Security ids are `u64` everywhere. No SecurityDefinition style messages for futures or options.
- Funding (perpetual funding rate, next funding time, funding payments): not found. Settlement prices, daily settlement, mark price: not found.
- Session layer for order entry: IronSBE has no SOFH, no FIXP negotiate/establish, no session sequence numbers, no retransmission or idempotent resend and no cancel on disconnect. IronFix already ships a FIXP over SOFH TCP driver, `FixpAcceptor::serve` (IronFix `ironfix-engine/src/fixp/acceptor.rs:117`, feature `fixp`), covering the session layer: SOFH framing, Negotiate / Establish, `Sequence` and session sequence numbers, retransmission and Terminate (`ironfix-fixp/src/server.rs`, `session.rs`). Cancel on disconnect is not a session capability: `FixpApplication::on_closed` is a no-op callback by default (IronFix `ironfix-engine/src/fixp/application.rs:179-181`), so cancelling a client's orders on disconnect belongs to the Xynthex application layer behind that callback. The iLink 3 style session edge is therefore `ironfix-engine --features fixp`, with IronSBE supplying only the message codecs; the remaining session gaps are IronFix's FIXP limits (in memory session state, one session per transport; see IronFix.md).
- Determinism: no clock trait; edge bookkeeping and timeouts use `SystemTime`, `Instant` and tokio timers (section 7). Fine for a live network edge, but a replayable gateway test (simulated clock, scripted client) needs an injectable clock and a transport that is not real sockets (the `Transport` trait would allow an in memory backend; none ships).
- Docs drift to keep in mind: `ironsbe_codegen::generate` does not exist (`README.md:123`), `doc/architecture.md` is linked but missing (`README.md:653`; `doc/` holds only `assets/`), README counts 11 crates (`README.md:330`) vs 14 members, README says out of order writes panic (`README.md:609`) while 0.8.0 returns `EncodeError` (`README.md:203-209`).

## Suggested upstream issues

1. **Honor `dimensionType` (and `headerType`) in codegen.** Motivation: CME MDP3 and iLink3 use `groupSize` (u16 blockLength, u8 numInGroup) and `groupSize8Byte`, while IronSBE hardcodes a 4 byte group header. Their message header is the standard 8 bytes, so `headerType` only matters for other venues' schemas. Scope: resolve header and dimension composites in `SchemaIr`, emit per schema header read/write instead of `GroupHeader` / `MessageHeader::ENCODED_LENGTH`, tests with 3 and 8 byte group headers.
2. **Full composite parsing.** Motivation: constant members (`PRICE9` exponent), `length` arrays, nested `<enum>`, `<set>`, `<ref>` and nested composites are dropped or end the composite early (`parser.rs:281-350`). Scope: consume member end tags, store constant values, emit constant getters with zero wire size, tests.
3. **Optional and constant presence in codegen.** Motivation: `presence` / `nullValue` are parsed but unused. Scope: `Option` getters or `is_<field>_null()` for optional fields, `set_<field>_null()`, constant fields without wire bytes, honor custom `nullValue`.
4. **Big endian codegen or drop the claim.** Motivation: `byteOrder` is ignored, `README.md:614` says supported. Scope: emit `_be` accessors when `byteOrder="bigEndian"`, add round trip test; or fix the README.
5. **CME MDP3 and iLink3 conformance fixtures.** Motivation: README cites CME but nothing tests real schemas. Scope: test only fixtures (license permitting) or a public CME like schema that exercises the same constructs; generate and round trip MDIncrementalRefreshBook, SnapshotFullRefresh, SecurityDefinition (future and option), NewOrderSingle, ExecutionReport.
6. **SOFH framing codec.** Motivation: iLink3 style clients expect SOFH (big endian length plus encoding type), not a little endian u32 prefix. Scope: a `SofhFrameCodec` in `ironsbe-transport` selectable per server, or depend on `ironfix-sofh`. Only needed if IronSBE's own TCP server is used for order entry; through IronFix's `FixpAcceptor` SOFH framing is already provided.
7. **MDP3 style UDP packet layer and multicast publisher.** Motivation: Xynthex must publish, not only receive. Scope: packet header (u32 seq, u64 sending time from caller), multi message packing with u16 sizes, `MulticastSender` with TTL, interface, loopback options, zero copy receive instead of `Bytes::copy_from_slice`.
8. **Market data model upgrade.** Motivation: `BookUpdate` lacks update action, level index and entry type; snapshot replay does not recheck contiguity. Scope: MDP3 update actions, entry types (trade, settlement, open interest, implied), channel sequence plus per instrument RptSeq, replay contiguity check, tests for gap during recovery.
9. **Instrument model for derivatives.** Motivation: no perpetual, multileg, expiry, strike, put/call or underlying fields. Scope: extend `SecurityType` and `Instrument`, or remove the module in favor of schema generated SecurityDefinition types.
10. **Injectable clock.** Motivation: deterministic gateway tests. Scope: `Clock` trait used by `SessionManager`, `RecoveryManager`, multicast `recv_time`, with a manual clock for tests.
11. **In memory transport backend.** Motivation: drive server and client in deterministic tests without sockets. Scope: `Transport` impl over channels, used by integration tests.
12. **Codec handoff to IronFix FIXP.** Motivation: the FIXP session edge already exists in IronFix (`FixpAcceptor::serve`, `ironfix-engine/src/fixp/acceptor.rs:117`), but IronFix depends on `ironsbe-core` 0.7.1 while IronSBE is at 0.8.0. Scope: bump IronFix to IronSBE 0.8, and add an example that serves generated IronSBE order entry codecs through `FixpAcceptor`. No new session layer in IronSBE.
13. **Implement or unpublish `ironsbe-derive`.** Motivation: published 0.8.0 returns `template_id() == 0`. Scope: implement attribute parsing or mark deprecated.
14. **Fuzz targets.** Motivation: decoders face untrusted input. Scope: cargo-fuzz targets for `parse_schema` and generated decoders/readers; nightly CI job.
15. **Docs drift.** Scope: fix `README.md:121-128` (`generate`), `README.md:330`, `README.md:609`, `README.md:611` ("Optional fields" ✅), `README.md:614-616` (including "Constant fields" ✅), `README.md:623`, missing `doc/architecture.md`, and state that the `README.md:46-56` figures use hand written codecs.
