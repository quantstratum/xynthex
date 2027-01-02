//! The residual of a liquidation pass, the insurance fund and
//! auto-deleveraging (ADR 0014 section 4 step 5 and section 5; XM3-12),
//! for accounts with futures and perps only.

use super::Venue;
use crate::ledger::collateral::AccountState;
use crate::ledger::{AdlClose, AdlLine, Asset, LedgerAccount, LedgerInput};
use crate::liquidation::{
    AdlRecord, AdlRecordLine, BankruptClock, LiquidationParams, LiquidationRecord, Outcome,
    share_out,
};
use crate::outputs::{AdlFill, CancelReason, CoreOutput};
use crate::venue::VenueOutput;
use liquidation_rs::{
    AccountHealth, AdlRankingPolicy, Adr0014Ranking, CounterpartyCandidate, DefaultWaterfallPolicy,
    ResidualDecision, ValidatedAdlCandidate, decide_residual,
};
use std::collections::BTreeMap;
use xynthex_types::{
    AccountId, Decimal, Exact, ExecId, Factor, InstrumentId, InstrumentKind, Lots, Rounding, Seq,
    SimDuration, SimTime, round_flow,
};

type R<T> = Result<T, String>;

fn text(e: &dyn std::fmt::Display) -> String {
    e.to_string()
}

/// One counterparty of one instrument, ranked (section 5 "Ranking").
#[derive(Debug, Clone)]
struct Ranked {
    account: AccountId,
    /// Accounts in liquidation rank last.
    last_resort: bool,
    u: i128,
    n: i128,
    b: i128,
    k: i128,
    /// Lots held, absolute.
    held: u64,
    /// Its own shortfall `X > 0` as the step starts.
    bankrupt: bool,
}

/// One planned close: `lots` of `instrument` between the bankrupt account
/// and `counterparty`.
#[derive(Debug, Clone, Copy)]
struct Planned {
    instrument: InstrumentId,
    counterparty: AccountId,
    rank: u32,
    lots: u64,
    at_mark: bool,
    /// `+1` when the bankrupt account is long, `-1` when short.
    s: i128,
}

/// What the fund has for each account in liquidation at one instant, under
/// `liq.bankrupt_wait` (section 5.1).
pub(super) struct Shares {
    /// Whether it does not cover their shortfalls together.
    pub(super) scarce: bool,
    /// Then, what each has: its earmark and its share of the free balance.
    of: BTreeMap<AccountId, i128>,
}

impl Venue {
    /// Moves the clocks of `liq.bankrupt_wait` to the views of `t`, whose
    /// accounts that are not healthy are `stressed` (section 5.1). An account
    /// with no derivative position has nothing to close, and no clock.
    pub(super) fn time_bankrupt(&mut self, t: SimTime, stressed: &[AccountId]) -> R<()> {
        let Some(params) = self.liquidation else {
            return Ok(());
        };
        let Some(wait) = params.bankrupt_wait else {
            return Ok(());
        };
        let mut clocks = BTreeMap::new();
        let timed = self.bankrupt.keys().chain(stressed).copied();
        for account in timed.collect::<std::collections::BTreeSet<_>>() {
            if self.derivative_positions(account).is_empty() {
                continue;
            }
            let short =
                stressed.contains(&account) && self.shortfall(account, params.max_slippage)? > 0;
            let clock = self.bankrupt.get(&account).copied();
            if let Some(clock) = BankruptClock::seen(clock, short, t, wait) {
                clocks.insert(account, clock);
            }
        }
        self.bankrupt = clocks;
        Ok(())
    }

    /// Whether `account` has had a shortfall for `wait` by the views of `t`.
    pub(super) fn is_overdue(&self, account: AccountId, t: SimTime, wait: SimDuration) -> bool {
        self.bankrupt
            .get(&account)
            .is_some_and(|c| c.is_over(t, wait))
    }

    /// What the fund has for each account in liquidation now. Each needs its
    /// shortfall less its own earmark, which is its own whatever the others
    /// need; the free balance, less every earmark, is shared by [`share_out`]
    /// in account order.
    pub(super) fn fund_shares(&self, max_slippage: Decimal) -> R<Shares> {
        let earmarked = |a: &AccountId| self.earmarks.get(a).copied().unwrap_or(0);
        let mut accounts = Vec::new();
        let mut needs = Vec::new();
        for a in &self.in_liquidation {
            let need = self
                .shortfall(*a, max_slippage)?
                .checked_sub(earmarked(a))
                .ok_or("fund share overflow")?;
            if need > 0 {
                accounts.push(*a);
                needs.push(need);
            }
        }
        let free = self
            .exchange
            .ledger()
            .balance(LedgerAccount::Insurance, Asset::Quote)
            .map_err(|e| text(&e))?
            .checked_sub(self.earmarks.values().sum())
            .ok_or("fund overflow")?;
        let shares = share_out(free, &needs)?;
        let scarce = shares != needs;
        let mut of = BTreeMap::new();
        for (a, share) in accounts.into_iter().zip(shares) {
            let own = share
                .checked_add(earmarked(&a))
                .ok_or("fund share overflow")?;
            of.insert(a, own);
        }
        Ok(Shares { scarce, of })
    }

    /// Whether the fund does not cover together the shortfalls of the
    /// accounts in liquidation, under `liq.bankrupt_wait`.
    pub(super) fn fund_is_scarce(&self, params: LiquidationParams) -> R<bool> {
        Ok(params.bankrupt_wait.is_some() && self.fund_shares(params.max_slippage)?.scarce)
    }

    /// The residual of a pass under `liq.bankrupt_wait` (section 5.1): with
    /// positions and a shortfall, auto-deleveraging if `may_close`, with what
    /// `shares` gives the account; with none, the draw of the same.
    #[expect(clippy::too_many_arguments, reason = "the step's state")]
    pub(super) fn shared_residual(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        may_close: bool,
        shares: &Shares,
        max_slippage: Decimal,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> R<Outcome> {
        if self.margin_view(account)?.view.state == AccountState::Healthy {
            self.earmark(account, 0, out);
            return Ok(Outcome::Recovered);
        }
        let x = self.shortfall(account, max_slippage)?;
        let mut fund = self.fund_for(account)?.max(0).min(x);
        if shares.scarce {
            fund = fund.min(shares.of.get(&account).copied().unwrap_or(0));
        }
        if !self.derivative_positions(account).is_empty() {
            return if may_close && x > 0 {
                self.adl(seq, t, account, x, fund, max_slippage, core, out)
            } else {
                Ok(Outcome::Open)
            };
        }
        if x == 0 || self.sellable(account) {
            return Ok(Outcome::Open);
        }
        self.draw(seq, t, account, fund, out)?;
        Ok(if fund == x {
            Outcome::ClosedCovered
        } else {
            Outcome::Uncovered
        })
    }

    /// The free balance of the fund for `account`: the ledger balance less
    /// the earmarks of the other accounts.
    pub(super) fn fund_for(&self, account: AccountId) -> R<i128> {
        let balance = self
            .exchange
            .ledger()
            .balance(LedgerAccount::Insurance, Asset::Quote)
            .map_err(|e| text(&e))?;
        let others: i128 = self
            .earmarks
            .iter()
            .filter(|(a, _)| **a != account)
            .map(|(_, v)| *v)
            .sum();
        balance
            .checked_sub(others)
            .ok_or_else(|| "fund overflow".to_owned())
    }

    /// True if `account` holds at least one spot lot of XYZ.
    pub(super) fn sellable(&self, account: AccountId) -> bool {
        self.exchange
            .ledger()
            .balance(LedgerAccount::Participant(account), Asset::Base)
            .is_ok_and(|b| b >= 1)
    }

    /// The linear positions of `account`, by instrument: `(id, q)`.
    fn derivative_positions(&self, account: AccountId) -> Vec<(InstrumentId, i64)> {
        let ledger = self.exchange.ledger();
        ledger
            .positions()
            .iter()
            .filter(|((a, id), p)| {
                *a == account
                    && p.q != 0
                    && ledger
                        .instrument_spec(*id)
                        .is_some_and(|s| !matches!(s.spec().kind, InstrumentKind::Spot))
            })
            .map(|((_, id), p)| (*id, p.q))
            .collect()
    }

    /// `X = max(0, -e)`, `e` the equity of ECON 10.3 (the upnl of futures
    /// and perps, the value of options)
    /// with XYZ at its liquidation value `I_t * (1 - liq.max_slippage)`
    /// (0 below one spot lot), rounded half to even to quanta.
    pub(super) fn shortfall(&self, account: AccountId, max_slippage: Decimal) -> R<i128> {
        let ledger = self.exchange.ledger();
        let participant = LedgerAccount::Participant(account);
        let mut e = ledger
            .balance(participant, Asset::Quote)
            .map_err(|e| text(&e))?;
        for (id, q) in self.derivative_positions(account) {
            let mark = *self.marks.get(&id).ok_or("a position without a mark")?;
            let option = ledger
                .instrument_spec(id)
                .is_some_and(|s| matches!(s.spec().kind, InstrumentKind::Option { .. }));
            let term = if option {
                ledger.value(id, q, mark).map_err(|e| text(&e))?
            } else {
                ledger.upnl(account, id, mark).map_err(|e| text(&e))?.get()
            };
            e = e.checked_add(term).ok_or("equity overflow")?;
        }
        let xyz = ledger
            .balance(participant, Asset::Base)
            .map_err(|e| text(&e))?;
        if xyz >= 1 {
            let lot = self.spot_lot().ok_or("XYZ held with no spot instrument")?;
            let value = Exact::product(
                &[
                    Factor::Int(xyz),
                    Factor::Dec(lot),
                    Factor::Dec(self.refs.index()),
                    Factor::Dec(Decimal::ONE - max_slippage),
                ],
                "xyz value",
            )
            .map_err(|e| text(&e))?;
            let value = round_flow(&value, ledger.cash_quantum())
                .map_err(|e| text(&e))?
                .get();
            e = e.checked_add(value).ok_or("equity overflow")?;
        }
        Ok(e.checked_neg().ok_or("equity overflow")?.max(0))
    }

    fn spot_lot(&self) -> Option<Decimal> {
        let ledger = self.exchange.ledger();
        let router = self.exchange.exchange().router();
        (0..router.len()).find_map(|i| {
            let id = InstrumentId(u32::try_from(i).ok()?);
            let spec = ledger.instrument_spec(id)?.spec();
            (spec.kind == InstrumentKind::Spot).then_some(spec.lot)
        })
    }

    /// Sets or releases the earmark of `account`, taped.
    pub(super) fn earmark(&mut self, account: AccountId, amount: i128, out: &mut Vec<VenueOutput>) {
        if amount > 0 {
            self.earmarks.insert(account, amount);
            out.push(VenueOutput::Liquidation(LiquidationRecord::Earmark {
                account,
                amount,
                set: true,
            }));
        } else if let Some(old) = self.earmarks.remove(&account) {
            out.push(VenueOutput::Liquidation(LiquidationRecord::Earmark {
                account,
                amount: old,
                set: false,
            }));
        }
    }

    /// Applies one ledger input and tapes its postings.
    fn post(&mut self, input: &LedgerInput, out: &mut Vec<VenueOutput>) -> R<()> {
        let applied = self
            .exchange
            .ledger_mut()
            .apply(input)
            .map_err(|e| text(&e))?;
        out.extend(
            applied
                .entries
                .into_iter()
                .map(|e| VenueOutput::Core(CoreOutput::Posting(e))),
        );
        Ok(())
    }

    /// A draw of `amount` for `account`, which takes its earmark first.
    fn draw(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        amount: i128,
        out: &mut Vec<VenueOutput>,
    ) -> R<()> {
        if amount > 0 {
            self.post(
                &LedgerInput::InsuranceDraw {
                    seq,
                    t,
                    account,
                    amount,
                },
                out,
            )?;
        }
        // Taped after the draw (CORE 8.3.4).
        self.earmark(account, 0, out);
        Ok(())
    }

    /// Section 4 step 5: the residual of a pass, after the spot sale and
    /// the plan.
    pub(super) fn residual(
        &mut self,
        seq: Seq,
        t: SimTime,
        account: AccountId,
        max_slippage: Decimal,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> R<Outcome> {
        let health = match self.margin_view(account)?.view.state {
            AccountState::Healthy => AccountHealth::Healthy,
            AccountState::ReduceOnly => AccountHealth::ReduceOnly,
            AccountState::Default => AccountHealth::Bankrupt,
        };
        if health == AccountHealth::Healthy {
            self.earmark(account, 0, out);
            return Ok(Outcome::Recovered);
        }
        let x = self.shortfall(account, max_slippage)?;
        let fund = self.fund_for(account)?;
        let positions = !self.derivative_positions(account).is_empty();
        let sellable = self.sellable(account);
        match decide_residual(
            health,
            x,
            fund,
            positions,
            sellable,
            DefaultWaterfallPolicy::XynthexAdr0014,
        ) {
            ResidualDecision::Recovered => {
                self.earmark(account, 0, out);
                Ok(Outcome::Recovered)
            }
            ResidualDecision::RunAdl { .. } => {
                self.adl(seq, t, account, x, fund, max_slippage, core, out)
            }
            ResidualDecision::Draw { amount } => {
                self.draw(seq, t, account, amount, out)?;
                Ok(if amount == x {
                    Outcome::ClosedCovered
                } else {
                    Outcome::Uncovered
                })
            }
            ResidualDecision::OpenNoDraw => Ok(Outcome::Open),
        }
    }

    /// Section 5: closes every linear position of `bankrupt` against the
    /// ranked counterparties, with `Y = x - fund`: above zero, or zero for an
    /// account `liq.bankrupt_wait` closes at the marks, the fund paying it all.
    #[expect(clippy::too_many_arguments, reason = "the step's state")]
    #[expect(
        clippy::too_many_lines,
        reason = "rank, allocate, price, book, in order"
    )]
    fn adl(
        &mut self,
        seq: Seq,
        t: SimTime,
        bankrupt: AccountId,
        x: i128,
        fund: i128,
        max_slippage: Decimal,
        core: &mut u32,
        out: &mut Vec<VenueOutput>,
    ) -> R<Outcome> {
        let y = x.checked_sub(fund).ok_or("Y overflow")?;
        let ledger = self.exchange.ledger();
        let c_q = ledger.cash_quantum();
        let mut planned: Vec<Planned> = Vec::new();
        // The value `|Qc| * M * m` of one close, exact.
        let value = |venue: &Self, id: InstrumentId, lots: u64| -> R<Exact> {
            let spec = venue
                .exchange
                .ledger()
                .instrument_spec(id)
                .ok_or("an unknown instrument")?
                .spec();
            let mark = *venue.marks.get(&id).ok_or("a position without a mark")?;
            Exact::product(
                &[
                    Factor::UInt(u128::from(lots)),
                    Factor::Dec(spec.lot),
                    Factor::Dec(spec.contract_size),
                    Factor::Dec(mark),
                ],
                "adl value",
            )
            .map_err(|e| text(&e))
        };
        for (id, q) in self.derivative_positions(bankrupt) {
            let mut ranked = self.rank(bankrupt, id, q, max_slippage)?;
            sort_ranked(&mut ranked)?;
            let mut remaining = q.unsigned_abs();
            for (rank, c) in ranked.iter().enumerate() {
                if remaining == 0 {
                    break;
                }
                let lots = remaining.min(c.held);
                remaining -= lots;
                planned.push(Planned {
                    instrument: id,
                    counterparty: c.account,
                    rank: u32::try_from(rank).map_err(|e| text(&e))?,
                    lots,
                    at_mark: c.bankrupt,
                    s: if q > 0 { 1 } else { -1 },
                });
            }
            if remaining > 0 {
                return Err("ADL found too few counterparties".to_owned());
            }
        }
        // N_all and N, in quanta.
        let (mut n_all, mut n) = (0_i128, 0_i128);
        for p in &planned {
            let v = round_flow(&value(self, p.instrument, p.lots)?, c_q)
                .map_err(|e| text(&e))?
                .get();
            n_all = n_all.checked_add(v).ok_or("N overflow")?;
            if !p.at_mark {
                n = n.checked_add(v).ok_or("N overflow")?;
            }
        }
        let y_prime = if n == 0 || n_all == 0 {
            0
        } else {
            let y_s = Exact::product(&[Factor::Int(y), Factor::Int(n)], "Y_s")
                .map_err(|e| text(&e))?
                .round_quotient_to_units(
                    u128::try_from(n_all).map_err(|e| text(&e))?,
                    0,
                    Rounding::Down,
                    "Y_s",
                )
                .map_err(|e| text(&e))?;
            let cap = Exact::product(&[Factor::Dec(self.adl_max_shift), Factor::Int(n)], "cap")
                .map_err(|e| text(&e))?
                .round_to_units(0, Rounding::Down, "cap")
                .map_err(|e| text(&e))?;
            y_s.min(cap)
        };
        // Phase: cancel the counterparties' resting orders on each
        // instrument closed, by instrument and account.
        let mut cancel: Vec<_> = self
            .exchange
            .exchange()
            .table()
            .iter()
            .filter(|e| {
                planned
                    .iter()
                    .any(|p| p.instrument == e.instrument && p.counterparty == e.account)
            })
            .map(|e| (e.instrument, e.account, e.id))
            .collect();
        cancel.sort_unstable();
        if !cancel.is_empty() {
            let ids: Vec<_> = cancel.iter().map(|c| c.2).collect();
            let outs =
                self.exchange
                    .exchange_mut()
                    .cancel_orders(seq, &ids, CancelReason::AutoDeleverage);
            *core = super::count(*core, outs.len())?;
            out.extend(outs.into_iter().map(VenueOutput::Core));
        }
        // Cash per line: shifted `A * (N + s Y') / (D N)`, or `A / D` at the
        // mark; the bankrupt side rounds up (in its favour), the other half
        // to even.
        let mut closes: BTreeMap<InstrumentId, Vec<AdlLine>> = BTreeMap::new();
        let mut fills = Vec::new();
        let mut lines = Vec::new();
        let mut positions: BTreeMap<(AccountId, InstrumentId), i64> = BTreeMap::new();
        let mut next_exec = || -> R<ExecId> {
            let e = ExecId { seq, index: *core };
            *core = super::count(*core, 1)?;
            Ok(e)
        };
        // With no shift every close is at the mark, and says so. A run without
        // `liq.bankrupt_wait` says it only of a bankrupt counterparty, as the
        // ones recorded before (QA N269).
        let waits = self.liquidation.is_some_and(|l| l.bankrupt_wait.is_some());
        let unshifted = waits && y_prime == 0;
        for p in &planned {
            let at_mark = p.at_mark || unshifted;
            let v = value(self, p.instrument, p.lots)?;
            let signed = |sign: i128, mode: Rounding| -> R<i128> {
                if p.at_mark {
                    v.scaled(Factor::Int(sign), "adl cash")
                        .and_then(|e| e.round_to_units(c_q.dp(), mode, "adl cash"))
                        .map_err(|e| text(&e))
                } else {
                    let shift = n
                        .checked_add(p.s.checked_mul(y_prime).ok_or("shift overflow")?)
                        .ok_or("shift overflow")?;
                    v.scaled(Factor::Int(sign), "adl cash")
                        .and_then(|e| e.scaled(Factor::Int(shift), "adl cash"))
                        .and_then(|e| {
                            e.round_quotient_to_units(
                                u128::try_from(n)
                                    .map_err(|_| xynthex_types::TypesError::Overflow { op: "N" })?,
                                c_q.dp(),
                                mode,
                                "adl cash",
                            )
                        })
                        .map_err(|e| text(&e))
                }
            };
            // The bankrupt side sells when long: it receives.
            let own = signed(p.s, Rounding::Up)?;
            let other = signed(-p.s, Rounding::HalfEven)?;
            let (e_own, e_other) = (next_exec()?, next_exec()?);
            let lines_of = closes.entry(p.instrument).or_default();
            for (account, exec, cash) in [(bankrupt, e_own, own), (p.counterparty, e_other, other)]
            {
                lines_of.push(AdlLine {
                    account,
                    exec,
                    lots: p.lots,
                    cash,
                });
                let before = *positions
                    .entry((account, p.instrument))
                    .or_insert_with(|| self.exchange.ledger().position(account, p.instrument).q);
                let lots = i64::try_from(p.lots).map_err(|e| text(&e))?;
                let after = if before > 0 {
                    before - lots
                } else {
                    before + lots
                };
                positions.insert((account, p.instrument), after);
                fills.push(AdlFill {
                    exec,
                    account,
                    instrument: p.instrument,
                    lots: Lots(p.lots),
                    position: after,
                    cash,
                    at_mark,
                });
            }
            lines.push(AdlRecordLine {
                instrument: p.instrument,
                counterparty: p.counterparty,
                rank: p.rank,
                lots: Lots(p.lots),
                at_mark,
                exec_bankrupt: e_own,
                exec_counterparty: e_other,
            });
        }
        out.push(VenueOutput::Liquidation(LiquidationRecord::Adl(
            AdlRecord {
                account: bankrupt,
                y,
                y_prime,
                n,
                n_all,
                lines,
            },
        )));
        out.extend(
            fills
                .into_iter()
                .map(|f| VenueOutput::Core(CoreOutput::AdlClose(f))),
        );
        self.post(
            &LedgerInput::Adl {
                seq,
                t,
                closes: closes
                    .into_iter()
                    .map(|(instrument, lines)| AdlClose { instrument, lines })
                    .collect(),
                top_up: (bankrupt, 0),
            },
            out,
        )?;
        let sellable = self.sellable(bankrupt);
        let fully = y_prime == y;
        if fully {
            // e of L should be minus the amount not yet drawn; a shortfall
            // of rounding is topped up from the CCP.
            let left = self.shortfall(bankrupt, max_slippage)?;
            let gap = left.checked_sub(fund).ok_or("top-up overflow")?;
            // Rounding leaves at most one quantum per close of L: a larger
            // gap is a wrong close, never topped up silently.
            let closes = i128::try_from(planned.len()).map_err(|e| text(&e))?;
            if gap > closes {
                return Err(format!(
                    "an ADL top-up of {gap} quanta above its bound of {closes}"
                ));
            }
            if gap > 0 {
                self.post(
                    &LedgerInput::Adl {
                        seq,
                        t,
                        closes: Vec::new(),
                        top_up: (bankrupt, gap),
                    },
                    out,
                )?;
            }
        }
        // The fund: drawn now only if N_all > 0 and no sellable XYZ is
        // held; otherwise X - Y is earmarked for the draw at the pass where
        // the XYZ is gone.
        if n_all > 0 && !sellable {
            self.draw(seq, t, bankrupt, fund, out)?;
        } else if sellable {
            self.earmark(bankrupt, fund, out);
        }
        Ok(if sellable {
            Outcome::Open
        } else if fully {
            Outcome::ClosedByAdl
        } else {
            Outcome::Uncovered
        })
    }

    /// The counterparties of `bankrupt` on `id` (position `q`), unsorted.
    fn rank(
        &self,
        bankrupt: AccountId,
        id: InstrumentId,
        q: i64,
        max_slippage: Decimal,
    ) -> R<Vec<Ranked>> {
        let ledger = self.exchange.ledger();
        let spec = ledger
            .instrument_spec(id)
            .ok_or("an unknown instrument")?
            .spec();
        let mark = *self.marks.get(&id).ok_or("a position without a mark")?;
        let fits = |v: i128| -> R<i128> {
            i64::try_from(v)
                .map(i128::from)
                .map_err(|_| "an ADL ranking value outside 64 bits".to_owned())
        };
        let mut out = Vec::new();
        for ((a, i), p) in ledger.positions() {
            if *i != id || *a == bankrupt || p.q == 0 || (p.q > 0) == (q > 0) {
                continue;
            }
            let u = fits(ledger.upnl(*a, id, mark).map_err(|e| text(&e))?.get())?;
            let b = fits(p.basis.checked_abs().ok_or("basis overflow")?.max(1))?;
            let notional = Exact::product(
                &[
                    Factor::UInt(u128::from(p.q.unsigned_abs())),
                    Factor::Dec(spec.lot),
                    Factor::Dec(spec.contract_size),
                    Factor::Dec(mark),
                ],
                "notional",
            )
            .map_err(|e| text(&e))?;
            let n = fits(
                round_flow(&notional, ledger.cash_quantum())
                    .map_err(|e| text(&e))?
                    .get()
                    .max(1),
            )?;
            let k = fits(self.margin_view(*a)?.view.collateral.max(1))?;
            let last_resort = self.in_liquidation.contains(a);
            let bankrupt_cp = last_resort && self.shortfall(*a, max_slippage)? > 0;
            out.push(Ranked {
                account: *a,
                last_resort,
                u,
                n,
                b,
                k,
                held: p.q.unsigned_abs(),
                bankrupt: bankrupt_cp,
            });
        }
        Ok(out)
    }
}

/// Sorts counterparties using `liquidation_rs::Adr0014Ranking` after validating
/// every candidate's 64-bit ranking factors upfront.
fn sort_ranked(v: &mut [Ranked]) -> R<()> {
    let mut keyed: Vec<(ValidatedAdlCandidate, Ranked)> = Vec::with_capacity(v.len());
    for item in v.iter().cloned() {
        let cand = CounterpartyCandidate {
            account_id: u64::from(item.account.get()),
            position_lots: i64::try_from(item.held).unwrap_or(i64::MAX),
            mark_value_quanta: item.n,
            basis_quanta: item.b,
            upnl_quanta: item.u,
            collateral_quanta: item.k,
            equity_quanta: item.k,
            margin_quanta: 0,
            in_liquidation: item.last_resort,
            shortfall_x_quanta: i128::from(item.bankrupt),
        };
        let validated = ValidatedAdlCandidate::try_from_candidate(cand)
            .map_err(|_| "an ADL ranking value outside 64 bits".to_owned())?;
        keyed.push((validated, item));
    }
    keyed.sort_by(|(a, _), (b, _)| Adr0014Ranking.cmp_priority(a, b));
    for (slot, (_, item)) in v.iter_mut().zip(keyed) {
        *slot = item;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(id: u32, last_resort: bool, u: i128, n: i128, b: i128, k: i128) -> Ranked {
        Ranked {
            account: AccountId(id),
            last_resort,
            u,
            n,
            b,
            k,
            held: 1,
            bankrupt: false,
        }
    }

    fn ranked(mut v: Vec<Ranked>) -> Vec<u32> {
        sort_ranked(&mut v).unwrap();
        v.iter().map(|r| r.account.get()).collect()
    }

    #[test]
    fn profit_first_then_score_then_id_then_last_resort() {
        let v = vec![
            r(1, false, -5, 10, 1, 1),
            r(2, false, 5, 10, 1, 1),
            r(3, false, 5, 10, 1, 2),
            r(4, true, 50, 10, 1, 1),
            r(5, false, 5, 10, 1, 1),
        ];
        // 2 and 5 tie on the score (id breaks it); 3 has half the score.
        assert_eq!(ranked(v), vec![2, 5, 3, 1, 4]);
    }

    #[test]
    fn scores_near_the_64_bit_bound_compare_exactly() {
        let m = i128::from(i64::MAX);
        // u n / (b k): (m * m) / (1 * m) = m against (m * (m - 1)) / (1 * m).
        let v = vec![r(1, false, m, m - 1, 1, m), r(2, false, m, m, 1, m)];
        assert_eq!(ranked(v), vec![2, 1]);
        // u <= 0: (u k) / (b n), the least negative first.
        let v = vec![r(1, false, -m, m, 1, m), r(2, false, -(m - 1), m, 1, m)];
        assert_eq!(ranked(v), vec![2, 1]);
    }
}
