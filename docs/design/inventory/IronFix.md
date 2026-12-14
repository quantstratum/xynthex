# IronFix

Pinned at `origin/main` SHA `71c6566` (2026-10-22, "build: ship the MIT LICENSE in every published crate"). All `file:line` references are relative to the IronFix repo root at that SHA unless another repo is named. fauxchange references are to SHA `ab0eb51`.

## Purpose and intended role in Xynthex

IronFix is a FIX protocol workspace written from scratch (no upstream FIX library underneath): zero-copy tag=value codec, a session layer, a Tokio client and server engine, dictionaries from FIX Orchestra, code generation, FAST primitives, SOFH framing and a FIXP session core (`README.md:14-33`).

Role in Xynthex: the gateway edge only. An IronFix `Acceptor` / `AcceptorRegistry` terminates FIX order entry (and possibly FIX market data) for external trading systems under test, translates inbound messages into Xynthex venue commands, and sends ExecutionReports and market data back. Internal agents never touch it. IronFix itself has no notion of an order book, instrument or venue: the engine hands every application message to the `Application` callback as an untyped `RawMessage` (`ironfix-engine/src/application.rs:540-544`), so the Xynthex mapping layer is new work.

## Version and crates.io status

- Workspace version `0.5.1` (`Cargo.toml:21`), edition `2024` (`Cargo.toml:22`), license `MIT` (`Cargo.toml:24`); `ironfix-dictionary` declares `MIT AND Apache-2.0` because it embeds the Apache-2.0 Orchestra XML (`ironfix-dictionary/Cargo.toml:10`). The FIXP schema used by tests is CC BY-ND 4.0 and is excluded from the package (`ironfix-fixp/Cargo.toml:13-16`).
- MSRV: no `rust-version` key found; `rust-toolchain.toml` pins `channel = "stable"`.
- 14 workspace members (`Cargo.toml:3-18`). crates.io (`max_stable_version`, `updated_at`), queried 2026-11-01:

| Crate | crates.io | updated_at |
|---|---|---|
| ironfix-core | 0.5.1 | 2026-10-22T09:16:24Z |
| ironfix-sofh | 0.5.1 | 2026-10-22T09:16:59Z |
| ironfix-fixp | 0.5.1 | 2026-10-22T09:17:36Z |
| ironfix-derive | 0.5.1 | 2026-10-22T09:18:10Z |
| ironfix-tagvalue | 0.5.1 | 2026-10-22T09:18:45Z |
| ironfix-dictionary | 0.5.1 | 2026-10-22T09:19:24Z |
| ironfix-store | 0.5.1 | 2026-10-22T09:20:03Z |
| ironfix-session | 0.5.1 | 2026-10-22T09:20:39Z |
| ironfix-transport | 0.5.1 | 2026-10-22T09:21:16Z |
| ironfix-fast | 0.5.1 | 2026-10-22T09:21:50Z |
| ironfix-codegen | 0.5.1 | 2026-10-22T09:22:25Z |
| ironfix-engine | 0.5.1 | 2026-10-22T09:23:04Z |
| ironfix-example | 0.5.1 | 2026-10-22T09:23:41Z |
| ironfix-codegen-check | does not exist (`publish = false`, `ironfix-codegen-check/Cargo.toml:12`) | n/a |

- The pinned SHA is the published 0.5.1 plus one Unreleased licence packaging change (`CHANGELOG.md:7-13`). Stale doc: `README.md:611-612` still says `ironfix-sofh` and `ironfix-fixp` are "Not published yet"; both are on crates.io at 0.5.1.
- History: 150 commits, first on 2024-04-28.

## Workspace layout and public API

| Crate | Role and key items |
|---|---|
| `ironfix-core` | `MsgType` (`ironfix-core/src/message.rs:183`, table at `273-393`), `CustomMsgType` (max 8 bytes, `message.rs:43`), `RawMessage<'a>` (`message.rs:467`, `get_field_str` at `691`), `FixVersion` (`ironfix-core/src/version.rs:53`), `Timestamp` (`ironfix-core/src/types.rs`), traits `FixMessage` (`message.rs:882`), `FixField` (`field.rs:374`), `InboundValidator` (`validation.rs:167`). |
| `ironfix-tagvalue` | `Decoder` (`ironfix-tagvalue/src/decoder.rs:458`, `decode_into` at `534`), `Encoder` (`encoder.rs:102`), `FieldIndex` (`index.rs:84`). Dictionary free. |
| `ironfix-transport` | `FixCodec`, a `tokio_util` codec (`ironfix-transport/src/codec.rs:464`). No TCP helpers, no TLS (`README.md:610`). |
| `ironfix-session` | Typestate `Session<S>` (`ironfix-session/src/state.rs:113`), `SessionConfig` (`config.rs:665`), `SequenceManager` (`sequence.rs:54`), `HeartbeatManager` (`heartbeat.rs:168`), sans-IO decisions (`sans_io.rs`), `SessionCore` (`session_core.rs:212`), `GapPolicy` (`config.rs:206`), throttle buckets (`throttle.rs:255`). No I/O. |
| `ironfix-store` | `MessageStore` async trait (`ironfix-store/src/traits.rs:106`), `MemoryStore` (`memory.rs:29`), `FileStore` (`file.rs:294`) with `SyncPolicy` (`file/config.rs:81`), `SyncMessageStore`. |
| `ironfix-engine` | Composition root. `Initiator` (`ironfix-engine/src/initiator.rs:254`), `Acceptor` (`acceptor.rs:271`), `AcceptorRegistry` + `SessionLookup` (`registry.rs:805`, `782`), `EngineBuilder` (`builder.rs:52`, `into_initiator/into_acceptor/into_acceptor_registry` at `237/266/307`), `Connection` (`connection.rs:147`; `acquire` 216, `send` 302, `send_tracked` 380, `logout` 433), `OutboundMessage` (`outbound.rs:278`), `Application` trait (`application.rs:149`), `SyncApplication` (`sync_application.rs:43`), `ThrottleConfig` (`throttle.rs:424`), `FrameObserver`, `CloseReason` (exports at `lib.rs:290-314`). |
| `ironfix-dictionary` | `Dictionary` (`ironfix-dictionary/src/schema.rs`, `add_field`/`add_message` at `977/983`), loaders `fix42/fix44/fixt11/fix50sp2/from_quickfix_xml` (`loader.rs:369-452`), `from_orchestra_xml` / `from_orchestra_latest_xml` (`orchestra.rs:565`, `599`), `SessionDictionary` (`composition.rs:69`), `Validator` (`validator.rs:521`), `MessageLayout` group reader (`group.rs:776`). `Version` is a re-export of `FixVersion` (`schema.rs:49`). |
| `ironfix-codegen` | `CodeGenerator::generate` (data structs) and `generate_views` (views, enums, writers) (`ironfix-codegen/src/generator.rs:306`, `407`). |
| `ironfix-derive` | `#[derive(FixMessage)]`, `#[derive(FixField)]` (`ironfix-derive/src/lib.rs:163`, `191`). |
| `ironfix-fast` | Stop-bit ints, strings, bytes, presence maps, `Operator` table (`ironfix-fast/src/operators.rs:30`). |
| `ironfix-sofh` | `SofhCodec` (`ironfix-sofh/src/codec.rs:164`), SOFH v1.0. |
| `ironfix-fixp` | Sans-IO `FixpClient` / `FixpServer` (`ironfix-fixp/src/client.rs:105`, `server.rs:147`) on `ironsbe-core = "0.7.1"` (`Cargo.toml:79`). |
| `ironfix-codegen-check` | Unpublished CI crate compiling generated code (`ironfix-codegen-check/src/lib.rs:7-32`). |
| `ironfix-example` | Umbrella `prelude` and runnable examples (`README.md:617-621`). There is no `ironfix` facade crate in the workspace; a stale `ironfix` 0.1.1 facade published from this repo (2026-01-27) is still on crates.io. |

Feature flags: only `ironfix-engine` has features, both off by default: `tls` (rustls 0.23 / tokio-rustls, no crypto provider forced) and `fixp` (pulls `ironfix-sofh`, `ironfix-fixp`, `ironsbe-core`) (`ironfix-engine/Cargo.toml:31-41`). `ironfix-example` forwards `tls` (`ironfix-example/Cargo.toml:30-33`).

## FIX versions and messages supported

Versions: FIX 4.0 to 4.4 by `BeginString`, FIX 5.0, 5.0 SP1 and 5.0 SP2 over `FIXT.1.1` with `ApplVerID` (`README.md:27-28`, table `README.md:574-583`). Example client/server pairs exist for all eight versions (`README.md:861-868`), but only `fix44_server` runs on the engine `Acceptor`; the others are hand-rolled wire demos (`README.md:856-859`). Embedded dictionaries: FIX 4.2, FIX 4.4, FIXT 1.1, FIX 5.0 SP2 (derived from FIX Latest by pedigree) (`README.md:507-513`, `ironfix-dictionary/spec/orchestra/README.md`). FIX 4.0, 4.1, 4.3, 5.0, 5.0 SP1 need user XML.

How messages exist: (a) a named `MsgType` variant (single character codes `0` to `z` only); (b) a definition in the embedded Orchestra XML, from which `ironfix-codegen` generates data structs and borrowed views with typed accessors and writers; the full FIX 4.4, 4.2, FIXT 1.1 views and the data structs of all four dictionaries are compiled only inside the unpublished `ironfix-codegen-check` (`ironfix-codegen-check/build.rs:36-56`); (c) on the engine path every application message is raw tag lookup: "Generated code has no consumer" (`README.md:527-536`). No hand-written typed application message struct exists in the workspace (grep `struct NewOrderSingle`: not found outside generated output). `doc/fix_operations.md:2409-2431` keeps Phase 2 (order entry), Phase 3 (market data), Phase 4 and 5 unchecked.

| Message | MsgType | Named variant | In embedded dict (4.2 / 4.4 / Latest) | Typed form | Evidence |
|---|---|---|---|---|---|
| NewOrderSingle | D | yes | y / y / y | generated (golden view `NewOrderSingleView`) | `message.rs:302`; `ironfix-codegen/tests/golden/views_fix44_order.rs:4008` |
| OrderCancelRequest | F | yes | y / y / y | generated | `message.rs:306` |
| OrderCancelReplaceRequest | G | yes | y / y / y | generated | `message.rs:308` |
| OrderStatusRequest | H | yes | y / y / y | generated | `message.rs:310` |
| ExecutionReport | 8 | yes | y / y / y | generated (`ExecutionReportView` tested) | `message.rs:292`; `ironfix-codegen-check/src/lib.rs:108-120` |
| OrderCancelReject | 9 | yes | y / y / y | generated | `message.rs:294` |
| OrderMassCancelRequest | q | yes | n / y / y | generated | `message.rs:374` |
| BusinessMessageReject | j | yes | y / y / y | generated; engine can emit it on validation failure | `message.rs:360`; `README.md:353-365` |
| SecurityDefinitionRequest / SecurityDefinition | c / d | yes | y / y / y | generated | `message.rs:346`, `348` |
| SecurityListRequest / SecurityList | x / y | yes | n / y / y | generated | `message.rs:388`, `390` |
| DerivativeSecurityListRequest | z | yes | n / y / y | generated | `message.rs:392` |
| DerivativeSecurityList | AA | no (`Custom`) | n / y / y | generated from dict only | `message.rs:392` is the last variant |
| SecurityStatus | f | yes | y / y / y | generated | `message.rs:352` |
| MarketDataRequest | V | yes | y / y / y | generated | `message.rs:332` |
| MarketDataSnapshotFullRefresh | W | yes | y / y / y | generated | `message.rs:334` |
| MarketDataIncrementalRefresh | X | yes | y / y / y | generated | `message.rs:336` |
| MarketDataRequestReject | Y | yes | y / y / y | generated | `message.rs:338` |
| MassQuote / MassQuoteAcknowledgement | i / b | yes | y / y / y (in FIX 4.2 `b` is QuoteAcknowledgement, `OrchestraFIX42.xml:14349`) | generated | `message.rs:358`, `344` |
| Quote / QuoteRequest | S / R | yes | y / y / y | generated | `message.rs:328`, `326` |
| NewOrderMultileg / MultilegOrderCancelReplace | AB / AC | no (`Custom`) | n / y / y | generated from dict only | `OrchestraFIX44.xml`, `OrchestraFIXLatest.xml` |
| SecurityDefinitionUpdateReport | BP | no (`Custom`) | Latest only | inclusion in derived 5.0 SP2 not verified | `OrchestraFIXLatest.xml` |
| MarketDefinition / Request | BU / BT | no (`Custom`) | Latest only | not verified | `OrchestraFIXLatest.xml` |
| Session: Logon, Heartbeat, TestRequest, ResendRequest, Reject, SequenceReset, Logout | A,0,1,2,3,4,5 | yes (admin) | FIXT and 4.x | handled by engine | `message.rs:273-300` |

Message counts in the vendored XML: 46 (FIX 4.2), 93 (FIX 4.4), 181 (FIX Latest).

## Session layer

- Roles: `Initiator` dials and runs the initiator half; `Acceptor` serves one configured counterparty (CompID authentication, logon timeout, honours `HeartBtInt`, mirrors `ResetSeqNumFlag`); `AcceptorRegistry` routes many counterparties on one listener by CompIDs and optional sub/location IDs, with a dynamic `SessionLookup` and `with_max_sessions` (`README.md:121-137`). One session per `Initiator` / `Acceptor`; the registry key excludes `BeginString`, so two sessions differing only by version cannot share a registry; no multi-session initiator (`README.md:476-487`).
- Shared reactor once Active: heartbeats and TestRequests at the negotiated interval, CompID and `SendingTime` validation, gap detection with bounded `ResendRequest` (retry every `resend_timeout`, Logout after `max_resend_requests`), optional gap queue (`GapPolicy::Queue`), SequenceReset and gap fill, `PossDupFlag`/`OrigSendingTime`, session Reject, write timeout, Logout handshake, typed `CloseReason`, FIXT.1.1 `ApplVerID` and `DefaultApplVerID` checks (`README.md:167-200`; checklist `doc/fix_operations.md:2354-2407`).
- Garbled frames skipped per FIX, no `MsgSeqNum` consumed, optional `garbled_frame_limit` (`README.md:52-62`).
- Persistence: `with_store` on either role with `MemoryStore` or `FileStore` (journal that survives restart); inbound `ResendRequest` replays stored application messages with `PossDupFlag=Y`, admin messages gap filled; ordered fallible writes (frame and next sender seq persisted before bytes, next target seq before acting on inbound); `StoreFailurePolicy` Continue or CloseSession; `with_store_timeout` (`README.md:201-233`). Durable owed reset marker and inbound loss watermark (`README.md:452-467`). Without a store, a ResendRequest is answered with one gap fill (`doc/fix_operations.md:2371-2378`).
- `NextExpectedMsgSeqNum` (789) opt-in on FIX 4.4 and FIXT.1.1 (`README.md:321-337`). Standby resume only by report, no fencing (`README.md:468-475`).
- Outbound veto `to_app_checked`, `send_tracked` outcomes `Sent/NotSent/Unknown` (`README.md:234-270`); per-session token bucket outbound throttle (`README.md:271-292`); inbound side is a count only (`README.md:439`).
- Opt-in inbound dictionary validation with policy Off/Log/Reject (`README.md:353-365`).
- Header ownership: tags 8, 9, 10, 34, 35, 43, 49, 50, 52, 56, 57, 122, 1128 are reserved; the application cannot set them (`ironfix-engine/src/outbound.rs:104`).
- Note on fauxchange: it states that IronFix `Session<S>` models the initiator only and therefore wrote its own acceptor FSM (fauxchange `src/gateway/fix/fsm.rs:1-12`); that was written against 0.4. At 0.5.1 that premise is false: the engine `Acceptor` exists, and the session typestate has the acceptor path too: `accept` (`ironfix-session/src/state.rs:167`), `on_logon_received` to `LogonReceived` (`:184`), `accept_logon` (`:226`), and `acceptor_resets` (`ironfix-session/src/logon.rs:194`).

## Codegen, dictionaries and schemas

- Inputs: QuickFIX XML (`Dictionary::from_quickfix_xml`, `ironfix-dictionary/src/loader.rs:452`) and FIX Orchestra 1.0 (`from_orchestra_xml`, base scenario only, with an `OrchestraReport` of what the model cannot hold) (`README.md:366-375`, `520-526`). Embedded XML is vendored verbatim from FIXTradingCommunity/orchestrations at `cd24169a` with SHA-256 checksums (`ironfix-dictionary/spec/orchestra/README.md`). Differences vs QuickFIX dictionaries: `doc/orchestra_differences.md`.
- Custom tags: possible by loading your own QuickFIX or Orchestra XML (tests use user-defined tag 5000, `ironfix-dictionary/src/orchestra.rs:2867`, `3207-3212`) or programmatically via `Dictionary::add_field` / `add_message` (`schema.rs:977-988`). Unknown MsgTypes become `MsgType::Custom` without allocation (`message.rs:166-173`).
- Generated output: tag constants, data structs per message, component and group; opt-in views with typed accessors (`rust_decimal::Decimal` for prices and quantities), per-field enums with `Other`, const group layouts, checked writers to a `Sink` (`README.md:392-419`). FIX 5.0 SP2 views (about 31 MB) are not compiled in CI (`ironfix-codegen-check/build.rs:45-46`). Views are generated from one dictionary; FIXT.1.1 + FIX 5.0 composition is not an input (`README.md:534-536`).
- Zero-copy repeating-group reader `MessageLayout` / `GroupSpec`, allocation free up to 512 entry-level members, opt-in; the engine does not call it (`README.md:376-391`).

## Transport, clock and performance

- Transport: TCP via Tokio (`TCP_NODELAY` set), or any `AsyncRead + AsyncWrite + Unpin + Send` stream through `Initiator::establish` / `Acceptor::serve_stream` / `AcceptorRegistry::serve_stream`, including `tokio::io::duplex` for socketless tests (`README.md:138-154`, `ironfix-engine/src/acceptor.rs:1110`). TLS over rustls behind `tls`, `Application::authorize_peer` sees the peer certificate chain; no `EngineBuilder` TLS knob (`README.md:155-166`, `488-494`). Runtime: Tokio only; no kernel bypass or busy polling; a non-Tokio poll driver exists only as an example initiator (`fix44_poll_client`) (`README.md:495-506`). FAST: primitives only, no template parser, no operator application, no UDP multicast, not wired into the engine (`README.md:537-541`). FIXP over SOFH: engine path minimal, in-memory only, one session per transport (`README.md:542-554`).
- Clock, monotonic part: the reactor reads `tokio::time::Instant::now()` for all session timers (`ironfix-engine/src/reactor.rs:371-381`), so a paused Tokio clock drives heartbeats, TestRequests, logon/logout/resend timeouts and the throttle deterministically; tests use `start_paused` / `time::pause` (41 hits in `ironfix-engine/tests/`, mostly `throttle_tests.rs`, `resend_hold_tests.rs`).
- Clock, wall part (not injectable): outbound `SendingTime` is stamped with `Timestamp::now()` (`ironfix-engine/src/wire.rs:970`), which reads `SystemTime::now()` (`ironfix-core/src/types.rs:350-352`); resend rebuild uses `Timestamp::now()` (`wire.rs:702`); inbound `SendingTime` is validated against `wire::wall_clock_millis()` (`wire.rs:159-161`, used at `reactor.rs:5768`, `initiator.rs:1340`, `acceptor.rs:1464`); TestReqID uses `SystemTime::now()` (`reactor.rs:3857`, `ironfix-session/src/heartbeat.rs:365`); `MessageStore::creation_time` returns `SystemTime` (`ironfix-store/src/traits.rs:430`). The only knob is `sending_time_tolerance = Duration::ZERO`, which disables inbound `SendingTime` validation (`ironfix-session/src/config.rs:724-739`). The sans-IO core takes `now: Instant` from its driver (`session_core.rs:205-212`), and the FIXP core derives wall time from a `ClockAnchor` without reading a clock (`ironfix-fixp/src/clock.rs:7-30`), but the engine anchors it with `Timestamp::now()` (`ironfix-engine/src/fixp/acceptor.rs:153-154`).
- Performance: no recorded baseline and no published figures; every latency or throughput number in `doc/` is a design target (`README.md:555-560`, `818-820`, `doc/architecture.md:3-13`). Criterion benches exist for tagvalue, fast, transport, sofh, store (`*/benches/`). Allocation counts (dhat, not timings): 0 blocks for 1024 pooled sends with no store (`README.md:316-320`, `ironfix-engine/tests/allocations.rs`); a 60-field message about 0.1 block more than a 12-field one (`README.md:48-50`). No TLS figure (`README.md:493-494`).

## Tests and gate state

- About 2612 `#[test]` / `#[tokio::test]` attributes workspace wide (engine 984, dictionary 288, session 277, fixp 194, store 171, codegen 136, core 127, tagvalue 107, fast 106, transport 78, sofh 54, derive 48, example 37, codegen-check 5). Kinds: unit, integration (`ironfix-engine/tests/*` covers resend, registry, throttle, TLS, FIXP conformance citing spec pages, appl version, validation, send outcomes), dhat allocation tests, compile tests of generated code and golden files, interop of the poll driver against the Tokio acceptor (`ironfix-example/tests/poll_driver_interop.rs`).
- Fuzzing: not found (no `fuzz/` directory, no cargo-fuzz, libfuzzer, proptest or quickcheck in any manifest; "fuzz" matches 0 files).
- TODOs: 0 `TODO`/`FIXME`/`todo!` in non-test code (the 5 hits are assertions that generated code contains none).
- `make test` runs the workspace plus engine with `--features tls` and `--features fixp` (`Makefile:82-85`); `make pre-push` = `fix fmt lint-fix test check-spanish readme doc` (`Makefile:231`); `make check` = `fmt-check lint test doc check-spanish` (`Makefile:212`); `make doc` fails on missing docs (`Makefile:237`).
- CI workflows (`.github/workflows/`): Build, Code Coverage (codecov), Docker (per version Dockerfiles in `Docker/`), Docs, Examples, Format Check, Lint (clippy, check-spanish, check-licences), SEMVER (cargo-semver-checks), Run Tests (+ `check-tls-deps`, `check-fixp-deps`).
- CI on main: all nine workflows `success` on `71c6566` (2026-10-22T09:40Z), and the previous push `93f468e` also green (`gh run list --branch main`).

## Dependencies on the other repos

- IronFix depends on IronSBE: `ironsbe-core = "0.7.1"` for FIXP only (`Cargo.toml:79`).
- fauxchange (`ab0eb51`): `ironfix-core = "0.4"`, `ironfix-tagvalue = "0.4"`, `ironfix-dictionary = "0.4"` (`Cargo.toml:335-337`), `ironfix-transport = "0.4"` (`Cargo.toml:358`). It uses only `MsgType`, `CompId`, `SeqNum`, `RawMessage`, `Decoder`/`Encoder`, `FixCodec` and `Version::Fix44` (`src/gateway/fix/mod.rs:19-21`, `acceptor.rs:68`, `codec.rs:13-14`) and hand-writes its typed FIX 4.4 dialect structs, its acceptor FSM (`src/gateway/fix/fsm.rs`, 4746 lines) and a PostgreSQL sequence store (`src/gateway/fix/pg_store.rs`). It dispatches D, F, G, q, H, 8, 9, r, j, V, W, X, Y and session messages; anything else is `UnsupportedMsgType` (`src/gateway/fix/mod.rs:252-316`). Options are encoded in `Symbol (55)` as `UNDERLYING-YYYYMMDD-STRIKE-STYLE` (`src/gateway/fix/error.rs:203`), not in `SecurityType`/`StrikePrice`/`PutOrCall`. Its manifest comments are stale versus 0.5.1: "`ironfix-derive` is `todo!()`" (`Cargo.toml:297`) and "IronFix ships NO TCP acceptor" (`Cargo.toml:342`).
- otc-rfq (the local checkout, HEAD `f0617a9`, not pinned): `ironfix-core`, `-tagvalue`, `-session`, `-engine` at `"0.1"` (`otc-rfq/Cargo.toml:180-183`), used in `src/infrastructure/venues/fix_*.rs`.
- No other local checkout declares an `ironfix` dependency.

## What Xynthex could reuse as is

1. `ironfix-engine` `AcceptorRegistry` + `SessionLookup` as the FIX listener for many external clients, each with its own `FileStore`, heartbeat, sequence state and resend (`README.md:121-137`, `201-233`).
2. `Application::from_app` as the translation seam into Xynthex venue commands; `from_admin` for Logon credential checks; `authorize_peer` for mTLS identity binding.
3. `Connection::acquire` / `send_tracked` for ExecutionReports, cancel rejects and market data, with `SendOutcome` reconciliation.
4. `serve_stream` over `tokio::io::duplex` to run FIX sessions inside the Xynthex test harness without sockets, on a paused Tokio clock.
5. Inbound validation against `Dictionary::fix44()` or `SessionDictionary(fixt11, fix50sp2)` under `ValidationPolicy::Reject` to protect the venue from malformed client input.
6. `CodeGenerator::generate_views` run in a Xynthex `build.rs` to get typed borrowed views for D/F/G/V/c/x and checked writers for 8/9/W/X/d/y, including the Instrument component fields (167, 200, 201, 202, 541, 231) and `NoLegs` (555).
7. `FrameObserver` to capture exact inbound and outbound bytes for audit and replay of a run.
8. Outbound throttle to model per-client venue rate limits on the response side.
9. `FixpAcceptor` / `FixpInitiator` behind `ironfix-engine --features fixp`: a working FIXP over SOFH acceptor on TCP (`ironfix-engine/src/fixp/acceptor.rs:37`, `serve(TcpListener)` at `:117`), with a `FixpApplication` seam of `on_negotiate` / `on_establish` / `on_established` / `on_message` (`ironfix-engine/src/fixp/application.rs:148-170`). This is the session edge for SBE fast order entry (iLink 3 style); IronSBE supplies only the message codecs. Limits (`README.md:542-554`): one session per transport, re-establishing on a new transport not driven by the engine, sent messages and sequence numbers in memory only, no FinishedSending, no multiplexing or datagram transports, SOFH big endian only.

## Gaps to expose Xynthex instruments and run behind a deterministic venue

1. Wall clock is hard wired: `SendingTime`, `OrigSendingTime` on resend, inbound `SendingTime` checks and TestReqID read `SystemTime` (see section 7). Only the monotonic timers follow the Tokio clock. For an external-client edge, wall `SendingTime` is arguably correct; simulated time would have to travel in application fields such as `TransactTime (60)` and `MDEntryTime`, which Xynthex sets itself. A paused Tokio clock is shared by the whole runtime, so the gateway runtime and the simulation clock must be kept separate.
2. No shipped deterministic or sans-IO acceptor driver: the sans-IO core exists but only an example initiator drives it (`README.md:495-506`).
3. No typed order entry path in the engine; Phase 2 and 3 of `doc/fix_operations.md:2409-2421` are unchecked. Generated views have no consumer and are not published as a crate.
4. Instrument model: IronFix carries whatever the dictionary allows. FIX 4.4 and Latest define `SecurityType` FUT and OPT, `MaturityMonthYear (200)`, `PutOrCall (201)`, `StrikePrice (202)`, `MaturityDate (541)`, `ContractMultiplier (231)`, `NoLegs (555)`. Perpetual: "perpetual" matches 0 times in `OrchestraFIX44.xml` and `OrchestraFIXLatest.xml`, so a Xynthex dialect convention is needed (for example FUT with no maturity plus `SecuritySubType (762)`, or a user-defined tag), and funding rate dissemination has no identified standard field.
5. Instrument definition workflow: `c/d`, `x/y`, `z` exist as variants and dictionary messages, but there is no request/response helper; `AA` is `Custom` (FIX 4.4 and Latest) and `BP`, `BT/BU` are `Custom` and only in FIX Latest.
6. Multileg: `AB/AC` are `Custom` (no named variant, `message.rs:392` is the last); the group reader can read `NoLegs` but nothing builds legs.
7. Market data: no subscription manager for V/W/X/Y; FAST has no template layer or multicast. FIXP order entry works over TCP (`FixpAcceptor::serve`), but its session state is in memory only, so a restarted venue cannot resume FIXP sessions (`README.md:542-554`).
8. Registry routing ignores `BeginString`, so serving FIX 4.4 and FIX 5.0 SP2 clients with the same CompIDs on one listener is not possible (`README.md:481-483`).
9. Inbound rate limiting is a count only (`README.md:439`).
10. No fuzz targets and no benchmark baseline in IronFix.
11. fauxchange is two minor versions behind (0.4 vs 0.5.1) and duplicates the session layer; Xynthex should not copy that split. Its reason for a hand-written acceptor FSM (initiator-only session typestate) no longer holds at 0.5.1 (see Session layer).

## Suggested upstream issues

1. **Injectable wall clock.** Motivation: deterministic replays and tests of SendingTime handling. Scope: a `WallClock` trait (default `SystemTime`) passed through `SessionConfig` or the builder, used by header stamping (`wire.rs:970`), resend rebuild (`wire.rs:702`), validation (`wire.rs:159`), TestReqID (`reactor.rs:3857`) and the FIXP `ClockAnchor`.
2. **Ship a sans-IO acceptor driver.** Motivation: drive sessions from a simulated scheduler without Tokio timers. Scope: promote `poll_driver` patterns to a supported acceptor driver over `SessionCore` with explicit `now` and wall time inputs.
3. **Named MsgType variants for derivatives venues.** Motivation: `AA`, `AB`, `AC`, `BP`, `BT`, `BU` are only `Custom`. Scope: extend the `define_msg_types!` table (`message.rs:273`) with the multi-character codes used by order entry, multileg and reference data.
4. **Publish generated typed message crates or a build helper.** Motivation: every consumer re-generates or hand-writes structs. Scope: feature-gated `fix44` / `fix50sp2` views crate, plus an adapter from `RawMessage` in `from_app` to a view.
5. **FIX 5.0 SP2 views in CI.** Scope: split or feature-gate the 31 MB output so it is compile-checked.
6. **Registry routing by BeginString / DefaultApplVerID.** Scope: extend the `AcceptorRegistry` key so mixed-version clients can share a listener.
7. **Fuzz targets.** Scope: cargo-fuzz targets for `Decoder`, `FixCodec`, `SofhCodec`, FIXP SBE codec, QuickFIX and Orchestra loaders, run in a scheduled workflow.
8. **Inbound rate limiting on the acceptor.** Scope: optional per-session inbound budget with Reject/BusinessMessageReject or Logout.
9. **Derivatives acceptor example.** Scope: an example venue answering `c`/`x` with FUT and OPT definitions (200/201/202/541/231), accepting `AB`, and documenting a perpetual convention.
10. **Market data subscription helper (optional).** Scope: bookkeeping for `V` subscribe/unsubscribe, `W`/`X` fan-out and `Y` rejects at the engine edge.
11. **Doc fixes.** Scope: `README.md:611-612` "Not published yet" for sofh/fixp; yank or deprecate the stale `ironfix` 0.1.1 facade on crates.io; record a first criterion baseline with named hardware.
