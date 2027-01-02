# Changelog

All notable changes to this project are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
the project uses [Semantic Versioning](https://semver.org/).

0.1.0 is a lab release: there is no API stability promise before 1.0.

## [Unreleased]

### Changed

- Upgraded `risk-rs` to 0.8.1, which changes only its own tests.

## [1.2.130] - 2027-01-02

### Fixed

- Cancel all cancels every order placed from another session or over REST. Over 250 of them, those past the gateway's
  limit stayed open under "300 of 300 cancels sent"; they now go in turns, under the limit. Its note counts the orders
  cancelled and those still open, and says when it stopped because the order session closed or the run ended (N270).
- In Safari, an order cancelled among hundreds could stay in the open orders: the page lost part of its report (N270).

## [1.2.129] - 2027-01-02

### Changed

- Upgraded `risk-rs` to 0.8.0. The order rate windows and the reduce-only rule the venue takes from it are the same code
  as in 0.6.0, so nothing changes in how it admits orders.

## [1.2.128] - 2027-01-02

### Security

- A momentum trader added with "Apply now" no longer moves the index with what it trades, as those of the
  start of the run already did not. Until the next run its orders moved it, and with four large ones added that way an
  account that pushed the perpetual and closed against them won 4,172 to 11,264 USDC (QA P78).

## [1.2.127] - 2027-01-02

### Changed

- How much an order moves the index also follows the options the market makers of the run show. With the actors of the
  build it is the same. An option traded with a market maker now moves the index by its delta, and what a momentum
  trader of the run trades no longer moves it (ADR 0017, section 2.3).

### Security

- Gathering options and then moving the index loses in every case tried, and so does moving it for the momentum traders
  to follow. With a large options maker added to the actors of the build the first won up to 29,500 USDC, with two up to
  95,300, and with four large momentum traders the second won up to 14,900. A build before this one refuses the runs of
  this one; a run recorded before replays as it ran (QA P77).

## [1.2.126] - 2027-01-02

### Added

- Market makers have a "Weight of the fair price": how far from the mark of their book and toward the index with its
  carry they quote. 0, the mark, is what every saved maker has. A run with one above 0 writes version 25 of the
  manifest (ADR 0035).
- Market makers have "Lots past the limit": what they still take once they are at their inventory limit, with their
  quotes where the limit put them. 0, which is what every saved maker has, stops at the limit. A run with one above 0
  writes version 25 of the manifest (ADR 0035). Both together hold one whole side at least, and a refusal says so.
- The warning of a low inventory of the market makers of a future counts the lots past the limit.

### Changed

- The actors of the build are others, so that its makers and arbitrageurs all trade (ADR 0035): the makers
  of a book quote within 0.6 basis points of each other and differ in size, depth, limit and lean; six traders send
  large orders to one book at a time; seven arbitrageurs of the perpetual basis and of cash and carry, with a taker fee of 0.25 basis points, close what
  those orders open. In 1,200 s with seeds 11, 23, 5 and 42 every linear maker has at least 75 fills, where 60 of 124
  had fewer than 20, and the arbitrageurs together end positive in the four, and in 15 of 16 others. In the twenty runs
  each of them trades, the last one 20 minutes after the start. The median spread of a future goes from 2.1 to about
  1.4 basis points. In exchange, a large order takes a book further from its mark, and a run writes 5 to 10 %
  more. The arbitrageurs of parity and of calendars are gone: the first found nothing while a mark is inside its quotes,
  and the second lost in every form tried. The estimate of orders a second is 2,752. The venue has 1 to 5 % more inputs
  a second than before on average, and a quarter less in the worst bursts after a mark.
- The makers of each future take 1,021,000 lots before they stop, where those of 1.2.120 took 552,000, so that an
  account that empties a book to liquidate others at a price of its own loses: with 2 and 8.1 M USDC of others'
  positions at the edge of their margin, 42,000 to 87,000 USDC in twelve runs (ADR 0035).
- The mark of a future follows the middle of its book with a half life of 5 s, and not of 60 s, in the `seconds` and
  `short` presets (ADR 0035 section 6). The makers of those books now move them by several basis points after a large
  order, and with the minute the mark was outside the best bid and ask for up to 84 % of a run; it is now there for 6 to
  18 %, and for up to 21 % with other seeds. So that an account that empties a book does not take the mark with it, the
  mark goes no further than 0.5 % of the index from the index with its carry, where it was 5 %, and no faster than one
  basis point a second. The perpetual, its funding and every other preset keep 60 s, and so does a deployment whose
  saved actors have no market maker of the futures with a weight of the fair price. Recorded in version 25 of the
  manifest; earlier runs replay as they ran.
- A deployment with saved actors keeps them and every value of them until "Factory settings". The fee of its
  arbitrageurs, the size from which an order on spot excites the volume (5,000 lots, from 450) and the end of the parity
  arbitrageur that no roster shows, which never traded, apply to it too.
- With the factory roster 1,000 XYZ move the index by about 8 bp, where they moved it by 10: its books are deeper
  (ADR 0017, section 2.2).
- "Apply now" says better why a market maker that would make the books too deep waits for the next run.

### Fixed

- Order history and the ticket say in words why an order was cancelled or rejected ("cancelled · the book refused its
  Modify"), where they showed the internal name ("cancelled · replaceRejected"). The name is in the title.
- A tab opened before a deploy whose price or depth chart is gone says so in its place, with a Reload button, and the
  rest of the screen goes on. It reloaded by itself, which cleared the ticket and closed the order session.
- The option chain's header puts what does not fit (Settlement at 1280 px, Time to expiry at 768 px) behind a "+n"
  button, as the instrument's header does. They were cut with no way to read them.
- A market maker of several books that holds lots of an option left its mark outside its quotes for seconds, when the
  mark had moved by less than half of its half spread (N251). It now requotes the series when its mark is outside its
  resting quotes, unless the requote would leave it outside too. At the limit of a series it no longer moves its other
  side at every mark. It applies to saved actors too. A run with one writes version 25 of the manifest; one of
  version 21 or 22 replays as it ran.

## [1.2.125] - 2027-01-02

### Changed

- How much an order moves the index follows the depth of the market makers of the run, and is at most what it was. With
  the factory roster 1,000 XYZ move it by about 10 bp, where they moved it by 30. Only trades with a market maker of the
  run count (ADR 0017, section 2.2).
- "Apply now" leaves for the next run a market maker that would make the books too deep for the price impact the run
  started with, and says so.

### Security

- Nobody wins any more by moving the index with its own orders and closing at the moved price. Buying and selling back
  9,000 XYZ of the perpetual within seconds won over 200,000 USDC, in the factory market and more so with deeper books:
  the makers gave the same depth again and again at the price of the last second. They now quote around where the flow
  takes the index before the next marks come, in every book. Two accounts of one owner that trade with each other do not
  move it either. A build before this one refuses the runs of this one; a run recorded before replays as it ran (QA P75,
  P76).

## [1.2.124] - 2027-01-02

### Added

- The web app says when auto-deleveraging (ADL) closes a position of yours, on every screen and until you dismiss it: the
  position, how much was closed and at what price, that your orders on that instrument were cancelled, and that a hedge
  may have lost one side. Closes of the same position are added up, and with more than five positions "Show all" opens
  the rest. It was only a line in Account events.

### Changed

- In the live market an account with positions stays at most 30 s below zero. Then auto-deleveraging closes them at the
  mark and the insurance fund pays what is missing. Before, an account whose positions no book closed stayed below zero
  for minutes with nothing paid. A return above zero for less than 30 s does not start the count again (ADR 0014,
  section 5.1; QA P71).
- When the insurance fund does not cover every account below zero together, they are closed at once and share it in
  proportion to what each is missing, where the first in account order took it all (QA P71).
- A run of the live market writes version 26 of the manifest's fundamental block, and a checkpoint with an account below
  zero is schema 4. A build before this one refuses both. A run recorded before replays without the bound.

### Fixed

- The audit log of the admin panel says of "Apply now" what changed in the run, where it said what changed from the
  saved actors. What such a change only saves is said once and apart, with "next run"; the CSV has it as "configured for
  the next run".

## [1.2.123] - 2027-01-01

### Fixed

- A WebSocket connection subscribed to the account with no order session gets `adlClose` and `liquidationStatus`, as
  the gateway design says: it saw its position change with no reason. One with both hears each once.
- In Actors, Accounts and the audit log of the admin panel, closing or saving a detail opened while another was open
  leaves the focus on its own row, where it went to the row of the first one.
- The message of a save that changes a market maker of the futures warns too when their inventory limits add up to too
  little, and screen readers hear it and the warning of the form. A limit that is not valid shows no warning.

## [1.2.122] - 2027-01-01

### Added

- The admin panel warns, in Actors and in the form of a market maker, when the inventory limits of the active market
  makers of a future add up to less than 250,000 lots, in this run or in the next one.

### Fixed

- After "Best ask" or "Best bid" by keyboard, the order book stays at the best price as better ones come. The focus stays
  on the button until an arrow, Home, End or Tab takes it on, so a screen reader does not read every change.
- Closing a dialog of the admin panel gives the focus back to its button in Safari too, where it fell to the page.
- No new administrator can be called "unknown" or "deployment", the names the audit log gives the system.
- Enter or Space on a level of the order book picks the price it was pressed on, once, or none if that level went before
  Space was let go.
- A liquidation sells the XYZ of an account that holds more than 1,000 of it. It asked for the whole holding in one order
  when the bids did not cover what was missing, the order was over the instrument's maximum and was refused at every
  pass, and the account lost its positions with its XYZ unsold (QA P72).
- A liquidation closes a position when the book offers more of it than the instrument's maximum order. It sent one order
  for it all, which was refused, so a second account with one large order near the mark could keep the first from being
  liquidated. A forced order over the maximum now goes in several, at most ten a pass for each position (QA P73).

## [1.2.121] - 2027-01-01

### Changed

- A run of the live market writes version 24 of the manifest's fundamental block (inside version 23 when it has reserve
  accounts): the block it had, then the slippage cap of options. A build before this one refuses such a run. A run
  recorded before replays with the caps it was recorded with.

### Fixed

- After End, the order book stays at its end as the book gets shorter and longer, where it went back towards the best
  price and the level with the focus left the view. The focus goes back to its level once it is there again.
- The keyboard focus stays on "Best ask", "Best bid" and the Size and Total heads of the order book as its levels change.

### Security

- A liquidation in the live market no longer sells a future, the perpetual or XYZ more than 1 % from its mark, where it
  accepted 5 %. An account could empty a future's book for a few seconds and, with a second account, buy the liquidations
  of others almost 5 % below the mark. Options keep 5 %, through a cap of their own (`liq.option_max_slippage`): after a
  fall their offers rest further than 1 % from the mark. With more than about 12 M USDC of others' positions at the edge
  of their margin at once the attack can still pay, about a tenth as much (ADR 0014, section 4.2; QA P70).

## [1.2.120] - 2027-01-01

### Fixed

- A click on a level of the order book takes the price there was as it was pressed, where a row that changed before the
  release lost the click, or gave a finger another price.
- A scrolled side of the order book is held by price: the first level shown keeps its place as levels come and go nearer
  the best, where the rows moved under the pointer.
- The level of the order book with the keyboard focus stays in view as the price moves, also after Home and End.
- The wheel scrolls the order book as far as it turns with the keyboard focus on a level: the focus pulled it back each
  time it passed to another level.

## [1.2.119] - 2027-01-01

### Added

- The order book scrolls through every level of the feed, not 20 a side: the spread row stays in place, and "Best ask"
  and "Best bid" go back to the top of the book.

### Changed

- A market maker takes up to 250 levels a side: one of one book had 128 and one of several books 20. The total of 7,300
  orders a second, the 5 % price band and the inventory limit stay, and a ladder that breaks one of them is refused with
  the cause and what to lower (ADR 0034, section 9).
- The arbitrageurs of one fixed latency share one copy of the books, and one that would find what another just found at
  the same instant does not look again. No result of a run changes.

## [1.2.118] - 2027-01-01

### Changed

- The simulated clock falls behind less after each mark with many makers: an order is admitted from what its account's
  other orders add up to, updated at each change, where they were all read again. The marks of a call and a put share
  their calculation. No result of a run changes.
- Each arbitrageur brings its books up to date when it looks at them, where every message of its feed was an event, and
  those with the same strikes and terms work them out once. A run with many of them falls behind less, and gives the
  same result.

## [1.2.117] - 2027-01-01

### Changed

- The simulated clock falls behind less after each mark: the arbitrageur keeps the best prices of its books and looks
  again only at the strikes whose prices changed, where it read every book again at each message. No result of a run
  changes.

## [1.2.116] - 2027-01-01

### Added

- Admin panel: a change of the actors can be applied to the run under way, beside saving it for the next one (ADR 0033,
  sections 4 and 5): configure, add, activate, deactivate and remove. An actor that stops cancels its orders and closes
  its position in the market in parts: how long it takes depends on its size and on the orders in the books. The panel
  shows what is left, and "Close now" closes it with market orders. The orders that close positions stay within what
  the running actors leave of the 7,300 orders a second, and never have less than 100, and the actors that close in the
  same book share what it shows, and use it again as soon as it fills. What this run cannot take
  waits for the next one, and the panel says why.
- `PUT /api/v1/admin/roster` takes `now`, the ids to change in the run under way, and `POST
  /api/v1/admin/roster/close` closes the rest of an actor. `/auth/admin/roster` and `/auth/admin/roster/close` are
  theirs in the panel's service, and the audit log has both, with the values and what waits.
- A run that took a change has `changes.json` in its folder. It is verified by replay as any other, and the registry
  refuses it.
- Admin panel: an actor that is on and has not traded in the run says "No trades yet" in the table, and why in its
  detail: how far its nearest quote is from the mid price beside the best one, what the best package leaves an
  arbitrageur after fees and what it trades above, or what it waits for to send an order.
- `GET /api/v1/admin/state` has the `requotes` and the `trades` of each account, `quote` and `edge` of one that has not
  traded, and `off`, the accounts of the actors stopped in the run.

### Changed

- Admin panel: the columns of Actors go by family. Market makers have Live orders, Requotes and Trades: a market maker
  moves the orders it has, so its new orders alone said little. Retail, Arbitrageurs and Other takers have Orders and
  Trades, without Live orders, which was 0 for every one whose orders end at once. The details and Accounts say the same.
- The overview counts apart the actors that were stopped in the run.
- A run of the hosted market declares 71 reserve accounts, empty, for the actors added to it, and writes version 23 of
  the manifest. They add about 12 MB to the folder of a run of 20 minutes. Earlier runs replay as they ran.

### Fixed

- Admin panel: with an actor's detail open at 1440 px, the table of Actors went under it when an actor was removed from
  the next run on: its Volume was hidden. The status has its label and "Keep it" on a second line (N242).
- Admin panel: a change that another administrator makes shows in Actors within about five seconds, without losing what
  is typed. What is typed over the actors of before is still not saved until they are seen (N247).
- Admin panel: in the form of an arbitrageur, a long label went over the one beside it. It takes two lines (N249).
- Admin panel: the Remove dialog said of an actor that was stopped in this run that it had not started (N250).

## [1.2.115] - 2027-01-01

### Added

- The actors of the build have a second market maker on the options, `mm-options-2`, hedged in the nearest future: the
  spread of an option goes from 4.0 % of its mark to 0.8 % (median of a run). The arbitrageurs of put call parity still
  find nothing to trade: with the mark inside every quote there is no gain in it. A deployment with saved actors keeps
  them until "Factory settings", and that dialog lists what would change.

### Changed

- A market maker of several books requotes a series of options when its own mark moved by half of its half spread, not
  only when the index moved or its time passed, so the mark stays inside its quotes (N240). A run with one writes version
  22 of the manifest; one of version 21 replays as it ran.
- The estimate of the orders a second counts those requotes: 4,187 for the actors of the build, of 7,300.
- Admin panel: a new market maker on the options starts with a skew no larger than its half spread; the hint of "Skew at
  the limits" is shorter, and "Requote move" has one.

### Fixed

- Admin panel: the name of "Keep it" for assistive tools starts with its text (N241).

## [1.2.114] - 2027-01-01

### Added

- Market makers of several books: one actor quotes any of spot, the futures, the perpetual and the options from one
  inventory, leans every book by its net delta and hedges it in the book chosen. In the admin panel, "Options" and
  "Several books" in the list of books of a new market maker. The actors of the build have none (ADR 0034).
- Admin panel: "Needs attention" says when the history stops being recorded,
  when it lost market data or account records, and when the runs do not follow
  one another; Run control shows its state (N232).
- Admin panel: a warning, with the reason, while the previous run cannot be
  verified.

### Changed

- A run with a market maker of several books writes version 21 of the manifest. Every other run writes what it wrote.
- The half spread of a market maker on the options is of one maker only too.
- Admin panel: "Net delta, XYZ" in the place of "Net position", in the table and in the detail of every account: each
  option counts by its delta. A market maker that hedges shows its delta limit and its hedges beside it (N234).
- Admin panel: the settings "Skew" and "Refill" of a market maker say what they do.
- All the active actors together may send about 7,300 orders a second at most, by an estimate that the roster answer
  carries. The panel says it before it saves. A stored roster over it leaves the run with the actors of the build and a
  notice (P55).
- Admin panel: "Liquidated in this run" has those still under way first.
- The client forgets the oldest reports it saw in batches, so an account with
  thousands of holes in its history stays fast.

### Fixed

- Admin panel: while no run can use the saved actors, Actors says so, why and
  the way out, with the orders a second left to cut, and announces no change
  for the next run. "Needs attention" has it too, from `rosterProblem` in the
  admin state. It ends when good ones are saved, not a run later (N236). An
  actor at fault is named as saved and as in this run, with a link to it (N237),
  and why, also when all together send too many orders (N239),
  and a file that does not read is said in a sentence of its own (N238).

## [1.2.113] - 2026-12-31

### Added

- Admin panel: a tab "At risk" in Accounts, with the accounts in default and
  then the reduce only ones, the actors' too. The two figures of the overview
  lead to it, and the tab is in the address (N230).

### Fixed

- Admin panel, on a desktop: the menu, with the run and "Stop run…", stays on
  screen while a long page scrolls, and so does the strip on top. What has the
  focus is never under them, a table's head or the bar of the selection (N229).
- Admin panel: a link to another section takes the focus to what it opens, and
  the browser's Back returns it to the link (N231).
- Admin panel: "Select every actor shown" is in sight on a phone too; it took
  the focus while hidden.

## [1.2.112] - 2026-12-31

### Fixed

- Admin panel: the browser asks before a page with unsaved changes of the
  actors is closed or reloaded (QA N226). They also outlive a session that
  ends, in the page's memory only and for the administrator who typed them;
  if the actors changed meanwhile, saving says so first (QA N227). A new actor
  that is not added yet is kept too.
- Audit log: the detail of an entry closes when the filter or the period
  changes (QA N228).
- The accounts an operator sees: a deposit or a withdrawal no longer changes
  what the account won or lost in the run. It leaves the change at the index
  of its moment, and what the index does later to the XYZ deposited is no
  result of trading (QA P62, P63).

## [1.2.111] - 2026-12-31

### Fixed

- The audit log keeps every change of the actors, however many, and says each
  with the name and the units of its field, the actor once. A row says the
  first few and opens the whole list; the CSV has a row for each change, with
  six new columns at the end. Entries of before stay as they were written (QA
  N224, N225).

## [1.2.110] - 2026-12-31

### Changed

- The audit log says what changed, with the old and the new value of each parameter of an actor, and why a change was
  refused. A change is one line with its result, or "Requested, no answer". The CSV has the time in UTC too. The sign in
  of a disabled administrator names them; an unknown username is still not kept (N206, N215).
- Accounts lists each leg of an account in hedge mode, a pair that offsets too, with its entry price and uPnL; the
  detail has the live orders (N217, N220).
- Admin panel: the detail of an actor has every setting it acts on; Retail and Limit orders say that their rate is an
  average (P58, P59).
- The least edge of an arbitrageur says that it is per package, in the form and in the detail: it is not per XYZ.

### Fixed

- A liquidation that lasts less than a reading stays for the run: in the Overview, on the account's row and in its
  detail, with when it began and how it ended. "Liquidations, run" counts each once, not each pass (P61).
- The roster refuses a relation arbitrageur whose package one of its relations can never trade ("Perp basis" needs whole
  XYZ). A roster stored before stays in use, with a warning in the log of `serve` (P56).
- The panel says that the next run waits for a verification, and for which run; the speed and the stop then answer 409
  with that reason instead of 502 (P57).
- Without a run every section says the same, and since when the exchange has not answered (N223).
- Admin panel texts: an empty tab of Accounts, the removal of an actor that has not started, the lot of an option, the
  form of an actor that is off, and the counts of Factory settings, now those of the tabs (N216, N218, N219, N221, N222).

## [1.2.109] - 2026-12-31

### Fixed

- A run in which an account brings a position from the run before keeps its roster: before, no change of the actors
  could be saved in it, and with a stored roster the panel could not read it (N205).
- Admin panel: a removed actor can be kept before the run ends; the actions of the selection stay in view; a new actor
  says "Pending"; the same names of types in the table and in the form; a taken half spread says who has it and which
  one is free; Accounts shows the trading PnL of Actors beside the equity change; a figure shown as zero has no colour.
- The market makers that every run has are named as the others: `mm-fut-1.f2` for the one of the second future.
- Admin panel: a market maker that is off can keep a half spread that an active one has; "Changing to" does not come
  back when the speed returns to the one before; scrolling counts as using the page.
- Admin panel: what is typed of an actor and not saved is kept while another actor or another section is open, and its
  row says so. The detail opens over the page under 1440 px instead of under the table's head. The tables fit a window
  of 1024 px, and a long name goes on in the next line.
- The red outline button keeps its text readable (4.5:1) under the pointer and while pressed, whatever is behind it.
- The stored roster refuses an arbitrageur that looks more often than every
  millisecond, and a relation arbitrageur whose edge is negative or over
  1,000,000 USDC: with a look at every delivery, four of them slowed the run
  below real time (P52, P53).
- `PUT /auth/admin/roster` and `PUT /api/v1/admin/roster` answer 400 to a
  body without `actors`; before, it went back to the factory actors. An
  explicit `null` still does (P54).
- `serve` says why it does not use a damaged `speed.json`, and the roster
  names the market maker that already has a half spread, the one every run
  has included.

## [1.2.108] - 2026-12-31

### Added

- `POST /auth/admin/session/active`: the admin panel says that somebody uses it, once a minute at most.

### Changed

- Admin panel, Actors: "Add actor" starts on the book on screen, and the form says that options have one market maker,
  which every run has.
- `POST /auth/admin/run/stop` names the run to stop; another one under way is left alone (409).
- Admin panel: an alert opens the actor or the account it is about; adding an actor shows it; between two runs Accounts
  keeps the last figures and says so.

### Fixed

- Admin panel: "Stop run" could stop the run after the one it asked about; reading the overview, the actors or the
  accounts did not count as activity, so the session ended after 30 minutes of use; what was typed in an actor's form
  was lost when the run changed or another administrator had saved first.
- Admin panel, keyboard and screen readers: Escape in a dialog keeps the form under it; Tab stays in a detail that
  covers the page; the focus goes to the wrong field, to the notice after a change and to the first new account; the
  time left is not read out every two seconds; the menu closes when the window widens.
- Admin panel: the speed buttons fit in 375 px, and the badges of a chosen row keep their contrast.
- Admin panel: a decimal comma in an actor's parameter was dropped, so "0,7" was saved as 7. It is refused now.
- Admin panel: a new market maker starts with a half spread nobody has, and what the service refuses of two parameters
  together is said at its field; "How many" no longer counts after the type changes; a typed name stays when the book
  changes; a long entry of the audit log wraps; "Changing to" ends when the speed is another; positions that stop
  loading say so; every badge keeps its contrast on any surface.

## [1.2.107] - 2026-12-31

### Added

- Admin panel (ADR 0033, third part): the actors of the next runs. An administrator adds, configures, duplicates,
  activates, deactivates and removes market makers, arbitrageurs, retail traders and other takers; the next run starts
  with them, and so do later ones, also after a deploy. "Factory settings" goes back to the actors of the build. The
  audit log names what changed.
- `GET` and `PUT /api/v1/admin/roster`, for the operator token only, over `<runs_dir>/roster.json`. A roster that does
  not read or does not validate starts the factory one, and the panel says so; the entrypoint sets one aside after two
  failed runs in a row. Without a stored roster a run is the one of the build before.

### Changed

- The speed an administrator sets stays for later runs.

## [1.2.106] - 2026-12-31

### Added

- Admin panel (ADR 0033, second part): Overview, Actors, Accounts and Run control, read every two seconds. They show the
  run, what needs attention, the books, every actor with its parameters, position and PnL, and the accounts with their
  equity, sessions and positions (an email keeps its first letter and its domain).
- Admin panel: the speed of the run (0.50×, 1.00×, 2.00× or 4.00×, until the run ends) and stopping it. The audit log
  records each change before it is sent and again with its result.
- `GET /api/v1/admin/state` and `GET /api/v1/admin/accounts/{id}`, for the operator token only: what the run writes
  aside once a simulated second. No record and no hash of a run depends on it.

## [1.2.105] - 2026-12-31

### Fixed

- Admin panel, with the keyboard: Tab stays in the open menu and Escape closes it from anywhere (QA N170); the focus no
  longer gets lost after an action on an administrator, older audit entries or a section chosen in the menu (QA N171).
- Admin panel: older audit entries that fail to load leave the ones on screen, with the notice beside the button (QA
  N172), and the browser tab names the section (QA N173).
- `/auth/admin/*` answers 401 without a session before it reads the body: a malformed one got a 400 that named the
  field types.

## [1.2.104] - 2026-12-31

### Added

- An admin panel at `/admin`, first part (ADR 0033): administrators with a username and a password, apart from the
  trading accounts, who add, disable and reset each other, and an audit log that only grows, with CSV export. The first
  one comes from the Docker secret `xynthex_admin_bootstrap_v1`, which must exist before the deploy: `docs/deploy.md`
  says how to create it.

### Removed

- The "Admin Bots" tab of the account window, `/auth/admin/config`, `/internal/admin-config` and
  `XYNTHEX_ADMIN_EMAILS`: nothing read the counts they saved. `isAdmin` stays in `GET /auth/me`, always `false`.

### Documentation

- The OpenAPI document and `docs/user/web-accounts.md` say that on the direct port 8444 the 502 between runs has a plain
  text body, not the JSON of port 443 (QA P51).

## [1.2.103] - 2026-12-30

### Fixed

- FIX and SBE: a connection opened just as a run's ports closed could stay open and silent behind the public venue's TLS
  proxy, until its client's own time limit. The server now closes a connection that has sent nothing yet with a reset,
  which the proxy passes on (QA P50).

### Documentation

- The OpenAPI document declares, for every route, the 502 and 504 the public venue answers while the server is not up,
  as for a few seconds at every run change: `{"error":"gateway unavailable"}`, with `error` and not `reason`.
  `docs/user/web-accounts.md` says what to do with it (QA N169).
- `docs/user/web-accounts.md` and `gateway.md` 13.7 tell FIX and SBE clients to put a time limit on the logon (QA P50).

## [1.2.102] - 2026-12-30

### Fixed

- Start of a run: in its first seconds, before the feed's first release, an instrument that exists was refused
  `UnknownInstrument`. A WebSocket or SBE subscribe that names instruments now waits for that release and is answered
  then; REST answers 503 `IngressFull:hub` and FIX refuses `IngressFull`, so the client asks again (QA P49).

### Documentation

- `docs/deploy.md` gives the parameters the presets, production's included, use for the marks and the funding premium:
  a 60 s half life and an impact quantity of 1 lot, not the defaults of `economics.md` (QA P48).

## [1.2.101] - 2026-12-30

### Fixed

- SBE order entry: a session another logon of its account takes over is now terminated with the reason
  `SessionTakenOver`, after its `SessionClosed`. It stayed connected, and nothing told the close from its own logout
  (QA P47).

### Documentation

- A message sent while a session is being taken over may get no answer; a recovery says whether it was taken.

## [1.2.100] - 2026-12-30

### Fixed

- FIX: a session another logon of its account takes over (the web app's "Take over session") is now logged out, with
  `Text` `SessionTakenOver`. It stayed connected, had every order refused `IngressFull` and kept its CompID busy. A
  message sent while its session closes is refused `SessionNotOpen` (QA P44).
- WebSocket: `closeSession` with no session open is answered `NotLoggedOn`; it had no answer (QA P45).
- WebSocket: the `orderRejected` of a trigger's order names the trigger's instrument, side and leg. It said instrument 0,
  so Order history showed XYZ-USDC (QA N164).
- Stop ticket: a trigger that fired and whose order was rejected says so, and why (QA N165). The "Already across"
  confirmation closes when the side, the source or any other field of the order changes (QA N167).
- Option ticket: max loss and break-even are for the contracts the order opens, and "—" when it only closes a position
  (QA N166).
- Instrument search: finds a strike as the chain writes it (`1,300`, `1300C`) and a pair as `XYZ/USDC` or `XYZUSDC`
  (QA N168).

### Documentation

- WebSocket: keeping `reqId` unique on a connection is up to the client; the server does not check it (QA P46).

## [1.2.99] - 2026-12-30

### Security

- Google sign in: the callback now answers 400 unless the same browser started the sign in. Before, a link made from
  someone else's sign in could leave its reader in that other account without noticing (QA P43).

## [1.2.98] - 2026-12-30

### Fixed

- FIX: more than 1,024 messages written in one burst closed the session with no Logout and no answer, with some of the
  orders live. Each one now gets its answer, `IngressFull` or `RateLimited` when it is over a limit, as on SBE and
  WebSocket (QA P42).

## [1.2.97] - 2026-12-29

### Fixed

- On the public host a body over 1 MB answered the web server's HTML 413: the limit is now the 2 MB of the services, and
  the answer their JSON. `/auth` answers 413 for such a body, not 400, and
  the documents list it on every route with a body (QA N163).

## [1.2.96] - 2026-12-29

### Fixed

- `DELETE /auth/api-keys/{id}` with an `allow_self` that is not `true` or `false` answered a plain text 400: it is now the
  JSON error of every `/auth` route, and the document lists it. The Google callback had the same fault (QA P40).
- REST: a body over 2 MB answered a plain text 413, and a path that is not UTF-8 a plain text 400: both are now
  `{"reason": "Unsupported"}`, the first with `param` and `detail` (QA P41).

### Documentation

- The REST document said that an instrument id that is not a `u32` is a plain text 400: it is the JSON one (QA P41).

## [1.2.95] - 2026-12-29

### Fixed

- `GET /api/v1/runs` with a `before` of 2^63 or more answered 503 `Unsupported:history`: it now answers the newest page,
  as any `before` past the last run does (QA P39).

### Documentation

- The gateway design says, for every protocol, what a cancel or replace by `ClOrdId` gets before the order is accepted
  and after it has ended.

## [1.2.94] - 2026-12-29

### Fixed

- The web did not tell the fills and orders of a liquidation from the account's own: Account events, Fills, Order history
  and the exported CSV now say which are the liquidation's (QA N162).

## [1.2.93] - 2026-12-29

### Fixed

- SBE: an `EdgeReject` for `RateLimited`, `IngressFull` or an ended run names the request's `clOrdId` and `orderId`, as
  the others do. Both were 0 (QA P37).

### Documentation

- Hedge mode: a long and a short whose instrument expired between two runs are settled as their net position, with one
  `atRunStart` row, or none when they are the same size (QA P38).

## [1.2.92] - 2026-12-29

### Fixed

- A liquidation sells the XYZ an account holds before it closes its positions, and that sale was not reported on any
  protocol: its accept, fills and end now reach the account with session 0, as the other liquidation orders do, and
  `GET /api/v1/fills`, the positions and `positionCount` include it (QA P35).
- The web's liquidation notice says that XYZ is sold.

### Documentation

- Hedge mode: an account left with a long and a short of the same size and no cash must deposit before it can close
  either (QA P36).

## [1.2.91] - 2026-12-29

### Documentation

- `GET /api/v1/positions` and the REST guide said that both legs of a hedged position have a liquidation price. No row
  carries one: the web shows its own estimate (QA P33).
- FIX: a `PositionEffect (77)` outside the dictionary is answered with a session `Reject (35=3)`, not with `Unsupported`,
  which is for `R` and `F` (QA P34).

## [1.2.90] - 2026-12-28

### Fixed

- Web: when an order ends while the keyboard focus is in its row, as after a Modify that fills it, the focus goes to the
  next order's Modify, or to the panel. It fell to the page (QA N161).

## [1.2.89] - 2026-12-28

### Fixed

- Web: a Modify whose new price meets one of your own orders cancels the order, and the screen now says so and why. The
  order's row went away with no visible text (QA N160).
- Web: Account events name the reason of a Modify the book refused, as they do for a new order.
- Web: the notes of a liquidation in progress and of a failed recovery of reports show in red, as intended; they were grey.

## [1.2.88] - 2026-12-28

### Fixed

- Design docs: `gateway.md` 13.8.4 and `core-sequencer.md` 8.3.5 said that SBE and FIX did not carry trigger orders yet.
  They do, since SBE schema version 3 (QA P30).
- REST docs (`rest-orders.md` and the OpenAPI document): the `qty` of a replace, and of `orderReplaced`, is the new open
  quantity, without the lots already filled. The text said the total. To change only the price, send the order's
  `leaves` (QA P31).
- REST docs: a replace refused with `BookRefused` (its new price met an order of the same account) cancels the order; the
  text said it stayed as it was (QA P32).

## [1.2.87] - 2026-12-28

### Fixed

- Web: the accessible name of a contract's mark in Chain says its status, as the screen does: "mark 62.21 Expired" (QA
  N159).

### Changed

- The auth service logs each guest account it deletes and why: signed out, or idle for 24 hours. The line `serve` writes
  for an account that does not carry on says how many positions it held.

## [1.2.86] - 2026-12-28

### Fixed

- Web: once an expiry settles, Chain's header says "Settled" with its settlement price where it said "Forward", the
  strikes' header and the term structure say "Settle", and its basis is "—". It kept the last forward and gave a basis
  against the index of now. A page opened after the expiry reads the price and shows the strikes; it waited for a
  forward that never came (QA N158).

## [1.2.85] - 2026-12-28

### Changed

- WebSocket: the close frame of a client that stopped answering pings is 4008 `HeartbeatTimeout`, and of one that does
  not read fast enough 4009 `SlowConsumer`. Both were empty (QA P29).
- Web: what is wrong in a Modify of Open orders wraps to a second line in a narrow row. It ended in an ellipsis, which a
  touch screen has no way to read past. An iceberg order's most is said shorter: "At most 300: it shows 3 at a time".

## [1.2.84] - 2026-12-28

### Fixed

- FIX: a `TestRequest` with no `TestReqID (112)`, and an application message with `PossDupFlag (43)` `Y` whose
  `OrigSendingTime (122)` is missing or after its `SendingTime`, get a session `Reject`; they used to be taken (QA
  P27).
- REST: `orders` given more than once on `GET /api/v1/book/{id}` is a 400 `Unsupported` that names it. The last value
  was taken (QA P28).
- Web: an iceberg order in Open orders says what it shows only while a part is hidden. One with 2 left that shows 3 at a
  time said "2 shows 3" (QA N157).

### Changed

- WebSocket: the close frame after `runEnded` has the code 1001 and the reason `the run is over`. It was empty.
- Web: a wrong "Show at a time" is said in the words of the other fields. A Modify of an iceberg order over a hundred
  times what it shows is held, with the most it can be.

## [1.2.83] - 2026-12-28

### Added

- Iceberg orders on every protocol and in the web ticket (ADR 0031): a `gtc` limit order shows `displayQty` lots at a
  time and hides the rest; each refill is of the same quantity and goes to the back of the queue. WebSocket and REST
  `displayQty`, SBE `displayQty` (schema version 6), FIX `MaxFloor (111)`. The hidden part is in no level, mark or
  depth.
- The book by orders, on request (ADR 0032): every level with its orders in queue order, each with its `orderId` and the
  lots it shows. WebSocket `"orders": true` in `subscribe`, `GET /api/v1/book/{id}?orders=true`, SBE `Subscribe.orders`
  and `BookOrders` (25). Frames of a client that does not ask are unchanged.

### Changed

- Web: the login says when there are too many new temporary accounts from your network, and counts down to the next try.

## [1.2.82] - 2026-12-28

### Added

- RL: the execution environment `xynthex/Execution1-v1`. One agent works a large perpetual or futures order inside a
  window on the live market, with market and limit orders, and is paid against the arrival price, fees included, with a
  charge on what it leaves unexecuted (ADR 0030). From Python: `env="execution", execution=("buy", 2000)`.

### Fixed

- FIX: a `D` or `G` with a field that would change its execution and that the venue does not apply (`MinQty`,
  `ExpireTime`, `EffectiveTime`, `MaxShow`, a peg, a discretion, a percentage price, another currency) is refused as
  `Unsupported`; it used to be accepted and the field ignored. An `ExecInst` on a `G` that names a flag the order does
  not have is refused too (QA P26).
- Accounts: with more than 1,024 accounts the newest lost their balance and positions at each run change. A run now
  declares up to 4,096, the ones that traded or hold a position first, and one left out opens with its balance when it
  comes back (QA N155).
- `POST /auth/guest`: at most 30 new guest accounts at once from one address, then one a minute; over it, 429 with
  `Retry-After` (QA N155).
- REST: a query parameter given more than once on `/instruments`, `/trades/{id}`, `/candles/{key}`, `/index`, `/fills`
  and `/runs` is a 400 that names it, as on `/positions` and `/marks`; the last value used to be taken (QA N154).
- Web: on a phone a screen opens at its top instead of at the place of the one before (QA N151); the Options chain no
  longer scrolls into an empty area on a phone held sideways (QA N152).

## [1.2.81] - 2026-12-28

### Added

- Value agents: eight market participants that estimate what XYZ is worth without the order flow's impact and trade when
  the price is away from it, so part of a large order's move is traded back (ADR 0029).

### Changed

- Docs: a `bookDelta` can carry a level with no net change, or a 0 for a level you never had (QA P25).

## [1.2.80] - 2026-12-28

### Added

- WebSocket: option Greeks when you ask for them. `greeks: true` on the account `subscribe` adds them to your option
  positions and, per underlying, to your account; on a market data `subscribe` it adds them to every option's `mark`.
  Frames of a client that does not ask are unchanged (ADR 0024).
- `GET /api/v1/marks?includeGreeks=true`: the Greeks and implied volatility of every option.
- OpenAPI: every order report and fill has its own schema, chosen by `type`, so a generated client gets their fields
  typed. They were plain objects.
- `GET /api/v1/status`: `arbitrage`, the packages the market's arbitrageurs have started and executed in this run.

### Fixed

- REST: an order sent right after `DELETE /api/v1/session` waits for the old session to close and opens a new one. It
  could be refused with 409 `SessionLimit`.
- The image and title a shared link shows say that the exchange and its USDC are simulated.

### Changed

- Docs: `GET /api/v1/account` and `GET /api/v1/positions` can lag a fill by about a second, and how to know that they
  include it (QA P24).

## [1.2.79] - 2026-12-28

### Fixed

- Fills in the account panel can be scrolled with the keyboard too in a browser that does not make a scrolling area a
  Tab stop (QA N148).
- A tab of the account panel, of Portfolio's orders and of the account dialog opens at its top. It kept the scroll of the
  tab before it, so the newest rows could be out of view (QA N149).
- WebSocket: a binary frame is answered with `error` `Unsupported`. It was dropped in silence, so a client that sends
  its JSON as bytes took its order as sent (QA P22).
- WebSocket: the close frame says why the server ends a connection over a frame it cannot take: 1009 over 64 KiB, 1007
  for a text that is not UTF-8, 1002 for an invalid frame and 1003 for a binary hello. It was empty, as in a network
  drop (QA P23).

## [1.2.78] - 2026-12-28

### Fixed

- Order history and Account events can be scrolled with the keyboard in a browser that does not make a scrolling area a
  Tab stop (QA N148).
- `DELETE /api/v1/orders` refuses a filter given more than once with 400, and cancels nothing. It used the last value
  alone, so the orders of the other stayed open (QA P20).
- Docs: only the mass cancel refuses an unknown query parameter (QA P21), `acctSeq` has holes where a protocol has no
  message (QA P19), and what a FOK that meets only your own order answers.

## [1.2.77] - 2026-12-27

### Fixed

- In hedge mode the Stop tab's TP/SL picks Long or Short in place of Open and Close, and its text and button name it
  (QA N147).
- In hedge mode the chart's order and trigger tags and the fills in Account events say which leg they open or close
  (QA N146).

## [1.2.76] - 2026-12-27

### Added

- FIX: `PositionEffect (77)` `O` or `C` on a `D` names the leg of a hedged account's order or trigger, and its
  execution reports carry it (ADR 0028, issue #35).
- SBE schema version 5: `NewOrder.execInst` bits 2 (long) and 3 (short) and `PlaceTrigger.positionSide` name the leg;
  the order reports, `AdlClose` and `TriggerAccepted` tell it. Older clients keep working and must advance by the
  header's block length.
- SBE: `OrderDone` carries `reqRef` and `reqSession`, the cancel that ended the order.

### Changed

- FIX and SBE: an order that names a leg on a one way account or on spot is refused `PositionSide`; before, FIX
  ignored `77`. A `77` other than `O` or `C`, or one on a `G` that is not the order's leg, is `Unsupported`. One that names none on a derivative in hedge mode is still `Unsupported`.

### Fixed

- `GET /api/v1/reference` no longer gives the forward of an expiry that has settled (QA P17).
- REST: the answer of an order that ends another order of the account at once (a close that leaves a resting reduce
  only order with nothing to reduce) gave the state of that other order, so a filled order read as cancelled with
  nothing filled. It is now always that of the order sent; `reports` was right (QA P18).

## [1.2.75] - 2026-12-27

### Added

- Hedge mode over WebSocket and REST (ADR 0028, issue #35): an account sets `oneWay` or `hedge` with
  `PUT /api/v1/account/position-mode` or `setPositionMode`; in hedge mode orders and triggers on derivatives name
  their leg in `positionSide`, and positions show a row per leg, `<instrument>:long` and `<instrument>:short`,
  with margin on the net. The mode is on the account view as `positionMode` and stays from run to run. FIX and SBE
  orders on derivatives of a hedged account are refused until they can name a leg. Nothing else changes for a one
  way account.
- Hedge mode on the web: Position mode in Account, Open and Close on the ticket and its Stop tab, a row per leg in
  Positions with its own Close and TP/SL, and the leg beside the side in open orders, triggers, fills and history.

### Fixed

- A Cancel while the trading screen loads leaves the keyboard focus on the button that resumes the account
  (QA N144).
- A deposit that takes a balance above 10^15 quanta is refused with 400: it was accepted, and the next run dropped
  what was above without a word (QA P16).
- The ticket is whole up to 759 px high: at 720 px it lost the room it had at 719.

## [1.2.74] - 2026-12-27

### Fixed

- In a window from 640 to 719 px high the book gives two levels a side to the ticket, whose price and quantity
  are whole over its Send button (QA N136).
- In a wide window under 640 px high the book shows its prices: the tape and the depth beside it, now its tabs,
  left it none (QA N142).
- The keyboard focus stays on a pressed sign in button and follows the login to its connecting card and back; it
  went to the page (QA N143).

## [1.2.73] - 2026-12-27

### Fixed

- The user guide says API key where the web app does: it still named an account token and a sign-in token, which
  the login and the account settings no longer show.
- In a window under 640 px high (a phone on its side) Trade stacks its panels and the page scrolls, with Buy and
  Sell at the bottom, at any width: the ticket's fields were squeezed to 4 px, out of reach (QA N136).
- The instrument list scrolls with the arrow keys: from the eleventh press the active row was under its edge
  (QA N137); and the list ends inside a low window (QA N138).
- The login stays, at its last step, until the trading screen has loaded, instead of an empty page; a pressed
  sign in button says it works, the others wait, and after 8 s the card says it is still connecting (QA N139).
- FIX: an `OrderCancelReplaceRequest` that names an open trigger is refused as `Unsupported`, as documented, and not
  as `UnknownOrderRef` (QA P13).
- REST reads the `Bearer` scheme in any case, and a 401 carries `WWW-Authenticate: Bearer` (QA P14).
- WebSocket and REST: the `orderDone` of a requested cancel carries `reqRef` and `reqSession`, so a client can match
  it with its request (QA P15).
- With wider text spacing the book's spread takes a second line and the "+ compare" list grows, instead of being
  cut (QA N141).

## [1.2.72] - 2026-12-27

### Added

- Core of hedge mode (ADR 0028, issue #35): an account can hold a long and a short in the same derivative, with
  margin on the net. The core, the tape, the checkpoint and the carry between runs support it; no protocol or
  screen offers it yet, and accounts in one way mode do not change.

## [1.2.71] - 2026-12-27

### Fixed

- The header writes a dated contract by its day up to 720 px: from 640 to 655 px an option's price ran under
  the run pill (QA N134).
- The ticket keeps three lines for a refusal up to 1360 px, where it is as narrow as on a tablet, and the
  reduce only refusal is shorter: both were still cut (QA N135).

## [1.2.70] - 2026-12-27

### Fixed

- The header writes a dated contract by its day up to 640 px: from 540 to 595 px an option lost its strike
  (QA N133).

## [1.2.69] - 2026-12-27

### Fixed

- The ticket shows a refusal whole, on two lines (three on narrow screens), with its reason and what to do
  first and its ClOrdId last: it was cut, and the rest was in a title that needs a mouse (QA N132).

## [1.2.68] - 2026-12-27

### Fixed

- The send button of an option names its expiry ("BUY 1 · 22 Jan 1300-C @ 20.00"): on a phone nothing else
  on the screen said which one was bought (QA N129).
- On a phone the header writes a dated contract by its day ("XYZ 25 Jun", "XYZ 22 Jan 1300-C", and under
  460 px "22 Jan 1300-C"): cut at its end, every future read the same (QA N130).
- The run pill opens its popover, with the time left in the run, also when every past run is verified, and
  its name says the run, its phase and the minutes left (QA N131).

## [1.2.67] - 2026-12-27

### Fixed

- An order refused because it would trade with your own resting order says so in the ticket, and Order
  history shows the book's reason beside `BookRefused` (QA N128).

### Changed

- The REST guide and the API document say what happens when an order meets another of the same account:
  `BookRefused` with `SelfTradePrevention`, or the rest cancelled after trading with others (QA P12).

## [1.2.66] - 2026-12-27

### Fixed

- On a large phone (420 to 480 px) the header cut the instrument to "XY…": under 540 px the run pill shows
  its phase, and the time left moves to its popover, except in the last minute. An option's name gives way
  in its middle and keeps its strike and right (QA N127).
- On the same phones the account panel cut its selected tab: its actions take a second row up to 540 px
  (QA N125).
- Options chain: the tabs of the folded charts no longer name a panel that is not in the page (QA N126).

## [1.2.65] - 2026-12-26

### Fixed

- Order latency: two costs of every order and event that grew with the whole market are gone. Self-trade
  prevention reads the account's own side of the book, not every resting order, and the zero sum check of
  the ledger adds plain integers. No output changes (QA N116).

## [1.2.64] - 2026-12-26

### Changed

- Portfolio: the equity curve is a neutral line whether it rises or falls; only the change's figure has a
  colour (design G8).
- Order book: on a tablet and a phone the grouping stands beside the sides' icons, at the right of their
  line, in line with the columns (design D29).
- The API document says that `positionCount` of `GET /api/v1/account` is not known while `collateral` is
  null, the first seconds of a run (QA P9).
- An API key that expires closes its open WebSocket, FIX and SBE sessions within about a second, as a
  revoked key does, with the reason `NotAuthorized:expired`; they stayed open (QA P8).

### Fixed

- On a tablet (760 to 900 px) the account panel cut its selected tab ("Open o"): its actions take a
  second row there (QA N123).
- Account events: the SESSION row took the time the tab was first opened, after the fills it came before
  (QA N124).
- Options chain: with All strikes the IV smile was squeezed to about 70 px. The charts keep 280 px, the
  strikes scroll in their own box, opened on the ATM, and a low window folds the charts behind a button
  (QA N122).
- `GET /api/v1/positions` and `/equity` answered 403 `NotExternal` for the first tenths of a second of a
  new account, as if it could not trade. Positions answer 503 `IngressFull:hub` until its first view, as at
  the start of a run, and the equity curve is empty (QA P10).
- `POST /auth/deposit` and the guest sign up no longer show the venue's internal address when it cannot
  be reached (QA P7).

## [1.2.63] - 2026-12-26

### Fixed

- Orders no longer wait up to 0.3 s behind the option marks of each second: the marks compute the
  effective time to expiry once per expiry, not once per option. Every mark is the same (QA N116).
- The parity arbitrageurs skip the exact evaluation of a strike with no edge before fees; they trade as
  before (QA N116).

## [1.2.62] - 2026-12-26

### Changed

- REST: an instrument id that is not a number is answered with the JSON of the other bad parameters
  (`reason`, `param` and `detail`), no longer with plain text; `GET /api/v1/trades/{id}` also names a
  bad `limit` (QA P4).
- REST: `GET /api/v1/positions` and `/api/v1/positions/{positionId}` answer 503 `IngressFull:hub` until
  the run's first view of the account is out, a few seconds after a run starts; they answered an empty
  list and a 404, as for an account with no positions (QA P6).
- WebSocket: the `error` of a frame the server cannot read carries the `id`, `reqId` and `clOrdId` of
  that frame, when they can be read (QA P5).
- API keys: a label is limited to 64 characters, not bytes, and needs a visible one; `ttl_days` 0 is
  refused with 400, where it minted a key of one hour (QA N118, N119).
- Web, Chain: the 25Δ risk reversal and butterfly use every strike of the expiry, whatever the strikes
  filter (QA N121); the compare selector shows only on the IV smile, the chart that draws it (QA N120);
  the smile's axis is fitted to the strikes with a mark IV, and says how many it leaves out (QA D27).
- Web, Trade: on a phone a vertical swipe on the candles scrolls the page (QA N117); the book's side
  icons differ by shape, and high contrast shows them and the imbalance bar (QA D28).

## [1.2.61] - 2026-12-26

### Fixed

- In Portfolio at 320 px, Modify and Cancel no longer cover the end of a three figure quantity beside a
  price of 1,000 or more (QA N115).
- A FIX session open when the run ends gets a `Logout (5)` with `Text (58)` `RunEnded` before the
  connection closes, as `docs/design/gateway.md` 12.3 says; it was cut with no message (QA P1). Its
  commands that the run never dispatched are answered `RunEnded` first.
- A FIX session no longer stops at the refusal of an order on an instrument that does not exist: a
  report recovery (`U1`) ended there with no `U2`, and the session got no more reports (QA P2).
- `GatewaySession::pending_commands` also returns each command.

## [1.2.60] - 2026-12-26

### Fixed

- In Portfolio on a phone, Modify and Cancel no longer cover an order's quantity, nor Close a refused
  TP/SL's text at 320 px (QA N115).
- After a run change the focus goes back to the control that had it, not to the top of the page.

## [1.2.59] - 2026-12-26

### Changed

- The forward stands under "Strike" in the chain's header; its line between the rows has no text.
- Expand and Collapse of the account panel are an arrow under 1680 px, so the panel's tabs keep their
  room and nothing is cut on a phone (QA N113).
- Stacked, the sign in page's candles pass behind no text.

### Fixed

- Creating or revoking an API key moves the focus to the new key or to the list, not to the page
  (QA N112).
- On a 320 px phone the TP/SL levels and an order's price are whole beside Close and Cancel (QA N114).

## [1.2.58] - 2026-12-26

### Changed

- With no contract chosen, the options chain takes the whole width; the contract's panel comes with the
  contract.
- The forward's label stands at the right end of its line, off the strikes and the ATM mark.
- The notice about past runs that could not be verified is in the run pill's menu; a dot marks the pill
  until the menu is opened.
- Expand and Collapse of the account panel are one button, always in the same place.
- What signs you in is called an API key everywhere, and the texts say "margin data", "speed" and "Tap"
  on a touch screen.
- On a phone, the endpoints show their whole address, the open orders in Portfolio start with the
  instrument, the side, the price and the quantity, and the chain's header names the screen, the index
  and the forward.
- On a tablet the sign in card comes before the endpoints.
- Portfolio's cards keep each label on one line and their figures level; the margin of each instrument
  has its own line.
- The key form, the instrument picker and the ticket's fields are aligned; Export CSV looks like a
  button.

### Fixed

- In Portfolio at 1440 px, Close no longer covers the liquidation price (QA N108), and on a phone it no
  longer covers a refused TP/SL's text (QA N109).
- Closing a contract while another expiry is shown leaves the focus on that expiry (QA N110).
- The fills table can be scrolled with the keyboard in every browser (QA N111).

## [1.2.57] - 2026-12-26

### Added

- A position's TP/SL can be placed and changed from Portfolio, as in Trade.

### Fixed

- On a phone or a tablet, a press on a chain price brings up a bar with the contract, the side and the
  price, and a button to its ticket (QA N103).
- Stop waits until its fields hold a stop, says what is missing, and names the field that is wrong
  (QA N104).
- A chain price takes the press of its whole cell (QA N105).
- The book's sides and grouping are gone in the Trades tab, where they did nothing (QA N106).
- On the narrowest phones the trades' times lose their milliseconds rather than their last digit
  (QA N107).
- A take profit or a stop loss placed alone and refused is said in the position's row.

- On a phone the TP/SL button's name is what it shows (QA N102), and it is as tall as Close.

## [1.2.56] - 2026-12-25

### Fixed

- The button that opens a position's TP/SL looks like one again, with its levels or without, and says
  TP/SL when there are none (QA N98).
- A TP/SL change the venue refuses is said whole in the position's row, with the gateway's reasons in
  words (QA N99).
- With the TP/SL dialog open, a level that fires is said there, and the quantity of a new pair follows
  the position until it is typed in (QA N100).
- Keep on "Save anyway" gives the focus back to Save changes (QA N101), and the TP/SL buttons' names
  start with what they show (QA N102).
- The TP/SL dialog has the position's side, size, entry and mark under its title with no levels too.
- On a phone the TP and SL of a position are one over the other, so its side and size stay in view
  (QA N97). With several of a kind, the one nearest the price is shown with "+n".

## [1.2.55] - 2026-12-25

### Added

- A level of an open TP/SL can be changed from its dialog, and a missing side added. The new triggers
  are placed first and the old ones cancelled once the venue accepts them; if it refuses, the old
  ones stay.
- Triggers have a tab of their own, in Trade and in Portfolio, with their count.

### Changed

- The TP/SL of a position is a column of its own, "1,010.00 / 990.00" or Add, and opens the dialog.
- On the chart a trigger's line is solid and an order's dashed; a take profit takes the buy color, a
  stop loss the sell one and a stop neither.

## [1.2.54] - 2026-12-25

### Fixed

- A stop or a TP/SL can be seen once placed: the chart draws each trigger at its level with its tag
  and a cancel button, the position's row shows its TP and SL, and Open orders counts the triggers
  it lists. Placing one closed the dialog and changed nothing else in view (QA N95, N96).
- The TP/SL dialog lists the position's open triggers, each with its Cancel: a second pair was easily
  placed over the first (QA N96).

## [1.2.53] - 2026-12-25

### Fixed

- The starting dialog keeps its progress bar in view on a low screen, and the keyboard scrolls its
  steps (QA N93, N94).
- The dialogs of a run's end and start keep 16 px at the sides at every width.

## [1.2.52] - 2026-12-25

### Fixed

- The dialogs of a run's end and start are centered, and fit a low screen: the text scrolls and the
  buttons stay in view (QA N92).
- The card of an instrument that is not in the run keeps a margin (QA N91).
- "Skip to order ticket" is not offered under those dialogs, where the ticket cannot be used.

## [1.2.51] - 2026-12-25

### Fixed

- "Notify me when live" stays inside the sealing dialog on a phone: a dialog's buttons go one under the other there, and the line under its title wraps (QA N90).

### Changed

- Cancel all, in Trade's open orders, is outlined in the error color, as in Portfolio.

## [1.2.50] - 2026-12-25

### Fixed

- An order with no answer shows its warning whole, in a notice over Send with Dismiss beside it: sending again can create a second order. It was cut to one line (QA N89).

### Changed

- Cancel in the open triggers is outlined in the error color, as in the open orders.

- Buttons look and move like physical keys: raised over a side of their color, in capitals, and pressed down under the pointer. An order too long for its button takes two lines.
- Portfolio's filters, "This run" and Export CSV, and the ticket's price shortcuts, are in the interface font: the number font is for figures and ids.
- Modify, in the open orders, is gray: the accent color is kept for the main action and what is active.

## [1.2.49] - 2026-12-25

### Fixed

- Modify, in the open orders, is as tall as Cancel beside it: 26 px, and 44 px on a phone to press (it was 16 px, QA N88).

### Changed

- On a phone a row's buttons are drawn 32 px high and still pressed over 44 px, so those of two rows no longer touch.
- Buttons are in the interface font everywhere, and secondary ones stand out from a dialog.
- Account events: only rejections, forced closes, liquidations and run changes are colored.

## [1.2.48] - 2026-12-25

### Fixed

- Signing in while the venue restarts waits for it, says what happens if it takes long, and resumes the temporary account already made instead of making another (QA N87).

### Changed

- Buttons answer to the pointer (hover and pressed), have one larger size for the ticket, the login and dialogs, and a clearer focus ring; a destructive action uses the error color, apart from Sell.
- Badges that only inform (account, profile, instrument kind, liquidity) are neutral: the accent color is kept for the main action and what is active.

## [1.2.47] - 2026-12-25

### Fixed

- An account created while the venue changes runs exists in the next run: it was lost, and its owner could not trade until a new token was issued (QA N86).

## [1.2.46] - 2026-12-25

### Fixed

- Who signed in while a run was sealing was left without an order session in the next run, and could not open one by hand until a reload (QA N86).
- The login's connecting card tells its steps apart by a mark and in words, not by color alone (QA N83), and announces each retry once, not its countdown (QA N85).
- The "Reload needed" card takes the focus to its button, described by the reason (QA N84).

## [1.2.45] - 2026-12-25

### Changed

- The login's version card is titled "Reload needed", and its connecting card says when it tries again and why in words of the venue; a run that ended is not given as a cause.

## [1.2.44] - 2026-12-25

### Changed

- The login's connecting, rejected token and version mismatch cards speak of the venue and not of the protocol. "Signed in" is ticked when the venue accepts the token, not when it is sent, there and on the card shown while a run starts.

## [1.2.43] - 2026-12-25

### Changed

- The card shown while a run starts names its steps in words of the market (Connected, Signed in, Run found, Instruments, Order books, Account), not of the protocol, and the reconnect notice no longer gives the run's end as a fault.

### Fixed

- On a phone the "Connecting to the run" card had no margins and cut the run's id (QA N82).

## [1.2.42] - 2026-12-25

### Fixed

- The Reload button of the new version notice, and of the page shown when part of the app cannot load, had its text in the color of its fill (QA N79).
- On a phone the new version notice covered the Buy and Sell bar; it now sits above it, with 44 px buttons (QA N80).
- The Chain's "Waiting for the forward to place the strikes." was off to the right and under the scroll bar on a narrow window (QA N81).

## [1.2.41] - 2026-12-25

### Changed

- The sealing screen no longer repeats the gateway's reason when it only says that the run ended, and the account menu's note on logging out goes while its confirmation is open.
- On a phone, Close all shares the row of the position filters in Portfolio, and every confirmation has 44 px buttons (QA N77).

### Fixed

- A new account's order session could be refused with `UnknownAccount` when it opened before the venue had taken the account, and had to be opened by hand: the page now opens it by itself.
- After a run change the VWAP line kept a false spike on the last bar of the earlier run, and its value counted the earlier runs until the first trade (QA N74).
- The sealing screen lost its fills, realized PnL, equity and CSV when the orders connection entered the next run before the market one (QA N75).
- The Chain said that the run lists no options while the run was starting (QA N76).
- On a phone the buttons that confirm the revoke of an API key were out of view (QA N73).
- The phone's Buy and Sell bar is a region of its own for screen readers (QA N78).

## [1.2.40] - 2026-12-25

### Changed

- The Chain shows one IV a strike: the one its out of the money option's mark gives, on the call and the put, and the greeks of both at that IV. An in the money mark is mostly intrinsic value, so its own IV moved with the last tick of the price. The contract panel, the ATM IV and the positions' delta follow; the Skew tab still compares the two options, each from its own mark.

## [1.2.39] - 2026-12-25

### Added

- On a phone the Trade screen keeps Buy and Sell at the bottom of the page: they lead to the order ticket with that side chosen, and go while the ticket is in view.

### Changed

- The login shows one main button at a time: what the page would do next (resume the account, start a temporary one or connect). Its text is one sentence shorter in each block, and its figures say what they are: the length of a run and the time to verify one.
- The account window, the sealing screen and the run change notice drop decorative icons, capitals and colours. Balances are in one row, and the Revoke column of the API keys stays in view when the table scrolls.
- The account menu says in one line whether the order session is open and what happens to its orders on a disconnect, and names a temporary account's log out for what it does: "Log out and delete account".
- The RSI and MACD legends have a background, so the lines do not run through their figures.
- On a phone the Chain says which side is Calls and which is Puts, and the buttons of the ticket and the tables are 44 px high.

### Fixed

- A new account could show "—" for its balances until a reload: its page asked for them before the market had opened the account, and the gateway never sent them after (QA N68).
- When the busy market refused the account's subscription, or did not answer it, the balances stayed "—" until a reload (QA N68). The page asks again by itself, waiting longer each time.
- Starting a temporary account after a log out that failed left the old account open and undeleted (QA N72). It is logged out first, and the warning stays if that fails.
- The confirmation of a log out was inside the menu for screen readers, which holds only its items (QA N69), and the quick deposit buttons were not named by their text (QA N70).
- The Instrument header of Fills and Order history is over its column (QA N71).

## [1.2.38] - 2026-12-25

### Fixed

- A log out whose request failed showed the login as if done, while the account stood and a reload entered it again (QA N61). The login now says that the account is still open, with a button to log out again and one to resume it.
- `POST /auth/logout` answered 200 and cleared the cookie when the account store failed: it answers 500 and keeps the cookie, so the log out can be sent again.
- Creating a temporary account, a key, a deposit or a change of profile showed the browser's own error when the service did not answer (QA N66). They now say what happened in plain words, how long to wait after too many requests, and that a deposit with no answer may have been made. A request with no answer is given up after 15 s.
- Printed in portrait, the Chain's IV chart ran over its figures and the term structure (QA N67).
- An API key's label takes no characters that change the direction of the text.

## [1.2.37] - 2026-12-24

### Fixed

- The notices of fills and orders that did not reach the page blamed REST or another tab, also for orders the page's own session cancelled when it closed (QA N60). They no longer name a cause.
- Account events lists every cancelled trigger with its reason, not only those cancelled by a closed session, and Order history no longer announces orders to load when only a trigger is missing (QA N60).

## [1.2.36] - 2026-12-24

### Fixed

- Portfolio's Realized card said "from 50 fills" in a run with more (QA N58): it counted the fills a list keeps, not the run's.
- With the order session open, an order or a trigger sent by REST or from another tab that ended with no fill did not reach Order history or Account events until the next fill (QA N59). The page now asks for it as it does for a missing fill; with the session closed, both say some did not reach the page.

## [1.2.35] - 2026-12-24

### Fixed

- With the order session open, an order sent by REST or from another tab left Fills, Order history, Account events and the tape without it, asking to open a session that was open (QA N57). The page now asks for what it missed, about a second later, and shows it.

## [1.2.34] - 2026-12-24

### Added

- `GET /api/v1/account`: `collateral.closed`, what the positions closed in the run realised, paid in fees and received in funding, as the WebSocket view has it. With the rows of `GET /api/v1/positions` it is the account's total of the run.

### Fixed

- With orders sent by REST while the page had no order session open, Fills said "No fills yet." beside a realized total that counted them (QA N56). Fills, Order history, Account events and the tape now say that some did not reach the page and how to load them.

## [1.2.33] - 2026-12-24

### Added

- The account view's `collateral` carries `closed`: what the positions closed in the run realised, paid in fees and received in funding. With the rows of `positions` it is the account's total of the run.

### Fixed

- "Realized this run" read "n/a, fills not seen here" for the rest of the run once a position carried from the previous run was closed (QA N55). The total is now the server's own count, so it also holds after a reload, an expiry or an order sent by REST. A fill whose cash is not known says why.
- A computer clock set while the page was open left the run's countdown off until the next run (QA N52): the server's time is read again every two minutes and when the page comes back into view.

## [1.2.32] - 2026-12-24

### Changed

- `GET /api/v1/candles/{key}` and `GET /api/v1/index` name `segment` in `param`, with `detail`, when it is the parameter refused, as they do the others.
- `POST /auth/api-keys` refuses a label that holds a control character (400).

### Fixed

- "Realized this run" fell to "open positions only", then "n/a, fills not seen here", after any order that traded in two or more fills, until a reload (QA N54). The venue sends all the fills of an order and then the position after each one; the check that finds fills made elsewhere compared the first position with all the fills. It now counts them up to that position.
- The run's countdown, the sealing time and the relative times of the API keys were read on the computer's clock: five minutes ahead it showed 05:40 for 10:40, and half an hour ahead "ending…" for the whole run (QA N52). They are corrected with the server's time.
- On a 320 px window the chart's "1d" timeframe was cut (QA N53). The timeframe buttons are also taller under a finger.

## [1.2.31] - 2026-12-24

### Fixed

- Portfolio's Unrealized PnL card was behind its table for part of each second (QA N49): it was read again at the next collateral view, not at the mark. The card, the collapsed summary line in Trade and the margin panel's row now move with each position's mark, as the rows do.
- Joining a run already on showed "Next run is starting" for a moment (QA N50). The card now says "Connecting to the run", and names the next run only when one is starting.
- In the Stop tab, a quantity of 0, a negative one or a text that is no number said "Quantity must be a multiple of the lot 1" (QA N51). It now says what the ticket says of the same text.

## [1.2.30] - 2026-12-24

### Fixed

- The focus ring of a list that scrolls on its own was cut by its panel: in Chain's term structure rows only the top line showed (QA N48). It is drawn inside the box there, and in the collateral rows, the tape and Portfolio's side column.
- A quantity of 20 digits said "Quantity must be a multiple of the lot 1", which it was. It now says the size limits, as any other quantity over the maximum, in the ticket, the Stop tab, Modify and TP/SL.

## [1.2.29] - 2026-12-23

### Changed

- `POST /api/v1/orders` with a limit order and no `price`, or `"0"`, is now 400 `InvalidPrice` naming `price`, as a trigger's limit child already was; it reached the venue and came back 422 `ZeroPrice`. The WebSocket, FIX and SBE edges keep the venue's answer.

### Fixed

- The OpenAPI document described `previous` of `GET /api/v1/status` and `GET /api/v1/run` as the account's totals of its previous run (`realised`, `fees`, `funding`), which the answers never carry, so a strict generated client could refuse both (QA N46). Two types were named `PreviousRun` and the document keeps one schema per name. The status one is now `PreviousRunStatus` (`runId`, `verification`, `outputHash`, `reason`); `PreviousRun` stays the account's totals, in `GET /api/v1/account`. The answers themselves do not change. A test now refuses two types with one schema name.
- While Trade's bottom panel was collapsed, its tabs and the Expand button named a panel that was not in the page (`aria-controls`, QA N47). They name it only while it is there.
- Chain's term structure rows scroll on a short screen but could not be reached with the keyboard in every browser: they are now in the tab order, with a name.

## [1.2.28] - 2026-12-23

### Fixed

- After a run change the web app's order session was not always reopened, so the terminal looked live and could not trade (QA N45). While a run seals, the gateway still welcomes a reconnect into that run before it says `RunEnded:sealing`; the client took that welcome for a reconnect inside a run and dropped its wish to reopen the session, so the next run found none. It depended on whether the reconnect came before or after the server went away. The wish is now kept until a session opens, the user closes it, another tab takes it over or the venue refuses it for good; an open lost with its socket is sent again; a busy venue, and a slot the last connection still holds (`SessionLimit`), are retried with backoff and never as a takeover; and the orders stream's own `runStatus` starts the reopen, so no view has to be on screen. Nothing reopens inside the same run, as before (ADR 0015).
- With no order session, only the order ticket said so: Chain with no contract chosen and Portfolio looked ready to trade (QA N45). They now say "No order session: you cannot trade", with the reason and the button that opens it.
- The run change notice lost what the account held when this stream never reached a run in between, and came back when it was dismissed before the orders stream was welcomed into the new run (found with QA N45).
- The ticket's Max was the exact largest size at the click, refused as `InsufficientCollateral` as soon as the mark moved (QA N44). Max and the Max size row now leave 1 % of the available margin free when what the venue reserves moves with the mark or the book: futures, perpetuals, short options, and options bought at market or whose fee follows the index. There is no cushion for reduce only, a size that only reduces, spot, or an option bought at a limit whose fee is at its cap. The row says "1% kept" and why; 25, 50 and 75 % stay fractions of Max; a larger size typed by hand is still allowed up to the venue's exact limit.
- On a 320 px window the selected tab of the bottom panel was cut ("Pos"): under 420 px the tabs take the row, and "This instrument" and the bulk action go under them.

## [1.2.27] - 2026-12-23

### Fixed

- On a phone (under 760 px) the preferences opened from the rail in Trade and Portfolio were painted under the chart bar and the cards, which took the clicks on the options and on Done (QA N38). The rail is sticky there, so it is a stacking context, and it had no level of its own: it now sits over the panels and under the top bar's menus. The candle chart's pane separators had the same fault the other way (the chart library puts them at level 50): they were over the instrument picker and took clicks meant for its rows; they stay in the chart now. The picker also fits a 320 px window, which it scrolled sideways.
- The ticket said "fills like a market order" of a limit beyond the price band (QA N39). It now says what the venue does (ADR 0027 and its addendum) with the band's edge price: a GTC limit is rejected, an IOC fills only up to the edge, a FOK fills whole up to it or not at all, and a market order that would need a level beyond the band says where it stops. The edges are the venue's own, pinned by new vectors of `PriceBand` in `frontend/test/vectors/preview.json`. Inside the band, a limit on a linear book more than 1 % of the mark through the market now says that it fills like a market order; only one beyond the band, or more than 5 % away, asks before it goes. Options keep their floor of 20 ticks and 5 % of the mark.
- The ticket's Max was not the Max size it shows (QA N40). Max was the size that the collateral pays for at 1x notional, or the largest order size for an option sell, from before the margin rates were on the wire. Max is now the Max size, from the same function, and 25, 50 and 75 % are fractions of it rounded down to a lot; an order that takes 90 % of the margin or more says so under Send. The Max size of a market order was too large as well: the venue reserves it at its collar limit (the best price and 1,000 ticks), not at the prices it fills at, so a larger one was refused; new venue vectors pin it.
- With Reduce only checked, Max was the opening size (QA N41): it is now the position that the side reduces, less the open orders on that side, and the Max size row says "position".
- The run change notice did not say that stops and take profits end with the run (QA N42), so a user could think a position was still protected. It counts them ("your 1 order and 1 stop were cancelled"), says when a position carries on without its stop, and Account events keeps that line after Dismiss. Its general text names them too.
- On a narrow screen the options chain opened on the calls' greeks, with every price out of view (table of 912 px in 346). It opens on Bid, Mark, Ask and the strike, until the user scrolls it, and its cells are tighter under 760 px.

## [1.2.26] - 2026-12-23

### Changed

- The live impact of the order flow is bounded (QA N37, ADR 0017 section 2.1). A 1,000 lot market order moves the index by about 30 bp and the move fades with a one minute half life, but nothing bounded a chain of orders: 50 perpetual market buys of 4,000 lots, one a second, carried the index 34.9 % away from the same run without them, enough for one rich account to push others into liquidation. The decaying level is now held within 0.03 in log units (+3.05 %, -2.96 %) in the `seconds` and `short` presets (`RFullConfig::impact_level_cap`, `LIVE_IMPACT_LEVEL_CAP`, `LinearImpactTerm::with_level_cap`): the same chain moves it 3.1 %, and a single 1,000 lot order moves it as before. Recorded in a new R-FULL fundamental block version, 19 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`: version 18's bytes, then the bound); a run without the bound keeps version 18 or the one before byte for byte and replays unbounded, as it ran. `examples/impact_probe.rs` takes `--orders`, `--every` and `--cap 0`, and prints the furthest index, perpetual mark and perpetual trade.
- The live market's liquidation leaves a cushion (QA N34, ADR 0014 section 4.2). Under `liq.target` `Maintenance` a pass closes the fewest lots that bring collateral back to the maintenance margin, so the next mark put the account under it again: three liquidations in about four seconds, each cancelling the account's orders. The presets now declare the new target `MaintenanceBuffer`: collateral at 1.1 times the maintenance margin, which closes about a tenth of a position that starts at maintenance (`Initial` would close about half). An account is still due only below maintenance. The target is a new tag of the risk record, so no version moves and a run recorded with `Maintenance` replays with it.

### Fixed

- A short option whose mark is zero is closed by the liquidation (QA N33, high). The furthest price of a liquidation order was the mark plus 5 % of it, so zero for a worthless option: the venue closed the account's perpetual, then retried the option at every mark for over 30 minutes with an ask at two ticks in the book. On an option the allowance is now the largest of 5 % of the mark, 0.1 % of the index and two ticks (a sell never goes below one tick; `liquidation::slippage_cap`). Each retry also cancelled the account's own closing orders and reduce only triggers: under `xynthex-m2/3` and later, a pass that can close nothing now keeps them.
- A liquidation the venue is still working on is reported as such (QA N35). A pass that left work was reported `ended` with outcome `open`, on the web too, and an account that healed by itself kept that report for good. A pass that ends `open` or `planUnavailable` is now `started` with that outcome on the WebSocket, REST, SBE (`state` 0) and FIX (`LiquidationStatus` 0 with `LiquidationOutcome`), and a view that finds the account healthy again tapes `Ended` with `Recovered`, so every edge says `ended`, `recovered`. The web notice says the liquidation is in progress and why its last try did not finish, and the ticket is prefilled once per liquidation, not at each pass.
- The front page said that runs can add liquidation; the live market liquidates (QA N36).
- A user with two accounts could make the insurance fund pay one of them (QA N32, high). Account A bought back a worthless short option with an IOC at 7,825.73 against the ask of account B: an order that reduces risk took no collateral test at all, so A ended far below zero, was liquidated `ClosedCovered` and the fund paid B. The same worked inside the 5 % band of the perpetual with a highly leveraged A. New margin rule `xynthex-m2/4` (`MarginRule::M2V4`), now the `serve` default for every preset: `xynthex-m2/3`, and a risk-reducing order priced through the mark is admitted only if what it loses against the mark and its largest fee, with the losses of the account's resting orders, fit in its collateral (its equity when it sells an option it holds), else `InsufficientCollateral`. An order at the mark or better always passes, whatever the account's state. A market order, an IOC or a FOK that does not fit is clipped to the worst price the account can pay, which its `Accepted` limit shows; a replace takes the test. At each collateral view a resting order whose loss no longer fits is cancelled (reason `ReduceOnly`), in every account state. Liquidation orders are untouched. `scenario.margin_rule` takes `m2_v4` (the default), `m2_v3` or `m2_v2`. `xynthex-m2/1`, `/2` and `/3` admit as they did; new runs record `xynthex-m2/4` in their manifests, and the rule is not in the soft continuity identity, so the first run after the upgrade continues `carry.json` and `account_carry.json`. The scenario rule (`xynthex-scenario-pm/1`, which `serve` does not offer) had the same hole and takes the same admission test. The web ticket repeats the rule and shows the loss and the collateral when it refuses (`M2_V4_RULE`), pinned by new venue vectors.
- Options have a price band (ADR 0027 addendum, QA N32): a buy above the mark plus 5 % of the index, or a sell below the mark less 5 % of the index, is rejected `PriceBand` if it would rest and clipped if it is a market order, an IOC or a FOK, as on the linear books. The mark can be 0; where 10 % of the mark is more than 5 % of the index, the band is that wide. No agent of the live presets reaches it. A record that holds an option order beyond the band replays differently under the new core, as with any core change (`verify --allow-core-drift`). The R-M2 goldens move in the `Accepted` limit of the parity arbitrageur's option legs only: no trade, fill or balance differs. The three R-M3 liquidation variants and the jump crash goldens move too: after a one step crash of more than 20 % a few stale quotes of the options maker (a put worth 156.33 offered at 0.02) are refused; the draws on the fund are equal.

The option allowance, the orders a futile pass keeps and the taped `Recovered` of a view are core rules with no record of their own: a run recorded before in which one of them occurs replays differently (`verify --allow-core-drift`, ADR 0027 point 5). None of the changes of this release is in the soft continuity identity, so the first run after the upgrade continues `carry.json` and `account_carry.json`.

## [1.2.25] - 2026-12-22

### Added

- `crates/xynthex-scenarios/examples/impact_probe.rs` measures the order flow impact of the `seconds` preset: it runs the preset twice from one seed, with and without one market buy of `--lots` perpetual lots at `--at` seconds, and prints the index move the order makes at delays from 0.1 s to 5 min, the index range, the largest one second move, the liquidations and the takers' counts (`--impact 0` for the exogenous index, `--crash R` for the liquidation scenario of the release test).
- Release tests of the live market in `make gate` (`crates/xynthex-scenarios/tests/live_market.rs`): a `seconds` run where a crash takes a leveraged account under water and the venue liquidates it (position closed, outcome `ClosedCovered`, the insurance fund drawn, the ledger summing to zero, the run replaying and re-simulating to its hashes), and a `seconds` run where an injected 1,000 lot perpetual market buy moves the index by 20 to 45 bp and the move decays (about 30 bp after 2 s, 16 bp after a minute, 4 bp after five). Before this change the account kept its position and the order moved the index by 0 bp.
- The web app's positions say when the account is or was in liquidation this run: a notice above the table (`liquidationNotice`) says that the venue is closing the positions at the market, or how the liquidation ended, and that the closing fills are in Account events.
- `LinearImpactTerm::with_half_life` and `RFullConfig::impact_half_life`: a transient order flow impact (ADR 0017 section 2.1). Each step's clamped term moves an impact level that decays by `2^(-1/h)` a step, so a trade moves the index at once and the move fades, half of it in `h` steps (`xynthex_kernels::fundamental::impact_retain` on `libm`; the run stays `CrossPlatform`). Recorded in a new R-FULL fundamental block version, 18 (`RFULL_CONFIG_SCHEMA_MARKET_IMPACT`: version 17's bytes, its feedback record `linear-impact`, then the half life); a run without one keeps version 17 or the one before byte for byte.

### Changed

- The live market liquidates (ADR 0014 section 4.2). The `serve` presets `seconds`, `short` and `continuous` ran with liquidation off: since 1.2.23 `xynthex-m2/3` cancelled the risk increasing orders of an account below maintenance, but no position was ever closed, however far under water. They now declare `liq.target` `Maintenance`, `liq.max_slippage` 0.05, `liq.max_levels` 10, the `largest-mm` order (`cash-first` stays refused, XM6-19) and an insurance fund of 1,000,000 USDC with `adl.max_shift` 0.10 (`RFullConfig::with_live_liquidation`, `LIVE_LIQUIDATION`, `LIVE_FUND`), for external and agent accounts alike; in the measured runs no agent is due. The fund is endowed afresh at each run's start and is not carried; accounts carry their balances and positions as before and are margined at the new marks. These parameters ride in the risk record of the R-FULL initial config block, which every version from 2 carries, so no version moves for them.
- The live index feels the order flow (ADR 0017 section 2.1). It was exogenous: a 1,000 lot perpetual market order took about a quarter of the book's 4,050 lots a side, the makers refilled within 5 to 250 ms around an unchanged index and the impact was about 5 bp of book. The `seconds` and `short` presets now run `linear-impact` (`RFullConfig::with_live_impact`, `LIVE_IMPACT`): `lambda` 0.000003 per XYZ of net taker volume on spot, the perpetual and the dated futures (the external accounts' orders included), a cap of 0.02 a step and a one minute half life. Measured with `impact_probe` over 10 minute runs of seeds 7 and 11: a 1,000 lot market buy moves the index by +29.7 and +29.9 bp after one second, +15.5 and +14.7 bp after a minute and within 4 bp after five, against 0.0 bp before; the index range of the runs was 56.7 and 65.2 bp against 58.1 and 74.2 bp exogenous, the largest one second move 4.2 and 4.8 bp against 4.0 and 4.9, with the makers quoting, the arbitrageurs trading, no fault and no liquidation. `continuous` keeps an exogenous index (its pull bounds it). A count of takers (`scenario.bots.takers`) keeps liquidation and drops the impact. Run ids and hashes of new `seconds`, `short` and `continuous` runs differ from 1.2.23's for the same seed; every run recorded before replays and re-simulates as it ran. Neither change is in the soft continuity identity, so the first run after the upgrade continues `carry.json` and `account_carry.json`.
- A leveraged account (`RFullConfig::levered`) may run beside a taker population, for the release tests of the live market.

## [1.2.24] - 2026-12-22

### Added

- The web page can be read without JavaScript: a section under the login screen says what Xynthex is, with links to the documentation, the source and QuantStratum, and the build writes it and the pitch into `index.html` (`frontend/prerender.mjs`). `index.html` names its canonical URL and carries JSON-LD, and the site serves `sitemap.xml` and `llms.txt`.

### Changed

- The web server answers only `/` with the app, which routes by hash. Any other path that is not a file of the build is a 404 with its own page; a path with no extension (`/trade`) got the app with 200.

### Fixed

- The page's description, its Open Graph and Twitter cards and the landing pitch said "A deterministic exchange ... settled in USDC" without saying it is a simulation (QA N31); they now say "A simulated, deterministic exchange", as the JSON-LD and `llms.txt` do, and the pitch says simulated USDC. The text drawn in `og.png` is unchanged.

## [1.2.23] - 2026-12-21

### Fixed

- On `XYZ-PERP` a resting order priced 10 % or more from the mark took no initial margin (QA N25, high). With about 10 M USDC of equity and the mark at 1221.93, a GTC buy of 1,000,000 lots (about 122 M USDC of initial margin) was refused at 91 % to 95 % of the mark but admitted at 90 %, 85 % and 50 %, sells likewise at 110 % and over; eight such orders (8,000,000 lots, about 9,000 M USDC) rested at once. Root cause: `serve` never applied the `xynthex-m2/2` default ADR 0019 states, so live runs were admitted under the presets' `xynthex-m2/1`, whose pre-trade figures fill every resting order at its limit and value the position at the mark: a bid under the mark (an offer over it, an option sold over its mark) counted `|mark - limit|` as collateral, which pays the order's whole initial margin from 10 % away. That gain does not exist when the order fills, since a bid at half the mark fills when the market has come down to it. The same holds on the dated futures and on short options. New margin rule `xynthex-m2/3` (`MarginRule::M2V3`), now the `serve` default for every preset: `xynthex-m2/2`'s admission (each order's loss `max(0, d_o)`, the filled line's initial margin at the mark, so a favourable limit never lowers the requirement and an unfavourable one adds its loss), and at each collateral view an account that is not `Healthy` loses its resting orders that are not risk-reducing (reason `ReduceOnly`). A resting order's fill is never checked again, so before this an order admitted at the marks of then still filled after the marks took the account below maintenance, deepening the loss of an account that may only reduce risk, and with liquidation off (the `serve` presets) nothing cancelled it. `scenario.margin_rule` takes `m2_v3` (the default) or `m2_v2`, and refuses `m2`. `xynthex-m2/1` and `/2` are unchanged, so every run recorded under them replays and re-simulates as it ran; new runs record `xynthex-m2/3` in their manifests, and their ids and hashes differ from 1.2.22's for the same seed. The rule is not in the soft continuity identity, so the first run after the upgrade continues `carry.json` and `account_carry.json`. The web app's order ticket repeats `xynthex-m2/3` as `xynthex-m2/2` (preview, largest size and liquidation price; `M2_V3_RULE`), pinned by new venue vectors in `frontend/test/vectors/preview.json`. The account's `im` stays the initial margin of its positions (ECON 11.1); a resting order's margin is in the admission figures the ticket shows.
- The web image no longer serves source maps (QA N26): the bundle was built with `sourcemap: true`, so `/assets/*.js.map` answered 200 with every source file in `sourcesContent` and each chunk ended with a `sourceMappingURL`. The build makes none (`build.sourcemap: false`) and the web image drops any `.map` left in `dist`; nothing in the frontend tooling or tests read them.
- A mass cancel naming an instrument the run does not list is refused `UnknownInstrument`, as a new order or a trigger on it is (QA N27): `DELETE /api/v1/orders?instrument=9999` answered 200 `accepted` with `orders` 0. The venue now answers `MassCancelRejected` with the new `CancelReject::UnknownInstrument` (S1 0, stable tag 3), so REST answers 422 `rejected` with a `massCancelRejected` report, the WebSocket `massCancelRejected` with `reason` `UnknownInstrument`, SBE `MassCancelReport` `outcome` 1 with `reason` 0, and FIX the `r` with `531 = 0`, `532 = 1` and `Text` `UnknownInstrument`, as its edge already answered an unknown instrument. A mass cancel with no instrument, or on a listed one with nothing open, is unchanged. A run recorded before that holds such a mass cancel replays differently under the new core, as any core change does (`verify --allow-core-drift`); no golden moves.
- Reject reasons are PascalCase in every REST answer (QA N28): a `triggerRejected` report in `reports` named its reason in the WebSocket's camelCase (`DELETE /api/v1/triggers/{clOrdId}` answered `reason` `UnknownTrigger` with a nested `"reason":"unknownTrigger"`). REST now serves it as `UnknownTrigger` there too, as every other reject reason (`ZeroQuantity`, `UnknownOrder`); cancel reasons (`cancelReason`, a `triggerCancelled`'s `reason`: `requested`, `massCancel`) stay lower camel everywhere. The mapping is made when the REST answer is built: the WebSocket's `triggerRejected` keeps its published camelCase names, SBE and FIX are unchanged, and stored reports and tapes hold the core's enums, so no recorded byte changes.
- The web server answers `/robots.txt` and `/favicon.ico` with real files and a path that names a file the build does not hold with 404 (QA N29): they, `/.env` and `/.git/HEAD` got the app's `index.html` (200 `text/html`). `robots.txt` allows the app and disallows `/api/` and `/auth/`; `favicon.ico` (16, 32 and 48 px, from the SVG icon) is named by `index.html` beside `favicon.svg`. nginx keeps the app fallback for paths with no extension and no segment starting with a dot (the app routes by hash), and answers any other missing path 404.
- CORS on `/api/v1` announces every method the API uses: `Access-Control-Allow-Methods` was `GET, POST, OPTIONS` while the order writes use `PUT` and `DELETE`; it is now `GET, POST, PUT, DELETE, OPTIONS`. The origin is still the one configured (`XYNTHEX_CORS_ORIGIN`).
- The web CSP no longer allows a plain `ws://` socket on the public host: `connect-src` named `ws://$http_host` beside `wss://$http_host`. The `ws:` entry is now added only on a local development host (`localhost`, `127.0.0.1`, `[::1]`, `*.localhost`), so `docker compose up` over plain HTTP still connects; `'self'` covers a same origin socket elsewhere in current browsers.
- `POST /api/v1/orders` with `reduceOnly` `true` on the spot book is 400 `Unsupported` with `param` `reduceOnly` and a `detail`, as other fields that do not apply are: spot holds balances and no position, so the venue's `ReduceOnlyWouldIncrease` (422) did not say what was wrong. The WebSocket, FIX and SBE keep the venue's answer (`ReduceOnlyWouldIncrease`), so their clients see no change; reduce only triggers on spot are unchanged.

## [1.2.22] - 2026-12-20

### Fixed

- In production the arbitrageurs of the live market never started a package, so no arbitrage leg was ever sent. Four causes: a relation arbitrageur refused every cash and carry and perpetual basis of a package that is not a whole XYZ, because arbitrage-rs counts a package in whole contracts and spot's contract (1 XYZ) trades in lots of 0.001 XYZ; it read only the best level of each book, which holds fewer lots than most packages; it evaluated the perpetual only after the first funding record, which one 20 minute run in 24 sees; and in a market quoted around consistent marks the best edge left (about 4 to 8 bp for a calendar, a perpetual basis or a cash and carry; a parity's is negative) never covered two taker fees of 5 bp. The live taker population now has arbitrage desks' terms (`TakerProfile::arbitrage`, `ArbitrageSpec`): its parity and relation arbitrageurs take at a 1 bp taker tier of their own (new `Ledger::set_taker_tier`: when the account takes, the tier's rate replaces a higher instrument rate on the same basis, an option's cap included; makers, every other account and the published schedules are unchanged), and the relation arbitrageurs count one contract a lot (`RelationArbitrageur::with_lot_contracts`), read the levels a package sweeps instead of the best level, and read the venue's rate of a zero premium until the first funding record. Each arbitrageur keeps its threshold, size, latencies, scan interval and packages a run. Measured with `examples/takers_probe.rs` (new `--strikes` and `--arbitrage 0`) over 20 minute runs of seeds 1 to 16: 15 to 20 relation packages a run, both legs filled in all but one or two, from about the fifth to the twelfth minute and at most about two a minute, against none before; the fastest desk (calendars and the perpetual basis) takes them, the desks with thresholds of 5 to 10 bp wait for larger dislocations, and the parity desks still find no positive edge. Recorded in a new R-FULL fundamental block version, 17 (`RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`: version 16's bytes followed by the tier); a profile without the terms keeps version 15 or 16 byte for byte, so every run recorded before replays and re-simulates as it ran. Run ids and hashes of new `seconds` and `short` runs differ from 1.2.20's for the same seed; B4, R-M3 (whose relation arbitrageur keeps its whole contracts and best levels), the library and `continuous` are unchanged. The terms are not in the soft continuity identity, so the first run after the upgrade continues `carry.json`.

## [1.2.21] - 2026-12-20

### Fixed

- `POST /api/v1/orders` took a market order with a `tif` (`ioc`, `gtc`...) and ignored it, though a market order has no time in force and one with a `price` is refused. A `tif` on a market order is now 400 `Unsupported` with `param` `tif` and `detail` "absent for a market order, which has no time in force", as the trigger route answers a `tif` on a market child. The WebSocket `newOrder`, SBE `NewOrder` and FIX `D` always carry a time in force and keep ignoring it on a market order (the web app sends its ticket's `ioc` with a market close); the design document now says so (QA N24).
- `GET /api/v1/candles/{key}` and `GET /api/v1/index` answered an unsupported timeframe (`tf=2h`) with a bare 400 `Unsupported`. The 400 now names the parameter in `param` with what it takes in `detail`, as the other routes do: for `tf` the supported timeframes (`1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d`), and likewise for `from`, `to` and `limit`.
- The "A new version is available" notice missed a deploy that changed only the CSS: it compared only the name of the served page's entry script with the running one. It now also compares the entry stylesheet (`/assets/index-*.css`), and a change of either shows the notice (QA N23).

## [1.2.20] - 2026-12-19

### Added

- An order session can be taken over. An account has one order session at a time, and another browser tab or device of the same account may hold it; a new open was then refused with `SessionLimit`. WS `openSession` takes an optional `"takeover":true`: when the account is at its session limit, the gateway closes the account's session held by the other connection (as that client's logout, so its cancel on disconnect cancels its open orders) and opens the new one once that close is seen. The core sees a close followed by an open, as before, and nothing new is taped; the open is never refused by the core. Only sessions of the account the token proves are closed, never a REST session; without the flag nothing changes. The connection whose session was taken over receives `sessionClosed` with `closeReason` `takenOver` (`logout` in the stored reports). In the web app, a `SessionLimit` refusal in the order ticket now offers **Take over session**, which says that the other tab or device loses its session and that its orders are cancelled when its cancel on disconnect is on (gateway.md 5.2 step 2a, 13.8.4).

### Fixed

- In production 1.2.19 a user could not trade while another tab with the same account held the order session: since 1.2.16 a tab reopens its session by itself at each run change, and the ticket showed "Session busy (SessionLimit)" with **Close connection**, which only closed the user's own connection, so the next **Open order session** was refused again. The ticket offers **Take over session** instead (above). A tab whose session was taken over says "Your order session was taken over by another tab or device" and does not reopen it by itself, neither at once nor at the next run change, until the user opens it there again, so two tabs no longer take the session from each other. The reopen at a run change never takes over: on `SessionLimit` it leaves the choice to the ticket's button.

## [1.2.19] - 2026-12-19

### Added

- A tab left open after a deploy kept the old web app until it was reloaded. It now reads the page the server serves every five minutes, and when the tab is shown again, and when that page loads another release than the one the tab runs (the name of its entry script, which carries a content hash), a small notice in the bottom right corner says "A new version is available" with a Reload button and a Dismiss button. The page is never reloaded by itself, so an order being typed is not lost; a dismissed notice comes back only for a later release. No server change.

### Fixed

- The chart switched to a timeframe with few bars (XYZ-PERP from 15m to 1d: six daily bars) kept the spacing it had, so the bars stood 1 or 2 px wide against the right edge and most of the width was empty. When the timeframe changes, and on the chart's first bars, the bars are now fitted to the width: few bars are drawn wider (at most 48 px a bar), many keep the default spacing with the newest bar at the right. Within a timeframe the fit follows new bars, a page of history and a resize only while the user has not zoomed; a zoom of the user's is kept until the timeframe changes (QA N22).

## [1.2.18] - 2026-12-19

### Fixed

- The API keys panel said the Account scope covers reading the account; a Trade key reads its own account (balances, positions, fills) as it always did, and Account is for managing the account (keys, deposits, profile, COD). The scope help now says so (QA N20).

## [1.2.17] - 2026-12-19

### Changed

- The live market's traded volume varies over time instead of being almost the same in every bar (`serve` presets `seconds` and `short` only). One market activity factor (`ActivitySpec::live`, new `xynthex_scenarios::activity` and `xynthex_kernels::activity`) scales the order rate of the noise traders and the limit order takers: a regime in log space (Ornstein-Uhlenbeck, 10 minute half life, about 0.3 to 2.5 times the average rate), Hawkes like bursts after an index move of more than 3.5 bp in one second or an input that trades 25 lots of the perpetual or 450 lots of spot (60 s half life), and a modest season by UTC hour (1.25 at the 08:00 settlement, 1.2 at 14:00, 1.15 at 20:00, 0.76 at 03:00 and 04:00), normalised so the average volume an hour stays about the same; the rate is held between 0.15 and 6 times the base. Measured on four 4 hour runs of `seconds` (seeds 7, 11, 23, 31, from 09:00 UTC) against two of 1.2.15: the coefficient of variation of the perpetual's volume per 1 minute bar goes from 0.06 to between 0.44 and 0.64, per 15 minute bar from 0.015 to between 0.35 and 0.54 (spot: 0.11 to about 0.45, and 0.03 to about 0.35). A taker draws its next gap as before, scaled by the factor at its wakeup (`NoiseTrader::set_rate`, `LimitTaker::set_rate`), and the factor draws on its own seeded stream whatever the instants it is read at, so a run replays, re-simulates and replays through checkpoints to its hashes. Recorded in a new R-FULL fundamental block version, 16 (`RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`: version 15's bytes followed by the activity); a taker profile without an activity keeps version 15 byte for byte, and every run recorded before replays as it ran. Run ids and hashes of new `seconds` and `short` runs differ from 1.2.15's for the same seed; B4, R-M3, the library, `continuous` and `MarketProfile::LIQUID` are unchanged. The activity is not in the soft continuity identity, so the first run after the upgrade continues `carry.json`. Load: about the same on average (in those runs 1 to 3 % more inputs, 1 to 7 % more tape and 0 to 3 % more CPU than 1.2.15, the morning hours being a little busier than the day's mean), more while the factor is high: the takers' flow is at most 6 times its average, which, extrapolated from the same figures, is about 1.4 times the inputs and CPU and 1.9 times the output tape of the average for as long as it lasts. `examples/takers_probe.rs` prints the volume per 1 minute and 15 minute bar and its coefficient of variation (`--activity 0` for the flat population).

## [1.2.16] - 2026-12-19

### Fixed

- After a run change the order ticket could lose its Buy and Sell button for good: it said "Reopen the order session from the notice above to trade", and that notice, under the top bar, was easy to miss, so a user could not trade again in the new run. The web app now reopens the order session by itself in the new run when it was open at the end of the previous one (not closed by the user), with the same Cancel on disconnect choice, once the new run is live (a run in `starting` takes no session). The reopen is tried once: a busy refusal is retried as any open's, and after any other refusal the order ticket shows its own **Reopen order session** button. The ticket now always has that button when the session can be reopened, and the run change notice only informs (balances and positions carry on, open orders were cancelled) with Dismiss; it has no Reopen button any more.

## [1.2.15] - 2026-12-19

### Changed

- Your fills on the chart are one marker per bar and side, an arrow with B or S and the quantity filled on that side in that bar (for example `B 1,000`), instead of one arrow per fill stacked up the bar.

## [1.2.14] - 2026-12-19

### Fixed

- The chart, switched to another instrument at a timeframe above one second, showed only the bars folded from the one second history (two hours: about eight bars at 15m) until a reload. The chart asked for the timeframe's history before the instrument's first message, when the store had no state for it, and the ask was dropped; it is now kept and applied when the state is made, so the timeframe reads its own history from the server.

## [1.2.13] - 2026-12-19

### Changed

- The live market (`serve` presets `seconds` and `short`) has several market makers on every linear book instead of one, so a book no longer empties on a large order. The new profile `MarketProfile::LAYERED` keeps the base maker of each book (ten levels, 1 bp half spread) and adds a roster of makers, each its own bot and account and no two alike in levels (10 to 100 a side), level spacing (1 to 20 ticks), size (1 to 25 lots on the perpetual, one ladder growing with distance), half spread (0.5 to 20 bp), inventory skew and inventory limit (1,000 to 1,000,000 lots; a maker's account is endowed for its limit): six more on the perpetual, three on the spot book and on each future. XYZ-PERP rests about 4,050 lots a side within 2.2 % of the mark (at most 100 before, and a side was empty at some instant of every 20 s interval of a measured run), inside the 5 % price band of ADR 0027. A maker rests a filled level again 5 to 250 ms after the fill instead of at the next mark, deep makers move their ladder only when the mark has moved past a threshold, and the makers of a book requote in two passes so none trades with another's stale quote. A market order of 150 lots now fills whole and leaves thousands of lots on the side it took.
- The live market's takers are varied (`TakerProfile::live`, the `serve` presets `seconds` and `short` only): 46 noise traders each with its own mean gap (0.1 s to 120 s), order size (1 to 500 lots, most small, the large ones slow and on spot and the futures), buy bias (350 to 650 per mille) and books (perpetual, spot, futures, options or mixed), about B4's 49 orders a second in all; three momentum and three mean reverting takers (new `xynthex_agents::signal_taker`) and four limit order takers quoting at or inside the spread with GTC orders cancelled at a timeout (new `xynthex_agents::limit_taker`), each with a position bound; four more parity arbitrageurs on the chains of other futures and four relation arbitrageurs (cash and carry, the perpetual basis, calendars), each with its own threshold, package, package bound per run and its own market data feed, order latency and report latency, from about 0.1 ms to about 0.5 s. Agent and account ids 4,001 to 4,400 (signal, limit, parity, relation; 3,001 to 4,000 left free), internal accounts endowed at each run and never carried. Recorded in the R-FULL fundamental block at version 15 with the makers' roster (below), so a run replays and re-simulates with its population; B4, R-M3, the library, `continuous` and every run recorded before are unchanged. `Arbitrageur::with_max_packages` and `RelationArbitrageur::with_max_packages` bound the packages an arbitrageur starts; A run with fewer noise traders than the profile (`noise_traders`) has its first ones; `scenario.bots.takers` in a `serve` configuration gives B4's identical noise traders in place of the profile. `examples/takers_probe.rs` measures the cost.
- A run with a roster of makers, a taker population or both records them in one new fundamental block version, 15 (`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`: version 14's bytes followed by the roster and the population, either empty when the run has none), and lists the extra makers' ids (10,001 to 10,056) and the takers' (4,001 to 4,400) in the agents block. Runs recorded before read back with one maker a book and replay as they ran. Run ids and hashes of new `seconds` and `short` runs differ from 1.2.12's for the same seed; every other preset and scenario (B4, R-M3, the library, continuous, lockstep, `MarketProfile::LIQUID`) is unchanged. The first run after the upgrade continues `carry.json` and `account_carry.json` as before: the soft continuity identity includes neither the roster nor the takers, and every maker's and taker's account is internal, so none is carried.
- Load of a live run with the roster and the takers, about 1.35 times the inputs and 1.3 times the tape of 1.2.12's: on the bench host a 120 s run of `serve` at speed 1 takes 187,817 inputs against 138,439, 57.9 MB of tape against 45.2 MB (about 1.7 GB an hour against 1.4 GB), 68.6 s of CPU against 44.7 s (about half a core) and 231 MB of memory against 184 MB. Size the runs volume and its retention accordingly.

### Fixed

- `GET /api/v1/fills?runId=` answers a `runId` that is not a UUID (`nope`) with 400 `Unsupported`, `param` `runId` and a `detail` saying what it takes, as the other parameters; a well formed id the history store does not know stays 404 `UnknownRun` (QA 50). Hex digits are taken in either case.
- An earlier run's `latest` on `GET /api/v1/fills?runId=` is the account's last store position of that run as the run served it, not its last stored fill's (QA 50): the run's end writes each external account's last report `acctSeq` into the history store (`account_runs`), so a run whose last report was not a fill (live `through` and `latest` 10, last fill 9) answers 10, and a client that saved `through` 10 asking `from=11` gets an empty page with `latest` 10, as live. A run stopped without ending (`interrupted`) keeps its last stored fill's `acctSeq`.
- The chart shows the whole stored history at every timeframe, not two hours: a timeframe above one second now reads its own bars from `GET /api/v1/candles/{id}?tf=<tf>` (earlier runs included, from the history store) instead of folding the 7,200 one second bars the client keeps, so 15m showed about 9 bars and EMA 20/50, Bollinger, RSI and MACD said "needs N bars". The newest 500 bars or more are read on opening the timeframe, older pages as the chart is scrolled back (up to 10,000 bars per timeframe); the live trades merge into the newest bar at the answer's cut (`instSeq`) as before. The timeframe selector adds 1h, 4h and 1d.
- An expiry whose 30 minute settlement window crosses a run change settles at the TWAP of the whole window, not of the run that holds the expiry (ADR 0025 addendum, QA 49 N19: the 2027-01-07 1045-C settled at 1055.073951, the TWAP of 07:48 to 08:00, where the window's was 1058.437405). `carry.json` records, per open window, its start and the count and exact sum of the fixings taken so far; the next run carries them in its manifest (carry block version 3, only when a window is carried: every other run keeps its manifest, run id and hashes) and starts the window from them, across as many runs as the window spans. The expiry's definitions show the full `settlementWindow` with `listingTime` at the window's start, the `fixing` messages number the samples on from the carried count, and forwards and marks use the whole window. The sample at a run's start is its initial index (the previous run's last); after a stop or a deploy inside the window, the seconds before the next run's start are fixed at that index too. A run that does not continue (or declares its start or `s0`), or a carry from an older build, cuts the window to the run as before.

## [1.2.12] - 2026-12-17

### Added

- Fills of earlier runs stay readable (ADR 0026 addendum, QA 48): the history store now keeps each external account's fills and auto-deleveraging closes (symbol, side, liquidity, price, qty, fee, realised PnL, simulated time and the report as served), funding payments and settlements of every run, keyed by account, run and output. `GET /api/v1/fills?runId=<id>` serves an earlier run's fills with the same fields, paging and `acctSeq`s as that run served them (404 `UnknownRun` with `param` `runId` for an id the store does not know; without `runId` nothing changes), and `GET /api/v1/runs` lists the runs newest first with their status and wall clock and simulated start and end, paged with `before`. The hub writes the rows through the history writer's bounded channel, outside the core: no replay, manifest or hash changes. A rebuild does not recreate them.
- `GET /api/v1/account` has `previousRun` for an account carried from the run before: that run's id and the account's realised PnL, fees and funding there, recorded in `account_carry.json` when the run ends (an optional `totals` per account, display only: it never reaches the next run's configuration or manifest).
- `history.retention.account_rows` in the serve configuration: fill rows, and cash rows, kept per account across runs (100,000 each by default; null keeps all). `/api/v1/status` reports `history.accountDropped`.

### Documentation

- REST orders states that `PUT /api/v1/orders/{orderId}` and `PUT /api/v1/client-orders/{clOrdId}` take both `price` and `qty`: a replace is a full cancel and replace, as FIX `35=G` (QA 48).

## [1.2.11] - 2026-12-17

### Changed

- Option strike spacing snaps to a round step (economics.md 3.7, QA 44): the spacing derived from the carried index (`S_0 * bps / 10000`, 100/250/500 bps by days to expiry) is rounded to the nearest of 1, 2, 5, then {1, 2, 2.5, 5} x 10^k, nearest in ratio. A run continued at 1,100 now lists strikes 10/25/50 apart instead of 11/28/55; at 1,500 they are 20/50/100. Fresh runs at 1,000 list the same strikes as before. Carried strikes off the round lattice stay listed (1.2.8).

## [1.2.10] - 2026-12-17

### Fixed

- No trade prints more than 5 % away from the mark on the spot book, the futures and the perpetual (ADR 0027, QA 44): a market sell that arrived while the makers' bids were swept took its collar from the best bid left, a far resting buy, and printed there (XYZ-PERP at 900.00 under a 1,038 mark). Every order on a linear book is now banded around the instrument's last mark: a buy may not be priced above `mark * 1.05` nor a sell below `mark * 0.95`. A resting order or a replace beyond the band is rejected `PriceBand`; a market order, an IOC or a FOK is clipped to it and its remainder cancelled with the new reason `PriceBand` (WS `priceBand`, FIX 58 `PriceBand`, SBE `cancelReason` 12), or rejected `PriceBand` when nothing inside the band can trade. Bots, liquidations and trigger children go through the same check.

## [1.2.9] - 2026-12-17

### Fixed

- A carried position settled at the run change (its expiry passed between runs) is no longer silent: the new run's account `settled` rows (REST `GET /api/v1/account`, WebSocket account view) show it with lots, price and cash and a new `atRunStart` field naming the symbol, and the run change notice adds "N position(s) settled at the run change" (ADR 0026, QA 44).

## [1.2.8] - 2026-12-17

### Fixed

- A carried option position keeps its instrument when the next run recentres the chain: the run's first listing also lists the carried strike (call and put) in its expiry's chain, with the same symbol, so the position is carried instead of settled early at its exercise value. Early settlement is left for a carried expiry that passed between runs (ADR 0026).
- `release-metadata-selftest` derives its cases from the workspace version instead of a hardcoded 0.1.0.

## [1.2.7] - 2026-12-16

### Added

- `POST /api/v1/orders` takes `symbol` in place of `instrument` (with both, they must name the same instrument, else 400 with `param` `symbol`), and `GET /api/v1/instruments` answers the `runId` its ids belong to, so a client never trades the instrument an old id names in a new run (QA 37b).

### Changed

- Accounts keep their balances and open positions from one run to the next (ADR 0026): each run that continues the previous one starts every account with the cash, XYZ and positions (lots, basis, entry price) it ended with, matched by symbol; REST, WebSocket and the account views show them from the run's start. Open orders and triggers end with their run; fills and sequence numbers start afresh. A position in an instrument no longer listed is settled into the cash at the last index. The run change notice and the login page say so.

## [1.2.6] - 2026-12-16

### Changed

- Runs contain expiries: a run lists every expiry after its start and settles the ones its span holds, at 08:00 UTC of the simulated calendar (ADR 0025). Resting orders and triggers on the expiring instruments are cancelled with reason `expired` (FIX 58 `Expired`, SBE `cancelReason` 11), open positions close at the settlement price (the TWAP of the index fixings over `settlementWindow`, cut to the part inside the run when the run starts inside the window), the instruments turn `Expired`, and the next date is listed at the same instant. Until now the series that would expire in a run was left out of it and never settled.
- An order on an expired instrument is rejected `NotActive`; an instrument id the run never listed is `UnknownInstrument`.

### Documentation

- Runs (web accounts guide), REST orders, deploy, gateway 13.1 and economics 3.6 describe settlement inside a run.

## [1.2.5] - 2026-12-16

### Fixed

- "Realized this run" (Positions, the Portfolio card and the sealing tile) no longer reads 0.00 when the page did not see the run's fills (orders by REST, or with the web order session closed): the account store notices position changes its fills do not explain, and the total then falls back to the open positions' rPnL net, labelled "open positions only", or reads "n/a" with the reason (QA 41).

## [1.2.4] - 2026-12-16

### Changed

- The "New run started" notice and the login page say what a new run does: prices carry on, and each account's balances are reset to its starting funds, with no positions or orders.

### Fixed

- The sealing summary's rPnL tile takes its colour from the rounded value, like the rows: a loss under half a cent no longer reads 0.00 in red (QA 40).

### Documentation

- Runs: a new "Runs" section in the web accounts guide: run length (a deployment setting), what carries over and what resets, no expiry falls inside a run (an expiry the schedule would contain is skipped and never settled), instrument ids are renumbered each run (match by symbol), and the run change signals (`/api/v1/status`, WebSocket `runStatus`/`runEnded`, REST `RunEnded`).

## [1.2.3] - 2026-12-16

### Fixed

- Positions fits its panel at 1054 px: the actions column no longer covers rPnL net; a table wider than its panel scrolls inside it, and the Portfolio panels scroll at every width (QA 38).
- After sending a position's Close, the ticket gets back what it held before: side, type, price, quantity, TIF, Reduce only and the Stop tab with its fields (QA 38).
- "Realized this run" (Positions, the Portfolio card and the sealing tile) shows the open positions' rPnL net from the account view when the run's fills are missing, labelled as open positions only (QA 39).
- The TP/SL form says why Place waits, naming the field, e.g. a price off the tick (QA 39).

### Changed

- Every 400 of the REST order routes names the field: optional `param` and `detail`, `outcome` and `reason` unchanged; a body or query that is not the route's JSON answers the documented order answer shape. Enum values (side, ordType, tif, source, op) are accepted in any case; a non numeric order or client id in the path is a JSON 400 (QA 39).

## [1.2.2] - 2026-12-16

### Fixed

- A position's Close button prepares the close from any ticket mode: a Market order on the opposite side for the position's size, with Reduce only checked; from the Stop tab it used to keep the stop, its trigger and its size (QA 37).
- After a new run, Positions shows the average entry, uPnL and rPnL from the account view's position rows, without reopening the order session; the fills derivation stays as a fallback (QA 37).

### Changed

- The web's realized PnL column is labelled "rPnL net": the API's `realised` minus `fees` (QA 37).

## [1.2.1] - 2026-12-16

### Changed

- `GET /api/v1/positions?includeGreeks=true`: the per underlying `greeks` totals are the portfolio's: spot, future and perpetual positions add their delta (gamma, vega and theta 0); in 1.2.0 they held options only (QA 35).
- A bad query parameter on `/positions`, `/positions/{positionId}` and `/fills` still answers `400 Unsupported` and now names it: optional `param` and `detail` fields. `kind` is accepted in any case (QA 35).
- `GET /api/v1/positions/{positionId}` with an id that is not a position id is `400` (`param` `positionId`), not `404` (QA 35).
- With per position margins, every position row carries `im` and `mm`, `"0"` for spot and long options (QA 35).
- The login's remember checkbox and the temporary account's logout dialog say what the session does: the browser cookie keeps a temporary account signed in after the tab closes (QA 34).

### Fixed

- A reduce only trigger is cancelled (`ReduceOnly`) once its position closes or flips, on every protocol; before, a stop left from a closed position stayed armed and could close the next position (QA 34).

### Documentation

- The unit of every numeric field of `/account`, `/positions` and `/fills` (OpenAPI and a units table in the user guide); what the account's `seq` and `collateral.seq` each follow; unknown query parameters are ignored (QA 35).

## [1.2.0] - 2026-12-16

### Added

- `GET /api/v1/account`: the account view in one answer at one `seq`: collateral totals (cash, XYZ, equity, collateral, `im`, `mm`), the last liquidation, the last settlements and the number of open positions (#38).
- `GET /api/v1/positions`: open positions with their economics (lots, basis, entry price, mark, unrealised and realised PnL, fees, funding, margin); filters by instrument, underlying and kind; a list of ids (`positionId` repeated or `ids=a,b`, at most 200, unknown ones in `missing`); keyset paging (`limit` up to 1,000, `cursor`); `includeGreeks=true` prices option Greeks with totals per underlying (#38).
- `GET /api/v1/positions/{positionId}`: one position, with `includeGreeks`; an unknown or flat position is `404 UnknownPosition` (S1 34) (#38).
- `GET /api/v1/fills?adl=true` adds the ADL closes (#38).
- WebSocket collateral messages carry each position's economics (no Greeks) (#38).
- Option Greeks: Black 76 at the mark's forward with the IV implied from the mark; delta in underlying units, vega per volatility point, theta per day (ADR 0024).

### Fixed

- Instruments a venue is built with now have specs in the hub, so their margins and economics are reported.

## [1.1.6] - 2026-12-15

### Changed

- The temporary account's sign-in token says plainly when it expires, even if you trade with it (QA 32).

## [1.1.5] - 2026-12-15

### Added

- A temporary account can create a sign-in token from Account > Profile ("Sign in again later"): paste it in the login's token field to come back to the same account until it expires.
- Logging out of a temporary account asks first, since it deletes the account.

### Fixed

- Cancel while connecting no longer logs out (and so no longer deletes a temporary account); the login offers to resume the signed in account.
- An active temporary account's session cookie is renewed with each gateway token; before, the browser dropped it 24 h after sign up.

### Documentation

- One net position per account and instrument (one way mode); hedge mode is tracked in #35.

## [1.1.4] - 2026-12-15

### Fixed

- After the one automatic reload a stale chunk causes, the order book opens the view that asked for it (Depth) instead of Book (QA 30).
- During a deliberate reopen of the order session, the screen reader status says "orders opening", not "orders reconnecting" (QA 30).

## [1.1.3] - 2026-12-15

### Fixed

- Reopening the order session right after closing it no longer shows `SessionLimit` and a 30 s wait: the web opens the new session on a new connection, since a connection's one logon is spent by its first open (QA 29).

## [1.1.2] - 2026-12-15

### Fixed

- REST order entry has its own session slot on every account, whatever release created it: a web session and a REST session no longer refuse each other with `SessionLimit` (QA 90). Outside the core `max_sessions` now counts interactive sessions (web, WS, FIX, SBE); each run adds the REST slot (ADR 0022).
- `/auth` request bodies are strict: an unknown field, a wrong type or invalid JSON answers 400 `{"error"}` naming the field, a missing JSON content type 415; camelCase aliases `cancelOnDisconnect`, `ttlDays`, `applyNow` are accepted (QA 91, 92).
- A valid key without the `trade` scope gets 403 `MissingScope` on `/api/v1` instead of 401; REST trigger rejects answer a PascalCase `reason` (QA 92).

### Added

- `POST /auth/api-keys` answers `"capped": true` when the key's lifetime was shortened (QA 93).

### Documentation

- IOC and FOK orders that trade nothing answer 422 `BookRefused`; market data needs a key (QA 94, 95).

## [1.1.1] - 2026-12-15

### Fixed

- Serve: the 1.1.0 container hung at start. Each external account has two sessions (one for REST), and the entrypoint declared one FIX CompID, which the FIX edge refuses; the entrypoint now declares ACC<account> and ACC<account>-2, the configuration check refuses fewer CompIDs than sessions before a run starts, and a listener that fails once the run has started ends serve at once instead of waiting for ever.
- Frontend: a tab opened before a deploy no longer goes blank when the trading screen's files are gone: it reloads once, then shows "Xynthex was updated" with a Reload button.

## [1.1.0] - 2026-12-15

### Added

- Orders: post only (rejected with PostOnlyWouldCross instead of taking liquidity) and reduce only (rejected with ReduceOnlyWouldIncrease; resting reduce only orders the position no longer covers are cancelled) on plain limit and market orders, over WebSocket (postOnly, reduceOnly), FIX (ExecInst 6 and E), SBE (schema version 4, NewOrder.execInst bits 0 and 1; version 3 frames still decode), REST and the web ticket (#20, #21).
- Orders: mass cancel of the session's own orders, optionally by instrument, side and with triggers, over WebSocket (massCancel), FIX (q answered by r), SBE (templates 107 and 130) and REST (DELETE /api/v1/orders); the web Cancel all uses it (#22).
- FIX: OCO groups for trigger orders with the custom tag OcoGroup (20021) on D and 8 (#23).
- REST order entry with an API key: place, list, query, replace and cancel orders by order id or client order id, place and cancel triggers, list fills and close the REST session (/api/v1/orders, /api/v1/client-orders, /api/v1/triggers, /api/v1/fills, /api/v1/session). A repeated clOrdId returns the first answer. The REST session has its own slot per account and cancels its orders on close (#24).
- Account API with an API key: API keys carry scopes (trade, account); GET /auth/me, PATCH /auth/account, list, create and revoke API keys and deposit work with a bearer key that has the account scope, never granting more scopes or a later expiry than the key that asks (#25).

### Changed

- FIX: a logon must use SenderCompID ACC<account> (or ACC<account>-<n>) for the account it names; any other is logged out NotAuthorized (#28).
- Order entry is rate limited per account and per client address across WebSocket, FIX, SBE and REST writes (defaults 50 per second, burst 250, per account; 100 per second, burst 500, per address), and REST requests per account and address; over the limit REST answers 429 with Retry-After, WebSocket an edgeReject RateLimited, FIX reason 99 and SBE reason 6 (#27).

### Fixed

- Revoking an API key, or deleting a guest account, closes its open WebSocket, FIX, SBE and market data sessions at once; revocations survive a run change (#26).
- Frontend: an option's break-even title shows the exact value.
- Scenario golden tests no longer depend on the release version.

## [1.0.16] - 2026-12-15

### Fixed

- Frontend: in the compact trade layout the order ticket's fields scroll inside their own box above a fixed action bar, so no row (the IM · FEE breakdown included) ever sits under Send or Place and the button keeps one position in every ticket state.
- Frontend: a partly fillable market option order shows max loss and break-even for the part the book fills.
- Frontend: a market order's Max size shows the binding limit and its reason (book depth, margin, cash, held XYZ or max order size).

## [1.0.15] - 2026-12-15

### Fixed

- Frontend: the instrument header keeps its figures on one line and drops whole ones by priority when they do not fit (futures: Mark, Expiry, Basis, Index, Run change, Settlement, Run volume; perpetual: Mark, Funding, Index, Run change, Run volume); the hidden ones are listed behind a "+n" button. 1.0.14 clipped them, hiding a future's expiry. Under 1563 px the run pill leaves out the run id (in its title) and the wordmark goes; under 1100 px the account chip shows its icon.
- Frontend: a Market order's IM · FEE breakdown estimates the fee, initial margin, collateral after and max size from the book walk, as Limit does from its price.

## [1.0.14] - 2026-12-15

### Added

- Frontend: a dated future's header shows its expiry (date, UTC time and time left on the simulated clock), its basis (mark minus index, also in bps) and how it settles (cash, against the index TWAP before expiry).
- Frontend: a market option ticket estimates the premium from the book ("Premium (est.)"), with max loss and break-even; a book that cannot fill the whole quantity is noted, for options and for the perpetual and futures notional alike.

### Fixed

- Frontend: the terminal's Account events tab lists fills like the Portfolio panel (one list in both places), comes back after a reload, and "This instrument" filters by each event's instrument; fill lines name the instrument.
- Frontend: options with no invertible implied volatility (deep in or out of the money) show greeks from the smile at their strike on both legs, in italics, instead of "–" on one leg and a noise IV on the other; deep in the money calls show delta 1.00 and puts -1.00.

## [1.0.13] - 2026-12-15

### Fixed

- Frontend: on phones the login footer follows the endpoints instead of running over them, and the terminal's footer strip stays on one line ("Built by QuantStratum" is left out under 560 px).

## [1.0.12] - 2026-12-15

### Fixed

- Frontend: the login page's documentation link moves to the right of the "Connect your client" heading, so the pitch keeps its height and does not reach the footer on windows shorter than 757 px.

## [1.0.11] - 2026-12-15

### Added

- Frontend: the login page links the documentation site (https://xynthex-docs.quantstratum.com) from the pitch, and every page's footer links it too.

### Fixed

- Frontend: Place TP/SL stays disabled until a take profit or a stop loss is set, with "Set a take profit or a stop loss" on a fixed line and as its tooltip.

## [1.0.10] - 2026-12-15

### Fixed

- Frontend: the account panel under the chart has a fixed height whatever the active tab or message; its content scrolls inside, the tab bar and the chart never move, and a refused Modify reports on a fixed line in the row with the field outlined.
- Frontend: the ticket, Modify and TP/SL validate the same way and with the same messages: inline while typing, one fixed line per field, and the action button disabled while a field is invalid; prices of 0 or below are refused in TP/SL too.
- Frontend: the options chain forward detail (forward, index, neighbouring strikes) reaches assistive technology; the label keeps 2.5 px from the ATM badge by every box.

## [1.0.9] - 2026-12-15

### Fixed

- Frontend: the Add funds amounts keep exactly what was typed or pasted; anything other than a whole number is marked "Whole numbers only" and Deposit, the steppers and the quick adds stay disabled (1.0.8 stripped characters and could turn 1.5 into 15). Every numeric field was audited: none changes the magnitude of what was entered; TP/SL prices are flagged while typing; the admin bot counts are validated text fields instead of number inputs.
- Frontend: the options chain forward label keeps clear of the ATM badge, shows its detail on hover, and the ATM strike cell describes it for assistive technology.

## [1.0.8] - 2026-12-14

### Fixed

- Frontend: ticket confirmations are compact and never cover the price or quantity fields; the far limit percentage comes from one value; the crossed stop preview shows the warning and the amount in full; Enter on a confirm moves focus to the safe button.
- Frontend: the options chain forward label shows only "F <price>" in the strike column (index in the tooltip) and covers no cell; folded indicator chips sit in their own strip under the chart; the legend toggle chevron turns.
- Frontend: the Add funds form accepts digits only, validates inline (the service's limit of 10^15 quanta per amount), keeps Deposit disabled while invalid, shows the lot equivalence for XYZ and reports results on a fixed line that moves nothing.
- Auth: the POST /auth/deposit description states the real limit (10^15 per amount, not 10^18).

## [1.0.7] - 2026-12-14

### Fixed

- Frontend: the options chain's forward marker is an overlay on the edge between strikes; rows no longer shift when the forward crosses a strike, so a click on a price always lands on the intended row.
- Frontend: indicator panes keep at least 60 px; those that do not fit fold into chips the user can expand, instead of being squashed.
- Frontend: the instrument search matches words in any order (symbol parts, call/put and other kind aliases, strike, expiry as "05 jan"), exact and prefix matches first.

## [1.0.6] - 2026-12-14

### Fixed

- Frontend: a stop whose level is already crossed says so first, in the sell colour and in the title, and its estimate uses the last trade it will fill near, not the level.
- Frontend: a limit more than 5% from the mark shows "through the market" or "away from the market" under Send and asks for confirmation ("Edit price" / "Send anyway"); confirmations overlay the ticket instead of pushing its controls.
- Frontend: switching the ticket to Stop no longer moves its top rows.

## [1.0.5] - 2026-12-14

### Fixed

- Server: funding in the public venue follows the continuing sim clock. The `seconds` and `short` presets put funding instants and premium samples on the epoch grid (00:00, 08:00 and 16:00 UTC for 8 h); a run that starts on an instant pays it one second in, so an instant on a run boundary is paid exactly once. Recorded as fundamental block version 14; version 12 records replay as before. Goldens unchanged.
- REST: `GET /api/v1/funding/{id}` returns the perpetual's `predicted` funding (rate, premium, interest, next funding instant), the same value as the WS mark.
- Frontend: the order ticket's controls never move after an action: one fixed status line with the full text in its title.
- Frontend: on narrow or short charts the legend folds to one line and the price pane keeps at least 240 px; order tags sit against the price axis.
- Frontend: the account tab row shows whole tabs only, the rest in the "+N" menu.
- Frontend: the header keeps Mark, Index and Funding visible without an order session.

## [1.0.4] - 2026-12-14

### Fixed

- Frontend: one run change notice under the top bar replaces three stacked banners: what the account held, "Reopen order session" and "Dismiss"; the ticket no longer repeats the Reopen button.
- Frontend: an earlier run that could not be verified (or failed verification) is a warning mark on the run pill with the details in a popover, not a permanent red banner on every view and the login.
- Frontend: the chain's smile, skew, greeks and term structure charts size to their panels, so a notice never clips an axis.
- Frontend: the chart legend has a translucent panel with the position as its third row; order tags stay below the legend.
- Frontend: the order ticket has the same pattern at every window size (Limit, Market and Stop tabs; options under More); the ticket keeps its height and the book shows whole rows only; Close all stays visible on the account tabs.

## [1.0.3] - 2026-12-14

### Fixed

- Frontend: a run change no longer sends guest and Google users back to the login. The gateway token is renewed before it expires (and on tab focus, reconnect, or a NotAuthorized at hello), and "Try again" renews it instead of asking for a pasted token.
- Frontend: after a run change a notice says that positions and open orders do not carry over, with what the account held; the landing says prices carry on and accounts start each run fresh.
- Frontend: an order session refused with `IngressFull` (every client reconnects at run start) is retried with backoff; the header shows the real order session state, "market waiting" while the run is not live, and no 1970 clock.
- Frontend: while the next run waits for a verification, the starting card says which run and for how long.
- Server and frontend: the perpetual header showed a dash for its funding rate for the whole of a live run, which is shorter than the 8 h funding interval and so never publishes a funding record. A perpetual's WS `mark` now carries its predicted funding (`predictedFunding`: rate, premium, interest, next funding instant), and the header shows that rate with the time to the next funding. SBE and FIX are unchanged.
- Frontend: on windows 800 px tall or less the order ticket keeps its full height and the book shows the levels that fit; Stop is a ticket tab; advanced options fold under More; Size and Total are the book's column heads.
- Frontend: the account tabs show a fade and a "+N" control when some are hidden; the login card is centred with room above it; the Stop form's Place is a full size submit.
- Frontend: the TP/SL popover no longer moves its fields, caps Quantity at the position and shows the mark at the price's decimals.
- Frontend: the position label sits in the chart legend and order tags stack; "Scroll to real time" after panning, and the price pill always shows the latest price; the unused drawing tools are gone; Fills and Order history share one time format; the smile metrics fit.

### Added

- OpenAPI 3.1 descriptions generated from the code with utoipa: `GET /api/v1/openapi.json` and `GET /auth/openapi.json`, committed under `openapi/` and checked by tests.

## [1.0.2] - 2026-12-14

### Fixed

- Account modal: balance cards show the full amount with the unit beside the label; amounts too long for the card switch to compact notation with the full value in the tooltip, never an ellipsis.
- Ladder: the "max" reference is in XYZ, like the rows.
- Chain: the IV smile, skew and greeks panels fit a 757 px tall window, so the strike labels ("1,000") are no longer clipped.
- Copy buttons (endpoints, new API token) say "Copied ✓", or select the text and say "Press ⌘C" when the browser refuses the clipboard; announced to screen readers.
- Portfolio: the Collateral note says what counts: "USDC · XYZ (not collateral)" and the positions part when there is one.

## [1.0.1] - 2026-12-14

### Fixed

- Server: a new account's order session opened right after the welcome was
  refused with `SessionLimit` (the account snapshot and the open now have
  separate wait slots).
- Server: accounts opened at runtime (guest and Google sign-ups) got no
  collateral views; they are added to the hub's held views, and are kept
  and declared again across runs (no more `NotExternal` after a run change).
- Server: the subscribe snapshot carries the instrument's last mark and
  funding rate, so the perpetual's funding no longer shows a dash until the
  next funding event.
- Frontend: after a run change the market stream remaps what was watched by
  symbol and subscribes once the new run's definitions arrive (no more
  permanent "No book yet · Error"); deep links use the symbol (`#s=`).
- Frontend: sizes in XYZ everywhere (book, trades, depth, volume); zero PnL
  in a neutral colour; accessible names that match the visible values.
- Frontend: the order ticket's and stop form's submit never move under the
  pointer; kit selects in the stop form; "Edit trigger" / "Place anyway".
- Frontend: the Account modal is redesigned: opaque panel, balance cards,
  a Retail | Market Maker control that reads as selected, deposits with
  units and quick adds, an API key table (label, profile, last 4
  characters, created, expires) with an inline revoke confirmation, the
  new token cleared once revoked, and a proper modal dialog.
- Frontend: Trade and Portfolio share the account events timeline.
- Auth: the API key list returns the token's last 4 characters.
- Frontend: the order book reads as a ladder: one bar per level on a scale
  that does not saturate, with a Size | Total switch and own orders marked.
- Frontend: the Depth tab shows price levels, the mid, a size axis with its
  unit and a crosshair with price and total.
- Frontend: order lines no longer flatten the candle chart (edge tags for
  orders out of range); chart labels are no longer clipped; toolbar chips
  that do not fit go to a "+N" menu; the chain selects the clicked cell and
  the smile legend matches its markers.
- Frontend: login card buttons share one width; an empty Connect says so;
  the sign-in buttons hold their place while the auth config loads.

### Added

- Landing: "Connect your client" with every protocol's endpoint and Copy,
  Google's G on its sign-in button, and a footer with QuantStratum's mark,
  a link to quantstratum.com and the Xynthex release.
- Open Graph and Twitter tags with a preview image, and a favicon.

## [1.0.0] - 2026-12-14

### Public auth service, admin endpoints & web account UI (ADR 0019)

- Added `xynthex-auth` crate with Google OIDC (PKCE), temporary 24h guest
  accounts (deleted on logout or idle expiry), unified Ed25519 API key
  issuance/revocation, self-service deposits, and admin bot configuration.
- Gateway & WS: added live shared revocation across all edges, configurable
  CORS (`gateway.cors_origin`), and operator admin endpoints for dynamic
  `AccountOpen`, `AccountAdjust`, and token revocation.
- Frontend: added Google & 24h guest login on `TokenGate`, cross-origin
  API/WS support, and an Account modal for API keys, deposits, trading role
  switching, and admin bot controls.
- Docker: added `Docker/Dockerfile.auth`, `/auth/` nginx proxy, and public
  `auth` service wiring in `Docker/docker-compose.yml`.

### Public edges, signed auth & bot config (ADR 0019)

- Upgraded `risk-rs` and `liquidation-rs` to 0.6.0.
- Edges: wired Ed25519 signed bearer token verification across REST/WS,
  FIX (with dynamic `SenderCompID` acceptance), SBE-OE (FIXP), and SBE-MD.
- Serve config: added optional `scenario.margin_rule` (`m2`/`m2_v2`),
  `scenario.bots` (`makers`/`takers` counts), and `gateway.signed_auth`
  (`public_key_hex` or `public_key_file`, `default_feed`).
- Docker: added portable `Docker/nginx-tls-streams.conf.template` for TLS
  termination on dedicated ports `8444`, `9878`, `9879`, and `9880`.

### Public accounts core & signed auth (ADR 0019)

- Upgraded `ordstate-core` to 1.4.0.
- Core: added `VenueInput::AccountOpen` (input tag 21) and
  `VenueOutput::AccountOpened` / `AccountOpenRejected` (tags 22–23) for
  dynamic external account creation with optional initial funding and full
  checkpoint/restore support.
- Gateway: added Ed25519 signed bearer token verification (`AuthMode`,
  `SignedTokenVerifier`, `SignedTokenSigner`, `SignedTokenClaims`) and
  dynamic runtime account registration (`Registry::register_account`).

### Liquidation & ADL (`liquidation-rs`)

- Integrated `liquidation-rs` 0.5.0 (`default-features = false`) in
  `xynthex-core` for ADR 0014 residual waterfall routing (`decide_residual`
  with `DefaultWaterfallPolicy::XynthexAdr0014`) and exact 256-bit ADL
  counterparty ranking (`Adr0014Ranking`), preserving replay golden parity.

### Pre-trade risk & rate limiting (`risk-rs`)

- Integrated `risk-rs` 0.5.0 (`default-features = false`) in `xynthex-core`
  for per-instrument risk-reducing checks (`is_per_instrument_reducing`) and
  sliding-window rate limiting (`RingSlidingWindow`) while preserving exact
  checkpoint and replay golden parity.
- Added `xynthex_gateway::rate_limit` (`RateLimitPolicy::Disabled` default,
  `SlidingWindow`, and `Bucketed`) backed by `risk-rs` for public edge
  services.

### Order lifecycle (`ordstate-core`)

- Integrated `ordstate-core` 1.3.0 in `xynthex-gateway` and `xynthex-fix`
  for canonical orthogonal order status projection (`project_ord_status`)
  and FIX tag 39 mapping (`OrdStatus::to_fix_byte`), keeping
  `xynthex-core` and replay goldens unchanged.

### Public repository & deployment

- Updated repository, homepage, documentation, and Python packaging URLs
  to `https://github.com/quantstratum/xynthex`.
- Made `Docker/docker-compose.yml` and `docs/deploy.md` portable and free
  of private infrastructure details (`XYNTHEX_IMAGE_REPO`,
  `XYNTHEX_IMAGE_TAG`, `XYNTHEX_NETWORK`, env-configured ports).
- Added ADR 0019 (`docs/adr/0019-public-accounts-and-auth.md`) and
  `docs/design/public-accounts.md` for self-service Google/guest
  accounts, unified Ed25519 tokens, deposits, and admin bot controls.

### Continuous market (XM9-M4)

- Core: `VenueInput::AccountAdjust` (class 0), signed USDC and XYZ moved
  between `EXTERNAL` and an account (`LedgerInput::Adjust`,
  `Cause::Adjust`), recorded by `AccountAdjusted`, or refused with nothing
  posted (`AccountAdjustRejected`): unknown account, or a withdrawal past a
  balance. Input tag 20, cause tag 11; no existing tape changes.
- Kernel: `GbmJump::resume` continues the process from a published value,
  the chain's regime and the steps taken, on fresh streams (a cold
  restart, continuous market design 5.1); `GbmJump::state` reads them.
- R-FULL `continuous` (also a `serve` preset, `length` in days optional):
  B4's agents with the live market profile, every roll inside the run,
  no horizon (a century without `length`). Funding at 00, 08 and 16 UTC
  and premium samples on the epoch grid; a weak pull of the fundamental
  toward `S_0` (half life 30 days, 2.7e-8 a 100 ms step); agent accounts
  topped back to their endowment, at most once a simulated day, when USDC
  or XYZ falls below half of it, as taped `AccountAdjust` inputs.
  Recorded in the fundamental block at R-FULL config version 13.
- Roll aware agents in a continuous run: noise traders trade the live
  listing, weighted by kind; takers stop trading an expiry when its
  settlement window opens and makers 1 s before it, so no order reaches
  a settled book; the parity arbitrageur moves to the second live
  future's chain when its own settles; every feed follows the listings.
  Other runs are unchanged: no golden or seeded hash moves.
- `run_spooled` and `replay_spool`: a run's inputs streamed as they are
  taped, and their replay one input at a time.
- The soak, `make soak-continuous` (`tests/continuous_soak.rs`): the
  preset AFAP at a light load (requotes every 5 s, 10 noise traders;
  B4's load costs 0.35 wall s per simulated s), replayed beside the run
  through memory, with every M4 acceptance check. Nightly for 6 simulated
  hours from 05:00 UTC, across a settlement, a roll and a funding
  (`NIGHTLY_CONTINUOUS_SOAK=1`); the 30 day run (about 8 days) is a
  recorded one-off (`docs/ci.md`). Multi day work at B4's load deferred.

### Deployment

- `Docker/`: the `serve` and `web` images and a Docker Swarm stack that
  runs the simulator continuously (one 20 minute R-FULL run on the B4 market
  after another at real time speed, the frontend behind nginx on the same
  origin), with `scripts/docker-images.sh` and a manual CI job that build
  and push the images; see `docs/deploy.md`.
- The frontend reconnects after a run ends and picks up the next run.
- XM8-26: the `serve` presets `seconds` and `short` (the deployment's run)
  use a market profile, `MarketProfile::LIQUID`. Linear books: ten levels
  a side about 2 bps wide (B4: one level, 40 bps), sized by notional: 0.5
  XYZ a level on spot, 2.5 on a future, 10 on the perpetual. Options: a 2
  % half spread and marks at the fundamental's volatility (67 % at one day
  to 87 % at six months at the money, a put skew, no static arbitrage on
  any listed chain; B4: 300 % flat). Noise flow is weighted to the linear
  books at B4's order rate: about 4 perpetual trades a second (B4: one
  every 15 s). Recorded in the fundamental block at R-FULL config
  version 12; other runs are unchanged. It changes the seeded run's
  output hash in `docs/design/incremental-valuation.md` (section 6).
- `examples/market_probe.rs` prints a run's perpetual book, trade rates,
  realized volatility and implied volatility per expiry.
- Continuity between runs: `serve` writes `carry.json` in the runs
  directory once a run is committed (final simulated instant, last index
  and fundamental value, preset and configuration hash), and the
  entrypoint's next run, with `"continue": true`, starts there on the
  schedule grid with its strikes centred on the index, or 1 s after a
  listed expiry the run would reach. A missing, corrupt or foreign carry
  starts the run as configured, said loudly; a carry whose run fails is
  set aside as `carry.json.bad`. The scenario accepts `start` and `s0`,
  both recorded in the manifest, and a start off the mark grid is
  refused; see `docs/deploy.md`.
- The seal is asynchronous (`docs/design/seal-async.md`): `serve` with
  `"seal": "async"` (which needs `"runs_dir"`) closes its run (the inputs
  and the live results) in seconds and prints `closed:`, not `sealed:`.
  `xynthex verify` replays and seals it later; it exits 3 on a mismatch
  (`mismatch.json`, the replay kept as `outputs.mismatch`) and 4 when it
  cannot verify the run (`unverifiable.json`: another build, inputs that
  do not decode). Both are kept, never retried without `--force` (a
  skipped run exits 3 or 4 too), and do not count against the backlog
  cap. `xynthex verify --next` verifies a runs directory's closed runs,
  one verifier at a time (a file lock, which `xynthex verify <run-dir>`
  waits for too). A failed replay removes its partial files; a run that
  fails on IO 5 times is made unverifiable (`io`).
- `serve` keeps that verifier alive (`"verifier"` in its configuration)
  at `nice 19`, `ionice -c3` (BFQ only) and `oom_score_adj` 500. With
  `XYNTHEX_MAX_PENDING` (2) runs waiting, the next run holds in
  `starting`; its status says why and for which run (`waitingOn`), run
  control answers 503, and SIGTERM ends it at once with no run started.
- The entrypoint runs the run loop itself and exits after
  `XYNTHEX_MAX_FAILURES` (5) failed runs in a row; a stopped run is no
  failure. Closed, mismatched and unverifiable runs and the previous run
  are never pruned. It refuses to start without `nice` or `ionice`. The
  compose `stop_grace_period` is 3 minutes (was 15).
- The status, `/api/v1/run` and `runStatus` name the previous run and its
  verification (`verifying`, `verified`, `mismatch`, `unverifiable` with
  its reason), read off the request path; `verifyMismatch` and
  `verifyUnverifiable` count the failed runs.
- The client shows the previous run as verifying or verified (login card,
  Portfolio), and a banner when it or an earlier run failed or could not
  be verified; the starting card says which run the next one waits for;
  the fills export is labelled provisional (`fills-<run>-provisional.csv`).
- The default seed of a deployment run is drawn from `/dev/urandom` and
  printed only to the service log, no longer the start time, which was
  guessable from the run's public start time and id; `XYNTHEX_SEED` still
  sets it.

### Edges

- XM9-M1b: a persistent history store (`xynthex-history`, SQLite WAL,
  `docs/design/history-store.md`). With `"history"` in the serve config,
  the history feed's REST view writes 1 s, 1 m, 1 h and 1 d bars, index
  bars, funding, settlements and instruments across runs, on a writer
  thread that never blocks the view (a full channel is a recorded gap).
  Candles before the run's start come from the store; `tf` adds `1h`,
  `4h` and `1d`; answers carry `gaps` and `runStart`. New
  `GET /api/v1/index`, `instruments?status=all` (`past`), and `history`
  in `/api/v1/status` (a warning after 3 restarts in a row). A run that
  starts before the store's end opens a segment: nothing is deleted,
  reads see the lineage, `?segment=` the old timeline. Writer cost:
  about 3 % of a core at 647 symbols trading every second; retention
  runs on key ranges, in steps of at most 200 ms. A slower feed reads
  only what it has released. Only a damaged file is set aside (with its WAL);
  other open errors leave it and the status says `failed`.
- XM9-M1b: the stack turns the store on (`XYNTHEX_HISTORY=0` turns it off).
- XM9-M1b: `xynthex history rebuild [--force] [--feed <id>] [--config
  <serve.json>] <db> <run-dir>...` rebuilds the store from sealed runs
  into a new file with the serve's retention; it equals the live store,
  and refuses a store with rows unless forced.
- XM8-24: `GET /api/v1/candles/{symbol|id}` serves an instrument's one
  second bars (and 5 s to 15 m) since the run started, with the `instSeq`
  cut; kept per feed at the edge, `gateway.candle_history_s` (7,200 s).
- XM8-16: WS definitions of dated instruments carry `settlementWindow`.
- XM8-16: the account snapshot carries `equityHistory`, the equity curve
  since the run started (one point per simulated second, thinned past
  3,600 points); also served by `GET /api/v1/equity`.
- XM8-16: live `collateral` views carry `margins` under the M2 rule: each
  position's IM and MM, priced by the hub at the view's own input; none
  under the scenario rule. The core exposes the rule as
  `position_margin_of`; `Hub::with_margin` sets it.
- `triggerRejected` reason `quantityOutOfRange`; SBE reason 7; FIX
  `OrdRejReason (103) = 13` and the name in `Text` (XM8-18).
- The account view's `settled` update and the snapshot's `settled` list:
  each position an expiry closed, with its price and cash (XM8-18).
- WS order entry writes a report (`orderAccepted`) before the account view
  frame it causes (`openOrder`); a race could swap them (XM8-18).
- A WS session that connects while the run seals gets `runStatus` (phase,
  k, t and the walls) before the `RunEnded:sealing` refusal (XM8-18).
- Trigger orders over WS and REST (XM8-15b): `placeTrigger` and
  `cancelTrigger` requests; `triggerAccepted`, `triggerRejected`,
  `triggerFired`, `triggerCancelled` and `triggerDeferred` reports; the
  account snapshot's `triggers` and `openTrigger` updates; and
  `GET /api/v1/triggers` (gateway.md 13.8). The hub keeps the open
  triggers of external sessions. A close with cancel on disconnect now
  cancels the session's triggers too, after its orders, each as its own
  `Cancelled { SessionClosed }`; `SessionClosed.cancelled` counts orders
  only.
- A fired trigger's child order takes its side and quantity from the
  trigger, not from the request of the input it fired in, and answers no
  request; an order output uses a request's fields only when owner and
  client id match.
- Every session close cancels the session's triggers, with or without
  cancel on disconnect. OCO groups are scoped by owner. A reduce-only
  child is clipped to the position at fire time. `Fired` carries the
  child's quantity (its stable encoding changes; no golden has one).
  The WS `triggerFired` carries it as `qty`.
- SBE schema version 3 (XM8-15b): `PlaceTrigger` (105) and
  `CancelTrigger` (106) in; `TriggerAccepted`, `TriggerRejected`,
  `TriggerFired`, `TriggerCancelled` and `TriggerDeferred` (125 to 129)
  out. A 105 or 106 under an older header version is `Unsupported`.
- FIX triggers (XM8-15b): a `D` with `OrdType` 3 (stop), 4 (stop limit)
  or J (take profit) and `StopPx`; the direction follows the side;
  `TriggerSource (20019)` picks last, mark or index. An `F` cancels one.
  Every trigger event is an `8` with `OrderID` `T<id>` and
  `TriggerDirection (20020)`; a fire is `ExecType L` (added to the
  dictionary), the last report of `T<id>`; the child carries the
  trigger's `ClOrdID`.

- Fill reports carry the fee the ledger charged each side (XM8-14): WS
  `fill.fee`, SBE `Fill.fee` (schema version 2) and FIX `Commission (12)`
  with `CommType (13)` 3. Run hashes and goldens are unchanged: the fee
  is not part of the stable output encoding.
- The WS `welcome` and `GET /api/v1/run` carry the run's `economics`:
  the fee schedules per class and the margin rule with its parameters.
- `Mark` carries `openInterest` for futures, perpetuals and options
  (WS, REST `/api/v1/marks` and SBE version 2), moved only with the
  feed's release and republished only when it changes.
- The Rust WS server frames (`OrderServer`, `Economics`) accept unknown
  fields, as `Server` does: a later field does not break an older client.
- Public Rust API changes: `outputs::Fill` has a `fee` field (its `Debug`
  leaves it out, so `Debug`-hashed goldens stay); `fix::outbound::render`
  takes `cash_decimals`; `MdMessage::Mark` and `InstrumentView` have
  `open_interest`; `ws::session::RunInfo` has `economics`; the `wire::Server`
  `Welcome` and `Mark` variants have optional `economics` and
  `open_interest`;
  `OrderServer::Fill` has an optional `fee`; `Ledger::pre_trade_figures`
  and `Gate::admission_figures` (with `risk::AdmissionFigures`) expose
  the figures an admission compares.

### Frontend

- Ticket preview supports `xynthex-m2/2` (`M2_V2_RULE`): independent
  buy/sell IM extremes and per-order mark-loss bounds matching the core,
  keeping `xynthex-m2/1` intact for historical runs.
- XM8-27: on a narrow chart (a phone) the readout keeps one line per row
  and stays clear of the price axis: the close stays, open, high, low and
  volume give way, and indicator values that do not fit end in an
  ellipsis. The portal's pitch describes the deep, tight books and runs
  that continue where the last one ended.
- The chart is keyed by symbol, so it stays across runs and pages back
  into the earlier runs' stored bars; its VWAP and change stay the
  run's (XM9-M1b).
- The chart loads the run's candle history on connect, reconnect and an
  instrument switch, merges live trades past its cut, and pages older
  bars in; indicators span the bars held and the VWAP the whole run; a
  failed read is retried; the History badge is gone (XM8-24).
- The ticket, the Stop form and TP/SL check the size limits with the
  ticket's sentences; a position below the minimum closes at market (XM8-18).
- TP/SL on a position above the max order size prefills the maximum and
  says to protect it in parts; it never sends a pair the venue refuses.
- A disabled Close all gives the plan's reason, not "No position".
- A settlement notice, and settlements in Account events and the
  Portfolio timeline (XM8-18).
- The settlement notice lists every expiry not yet dismissed, newest
  first (five, then a count), not only the last one; Dismiss covers them
  all, kept as one mark per run (the order session's run; XM8-18's keys
  migrate), and the focus goes to the Trade heading (XM8-23).
- Print: the light palette also when the browser fires no `beforeprint`,
  or `afterprint` while still printing (a headless PDF); the header names
  the instrument; the chart prints at one height and the ticket's empty
  column and the trades tape's hidden rows no longer add a blank page.
- Print: the account panel prints its position rows, not the compact
  layout's summary line; the page prints at 85% to stay on two A4 pages.
- Print from a browser's dialog: the chart prints as drawn, scaled to the
  print box (never redrawn there), a Dark or CVD chart inverted to its
  hues on white; no trades tape or depth strip under the wide layout's
  book; the margin panel prints at a reduced scale.
- Print: the chart prints from a copy kept on screen (a canvas refreshed
  every few seconds), a plain image every PDF viewer draws alike; its
  readout, pane labels and order tags scale with it, so the RSI and MACD
  labels no longer print over the account panel (XM8-25).
- The header warns "behind by" when the run lags its wall schedule by
  5 s or more; with no `runStatus` it falls back to the public status.
- A seal refusal no longer shows as a raw "fault" under the run notice.
- The preferences panel is a dialog like TP/SL's: Tab stays inside it,
  Escape or Done closes it and the focus goes back to Prefs.
- Account events word an order rejection as the ticket and Order history
  do: the sentence first, then the reason's name.
- Inline Modify words a bad price or quantity as the ticket does, in a row
  under the order, and marks the input with `aria-invalid` and
  `aria-describedby`; nothing is sent.
- Before the order session loads the account history, Fills, Order history,
  Account events and the Trades "Mine" tab say "History not loaded: open
  the order session to load it" rather than that they are empty.
- When a contract is not one unit of the underlying, the ticket states its
  size ("1 = 0.01 XYZ") on a line under the quantity, in every layout; the
  ladder's size heads use the same words in their title.
- The book's side filters are 24 x 24 px targets with the same look, and
  the chain's column checkboxes stand 24 px apart when they wrap.
- The action column of the open orders, positions and triggers tables sticks
  to the right edge of its panel, and the chain's strike to both edges; a
  cell focused by keyboard is scrolled into view, clear of the sticky
  column.
- Trade keeps its compact layout (the book and the ticket in one column) up
  to 1563 px; the chart and account panel stop at 896 px there, so they
  never narrow as the window widens into the three columns at 1564 px.
- The Stop form and TP/SL are closed on a settling or expired instrument,
  with the ticket's sentence (the positions' TP/SL stays focusable and is
  described by it); a halted one still takes triggers. The Trade
  header shows the instrument's status when it is not trading.
- A stream that faults after every welcome (a frame it cannot decode, or a
  stale stream) keeps its reconnect backoff instead of reconnecting at once;
  after an ordinary outage it still reconnects as soon as the gateway is
  back. The fault stays shown as a notice until a connection has been
  healthy, saying "recovered" once the stream is open.
- On a 320 to 420 px phone the Trade header drops its parts in turn (the
  brand, the run's time left, the picker's chevron, the stream count) so
  the symbol, the last price, the run phase and the account never overlap.
  The run pill always keeps its phase word, never a coloured dot alone.
- Print: on `beforeprint` the page switches to the light palette whatever
  the theme, and back on `afterprint` unless the theme changed meanwhile.
  The CSS colours, the depth chart and the uPlot charts (equity, IV smile,
  term structure) are rebuilt in it, and the candle chart repaints at once
  (tested on that event; the print preview itself is not checked). The
  depth ladder prints at its own height, the margin health bar is drawn
  with borders, and a note says the order ticket is not printed.
- The protocol mismatch card names the protocol the gateway's welcome sent.
- The Portfolio KPI labels and notes wrap rather than truncate (text spacing).
- The Collateral note reads "10,099,746.12 + 3.500 XYZ" (cash, then XYZ
  by its unit): with "cash" it wrapped and the card grew past 80 px.
  Screen readers still hear "cash 10,099,746.12 + 3.500 XYZ".
- During a reconnect only the stale data dims: the chart's plot fades;
  every figure of its OHLC readout, studies and RSI and MACD legends turns
  secondary and italic, and their labels muted (still AA); the ladder's
  figures turn grey; the controls keep their contrast.
- The login run pill reads "Last known: Live", muted, with "run
  7f3a·0142 · 2 min ago" beside it, once two status reads in a row fail or
  one is refused (403, 404). The age is on the wall clock and kept
  current, outside the live region (only the change is announced). A
  good read clears it. The first failed read after an answer (a seal's
  slow poll too) is retried after 2 s, then 4 s, doubling up to 30 s.
- Liquidations and ADL closes read as sentences on Trade and Portfolio: the
  outcome in words, "ADL closed 2.00 of a short XYZ-PERP position at the
  mark, cash +1,345.84 USDC", the cash grouped and signed, what is left.
  The report's side is the position's before the close.
- Portfolio event kinds read as words: "Trigger cancelled", "Order
  rejected", "ADL close", not run-together names.
- While the account is in liquidation the ticket says the venue accepts
  only orders that reduce risk, starts on the closing market IOC for the
  position (once per liquidation report), and warns under Send when an
  order would grow it; the venue decides. The ReduceOnly rejection names
  liquidation.
- The chain's IV smile and Term structure panels take the height left
  under the chain: they fill to the page bottom and shrink on short screens.
- The Open triggers heading is a panel heading, aligned with its table.
- The clock's second line reads "k 1.00× lag 3 ms", upright; the lag is
  rounded, in seconds from 1000 ms, and a k under 0.01 reads "<0.01×".
- The Portfolio account chip ellipsizes instead of running under LIVE, and
  under 640 px shows only its numbers ("417 · 12").
- The chain's click hint wraps on narrow screens.
- At 1280 px and under the header shows the streams as a signal icon and a
  "2/2" count, coloured as the wide indicators; at 1280 px the clock shows
  the time of day only.
- Named regions (clock, last price, spread and mid, imbalance, chart
  readout, pre-trade preview, TP/SL fields) have a role, so their names
  are read.
- The depth ladder's ask and bid tables carry their own column heads. Its
  sizes read XYZ only when a contract is one XYZ; otherwise the heads say
  Size and Total, with the ticket's word (Quantity, Contracts) in a title.
- The Term structure axis floors days to expiry, as the expiry strip does.
- The RSI axis shows only its 70, 30 and value tags; MACD tick labels near
  a value tag are left out, and the panes have room between their labels.
- XM8-16: the last "Needs backend" marks are served: the equity curve
  starts at the run, not at connecting; Portfolio shows IM by instrument
  and an IM column ("Portfolio margin" under the scenario rule); the
  chain header names the settlement method; the smile compares another
  expiry; the clock shows a dash before runStatus; a fired trigger's
  event shows its quantity and a reduce-only clip.
- Trigger orders (XM8-15b): a Stop section on the ticket (stop market,
  stop limit, take profit; last, mark or index; reduce only), TP/SL on a
  position as a reduce-only OCO pair, and an open triggers list with
  cancel beside the open orders. The Needs backend marks for stops are
  gone. The Stop section previews the level against the source now, warns
  when it would fire at once, and shows the child's notional. A TP/SL pair
  whose second leg cannot be sent cancels the first.

- The ticket labels the figures of a cash-funded buy its cash refuses
  "Cash needed" and "Cash", not "Initial margin" and "Collateral after":
  they are its cost with its resting buys and the account's cash.
- Ticket preview, fill fees, liquidation price and open interest (XM8-14):
  the ticket shows the estimated fee, initial margin, collateral after
  and max size, computed from the run's published fee schedules and
  margin rule; vectors from the venue's gate pin the verdict, the two
  figures it compares and the max size. An unhealthy account shows
  "Reduce only"; under the scenario rule a portfolio with options shows
  "Margin: computed by the venue (portfolio holds options)".
  Fills show their fee and the cash after it to the quantum (a
  gross 0.085 no longer shows +0.09 when the cash moved +0.08), and the
  realised PnL is after fees. The liquidation price is an estimate for a
  lone futures or perpetual position and "—" otherwise. The Chain has an
  OI column. Stop orders and TP/SL keep their badge.
- Options Chain, Portfolio and Compact screens (XM8-03). The rail's
  Chain and Acct items open them, and the screen is kept in the URL
  fragment (`#i=<id>&v=chain`, `&v=portfolio`). The chain shows an expiry
  strip, calls and puts around the strike, the ATM strike, ITM shading
  against the option forward, the forward line, and bid, mark and ask from
  the live books and marks. It has toggled columns for delta, gamma, theta,
  vega, IV and position, an IV smile with the 25 delta risk reversal and
  butterfly, and the term structure of forwards, basis and ATM IV. A
  contract panel holds the greeks, the terms and a small book; clicking a
  bid or an ask prefills the ticket. IV and greeks are derived in the
  client: Black-76 is inverted on the mark and the forward (the solve
  stops once the price it implies is within 1e-9 of the forward of the
  mark) and the values are labelled derived. Only the shown
  strikes and each expiry's ATM pair are watched. The Portfolio screen has
  summary cards (equity, collateral, IM, MM, available, uPnL, rPnL), the
  positions, open orders and fills, an equity curve since connecting, the
  margin health (collateral / MM: liquidation below 1x or on negative cash
  or equity, warning below 2x) and the account
  events. Windows up to 1280 px wide use the compact trading layout, with
  the book above the ticket in one column. Open interest, equity history
  from before the connection, per position IM and liquidation prices need
  backend; an option position's delta is derived (Black-76 on its mark and
  forward).
- When the market stream is welcomed into a new run, the orders side
  drops the ended run at once and says it is reconnecting to the new run,
  instead of "The run has ended" until its own welcome. The ticket marks a
  result from an ended run as such.
- The Starting state uses the public run status (`/api/v1/status`), polled
  while the stream is down or the run has ended, and `runStatus.phase`
  (`sealing` shows Sealing). One read at a time, with a 5 s timeout and
  backoff to 30 s; a 4xx stops the polling. The card shows the time since
  the run started (from its wall start time), or "Waiting for the run to
  start" without one, and the run pill keeps Starting for at least 1.5 s
  without blocking order entry. While live, the pill counts down to the
  run's wall end time.
- On a short chart the price pane keeps its 160 px floor and the
  oscillator panes share what is left. The ticket's Stop tab shows a
  visible needs backend badge.
- Design pass on the three screens. Chain: a header with the expiry count,
  index, forward, ATM IV, time to expiry and settlement; a contract panel
  with a three level book and spread/mid; an option ticket (contracts,
  premium, max loss and break-even exact, fee and IM marked Needs backend);
  double click on a price opens the ticket prefilled; the smile gains a
  bid-ask IV band, a "Run open" line from the first marks this client saw,
  a hover card and the selected point; the Skew and Greeks by strike tabs
  work. Portfolio: an account and session chip, positions with kind, delta
  and a Needs backend liquidation price, kind chips, Close all and per row
  Close; open orders and history with ids, filled, leaves and partial
  status, Modify, Cancel and Cancel all; fills with liquidity, trade id,
  order id and cash, a This run chip and CSV export; account events as a
  timeline; summary sublines wrap. Compact (1280 px and below): the trade
  tape is a Trades tab of the book, the ticket puts price and quantity side
  by side, the account panel is a one line summary until expanded, and the
  depth strip leaves the book (the Depth tab has it). RSI and MACD values
  sit inside their panes, the order line cancel × sits inside the line's
  label, and Funding stays next to Mark when the header narrows.
- Review pass on the three screens. Prices show at least two decimals.
  The chain fits 1440 x 900 with all columns, the smile axis and the last
  term row; rows keep their identity across releases, the smile and the
  term structure redraw at most once a second, and IV solves are cached.
  The chain's ticket hides the shortcuts, the slider and the available
  line, and keeps the COD choice beside Open while no session is open.
  The contract mark shows the direction of its last move. Tabs follow the
  ARIA tab pattern (arrow keys, Home, End) and the chain cells have scope
  and labels. The screen and the instrument are written to the URL once
  per change (push on a screen change). A retry during a connection
  attempt reconnects at once when it fails; a fatal order reject stops
  the wait for the account. The equity curve is thinned, not cut, past
  its limit. Order line labels on the chart are outlined, with the cancel
  × inside. Open orders: Modify is a text link and Cancel is outlined
  red. The compact rail is 32 px, icons only.
- A refused or unanswered order session logon (15 s) drops the orders
  socket and connects again, so the server frees the slot it may still
  count for that logon. A busy reason (SessionLimit, IngressFull, the
  timeout) reads neutral, "Session busy", with a 30 s wait before Open
  is offered again and a Close connection link; a final reason
  (NotAuthorized and the like) stays a red refusal. Nothing reopens the
  session by itself.
- A position's Close prefills a market IOC for that one order: once it is
  sent, or when the user picks Limit or Market, the ticket's earlier order
  type and TIF come back, as shown. The account tab bar keeps "This
  instrument" and Close all or Cancel all whole at the right at any width;
  the tabs scroll sideways instead.
- The depth chart draws a side with a single level: each side runs out to
  the chart edge and in to the mid. A spot Sell shows the XYZ balance as
  Available, scales the slider to it, and says so before Send when the size
  is above it. Order history has Type and Avg fill columns; a market order's
  Price reads "Market", with its protection limit in the title. A ticket
  result from an ended run is dimmed and labelled, and cleared on a new run.
- A ticket prefill (a position's Close, a ladder or chain price) is one
  event: applied once, then dropped, so switching instruments and back never
  re-arms the ticket, and a prefill for one instrument never reaches
  another's ticket. The Send label shows the price grouped at the tick's
  decimals. The instrument chip no longer shows a star that did nothing.
- New trading screen (XM8-02): design tokens with dark, light and colour
  vision deficiency themes (a persisted switcher), self-hosted Geist and
  Geist Mono fonts, a top bar with last, mark, index and funding, a run
  state pill (Starting, Live, Sealing) and one indicator per connection.
  Order entry is disabled with a notice while the run starts or seals.
- Candle chart on `lightweight-charts` 5.3.0: candles built in the client
  from the trades it sees, timeframes from 1 s to 15 m on simulated time,
  volume, VWAP, EMA 20 and 50, Bollinger 20·2, RSI 14 and MACD panes, an
  OHLC readout, your orders and position as price lines and your fills as
  markers. Drawing tools are a placeholder.
- Order book with depth bars, grouping by tick, spread, mid, the bid and
  ask share and a cumulative depth chart; a restyled trade tape with your
  own fills.
- Ticket with limit and market orders, GTC, IOC and FOK, steppers by tick
  and lot within the instrument's limits and price shortcuts; open orders
  can be modified (`replaceOrder`); positions show the average entry and
  PnL derived from this run's fills and the mark; a margin panel from the
  collateral view.
- Login screen with the refused, connecting and protocol mismatch states.
- Fee and margin preview, stop orders, the liquidation price, the run
  countdown and candle history before connecting are marked as needing
  backend support.
- The login, run states, header, ticket, account panel, book and chart
  now follow the design (XM8-FIX1, after the bug-hunt rounds 01 to 07):
  - The login card: "Account token", the gateway select, a Paste link
    that says how to paste when the page is not served over HTTPS, the
    four connecting steps, the design's copy, the candle backdrop and
    the stats row. The token is kept in this tab's `sessionStorage` only
    once the gateway welcomed it, only with "Remember token in this
    tab" ticked, and is forgotten when the gateway refuses it, so a
    reload never resends a rejected token (ADR 0015 decision 11: never
    `localStorage`).
  - The order session opens from Connect, with the "Cancel my orders if
    I disconnect (COD)" choice; the separate Order session panel is
    gone. After a reconnect the ticket offers "Reopen order session":
    nothing reopens a session by itself (ADR 0015, gateway.md 13.8.4).
  - Run states: a sealing modal with the elapsed time, the run's final
    mark, fills, rPnL and equity, a fills CSV export and a browser
    notification when the next run is live; a starting checklist; a
    reconnect banner with the next try, what cancel on disconnect does
    and "Retry now"; STALE badges on the chart and the book. A
    reconnect in a run that was live keeps the phase live.
  - A refusal before the welcome other than `NotAuthorized` or
    `Unsupported` (for example `SessionLimit` at a run restart) is now a
    fault and a reconnect with backoff, not final; the orders
    connection's refusal reason is shown.
  - The header says "Run change" and "Run volume" (since this client
    connected) and the account chip opens a menu to close the session
    or log out and change the token.
  - The account panel has an Order history tab, Close all (one market
    IOC order per position) and Cancel all behind an in-app confirm, and
    tab counts that follow "This instrument only".
  - The ticket has a 0 to Max quantity slider (a share of the
    instrument's max order size) and the closed, waiting and
    reconnecting button states.
  - The book has a Depth tab; the chart has chart type (candles or a
    close line) and indicator dropdowns and an expand button.
  - A refusal with `RunEnded:sealing` or `RunEnded` (gateway.md 13.8.2),
    on a connection or a subscribe, shows the run as sealing: the client
    stays logged in and reconnects with backoff until a new run's
    welcome. `IngressFull:hub` is the hub's backpressure: shown as the
    fault and retried, it changes no phase. Any other error after the welcome
    with no request id is kept and shown (it was dropped). After a
    reconnect or a new run the ticket and the banner offer "Reopen order
    session"; nothing reopens it by itself.
  - Numbers on screen: thousands separators; USDC at
    2 decimals, a price at its tick's decimals, a quantity at its lot's.
    Display rounding is exact (on the integers, half away from zero);
    the exact value is the title, and every computation uses it.
  - The ticket: the Mark shortcut snaps to the tick toward the passive
    side; Send stays disabled, with the reason, until the quantity (and
    a limit's price) is valid.
  - The book: bars against the largest visible level (they were 0% on a
    thin book), a Total column, units in the headers and a dot on your
    own orders' levels; both sides get half the panel. ADR 0015 states
    the new re-render bound.
  - The logo is inline and follows the theme (its X was invisible on
    Light); run ids are shown short (`7f3a·0142`).
  - The chart toolbar keeps to one row; the position line shows uPnL,
    each order line has a cancel button, PnL cells carry ▲ or ▼, the
    margin panel shows uPnL and the IM and MM figures; the TradingView
    attribution is a corner link instead of the logo on the canvas.
  - The instrument list has a search field, which takes the focus when
    it opens, and option expiries as dates. Flat positions are no longer
    listed; the run's realised PnL stays under the positions.
  - A position's Close fills a market IOC for
    the whole size, whatever type, price and TIF the ticket held; the
    `#i=` hash is followed on `hashchange` and `popstate`; the clock says
    "needs backend" until a `runStatus` arrives; the ticket shows the
    rejection's sub-reason, "Filled" or "Partially filled" with the
    average, and its earlier orders, so a late answer after Dismiss still
    shows; a short size is unsigned beside SHORT; the CVD EMA 50 colour
    reaches 4.5:1 as readout text. The last book and marks stay through a
    disconnect or the seal, dimmed and marked stale, until a new run; a
    closed market disables every ticket field and control (the pending
    order's Dismiss stays usable).
  - A stale book or price never fills the ticket: a click on a stale
    ladder, Last, Mark and the stepper's start need a live market
    stream. A market order shows an estimated notional walked through
    the live book ("—" when stale or too thin). Spot is not listed as a
    position: the XYZ balance holds it.
  - Exact values are the titles of every rounded figure (header Mark
    and Index, the book's mark, the sealing tiles, the ticket's
    notional); the sealing rPnL shows one sign; the fills CSV quotes its
    fields (RFC 4180) and guards against spreadsheet formulas; Close all
    leaves a size under the minimum; the average entry is rounded once.
  - The login card shows the last fault, the attempt and the next try
    while it connects; a Connect intent lasts only until the first
    loss; "Reopen" is offered only after a session really opened.
  - The sealing and starting overlays take the focus and make the app
    behind them inert. Menus move with the arrow keys and close on Tab
    out. The Modify editor takes the focus, saves on Enter, keeps on
    Escape and gives the focus back. A chart cancel button is hidden off
    the pane and disabled as the Open orders one, with a Cancelling
    state.
  - Instruments with a position or an open order stay subscribed, so
    their rows keep mark, notional and uPnL; the last 4 instruments
    shown keep their chart, tape and run stats. Indicators say how many
    bars they need. At 1440 px the header and the chart chips show whole
    items only, and each oscillator pane is 110 px tall, the price pane
    taking the rest.
- A refused public status read (a 404 on a backend without the status
  endpoint) stops the polling for the rest of the page, or until another
  run, across every reconnect; the retry backoff also survives a restart.
- Portfolio KPI values are never cut: a long value steps down in size to
  fit its card. The equity change percent is signed from the change and
  reads "<0.01%" when a change rounds to zero.
- Chart y axes are as wide as their widest label, so no label is cut; the
  equity curve labels millions compactly (10.0997M), with the decimals the
  tick step needs.
- The option chain's Skew axis spans at least -1 to +1 vol points, so a
  near-zero skew reads as flat, and the smile, skew and greeks axes label
  with the decimals their step needs. After a busy refusal, Close
  connection replaces the busy note with a neutral "Connection closed"
  confirmation and keeps the wait before Open.
- When the run seals or ends, the ticket shows only that the run has
  ended: a session refusal, its wait and a "Connection closed" note are
  cleared, and a new run starts with none of them.
- In the compact layout, Expand and Collapse on the account panel keep the
  keyboard focus on the toggle.
- The instrument search is a combobox: ArrowDown and ArrowUp move through
  the results, Enter picks the active one, and the focus returns to the
  chooser after a pick. The preferences panel is a labelled non-modal
  dialog that takes the focus when it opens.
- Picking an instrument with Enter no longer reopens the picker: the
  Enter's own activation is suppressed once the focus is back on the
  chooser.
- The public status is polled slowly while the run seals (doubling from
  2 s to 15 s), instead of every 2 s for the whole seal; a starting or live
  answer, or the next run's welcome, brings it back to 2 s. A starting or
  live answer read while the market stream is down reconnects both streams
  at once.
- The Sealing screen no longer promises a duration: it shows "Sealing for
  mm:ss", counted from the trading window's wall end when the backend sends
  it (else from when the page saw the seal), over an indeterminate bar. The
  login card says a seal usually takes under 30 min; the trading window's
  length comes from the run's times, else it is not named.
- The chart's price axis groups thousands at the price's decimals, like
  its legend (`1,005.00`). The small charts (IV smile, skew, greeks, term
  structure, equity) fit their x axis to the plotted points and the
  forward marker. The term structure chart has room for three y
  labels.
- Portfolio Fills: the Cash column is the fill's cash effect before fees:
  the notional or premium for spot and options, the realised PnL for
  perpetuals and futures (it showed the notional for every kind).
- The ticket names the sign first: "Price must be above 0", "Quantity must
  be at least one lot (…)", then the tick or lot multiple.
- A partial fill says so: "Partially filled 10 of 15 @ avg …, 5 cancelled
  (IOC)", and a partial Close "10 of 15 closed …; 5 remain open". Order
  history has the quantity sent; a rejected order keeps the type and price
  sent and shows no order id.
- No horizontal scroll from 1024 px: the top bar fits (the simulated clock
  gives way under 1280 px, the run id under 1100 px, kept in the pill's
  title), the book's grouping select fits, and the chain's column toggles
  wrap under 1440 px.
- Trade on an option shows the chain screen's chain (expiry strip, strike
  window, bid, mark and ask at display precision, the forward row) in place
  of the older mini chain with raw values and native controls. A side whose
  stream is not live says why and offers no price; a status other than
  Active shows beside the mark, and its prices are not offered.
- The login card shows the live run pill from the public status (phase,
  run id, time left; read every 15 s, not while the tab is hidden), or
  "Run status unavailable"; the backend badge and the token note are
  gone. The login page wraps its stats under 1280 px and stacks under
  1000 px, down to a phone.
- A theme chosen in one tab applies in the others.
- A link to an instrument the run does not list (`#i=99999`) says so,
  with a button to the default instrument or the picker, instead of an
  empty Trade page; before the definitions load, the page says it is
  loading.
- Trade has a main landmark, a heading per panel (hidden where the design
  shows none) and a "Skip to order ticket" link as the first Tab stop;
  the Starting and Sealing overlays give the focus back when they close;
  Chain and Portfolio have the same heading levels.
- One name per concept: "Unrealized PnL" and "Maintenance margin" on
  Portfolio, "Available" on the ticket; short headers (uPnL, rPnL) carry
  the full name as a title, and the rail's Acct item names Portfolio.
- The book's grouping select is as wide as its longest option, so 0.01
  no longer reads "0.0"; under 1440 px the book's stream badge is a
  coloured dot, with its label as the tooltip, to make room.
- A refusal for lack of liquidity (a market order on an empty side, a
  fill or kill that cannot fill whole, an immediate or cancel that fills
  nothing) says so, with a hint to reduce the size or send a limit order.
- At the end of the countdown the run pill says "ending…" in place of
  "00:00", and the login page reads the status at once.
- Under "This instrument" the bulk buttons say what they act on ("Cancel
  all on XYZ-PERP", "Cancel 1 open order on XYZ-PERP?"); a long symbol
  goes in the title.
- The Cancel all or Close all note clears on the next order, Modify or
  Cancel, or after 10 s; a row's Modify and Cancel say "Modify sent" and
  "Cancel sent" until the report answers.
- Leaving an option no longer drops the perpetual's tape, last price and
  chart: chain rows linger apart from, and never evict, the instruments
  the user selected or holds.
- After a reload mid-seal, the Sealing card counts from the run's end
  and shows its sim end time, from the public status; a summary card the
  stream no longer gives says "n/a after reload" in place of a dash.
- The account tables keep their header row in view while they scroll,
  on Trade and on Portfolio, on the panel background in every theme. The
  Order history time column is "Last update", with the submit time (this
  browser's clock) in its title when this client sent the order.
- A rejected order reads in plain words with a hint ("Not enough
  collateral for this order if fully filled; reduce the size or close
  positions"), the venue's reason code beside it; an unknown reason shows
  as it came. Order history, the account events and the Portfolio
  activity give a rejected row's code the same text as a tooltip.
- "Go to" on the unknown-instrument card moves the focus to the order
  ticket, the skip link's target, or to the Trade heading when there is
  no ticket, instead of dropping it to the page.
- Portfolio says "Realized this run", as Trade does.
- The Chain view has a heading per section: the chain table, the chart
  (IV smile, Skew or Greeks by strike) and the term structure; the
  contract panel's heading is its symbol.
- The Chain keeps its column toggles and strike window across views and
  reloads (`localStorage`, `xynthex.chain.v1`, the window by name); a
  stored value that does not parse falls back to the defaults, and an
  unknown column or window falls back on its own.
- The Depth tab's chart draws only the sides the toggles show, and has a
  size axis (marks on whole lots) and a hover readout (side, price, running
  total), formatted exactly from the book's levels. The bid curve now
  steps at the level it reads: it was drawn one level deep.
- The Chain's strike window stays inside its panel: the expiry row wraps
  it under the expiries when the panel is narrow (1024 px).
- The top bar fits down to 500 px. Under 1024 px the stream words are
  hidden visually (the marks stay, and screen readers still hear each
  change), the wordmark goes, and the instrument stats drop whole (a
  stat is shown whole or not at all, and never over the run pill or the
  account); the last price never shrinks. Under 640 px the stats and the kind
  tag go, and only then may the symbol give way with an ellipsis (its name in
  the title and in the picker's label, "choose instrument, XYZ-PERP"). The
  account chip shows its icon and chevron, and under 560 px its icon, its name
  in the label and title. The instrument, the run pill, the stream marks and
  the account stay reachable. Under 1024 px the Chain's contract panel goes
  under the chain, and the chain's screen reader text no longer widens the
  page.
- In the book's header the stale state is a hollow square, with its words
  and time in the title, and a stream badge that is not live (syncing,
  disconnected, not watched or error) is a dot at every width, so the side
  toggles and grouping stay inside the panel.
- The Chain says "Loading the instruments" until the definitions are live,
  and "No options listed in this run." only when they are live and list
  none; that state has the Chain's main landmark.
- A Portfolio card's label wraps its Derived badge under it when the card
  is narrow (1440 px), so the main column no longer scrolls sideways; no
  Portfolio width from 500 to 1920 px scrolls sideways. A card's value
  steps its size down with a margin per character, so a 13 or 15 character
  value is never cut (a value that fits keeps 16 px), and from 1281 to
  1439 px the cards are four per row (4 + 3), as at 1280 px and below,
  and under 600 px two per row. The values of a row line up: a badge that
  wraps under its label makes that label row taller in every card of the
  row, and no other row grows.
- Under 1440 px the Chain's IV smile legend and its tab row wrap whole
  items onto more lines: "OTM puts" no longer runs over "ATM IV", and no
  tab or badge (Needs backend) is cut.
- The IV smile fills its panel's height (180 px at least) instead of a
  fixed 180 px plot.
- After a refused token the focus goes back to the token field, which is
  marked invalid (`aria-invalid`) and described by the error, until the
  token is edited.
- The ticket's hint groups its quantities: "max 1,000,000", as the other
  quantities show them.
- The compact chain's strike window shrinks and wraps inside its column on
  the Trade screen at 500 px instead of spilling out of it. From 500 to
  1280 px no panel's content runs past the panel: the chart's toolbar, the
  account panel's summary and tabs (which no longer scroll out of sight),
  Portfolio's tab rows and the chart's order tags wrap or ellipsize; under
  1024 px Portfolio is one column and the Chain's smile goes over the term
  structure. Under 760 px Trade stacks the chart and account, the book and
  the ticket, each at a height of its own, and the page scrolls. The
  chart's toolbar grows with its rows and never draws over the chart, and
  the chart is at least 320 px tall (380 px under 1024 px, where the
  toolbar wraps), so every drawing tool shows. On an option or a future
  the chart and the compact chain share the column's height, the account
  panel keeps 120 to 240 px with its tabs in view (156 px from 1281 to
  1399 px, where its tabs wrap, so a whole row and its Close show), and
  the chain scrolls
  inside to its ATM row on load, on a new instrument or expiry and when it
  resizes. From 760 px up neither the page nor the column scrolls (the
  page scrolled 194 px at 1360 x 900). The account panel's tabs wrap
  under 1400 px and are never cut.
- Under 760 px the expanded chart covers the whole window but the rail,
  and the page under it no longer scrolls; restoring it (or Esc) brings
  the page back where it was.
- Portfolio's open orders, positions and fills tables scroll inside their
  panel under 1440 px instead of being clipped: at 1280 px the open
  orders' Cancel column was cut off. The scroller has its own height, so
  the header row still sticks as the rows scroll. From 1440 px up they fit.
- The order book is one Tab stop: the arrow keys, Home and End move between
  the levels its panes show whole. A level clipped out of view is never
  focusable (Enter on one put its price in the ticket), and this follows
  the book's levels and its size. When the focused level leaves the book or
  the view, the focus moves to the nearest shown level on its side.
- Esc or Keep on the Close all and Cancel all confirms gives the focus back
  to the button that opened them (taken from its click, so a click that
  does not focus it counts too), not to the page.
- Ticket validation: a price or quantity that is not a number says so
  ("Price is not a number") instead of the tick or lot message, and a
  number with thousands separators (`1,002.5`, as the app writes it) is
  read, and so is the Unicode minus. Each invalid field is marked
  (`aria-invalid`, a red box) and has its own message under it, linked
  with `aria-describedby`; Send is described by every message. The Send
  label shows the quantity and price as parsed (grouped), and leaves out a
  value that is not valid.
- The run pill says "ending…" from 00:00 until the status says the run
  ended, not "LIVE 00:00" while the end estimate is recomputed on each
  answer. The latch clears when the phase leaves live, the run id changes
  or the end moves more than 5 s ahead.
- Only a refused token marks the token field invalid; another refusal
  (TooManySessions) describes the field but leaves it valid.
- The Chain's ATM badge in the Light theme reads at 5.25:1 (was 4.31:1):
  the Light `--option-atm` is a darker gold, `#7a5604`. Dark and the
  colour blind safe theme are unchanged (7.09:1).
- "Charts by TradingView" is plain muted text, without the 0.7 opacity:
  5.74:1 in Dark and the colour blind safe theme, 5.78:1 in Light (was
  3.38:1 and 3.05:1).
- A rejected Modify is shown in its order's row with the reason and code,
  and announced. A fill after a Modify measures against the modified
  quantity ("modified from X"), not the original one.
- Focus no longer falls to the page: after Connect it is on the screen's
  heading; after Send the ticket holds it while pending, then Send; after
  "Open order session" it is on the first field; after Cancel it is on the
  next row's Cancel, the previous one, or the panel's tab; after a
  position's Close it is on the prefilled Send. The Chain contract's ×
  returns it to the mark that opened it.
- The expanded chart makes the rest of the page inert; Escape closes it
  and returns focus to the expand button. The chart's interval,
  indicators and type are kept across instruments and reloads.
- A Close above the per-order maximum is capped to it, and the ticket says
  how much stays open and to Close again for the rest.
- The reconnect banner announces only state changes, not each second of
  its countdown; the delay and attempt come from the socket that retries
  first.
- A token refused on a reconnect says "Session ended": the token expired
  or was revoked, the order session ended, and what Cancel on disconnect
  does with the resting orders.
- Lists that keep the newest rows say "Showing the latest 50 of N" (fills
  add "Export CSV has all"); Portfolio's Fills count is the run's. A tab
  heading reads "Fills, 14", not "Fills , 14".
- Empty states are sentences with a full stop, and name the instrument
  when "This instrument" filters the list.
- Margin & risk scrolls its body when the column is short (1366x768,
  1440x800, 1440x900), instead of cutting its last rows.
- Forced colors: icons are drawn in the system text colours, selected tabs,
  pressed toggles and the current view have an outline, in the money cells
  a dashed one, and focused ticket and token fields an outline.
- Accessibility: the Chain's mark button names its value; empty header
  cells are named "Actions"; Portfolio has one positions landmark; the
  smile note is a dt and dd pair; Login has an h1; the tape and
  Portfolio's side column are focusable named scrollers.
- Copy: quick price titles in the display format ("Bid 1,001.90", "Mark
  1,007.98 (1,007.90 on the tick)"), "tick 0.10"; an option ticket says
  Buy and Sell; Trade's fills show the time, with the date in the title;
  book toggles are in sentence case; the steppers, the contract × and the
  token eye have titles.
- The chain beside an option scrolls only its rows: the expiry strip and
  the strike window stay above them, and the column header sticks. The
  scroll to the ATM row lands under the header, and happens on load and on
  a new expiry or window, then on a new ATM strike or a resize only until
  the rows are used by hand (a scroll, a click or a key); selecting a row
  never scrolls them.
- Send leaves out a quantity or a price the ticket refuses, for any
  reason (out of range included).
- The top bar symbol is in the primary text colour; the ticket keeps 10 px
  between the price, its shortcuts and the quantity at every width.
- The depth range, the spread and the indicator legend are grouped
  ("1,008.30", "0.90", "EMA 20 1,008.09"). The depth chart marks the mid.
- Positions' side is left aligned, the IM and MM legend has its markers,
  and the XYZ balance its unit. At 1440 px wide and 1000 px high or more,
  the Trade chart takes the height the account panel left empty.
- Portfolio's equity chart no longer spills past its panel after a
  resize.
- The chain beside an option has a compact header: the expiry strip and
  the strike window share a row where they fit, with a lower column
  header, so at 800 px high it shows 6 whole rows around the ATM.
- Order history keeps a modified order's new quantity and price.
- Money on screen is rounded half to even on every panel (the ticket
  preview, notional, the Stop preview, Fills cash and fee): 0.085 reads
  0.08 everywhere. The ledger books cash to 1e-6 USDC.
- After a new run, the banner says the run changed, that the previous
  run's orders and positions are closed, and what Cancel on disconnect
  the reopen uses.
- The fills CSV has liquidity, trade id, order id, cash and fee columns:
  the cash after the fill's fee as the ledger books it, and the fee the
  server sent (empty from an older server).
- "Session busy" and "Connection closed" announce the state once; their
  countdown is shown but not read every second.
- Before the forward places the ATM, the chain watches no strike (it
  showed and watched the whole chain).
- During a seal the client no longer reconnects with backoff: it waits for
  the public status to say starting or live, with one attempt a minute at
  most if the status does not answer.
- The ATM has a dead band: it moves only when the forward is past the
  midpoint between strikes by more than 10% of the step, so a forward
  that hovers there no longer shifts the rows. The ITM shading and the
  forward line stay exact. The forward's label is a filled amber chip.
- Portfolio's KPI cards are 78 px high: the Derived chip sits at the end
  of the label's line, and the label and the note ellipsize with a title. Badge
  columns (kind, side, status, liquidity, type) are left aligned. The
  Margin health labels are capitalized and centred under their segments.
- The Starting and Sealing cards have no focus ring on the dialog itself,
  and keep 16 px from each edge under 560 px.
- A stream with a reconnect scheduled reads amber in the header with its
  countdown ("market 3s"); red "down" is for a stream with none. Only
  the state is announced.
- A field label keeps a gap to its hint, and the hint wraps under it.
- A limit more than 50% away from the mark (or the mid) is said under the
  price and asks for a confirm before Send.
- Each position's Close is named with its instrument.
- Portfolio has an h2 for each panel.
- Print: the page prints in full, without the rail, the top bar's controls
  or the ticket, and no table row is split across pages.
- The collapsed account's Expand stays at the top of its summary, inside
  the panel, from 125 to 200% zoom.
- A position's TP/SL opens in a popover anchored to its button, with
  labelled fields; the positions table no longer widens. It is named "TP/SL
  XYZ-PERP position". A leg already across its level is said, and Place
  asks for a confirm, as the Stop form does. Near the bottom of the window
  the popover opens above its button. A confirm in a narrow panel puts its
  buttons under its text.
- The Stop form has visible labels and its own Place after its fields, works
  at every width (it was hidden up to 1280 px), and is offered on options,
  watching the mark or the last trade. A stop already across its level asks
  for a confirm.
- The venue cancels a session's stops and TP/SL when the session closes. The
  client keeps them: after a reconnect a banner lists them with Re-place
  (fresh client ids, a confirm for any already across), they show in
  Account events, and the reconnect banner says so.
- Trigger rejects and cancels read in plain words, and each trigger is named
  by instrument, side and level, not its id. Trigger prices, the Stop
  preview and the liquidation estimate use the price format, with side
  badges.
- Trade's footnote: rPnL is after the fees the server sends. A risk
  reducing order's "Collateral after" says "Risk reducing: no margin
  check". The Fills Cash title says a fill with no fee is before fees.
- The fills CSV writes a negative number (a rebate, a cash out) as a
  number, without the leading `'`.
- The Stop form is its own form after the order ticket: Enter in a Stop
  field places the stop, never the ticket's order. A Stop error is
  announced, marks its field invalid, and goes when the field is edited.
  Place, Place TP/SL and a trigger's Cancel keep the focus. The trigger
  events are a polite live region, and each Cancel is named like "Cancel
  sell stop XYZ-PERP at 1,030.00". "Already across the level" is bold
  with a warning icon.
- Tab stays inside the expanded chart: it wraps from the chart's last
  control to its first, and a focus that lands outside goes back to its
  expand button.
- Portfolio's fills show every fill of the run, 50 a page, with Newer and
  Older; a page is held by its first fill, so new fills do not shift it.
- Lost stops and TP/SL are offered again only for this tab's own sessions
  (another tab's show in the events). Re-place groups OCO pairs by session
  and group, sends each whole, and each leaves the list when the venue
  accepts it; one refused or not sent stays, with the reason. The "Sent
  again" note goes after a few seconds. Triggers a snapshot shows gone are
  listed but not offered again (they may have fired).
- A Re-place cut by a session drop is held until the replay after the
  reopen says whether the venue took it, so it is never listed or sent
  twice. Only whole pairs go out again: if the venue takes one leg and
  refuses the other, the taken leg is cancelled and the pair is offered
  again, so TP and SL never rest unlinked. A gateway error on a
  placement again shows its reason instead of waiting.
- When the focused position row goes, the focus moves to the row now in
  its place (or the last row, or the panel). A polite status says
  "XYZ-PERP position closed" (with "; TP/SL not placed" when its dialog
  was open) only when the position went flat, each time.
- A pair placed again whose taken leg is being cancelled (its other leg
  was refused) is held until the venue reports that leg gone; if it fired
  instead, its pair is not placed again. A gateway error sends that
  cancel at once.
- The Stop status matches the trigger by session and client id, and says
  "no longer open" when its reports are gone.
- The seal wait drops a status read that answers after the next wait or
  after a stop, so it never polls twice at once; the first refusal after a
  seal backs off from the start.
- "Already across the level" is the venue's comparison: the exact mark or
  index against the level's price, not one floored to the tick, in the
  Stop form, TP/SL and Re-place. The preview shows the published value.
- After a seal, a refusal for any other reason backs off as usual (it
  reconnected every 2 s). The header says "waiting for the run" during a
  seal instead of the 60 s cap.
- TP/SL: the dialog is titled "TP/SL XYZ-PERP", follows its row on a
  scroll or a resize and closes when the row scrolls away, keeps Tab
  inside, and Escape on its confirm closes only the confirm. Enter in a
  price places the pair.
- The Stop form's status follows the trigger: resting, fired, or cancelled
  and why. An edit, a new type or side clears its error and confirm.
- The far-limit confirm asks on an option only when the limit is also more
  than 20 ticks away; it goes when the price is edited, and gives the focus
  back to Send.
- Print leaves out the Stop form. The ticket shows a focus ring to the
  keyboard while an order is pending.
- The instrument chooser is named by its visible text and what it does
  ("XYZ-PERP PERP, choose instrument").

### Deployment (frontend image)

- nginx sends one `Cache-Control` header on `/assets/` (it sent
  `expires` and a second header).
- A 502, 503 or 504 from nginx under `/api/` (the gateway down or not
  answering) is a short JSON body, `{"error":"gateway unavailable"}`, with
  the same status and the security headers, instead of nginx's HTML page.
- nginx compresses CSS, JS, JSON and SVG (gzip level 6, from 1 KiB): the
  main script goes out as 96 KB instead of 321 KB.
- The security headers are in one include,
  `Docker/nginx-security-headers.conf`, used by the server block and every
  location with its own headers: a Content-Security-Policy limited to the
  page's origin (and its `ws:` and `wss:` host), a Permissions-Policy, and
  `X-Frame-Options: DENY`. `/api/` answers are `Cache-Control: no-store`.

### Core

- XM9-M2: the core checkpoint (`docs/design/checkpoint.md`).
  `Venue::checkpoint` writes every class A field as `checkpoint.xc`
  (tape framing, `xenc/1` bodies, `KIND_MORE` 4 MiB section chunking,
  schema 1 with header migration hook, BLAKE3 trailer) at an instant
  boundary only: between a 2.8 and its 2.9 it is refused.
  `Venue::restore` installs it over a venue fresh from configuration and
  checks every cross-component invariant; `state_digest` identifies a
  venue's state. Books are exported in priority order (a size down in
  place keeps its place) and restored through the normal add path on both
  backends.
- XM9-M2: bounded tables. The ledger's applied set is a watermark plus
  the current input's fills (`LedgerError::StaleFill`); `take_journal`,
  `journal_end` and `journal_from` bound its journal across drains;
  client ids are a dense prefix plus outliers per owner, and a closed
  session's ids and `Gate.recent` window are dropped. Exact semantics
  are kept: every golden keeps its hashes.
- XM9-M2: `xynthex_scenarios::rfull::{restore_venue, replay_split}`;
  split anywhere tests on R-FULL and the five library scenarios
  (`make gate`), three schema-1 fixtures (`checkpoint-v1*.xc`); 1,200 s
  end checkpoint `2,693,128` B (encode `6.95 ms`, restore `19.76 ms` on
  x86_64 Linux).
- Margin rule `xynthex-m2/2` (`MarginRule::M2V2`): bounds per-line initial
  margin by independent buy/sell extremes (`max(im(q), im(q + buys),
  im(q - sells))`) and collateral loss per order (`sum max(0, d_o)`) on
  both `Ledger::pre_trade_figures_v2` and `m2_aggregates`, preserving
  `xynthex-m2/1` unchanged for historical replay and sealed goldens.
- A trigger's quantity is checked against the instrument's `min_qty` and
  `max_qty` at placement (XM8-18): `TriggerRejected` with the new reason
  `QuantityOutOfRange`, after the checks an order takes first (CORE
  8.3.5). No trigger below `min_qty` is placed.
- The dust close (XM8-18): an order below `min_qty` is admitted when it
  is immediate (market, IOC or FOK), reduces the account's position and
  is at most its size; it never rests, opens or flips a position.
- Liquidation orders (IOC) for a position below `min_qty` are admitted
  under the dust close, whole or partial (XM8-18): before, they were
  refused `QuantityOutOfRange`, so a run that liquidates such a position
  now closes it.
- Under M2 each account's collateral view comes from a record of its
  positions' terms, kept between price publications (XM8-22): an order
  pays for the positions written since, not a fold over all of them. The
  views are the fold's; debug builds compare the two at every read.
- Admission reads the ordering account's positions as one range of the
  ledger instead of scanning every account's (XM8-18): the cost per order
  no longer grows with the run's positions. Outputs are unchanged. A
  criterion bench, `collateral_view`, times one account's view among
  many accounts' positions.
- External order latency under lag (issue #7): a session item is admitted
  at `max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns,
  t_prev)`, with `t_head` the time of the event queue's next event, so a
  lagging run (B4 at `k = 1` on one core) dispatches it next instead of
  after the whole backlog. The admitted time is taped, so a tape replays to its
  hashes, and an on time run keeps the hashes of the old rule
  (gateway.md 4.2).
- Trigger orders in the core (XM8-15a): `VenueInput::Trigger` places or
  cancels a stop on the mark, the last trade or the index, with a market
  or limit child, reduce-only checked when it fires, and OCO groups.
  Triggers fire only at fixed points of an input, on the values that
  input emitted, never on wall time; `Last` compares the input's low and
  high. A level that does not fit a price, or a client id the owner
  used, is refused; an accepted trigger reserves its id. A halted
  instrument's triggers rest; a refused child ends its trigger. A
  cascade fires at most `trigger_cap` per input (64 by default) and
  defers the rest (`Deferred`). Liquidation, expiry and a closed session
  cancel triggers. The table has a canonical encoding and is restorable.
  A cap other than 64 is recorded in the manifest's new trigger block
  (schema id 11) and enters the scenario hash; a default run writes no
  block. Outputs: `VenueOutput::Trigger` with `Accepted`, `Fired`,
  `Cancelled`, `Rejected` and `Deferred`. Input body tag 19 and output
  tag 19 are new; a run without triggers keeps its tape, hashes and
  goldens.
- Public API: `xynthex_core::triggers`, `VenueInput::Trigger`,
  `VenueOutput::Trigger`, `Venue::triggers`,
  `Venue::set_trigger_cascade_cap`, `Venue::trigger_cascade_cap`,
  `Rm2Config::trigger_cap`, `RFullConfig::trigger_cap`,
  `Manifest::trigger_cap`, `xynthex_tape::manifest::triggers_block`,
  `Exchange::reserve_cl_ord_id`, `Exchange::release_cl_ord_id` and
  `OrderTable::release_cl_ord_id`.

### Edges

- WS `runStatus` is sent (gateway.md 13.8.2): `k`, `lagNs`, `lateCount`,
  `sealed`, and the new optional `phase`, `t`, `startT`, `endT`,
  `startWall` and `endWall` (an estimate of the end in wall time while
  the run is live), once after the welcome, at once on a change of `k`,
  `sealed` or the phase, and otherwise once a second. The welcome carries
  `startT` and `endT`. Protocol 1 is unchanged. The TypeScript client
  ignores the new fields; a Rust client on the 0.1.0 wire types refuses
  them and must upgrade. `xynthex_ws::wire::Server` no longer denies
  unknown fields, so clients ignore fields added later.
- `GET /api/v1/run` adds `k`, `lagNs`, `lateCount` and the run's phase and
  times; `GET /api/v1/status` is new and public (no token): the phase,
  `runId` and the times, with no account data.
- Once the run is over a subscribe, a hello's, an account view's and an
  unanswered order session open included, is refused
  `RunEnded:sealing` while the run's files are written and `RunEnded`
  after, instead of `IngressFull:hub`; SBE market data answers S1 26
  `RunEnded` instead of 19 `IngressFull`. A hub gone mid run stays
  `IngressFull`.

### CI

- `release-check:package` repacks its persistent checkout into one pack
  before `cargo package`: a pack per fetch had filled gitoxide's pack table
  ("The slotmap turned out to be too small").

## [0.1.0] - 2026-12-01

First public release.

### Core

- A deterministic multi-instrument exchange on one underlying: a spot
  book, dated futures, a perpetual swap with funding and option chains,
  stepped by one sequencer on a single deterministic clock.
- Ledger, collateral, margin, liquidation and an insurance fund.
- Sealed run directories: manifest, input and output tapes, checkpoints
  and results; `xynthex replay` and `xynthex resim` check a run against
  the core, bit for bit, on x86_64 Linux and aarch64 macOS.
- Agents: market makers, delta hedgers, arbitrageurs, noise and informed
  traders; a live fundamental process; five library scenarios
  (jump-crash, vol-spike, funding-squeeze, expiry-pinning,
  liquidity-withdrawal) with occurrence conditions.

### Edges

- Order entry and market data over FIX, SBE and WebSocket gateways.
- A web frontend to watch every instrument and send orders by hand.

### Registry

- A content addressed registry of runs with a content store:
  `init`, `add`, `add-training`, `add-benchmark`, `verify`, `reproduce`,
  `retire`, `repair`, a gate list and `gate-ids`.
- `scripts/registry-reproduce.sh` reproduces the gate entries from a
  clean checkout and takes a reproduce floor (`REPRO_FLOOR`) below which
  entries are verified only.

### RL

- A lockstep RL environment with lockstep and options environment ids,
  in Rust and from Python (`xynthex-rl-py`), with Gymnasium, PettingZoo
  and Stable-Baselines3 views.
- `xynthex-rl-py` wheels for CPython 3.12 or later (abi3) on Linux
  x86_64 (manylinux_2_28) and macOS arm64, depending on numpy, with the
  extras `gym`, `pettingzoo` and `sb3`; each ships the MIT `LICENSE` and
  the third party notices of its extension module.
- Training records with a learning criterion against an untrained
  control and a noise floor.

### Benchmark

- A benchmark of a trained policy against a roster of market making
  baselines on the five library scenarios, recorded as benchmark record
  `b6b044d53a8bff0a02487962b7971af6be4e9406d21db6fff8d48be932565c0d`.
- **Negative result**: 0 of 5 scenarios beat the best baseline by the
  declared margin; see [docs/user/benchmark.md](docs/user/benchmark.md).
- The benchmark registry is the release asset
  `xynthex-0.1.0-benchmark-registry.tar.zst`, without the content store
  (about 6.5 GB, not published); `xynthex registry verify --gate` on it
  recomputes every verdict, but not the stored training and tuning runs
  (see [docs/user/benchmark.md](docs/user/benchmark.md)).

[0.1.0]: https://github.com/quantstratum/xynthex/releases/tag/v0.1.0
