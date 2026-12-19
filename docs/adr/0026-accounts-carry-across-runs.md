# ADR 0026: accounts carry their balances and positions across runs

Status: accepted (user decision of 2026-12-16).

## Context

- The hosted venue runs back to back runs of 1,200 s simulated. Prices
  and the clock already continue from one run to the next (`carry.json`,
  `docs/deploy.md` "Continuity between runs"), but each account restarted
  every run from its opening balance plus its deposits, with no
  positions: a user lost what they held every 20 minutes.
- Instrument ids are renumbered at every run (listing order), so a
  position cannot be carried by id.
- Every run is verified by replay (`status.previous.verification`): what
  a run starts from must be in what the verifier replays, its manifest and
  its recorded inputs.
- Runs contain their expiries (ADR 0025): a run lists every expiry
  after its start, so a dated instrument is missing from the next run
  only once its expiry has passed. The option chain, though, is
  recentred on the carried index at each run, so the strike of a held
  option can be missing from the next run's chain while its expiry is
  still listed.

## Decision

1. **What is carried.** At a run's end `serve` writes
   `<runs_dir>/account_carry.json` (after the commit, beside
   `carry.json`): per external account of the ledger (static, kept or
   opened during the run) its cash and XYZ balances, the kept balance of
   `accounts.json` at that moment, and each open position by instrument
   symbol with its lots, its basis and the terms a settlement needs
   (kind, lot, contract size, strike and right); and the run's last index.
2. **When.** Only a run that continues (`"continue": true`, so with a
   usable `carry.json`) applies it, after the kept accounts are declared
   (`restore_account_carry`). Accounts continue with their run: a run
   that does not continue starts them as configured.
3. **Balances.** Each declared external account in the carry is declared
   with the carried cash and XYZ, plus what its kept balance gained since
   the carry was taken (a deposit the run did not apply), held within
   `0..=MAX_EXTERNAL_ENDOWMENT`. A negative cash balance (a loss beyond the
   collateral) is not carried as a debt: the next run starts it at zero.
   The balances are the run's endowments, so they are in the manifest's
   initial config as before.
4. **Positions.** A position whose symbol the run lists at its start is
   declared in `RFullConfig::carried` and recorded in the manifest's carry
   block (schema id 12, after the trigger block, only when not empty, so
   every other manifest keeps its bytes; it enters the scenario hash and
   the run id). The grid listing of `t_0` lists the strike of each
   carried option whose expiry it lists, call and put, in that expiry's
   chain, ascending with the strikes of the chain centred anew, even when
   the chain leaves it out (a far strike, or one off the new spacing);
   the chain's lattice (spacing and bounds) is the centred chain's alone,
   and a later strike refresh that reaches the strike does not list it
   again. So the position keeps its instrument until it expires (and
   settles inside the run, ADR 0025) or its holder closes it. The listing
   depends only on the carried symbols, which are in the manifest, so the
   verifier lists the same instruments with the same ids. The venue sets
   each position after the instruments are listed, by symbol: one `LedgerInput::Carry` (lots and
   basis on a flat position of a listed, unsettled instrument; no cash
   moves) and one `VenueOutput::Carried` each. The basis keeps the entry
   price and the unrealised PnL; the counters (`realised`, `fees`,
   `funding`) start at zero and count the new run ("realised this run").
   The CCP holds the opposite side, as it absorbs a settlement: the agents
   of the new run start flat. The hub follows the output like a fill
   (positions, report store, account snapshot, WS position update), so
   REST, WS and the account views show the positions from the run's
   start, and the market data's open interest counts a carried long; FIX
   and SBE render nothing for it. Margin is recomputed from the
   carried positions at the new marks by the ordinary collateral views.
5. **Expired between runs.** A carried position whose symbol the new run
   does not list (its expiry passed between the runs: a run lists every
   later expiry, and with it every carried strike) is never dropped: it is settled before the run, into the
   carried cash, at the previous run's last index, with the ledger's
   formulas (ECON 9): a future, or the perpetual, its value at that price
   less its basis; an option its exercise cash, strictly in the money. A
   spot position needs nothing: its XYZ is in the carried XYZ balance.
   `serve` logs each such settlement, and the run tells it at `t_0`
   (`RFullConfig::carry_settled`, in the manifest's carry block, version
   2; version 1 when there is none, so earlier manifests keep their
   bytes): the account's `settled` rows (REST `GET /api/v1/account`, the
   WS account view) list it with its lots, the price and the cash,
   marked `atRunStart` with its symbol. It moves no cash in the run: the
   cash is in the carried balance. The verifier replays it.
6. **Not carried.** Resting orders and triggers end with their run (the
   run's end cancels them by ending it). Fills, reports, `seq` and
   `acctSeq` start afresh in each run: each run's are in its own run
   files, and `seq` numbers the run's inputs, so a carried `seq` would
   make a run's numbering depend on another run.
7. **Failure.** A continued run that fails has both `carry.json` and
   `account_carry.json` moved aside by the entrypoint, so the next run
   starts fresh rather than failing on them again.

## Consequences

- A user keeps balance and positions from run to run; the run change
  notice and the login text say so.
- A run's starting positions are part of its configuration: the
  verifier rebuilds them from the manifest, and two runs that differ only
  in what they carried have different run ids.
- The CCP's side of a carried position is not an account: the published
  open interest (the sum of long positions) counts the carried longs, and
  the positions of the run's accounts no longer sum to zero per
  instrument.
- A run that carries a far option strike lists one more strike (a call
  and a put) in that chain than a run that carries none.
- A forgiven debt and a settlement at the last index instead of a
  settlement TWAP are approximations, documented in
  `docs/user/web-accounts.md`; the second is rare, since a run contains
  its expiries and lists every carried strike: only an instrument whose
  expiry passed between two runs settles that way.

## Addendum: fills history (2026-12-17)

Item 6 left an account's fills in its run's files only: once a run
ended, a user could not audit the cash it moved over the API (QA 48
needed a tape decode to explain a 162.76 USDC change).

1. **Where fills are retained.** In the persistent history store
   (`docs/design/history-store.md` section 3.5), beside the market
   rows: per external account and run, each fill and auto-deleveraging
   close (keyed by account, run id and `execId`, with symbol, side,
   liquidity, price, qty, fee, realised PnL, simulated time, and the
   report as `GET /api/v1/fills` served it), each funding payment and
   settlement, and the runs themselves (start and end, wall clock and
   simulated, and status). The report stores, `seq` and `acctSeq` still
   start afresh in each run, as item 6 says; the store keeps each run's
   `acctSeq`s, so `GET /api/v1/fills?runId=` pages an earlier run as that
   run served it, and `GET /api/v1/runs` lists the runs. The run's end
   also writes each account's last store position (QA 50), the `latest`
   of that run's pages, a report that is not a fill included.
2. **Outside the core.** The edge's hub derives the rows from the
   committed outputs after its report stores took them and hands them
   to the history writer's bounded channel (a full channel drops and
   counts them). Nothing reaches an ingress item, a record, a manifest
   or a hash: runs replay as before and the goldens do not move. The
   rows are not rebuilt from the tapes (`xynthex history rebuild`):
   the report is the edge's routing, which the tapes do not hold; the
   run files keep every fill as an output.
3. **Retention.** The newest 100,000 fill rows and 100,000 cash rows per
   account across runs by default (`history.retention.account_rows`);
   a page cut by it says from where (`oldest`).
4. **Previous run totals.** `account_carry.json` records, per account,
   the ended run's realised PnL, fees and funding (the ledger's
   counters summed over every position of the run); the next run serves
   them as `previousRun` of `GET /api/v1/account`. The field is optional
   in the file's version 1 (an older carry reads without it, an older
   build ignores it) and display only: `restore` never reads it, so the
   manifest's carry block and the run id are unchanged.

