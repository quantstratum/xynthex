//! Accounts that continue from one run to the next (ADR 0026).
//!
//! At a run's end `serve` records, per external account, its cash and XYZ
//! balances and its open positions, each by instrument symbol (ids are
//! renumbered at every run) with its basis, in `<runs_dir>/account_carry.json`
//! ([`AccountCarry`]). The next run that continues (`"continue": true`)
//! declares each such account with those balances and sets its positions
//! at the grid listing of its start (`RFullConfig::carried`), so the
//! carried state is part of the run's configuration: its manifest records
//! it and the verifier replays it. The grid listing lists the strike of
//! each carried option of a listed expiry, call and put, even when its
//! chain, centred anew on the carried index, leaves it out: the position
//! keeps its instrument until it expires or its holder closes it.
//!
//! A position whose symbol the next run does not list (its instrument
//! expired between the runs) is settled before the run, at the index the
//! previous run ended at, with the ledger's settlement formulas: a future
//! (or a perpetual) is paid its value at that price less its basis, an
//! option its exercise cash when strictly in the money. The amount goes
//! into the carried cash, and the run tells each such position at its
//! start (`RFullConfig::carry_settled`): the account's settlements list it
//! with its lots, the price and the cash, marked as settled at the run
//! change. A spot position needs no settlement: its XYZ is
//! in the carried XYZ balance, so only its entry price is lost.
//!
//! An account in hedge mode (ADR 0028) carries its mode and its legs, a
//! matched pair's included, beside the net positions, which alone settle
//! and move cash.
//!
//! Resting orders and triggers are not carried: they end with the run.
//! Fills, `seq` and the report stores start afresh in every run; the
//! history store keeps each run's fills (ADR 0026 addendum), and the carry
//! records each account's totals of the run it ends ([`RunTotals`]), which
//! the next run serves as `previousRun` of `GET /api/v1/account`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use xynthex_core::ledger::{Asset, Ledger, LedgerAccount};
use xynthex_core::sessions::{ExternalAccount, MAX_EXTERNAL_ENDOWMENT};
use xynthex_core::venue::{CarryIn, CarryLegsIn, CarrySettled};
use xynthex_types::{
    AccountId, BaseQ, CashQ, CashQuantum, Decimal, Exact, Factor, InstrumentKind, OptionRight,
    round_flow,
};

use crate::rfull::RFullConfig;

/// The file name of the account carry in the runs directory.
pub const ACCOUNT_CARRY_FILE: &str = "account_carry.json";

/// The largest `account_carry.json` read, in bytes.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The kind of a held position, with what its settlement needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldKind {
    /// Spot: its XYZ is in the balance.
    Spot,
    /// A dated linear future.
    Future,
    /// The perpetual.
    Perpetual,
    /// An option.
    Option {
        /// Integer strike in USDC.
        strike: u64,
        /// Call (`true`) or put.
        call: bool,
    },
}

/// One open position at a run's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldPosition {
    /// The instrument's canonical symbol.
    pub symbol: String,
    /// Signed lots, not zero.
    pub q: i64,
    /// Its basis in cash quanta (ECON 10.3).
    pub basis: i128,
    /// The instrument's lot.
    pub lot: Decimal,
    /// Its contract size `M`.
    pub contract_size: Decimal,
    /// Its kind.
    pub kind: HeldKind,
}

/// An account's totals of the run a carry ends (ADR 0026 addendum): the
/// ledger's counters (ECON 10.3) summed over every position the account
/// had in the run, closed and settled ones included. A hedged account's
/// (ADR 0028) are those of its legs, plus what its net positions realised
/// before the mode was set. Display only: the
/// next run's configuration, manifest and hashes never read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunTotals {
    /// Realised PnL, cash quanta: fills, ADL closes, settlements.
    pub realised: i128,
    /// Fees, cash quanta (negative: net rebates).
    pub fees: i128,
    /// Funding received, cash quanta (negative: paid).
    pub funding: i128,
}

/// The previous run's totals per carried account, for the edge
/// (`previousRun` of `GET /api/v1/account`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreviousRun {
    /// That run's id.
    pub run_id: String,
    /// Its totals, per account the carry recorded them for.
    pub totals: BTreeMap<AccountId, RunTotals>,
}

/// The basis of the legs of `account` less that of their net positions, over
/// the instruments with legs in a carry (ADR 0028): what the legs realised
/// less what the net positions did. A fill that opens a leg against the
/// other one realises part of the net position at once and none of a leg, so
/// it is not zero while both are open (negative after a profit); it is zero
/// with no open leg.
fn crossed(account: AccountId, carried: &[CarryIn], legs: &[CarryLegsIn]) -> i128 {
    legs.iter()
        .filter(|l| l.account == account)
        .map(|l| {
            let net = carried
                .iter()
                .find(|c| c.account == account && c.symbol == l.symbol)
                .map_or(0, |c| c.basis);
            l.long.1.saturating_add(l.short.1).saturating_sub(net)
        })
        .fold(0, i128::saturating_add)
}

impl AccountCarry {
    /// The totals this carry recorded, as the run `next` serves them, once
    /// the carry is restored in it ([`restore`]). What the net position of
    /// legs `next` does not hold (their instrument expired between the
    /// runs) realised ahead of them is added: it settles for its own cash,
    /// so no later run counts that part.
    #[must_use]
    pub fn previous_run(&self, next: &RFullConfig) -> PreviousRun {
        PreviousRun {
            run_id: self.run_id.clone(),
            totals: self
                .accounts
                .iter()
                .filter_map(|a| {
                    let mut t = a.totals?;
                    t.realised = t
                        .realised
                        .saturating_add(crossed(a.account, &next.carried, &next.carried_legs))
                        .saturating_sub(a.crossed());
                    Some((a.account, t))
                })
                .collect(),
        }
    }
}

/// One external account at a run's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldAccount {
    /// The account.
    pub account: AccountId,
    /// USDC, cash quanta (may be negative: a debt).
    pub cash: i128,
    /// XYZ, base quanta.
    pub base: i128,
    /// Its kept balance (`accounts.json`) at the same moment, for an
    /// account opened during runs: a deposit kept after it (one the run
    /// did not apply) is added at the next start.
    pub kept: Option<(i128, i128)>,
    /// Its open positions, by symbol.
    pub positions: Vec<HeldPosition>,
    /// Its totals of the run; `None` in a carry written before they were
    /// recorded.
    pub totals: Option<RunTotals>,
    /// Whether it is in hedge mode (ADR 0028).
    pub hedge: bool,
    /// Its open legs, by symbol; empty for a one way account.
    pub legs: Vec<HeldLegs>,
}

/// The legs of a hedged account in one instrument at a run's end, one of
/// them open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLegs {
    /// The instrument's canonical symbol.
    pub symbol: String,
    /// Signed lots and basis of the long leg.
    pub long: (i64, i128),
    /// Signed lots and basis of the short leg.
    pub short: (i64, i128),
}

impl HeldAccount {
    /// The basis of its open legs less that of their net positions (ADR
    /// 0028): zero for a one way account. What the legs realised in a run is
    /// what the net positions did, plus this at its end, less this at its
    /// start; the mode changes only with no leg open, when it is zero.
    fn crossed(&self) -> i128 {
        self.legs
            .iter()
            .map(|l| {
                let net = self
                    .positions
                    .iter()
                    .find(|p| p.symbol == l.symbol)
                    .map_or(0, |p| p.basis);
                l.long.1.saturating_add(l.short.1).saturating_sub(net)
            })
            .fold(0, i128::saturating_add)
    }

    /// The legs to carry: the recorded ones that add up to the net position
    /// of their symbol, and the net position itself as one leg where none
    /// does, so a hedged account's legs always match its positions.
    fn legs_in(&self) -> Vec<CarryLegsIn> {
        if !self.hedge {
            return Vec::new();
        }
        let net = |symbol: &str| {
            self.positions
                .iter()
                .find(|p| p.symbol == symbol)
                .map_or(0, |p| p.q)
        };
        let legs = |symbol: &str, long, short| CarryLegsIn {
            account: self.account,
            symbol: symbol.to_owned(),
            long,
            short,
        };
        let mut out: BTreeMap<&str, CarryLegsIn> = self
            .legs
            .iter()
            .filter(|l| {
                l.long.0 >= 0
                    && l.short.0 <= 0
                    && (l.long.0 != 0 || l.short.0 != 0)
                    && l.long.0.checked_add(l.short.0) == Some(net(&l.symbol))
            })
            .map(|l| (l.symbol.as_str(), legs(&l.symbol, l.long, l.short)))
            .collect();
        for p in self.positions.iter().filter(|p| p.kind != HeldKind::Spot) {
            let whole = (p.q, p.basis);
            out.entry(&p.symbol).or_insert_with(|| {
                if p.q > 0 {
                    legs(&p.symbol, whole, (0, 0))
                } else {
                    legs(&p.symbol, (0, 0), whole)
                }
            });
        }
        out.into_values().collect()
    }
}

/// The accounts of a run that ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCarry {
    /// The run they come from.
    pub run_id: String,
    /// The index the run ended at: the settlement price of a position
    /// whose instrument the next run does not list.
    pub index: Decimal,
    /// The accounts, by id.
    pub accounts: Vec<HeldAccount>,
}

fn held_kind(kind: InstrumentKind) -> HeldKind {
    match kind {
        InstrumentKind::Spot => HeldKind::Spot,
        InstrumentKind::Future => HeldKind::Future,
        InstrumentKind::Perpetual => HeldKind::Perpetual,
        InstrumentKind::Option { strike, right } => HeldKind::Option {
            strike,
            call: right == OptionRight::Call,
        },
    }
}

impl AccountCarry {
    /// The carry of `accounts` in `ledger` at the end of the run of `scenario`;
    /// `kept` is the kept accounts' file at that moment.
    #[must_use]
    pub fn of_ledger(
        scenario: &RFullConfig,
        run_id: &str,
        index: Decimal,
        ledger: &Ledger,
        accounts: &[AccountId],
        kept: &BTreeMap<AccountId, ExternalAccount>,
    ) -> Self {
        let balance = |a: AccountId, asset| {
            ledger
                .balance(LedgerAccount::Participant(a), asset)
                .unwrap_or(0)
        };
        let mut accounts: Vec<HeldAccount> = accounts
            .iter()
            .map(|&account| HeldAccount {
                account,
                cash: balance(account, Asset::Quote),
                base: balance(account, Asset::Base),
                kept: kept.get(&account).map(|k| (k.cash.0, k.base.0)),
                totals: Some(
                    ledger
                        .positions()
                        .range((account, xynthex_types::InstrumentId(0))..)
                        .take_while(|((a, _), _)| *a == account)
                        .fold(RunTotals::default(), |t, (_, p)| RunTotals {
                            realised: t.realised.saturating_add(p.realised),
                            fees: t.fees.saturating_add(p.fees),
                            funding: t.funding.saturating_add(p.funding),
                        }),
                ),
                hedge: ledger.is_hedged(account),
                legs: ledger
                    .all_legs()
                    .range((account, xynthex_types::InstrumentId(0))..)
                    .take_while(|((a, _), _)| *a == account)
                    .filter(|(_, l)| !l.is_flat())
                    .filter_map(|((_, id), l)| {
                        Some(HeldLegs {
                            symbol: ledger.instrument_spec(*id)?.spec().symbol.clone(),
                            long: (l.long.q, l.long.basis),
                            short: (l.short.q, l.short.basis),
                        })
                    })
                    .collect(),
                positions: ledger
                    .positions()
                    .range((account, xynthex_types::InstrumentId(0))..)
                    .take_while(|((a, _), _)| *a == account)
                    .filter(|(_, p)| p.q != 0)
                    .filter_map(|((_, id), p)| {
                        let s = ledger.instrument_spec(*id)?.spec();
                        Some(HeldPosition {
                            symbol: s.symbol.clone(),
                            q: p.q,
                            basis: p.basis,
                            lot: s.lot,
                            contract_size: s.contract_size,
                            kind: held_kind(s.kind),
                        })
                    })
                    .collect(),
            })
            .collect();
        // The net counters above, to the legs' (ADR 0028).
        for a in &mut accounts {
            let (start, end) = (
                crossed(a.account, &scenario.carried, &scenario.carried_legs),
                a.crossed(),
            );
            if let Some(t) = &mut a.totals {
                t.realised = t.realised.saturating_add(end).saturating_sub(start);
            }
        }
        Self {
            run_id: run_id.to_owned(),
            index,
            accounts,
        }
    }

    /// The carry as `account_carry.json` holds it: integers and decimals as
    /// strings.
    #[must_use]
    pub fn to_json(&self) -> String {
        let position = |p: &HeldPosition| {
            let (kind, strike, right) = match p.kind {
                HeldKind::Spot => ("spot", None, None),
                HeldKind::Future => ("future", None, None),
                HeldKind::Perpetual => ("perpetual", None, None),
                HeldKind::Option { strike, call } => {
                    ("option", Some(strike), Some(if call { "C" } else { "P" }))
                }
            };
            serde_json::json!({
                "symbol": p.symbol,
                "q": p.q.to_string(),
                "basis": p.basis.to_string(),
                "lot": p.lot.to_string(),
                "contract_size": p.contract_size.to_string(),
                "kind": kind,
                "strike": strike,
                "right": right,
            })
        };
        let accounts: Vec<serde_json::Value> = self
            .accounts
            .iter()
            .map(|a| {
                let mut v = serde_json::json!({
                    "account": a.account.0,
                    "cash": a.cash.to_string(),
                    "base": a.base.to_string(),
                    "kept_cash": a.kept.map(|k| k.0.to_string()),
                    "kept_base": a.kept.map(|k| k.1.to_string()),
                    "positions": a.positions.iter().map(position).collect::<Vec<_>>(),
                });
                // Optional, so a carry of this version reads with or
                // without it (an older build ignores it).
                if let Some(t) = a.totals {
                    v["totals"] = serde_json::json!({
                        "realised": t.realised.to_string(),
                        "fees": t.fees.to_string(),
                        "funding": t.funding.to_string(),
                    });
                }
                // Only for a hedged account, likewise.
                if a.hedge {
                    v["hedge"] = true.into();
                    let leg = |(q, basis): (i64, i128)| {
                        serde_json::json!({ "q": q.to_string(), "basis": basis.to_string() })
                    };
                    v["legs"] = a
                        .legs
                        .iter()
                        .map(|l| {
                            serde_json::json!({
                                "symbol": l.symbol,
                                "long": leg(l.long),
                                "short": leg(l.short),
                            })
                        })
                        .collect();
                }
                v
            })
            .collect();
        serde_json::json!({
            "version": 1,
            "run_id": self.run_id,
            "index": self.index.to_string(),
            "accounts": accounts,
        })
        .to_string()
            + "\n"
    }

    /// Reads `account_carry.json`; `None` if a field is missing or wrong.
    #[must_use]
    pub fn from_json(text: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        if v["version"].as_u64() != Some(1) {
            return None;
        }
        let int = |x: &serde_json::Value| x.as_str()?.parse::<i128>().ok();
        let dec = |x: &serde_json::Value| x.as_str()?.parse::<Decimal>().ok();
        let position = |p: &serde_json::Value| -> Option<HeldPosition> {
            let kind = match p["kind"].as_str()? {
                "spot" => HeldKind::Spot,
                "future" => HeldKind::Future,
                "perpetual" => HeldKind::Perpetual,
                "option" => HeldKind::Option {
                    strike: p["strike"].as_u64()?,
                    call: match p["right"].as_str()? {
                        "C" => true,
                        "P" => false,
                        _ => return None,
                    },
                },
                _ => return None,
            };
            let q = i64::try_from(int(&p["q"])?).ok()?;
            Some(HeldPosition {
                symbol: p["symbol"].as_str().filter(|s| !s.is_empty())?.to_owned(),
                q: (q != 0).then_some(q)?,
                basis: int(&p["basis"])?,
                lot: dec(&p["lot"])?,
                contract_size: dec(&p["contract_size"])?,
                kind,
            })
        };
        let account = |a: &serde_json::Value| -> Option<HeldAccount> {
            let kept = match (&a["kept_cash"], &a["kept_base"]) {
                (serde_json::Value::Null, serde_json::Value::Null) => None,
                (c, b) => Some((int(c)?, int(b)?)),
            };
            let totals = match &a["totals"] {
                serde_json::Value::Null => None,
                t => Some(RunTotals {
                    realised: int(&t["realised"])?,
                    fees: int(&t["fees"])?,
                    funding: int(&t["funding"])?,
                }),
            };
            let leg = |l: &serde_json::Value| -> Option<(i64, i128)> {
                Some((i64::try_from(int(&l["q"])?).ok()?, int(&l["basis"])?))
            };
            let legs = match &a["legs"] {
                serde_json::Value::Null => Vec::new(),
                l => l
                    .as_array()?
                    .iter()
                    .map(|l| {
                        Some(HeldLegs {
                            symbol: l["symbol"].as_str()?.to_owned(),
                            long: leg(&l["long"])?,
                            short: leg(&l["short"])?,
                        })
                    })
                    .collect::<Option<_>>()?,
            };
            Some(HeldAccount {
                hedge: a["hedge"].as_bool().unwrap_or(false),
                legs,
                account: AccountId(u32::try_from(a["account"].as_u64()?).ok()?),
                cash: int(&a["cash"])?,
                base: int(&a["base"])?,
                kept,
                totals,
                positions: a["positions"]
                    .as_array()?
                    .iter()
                    .map(position)
                    .collect::<Option<_>>()?,
            })
        };
        let index = dec(&v["index"]).filter(|i| *i > Decimal::ZERO)?;
        Some(Self {
            run_id: v["run_id"].as_str()?.to_owned(),
            index,
            accounts: v["accounts"]
                .as_array()?
                .iter()
                .map(account)
                .collect::<Option<_>>()?,
        })
    }

    /// Writes the carry to `path` atomically (a temporary file beside it,
    /// then a rename).
    ///
    /// # Errors
    ///
    /// The IO error of the write or the rename.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json())?;
        std::fs::rename(&tmp, path)
    }

    /// Reads the carry at `path`, bounded in size; the reason it is
    /// unusable.
    ///
    /// # Errors
    ///
    /// A missing, oversized or corrupt file.
    pub fn read(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > MAX_BYTES {
            return Err(format!(
                "{} is larger than {MAX_BYTES} bytes",
                path.display()
            ));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_json(&text).ok_or_else(|| format!("{} is not an account carry", path.display()))
    }
}

/// The cash a position receives (negative: pays) when it settles at
/// `price`: a future or the perpetual its value at `price` less its basis,
/// an option its exercise cash, strictly in the money (the ledger's
/// formulas, ECON 9); `0` for spot. `None` on an overflow.
#[must_use]
pub fn settlement_cash(p: &HeldPosition, price: Decimal) -> Option<i128> {
    let c_q = CashQuantum::MICRO;
    let value = |of: Decimal| {
        let exact = Exact::product(
            &[
                Factor::Int(i128::from(p.q)),
                Factor::Dec(p.lot),
                Factor::Dec(p.contract_size),
                Factor::Dec(of),
            ],
            "carry settlement",
        )
        .ok()?;
        round_flow(&exact, c_q).ok().map(|c| c.get())
    };
    match p.kind {
        HeldKind::Spot => Some(0),
        HeldKind::Future | HeldKind::Perpetual => value(price)?.checked_sub(p.basis),
        HeldKind::Option { strike, call } => {
            let k = Decimal::from(strike);
            let payoff = if call { price - k } else { k - price };
            if payoff > Decimal::ZERO {
                value(payoff)
            } else {
                Some(0)
            }
        }
    }
}

/// Applies `carry` to `cfg` (ADR 0026): each declared external account in
/// it gets its carried balances (plus what its kept balance in `kept`
/// gained since the carry was taken) and its positions whose symbols the
/// run lists at its start (a carried option strike is listed whenever its
/// expiry is); every other position (its instrument expired between the
/// runs) settles into its cash at the carry's index, told in
/// `cfg.carry_settled`. An account the run does not declare is left out. The
/// balances are held within `0..=MAX_EXTERNAL_ENDOWMENT`: a debt left by
/// the previous run is forgiven. Returns the warnings; if the scenario
/// refuses the result, `cfg` is left as it was.
pub fn restore(
    cfg: &mut RFullConfig,
    carry: &AccountCarry,
    kept: &BTreeMap<AccountId, ExternalAccount>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let (before, carried_before, settled_before) = (
        cfg.external.clone(),
        cfg.carried.clone(),
        cfg.carry_settled.clone(),
    );
    let hedge_before = (cfg.hedged.clone(), cfg.carried_legs.clone());
    // The listing at the run's start, with every candidate position
    // declared: a listing that keeps the carried series (an option strike
    // a recentred chain would leave out) sees them.
    let declared: Vec<&HeldAccount> = carry
        .accounts
        .iter()
        .filter(|a| cfg.external.iter().any(|e| e.account == a.account))
        .collect();
    let hedged: Vec<AccountId> = declared
        .iter()
        .filter(|a| a.hedge)
        .map(|a| a.account)
        .collect();
    let mut legs: Vec<CarryLegsIn> = declared.iter().flat_map(|a| a.legs_in()).collect();
    let listed: BTreeSet<String> =
        if !legs.is_empty() || carry.accounts.iter().any(|a| !a.positions.is_empty()) {
            cfg.hedged.clone_from(&hedged);
            cfg.carried_legs.clone_from(&legs);
            cfg.carried = declared
                .iter()
                .flat_map(|a| {
                    a.positions.iter().map(|p| CarryIn {
                        account: a.account,
                        symbol: p.symbol.clone(),
                        q: p.q,
                        basis: p.basis,
                    })
                })
                .collect();
            let listed = crate::rfull::initial_listing(cfg)
                .into_iter()
                .map(|(s, _)| s.spec().symbol.clone())
                .collect();
            cfg.carried.clone_from(&carried_before);
            (cfg.hedged, cfg.carried_legs) = hedge_before.clone();
            listed
        } else {
            BTreeSet::new()
        };
    let mut carried = Vec::new();
    let mut settled = Vec::new();
    let mut restored = 0usize;
    for held in &carry.accounts {
        let Some(e) = cfg.external.iter_mut().find(|e| e.account == held.account) else {
            if !held.positions.is_empty() || held.cash != 0 || held.base != 0 {
                warnings.push(format!(
                    "carried account {} not declared by this run: its carry is dropped ({} position(s))",
                    held.account.0,
                    held.positions.len()
                ));
            }
            continue;
        };
        // Deposits kept after the carry was taken.
        let (dc, db) = match (held.kept, kept.get(&held.account)) {
            (Some((c, b)), Some(k)) => (k.cash.0.saturating_sub(c), k.base.0.saturating_sub(b)),
            _ => (0, 0),
        };
        let mut cash = held.cash.saturating_add(dc);
        for p in &held.positions {
            if listed.contains(&p.symbol) {
                carried.push(CarryIn {
                    account: held.account,
                    symbol: p.symbol.clone(),
                    q: p.q,
                    basis: p.basis,
                });
                continue;
            }
            match settlement_cash(p, carry.index) {
                Some(c) => {
                    cash = cash.saturating_add(c);
                    // Spot has nothing to settle: its XYZ is in the
                    // balance.
                    if p.kind != HeldKind::Spot {
                        settled.push(CarrySettled {
                            account: held.account,
                            symbol: p.symbol.clone(),
                            q: p.q,
                            price: carry.index,
                            cash: c,
                        });
                    }
                    warnings.push(format!(
                        "account {}: {} {} not listed in this run, settled at {}: cash {c}",
                        held.account.0, p.q, p.symbol, carry.index
                    ));
                }
                None => warnings.push(format!(
                    "account {}: {} {} not listed in this run and not settled (overflow)",
                    held.account.0, p.q, p.symbol
                )),
            }
        }
        if cash < 0 {
            warnings.push(format!(
                "account {}: a debt of {} cash quanta is forgiven",
                held.account.0,
                cash.unsigned_abs()
            ));
        }
        let bound = |v: i128| v.clamp(0, MAX_EXTERNAL_ENDOWMENT);
        e.cash = CashQ(bound(cash));
        e.base = BaseQ(bound(held.base.saturating_add(db)));
        restored += 1;
    }
    carried.sort_by(|a, b| (a.account, &a.symbol).cmp(&(b.account, &b.symbol)));
    cfg.carried = carried;
    // The legs of an instrument the run does not list go with its net
    // position, whose settlement is all the cash they were owed.
    legs.retain(|l| listed.contains(&l.symbol));
    legs.sort_by(|a, b| (a.account, &a.symbol).cmp(&(b.account, &b.symbol)));
    cfg.carried_legs = legs;
    cfg.hedged = hedged;
    settled.sort_by(|a, b| (a.account, &a.symbol).cmp(&(b.account, &b.symbol)));
    cfg.carry_settled = settled;
    if let Err(field) = cfg.validate_serve() {
        warnings.push(format!(
            "the account carry was not applied: the scenario refused it ({field})"
        ));
        cfg.external = before;
        cfg.carried = carried_before;
        cfg.carry_settled = settled_before;
        (cfg.hedged, cfg.carried_legs) = hedge_before;
    } else if restored > 0 {
        let settled = match cfg.carry_settled.len() {
            0 => String::new(),
            n => format!("; {n} position(s) settled at the run change"),
        };
        warnings.push(format!(
            "{restored} account(s) continue from run {} with {} position(s){settled}",
            carry.run_id,
            cfg.carried.len()
        ));
    }
    warnings
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use xynthex_types::FeedId;

    fn external(account: u32, cash: i128) -> ExternalAccount {
        ExternalAccount {
            account: AccountId(account),
            cash: CashQ(cash),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 2,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }
    }

    fn future(symbol: &str, q: i64, basis: i128) -> HeldPosition {
        HeldPosition {
            symbol: symbol.to_owned(),
            q,
            basis,
            lot: Decimal::new(1, 2),
            contract_size: Decimal::ONE,
            kind: HeldKind::Future,
        }
    }

    fn scenario() -> RFullConfig {
        let account = |id: u32, cash: &str| {
            format!(
                r#"{{ "account": {id}, "cash": "{cash}", "base": "0", "inbound_latency_ns": 0,
                     "max_sessions": 2, "cancel_on_disconnect": true, "feed": 1 }}"#
            )
        };
        let text = format!(
            r#"{{ "run_dir": "/nonexistent/r1", "speed": "1",
                 "scenario": {{ "preset": "seconds", "seed": 7, "length": 60 }},
                 "external": [ {}, {} ],
                 "external_feeds": [ {{ "id": 1, "set": "listed", "latency": {{ "fixed_ns": 1000000 }} }} ],
                 "gateway": {{}} }}"#,
            account(100, "5000000000"),
            account(101, "1")
        );
        crate::serve::parse_config(&text).expect("config").scenario
    }

    #[test]
    fn the_carry_file_round_trips() {
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::new(10125, 1),
            accounts: vec![HeldAccount {
                account: AccountId(100),
                cash: -3,
                base: 7,
                kept: Some((10, 0)),
                totals: Some(RunTotals {
                    realised: -162_760_000,
                    fees: 1_234,
                    funding: -56,
                }),
                hedge: false,
                legs: Vec::new(),
                positions: vec![
                    future("XYZ-PERP", -4, -40_000_000),
                    HeldPosition {
                        kind: HeldKind::Option {
                            strike: 1000,
                            call: false,
                        },
                        ..future("XYZ-20261217-1000-P", 2, 1_500_000)
                    },
                ],
            }],
        };
        assert_eq!(
            AccountCarry::from_json(&carry.to_json()),
            Some(carry.clone())
        );
        assert_eq!(AccountCarry::from_json("{\"version\":2}"), None);
        // The totals are optional: a carry written before them reads, as
        // the totals of no account.
        let mut older = carry.clone();
        older.accounts[0].totals = None;
        assert!(!older.to_json().contains("totals"));
        assert_eq!(
            AccountCarry::from_json(&older.to_json()),
            Some(older.clone())
        );
        assert!(older.previous_run(&scenario()).totals.is_empty());
        let prev = carry.previous_run(&scenario());
        assert_eq!(prev.run_id, "r1");
        assert_eq!(
            prev.totals
                .get(&AccountId(100))
                .map(|t| (t.realised, t.fees, t.funding)),
            Some((-162_760_000, 1_234, -56))
        );
    }

    #[test]
    fn settlement_follows_the_ledger_formulas() {
        // 3 lots of 0.01 bought at 1,000: basis 30 USDC.
        let long = future("XYZ-20261217", 3, 30_000_000);
        assert_eq!(settlement_cash(&long, Decimal::from(1010)), Some(300_000));
        let call = HeldPosition {
            kind: HeldKind::Option {
                strike: 1000,
                call: true,
            },
            basis: 5_000_000,
            ..future("XYZ-20261217-1000-C", -2, 0)
        };
        // A short call pays (1010 - 1000) * 0.02; out of the money, nothing.
        assert_eq!(settlement_cash(&call, Decimal::from(1010)), Some(-200_000));
        assert_eq!(settlement_cash(&call, Decimal::from(990)), Some(0));
        let spot = HeldPosition {
            kind: HeldKind::Spot,
            ..future("XYZ-USDC", 5, 5_000_000)
        };
        assert_eq!(settlement_cash(&spot, Decimal::from(990)), Some(0));
    }

    /// Positions restore by symbol whatever the ids; a position the run
    /// does not list settles into the cash; a deposit kept after the carry
    /// is added; an undeclared account is dropped.
    #[test]
    fn restore_maps_positions_by_symbol_and_settles_the_rest() {
        use xynthex_core::venue::VenueOutput;
        let mut cfg = scenario();
        let listing = crate::rfull::initial_listing(&cfg);
        let perp = listing
            .iter()
            .map(|(s, _)| s.spec().symbol.clone())
            .find(|s| s.ends_with("PERP"))
            .expect("a perpetual");
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(1010),
            accounts: vec![
                HeldAccount {
                    account: AccountId(100),
                    cash: 4_000_000_000,
                    base: 0,
                    kept: Some((5_000_000_000, 0)),
                    totals: None,
                    hedge: false,
                    legs: Vec::new(),
                    positions: vec![
                        future(&perp, -4, -40_000_000),
                        future("XYZ-19991231", 3, 30_000_000),
                    ],
                },
                HeldAccount {
                    account: AccountId(999),
                    cash: 1,
                    base: 0,
                    kept: None,
                    totals: None,
                    hedge: false,
                    legs: Vec::new(),
                    positions: Vec::new(),
                },
            ],
        };
        let mut kept = BTreeMap::new();
        kept.insert(AccountId(100), external(100, 5_000_000_100));
        let warnings = restore(&mut cfg, &carry, &kept);
        assert_eq!(
            cfg.carried,
            vec![CarryIn {
                account: AccountId(100),
                symbol: perp,
                q: -4,
                basis: -40_000_000,
            }],
            "{warnings:?}"
        );
        // 4,000 USDC, the 100 quanta deposited since, and the expired future
        // settled at 1,010: 0.03 * 1,010 - 30 = 0.3 USDC.
        assert_eq!(cfg.external[0].cash, CashQ(4_000_000_000 + 100 + 300_000));
        assert_eq!(
            cfg.external[1].cash,
            CashQ(1),
            "not in the carry: unchanged"
        );
        assert!(warnings.iter().any(|w| w.contains("999")), "{warnings:?}");
        // The settled future is told at the run's start, after the carried
        // perpetual, with its lots, the price and the cash.
        let settled = CarrySettled {
            account: AccountId(100),
            symbol: "XYZ-19991231".to_owned(),
            q: 3,
            price: Decimal::from(1010),
            cash: 300_000,
        };
        assert_eq!(cfg.carry_settled, vec![settled.clone()]);
        let (mut venue, mut clock) = crate::rfull::fresh_venue(&cfg);
        clock.set(cfg.start).expect("clock");
        let out = venue.apply(
            xynthex_types::Seq(1),
            cfg.start,
            &xynthex_core::venue::VenueInput::Step(xynthex_core::venue::VenueStep::GridListing),
        );
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        let tail: Vec<_> = out
            .iter()
            .filter(|o| matches!(o, VenueOutput::Carried(_) | VenueOutput::CarrySettled(_)))
            .collect();
        assert!(
            matches!(tail.as_slice(), [VenueOutput::Carried(_), VenueOutput::CarrySettled(s)] if *s == settled),
            "{tail:?}"
        );
        // It is part of the run's configuration: the manifest's carry
        // block holds it and reads it back.
        let m = crate::run_files::rfull_manifest(&cfg, crate::run_files::fingerprint_input())
            .expect("a manifest");
        assert_eq!(
            m.carry.as_ref().map(|b| b.version),
            Some(crate::run_files::CARRY_VERSION_SETTLED)
        );
        let back = crate::run_files::rfull_config_of(&m).expect("read back");
        assert_eq!(back.carried, cfg.carried);
        assert_eq!(back.carry_settled, cfg.carry_settled);
    }

    /// A carried call far from the chain the new run centres is not
    /// settled early: the run lists its strike, and the venue sets it at
    /// `t_0` on the instrument of the same symbol, with its lots and basis.
    #[test]
    fn a_carried_call_far_from_the_new_centre_is_listed() {
        use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
        use xynthex_types::{InstrumentKind, OptionRight, Seq};
        let mut cfg = scenario();
        let plain = crate::rfull::initial_listing(&cfg);
        // The highest call strike of the first chain, and a strike twice
        // as far as it from zero: no chain centred near 1,000 lists it.
        let call = |s: &&xynthex_types::ValidatedSpec| {
            matches!(
                s.spec().kind,
                InstrumentKind::Option {
                    right: OptionRight::Call,
                    ..
                }
            )
        };
        let first = plain.iter().map(|(s, _)| s).find(call).expect("a call");
        let expiry = first.spec().dated.expect("dated").expiry;
        let top = plain
            .iter()
            .map(|(s, _)| s)
            .filter(call)
            .filter(|s| s.spec().dated.is_some_and(|d| d.expiry == expiry))
            .max_by_key(|s| match s.spec().kind {
                InstrumentKind::Option { strike, .. } => strike,
                _ => 0,
            })
            .expect("a call");
        let InstrumentKind::Option { strike: hi, .. } = top.spec().kind else {
            unreachable!()
        };
        let far = 2 * hi;
        let symbol = top
            .spec()
            .symbol
            .replace(&format!("-{hi}-C"), &format!("-{far}-C"));
        assert!(
            plain.iter().all(|(s, _)| s.spec().symbol != symbol),
            "{symbol} is listed without the carry"
        );
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(1000),
            accounts: vec![HeldAccount {
                account: AccountId(100),
                cash: 4_000_000_000,
                base: 0,
                kept: None,
                totals: None,
                hedge: false,
                legs: Vec::new(),
                positions: vec![HeldPosition {
                    kind: HeldKind::Option {
                        strike: far,
                        call: true,
                    },
                    contract_size: Decimal::new(1, 1),
                    lot: Decimal::ONE,
                    ..future(&symbol, 3, 1_500_000)
                }],
            }],
        };
        let warnings = restore(&mut cfg, &carry, &BTreeMap::new());
        let want = CarryIn {
            account: AccountId(100),
            symbol: symbol.clone(),
            q: 3,
            basis: 1_500_000,
        };
        assert_eq!(cfg.carried, vec![want], "{warnings:?}");
        assert!(
            !warnings.iter().any(|w| w.contains("settled")),
            "{warnings:?}"
        );
        assert_eq!(cfg.external[0].cash, CashQ(4_000_000_000));
        // The run's listing: the carried strike, call and put, besides the
        // chain as centred anew.
        let listing = crate::rfull::initial_listing(&cfg);
        assert_eq!(listing.len(), plain.len() + 2);
        let put = symbol.replace(&format!("-{far}-C"), &format!("-{far}-P"));
        for s in [&symbol, &put] {
            assert!(listing.iter().any(|(l, _)| l.spec().symbol == *s), "{s}");
        }
        // The venue sets the position on that instrument at `t_0`.
        let (mut venue, mut clock) = crate::rfull::fresh_venue(&cfg);
        clock.set(cfg.start).expect("clock");
        let out = venue.apply(Seq(1), cfg.start, &VenueInput::Step(VenueStep::GridListing));
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        let id = out
            .iter()
            .find_map(|o| match o {
                VenueOutput::Listed(s, ..) if s.spec().symbol == symbol => Some(s.spec().id),
                _ => None,
            })
            .expect("listed");
        let carried: Vec<_> = out
            .iter()
            .filter_map(|o| match o {
                VenueOutput::Carried(p) => Some(*p),
                _ => None,
            })
            .collect();
        assert_eq!(carried.len(), 1);
        assert_eq!(
            (
                carried[0].account,
                carried[0].instrument,
                carried[0].q,
                carried[0].basis
            ),
            (AccountId(100), id, 3, 1_500_000)
        );
    }

    /// A carried strike off the new chain's round lattice (836, listed by
    /// a run whose step was 11, in a chain now at a round step) is kept:
    /// the listing lists it, call and put, beside the round strikes.
    #[test]
    fn a_carried_strike_off_the_round_lattice_is_listed() {
        use xynthex_types::{InstrumentKind, OptionRight};
        let mut cfg = scenario();
        let plain = crate::rfull::initial_listing(&cfg);
        let calls: Vec<&xynthex_types::ValidatedSpec> = plain
            .iter()
            .map(|(s, _)| s)
            .filter(|s| {
                matches!(
                    s.spec().kind,
                    InstrumentKind::Option {
                        right: OptionRight::Call,
                        ..
                    }
                )
            })
            .collect();
        let strike = |s: &xynthex_types::ValidatedSpec| match s.spec().kind {
            InstrumentKind::Option { strike, .. } => strike,
            _ => 0,
        };
        // Round steps (10, 25, 50): every strike is a multiple of 5.
        assert!(
            calls.iter().all(|s| strike(s) % 5 == 0),
            "round strikes only"
        );
        let first = calls[0];
        let k = strike(first);
        let symbol = first.spec().symbol.replace(&format!("-{k}-C"), "-836-C");
        assert!(plain.iter().all(|(s, _)| s.spec().symbol != symbol));
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(1000),
            accounts: vec![HeldAccount {
                account: AccountId(100),
                cash: 4_000_000_000,
                base: 0,
                kept: None,
                totals: None,
                hedge: false,
                legs: Vec::new(),
                positions: vec![HeldPosition {
                    kind: HeldKind::Option {
                        strike: 836,
                        call: true,
                    },
                    contract_size: Decimal::new(1, 1),
                    lot: Decimal::ONE,
                    ..future(&symbol, 2, 1_000_000)
                }],
            }],
        };
        let warnings = restore(&mut cfg, &carry, &BTreeMap::new());
        assert_eq!(cfg.carried.len(), 1, "{warnings:?}");
        assert_eq!(cfg.external[0].cash, CashQ(4_000_000_000), "not settled");
        let listing = crate::rfull::initial_listing(&cfg);
        assert_eq!(listing.len(), plain.len() + 2);
        let put = symbol.replace("-836-C", "-836-P");
        for s in [&symbol, &put] {
            assert!(listing.iter().any(|(l, _)| l.spec().symbol == *s), "{s}");
        }
    }

    #[test]
    fn a_debt_is_forgiven_and_the_carry_validates() {
        let mut cfg = scenario();
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(1000),
            accounts: vec![HeldAccount {
                account: AccountId(101),
                cash: -5,
                base: 2,
                kept: None,
                totals: None,
                hedge: false,
                legs: Vec::new(),
                positions: Vec::new(),
            }],
        };
        let warnings = restore(&mut cfg, &carry, &BTreeMap::new());
        assert_eq!(cfg.external[1].cash, CashQ(0));
        assert_eq!(cfg.external[1].base, BaseQ(2));
        assert!(warnings.iter().any(|w| w.contains("forgiven")));
    }

    /// The carried positions are part of the run's configuration: the
    /// manifest's carry block, read back as they were, in the scenario
    /// hash (another `RunId`); none without any, so every other manifest
    /// keeps its bytes.
    #[test]
    fn the_carried_positions_are_in_the_manifest() {
        use crate::run_files::{fingerprint_input, rfull_config_of, rfull_manifest};
        let mut cfg = scenario();
        let plain = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
        assert!(plain.carry.is_none());
        cfg.carried = vec![CarryIn {
            account: AccountId(100),
            symbol: "XYZ-PERP".into(),
            q: -4,
            basis: -40_000_000,
        }];
        let m = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
        let bytes = xynthex_types::xenc::to_bytes(&m).expect("encode");
        let back: xynthex_tape::manifest::Manifest =
            xynthex_types::xenc::from_bytes(&bytes).expect("decode");
        assert_eq!(back, m);
        assert_eq!(rfull_config_of(&back).expect("config").carried, cfg.carried);
        assert_ne!(m.run.run_id, plain.run.run_id);
        // A carry naming an account the run does not declare is refused.
        cfg.carried[0].account = AccountId(7_777);
        let m = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
        assert!(rfull_config_of(&m).is_err());
    }

    /// ADR 0028: the totals a carry recorded are the legs'; the profit the
    /// net position of a pair realised at its opening goes back to them when
    /// the next run does not list its instrument, and only then.
    #[test]
    fn the_crossed_profit_of_an_expired_pair_is_not_lost() {
        let mut cfg = scenario();
        let live = crate::rfull::initial_listing(&cfg)
            .iter()
            .find(|(s, _)| s.spec().kind == InstrumentKind::Perpetual)
            .map(|(s, _)| s.spec().symbol.clone())
            .expect("a perpetual");
        let expired = "XYZ-19991231";
        // A long of 1 from 100 and a short of 1 from 101 in each: the net
        // positions realised 1 each, the legs nothing yet.
        let pair = |symbol: &str| HeldLegs {
            symbol: symbol.to_owned(),
            long: (1, 100_000_000),
            short: (-1, -101_000_000),
        };
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(100),
            accounts: vec![HeldAccount {
                account: AccountId(100),
                cash: 4_000_000_000,
                base: 0,
                kept: None,
                totals: Some(RunTotals {
                    realised: 7,
                    fees: 3,
                    funding: -2,
                }),
                hedge: true,
                legs: vec![pair(&live), pair(expired)],
                positions: Vec::new(),
            }],
        };
        let warnings = restore(&mut cfg, &carry, &BTreeMap::new());
        assert_eq!(cfg.carried_legs.len(), 1, "{warnings:?}");
        assert_eq!(
            carry.previous_run(&cfg).totals.get(&AccountId(100)),
            Some(&RunTotals {
                realised: 7 + 1_000_000,
                fees: 3,
                funding: -2,
            })
        );
    }

    /// ADR 0028: a hedged account carries its mode and its legs, a matched
    /// pair's with no net position included, through the carry file and the
    /// manifest to the ledger of the next run; the legs of an expired
    /// instrument go with its settlement, and legs that do not add up are
    /// replaced by the net position.
    #[test]
    fn a_hedged_account_carries_its_mode_and_its_legs() {
        use crate::run_files::{CARRY_VERSION_HEDGE, fingerprint_input, rfull_config_of};
        use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
        let mut cfg = scenario();
        let symbols: Vec<String> = crate::rfull::initial_listing(&cfg)
            .iter()
            .filter(|(s, _)| {
                matches!(
                    s.spec().kind,
                    InstrumentKind::Future | InstrumentKind::Perpetual
                )
            })
            .map(|(s, _)| s.spec().symbol.clone())
            .take(2)
            .collect();
        let [pair, broken] = symbols.as_slice() else {
            panic!("two linear instruments: {symbols:?}");
        };
        let legs = |symbol: &str, long, short| HeldLegs {
            symbol: symbol.to_owned(),
            long,
            short,
        };
        let expired = "XYZ-19991231";
        let carry = AccountCarry {
            run_id: "r1".into(),
            index: Decimal::from(1010),
            accounts: vec![HeldAccount {
                account: AccountId(100),
                cash: 4_000_000_000,
                base: 0,
                kept: None,
                totals: None,
                hedge: true,
                legs: vec![
                    legs(pair, (5, 50_000_000), (-5, -51_000_000)),
                    legs(broken, (9, 1), (-1, -1)),
                    legs(expired, (4, 40_000_000), (-1, -10_000_000)),
                ],
                positions: vec![
                    future(broken, -4, -40_000_000),
                    future(expired, 3, 30_000_000),
                ],
            }],
        };
        assert_eq!(
            AccountCarry::from_json(&carry.to_json()),
            Some(carry.clone())
        );
        let warnings = restore(&mut cfg, &carry, &BTreeMap::new());
        assert_eq!(cfg.hedged, vec![AccountId(100)], "{warnings:?}");
        let of = |symbol: &str| cfg.carried_legs.iter().find(|l| l.symbol == symbol);
        let at = |symbol: &str| of(symbol).map(|l| (l.long, l.short));
        assert_eq!(at(pair), Some(((5, 50_000_000), (-5, -51_000_000))));
        assert_eq!(at(broken), Some(((0, 0), (-4, -40_000_000))));
        assert_eq!(at(expired), None);
        // Only the net 3 settle: 0.03 * 1,010 - 30.
        assert_eq!(cfg.external[0].cash, CashQ(4_000_000_000 + 300_000));

        let m = crate::run_files::rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
        assert_eq!(
            m.carry.as_ref().map(|b| b.version),
            Some(CARRY_VERSION_HEDGE)
        );
        let back = rfull_config_of(&m).expect("read back");
        assert_eq!(
            (&back.hedged, &back.carried_legs, &back.carried),
            (&cfg.hedged, &cfg.carried_legs, &cfg.carried)
        );
        let (mut venue, mut clock) = crate::rfull::fresh_venue(&back);
        clock.set(back.start).expect("clock");
        let out = venue.apply(
            xynthex_types::Seq(1),
            back.start,
            &VenueInput::Step(VenueStep::GridListing),
        );
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        let told = out
            .iter()
            .filter(|o| matches!(o, VenueOutput::CarriedLegs(_)))
            .count();
        assert_eq!(told, 2);
        // The next carry of that ledger holds the same account.
        let next = AccountCarry::of_ledger(
            &cfg,
            "r2",
            Decimal::from(1010),
            venue.exchange().ledger(),
            &[AccountId(100)],
            &BTreeMap::new(),
        );
        let held = &next.accounts[0];
        assert!(held.hedge);
        assert_eq!(held.legs.len(), 2);
        assert_eq!(held.legs_in(), cfg.carried_legs);
        // Nothing traded: the pair, whose net position is flat, realised
        // nothing in the run, though its bases differ.
        assert_eq!(held.crossed(), -1_000_000);
        assert_eq!(held.totals, Some(RunTotals::default()));
        // A configuration that lost the legs of a position, or has legs on
        // spot, still starts with legs that match the positions.
        let spot = "XYZ-USDC".to_owned();
        assert!(
            crate::rfull::initial_listing(&cfg)
                .iter()
                .any(|(s, _)| s.spec().symbol == spot)
        );
        let mut odd = cfg.clone();
        odd.carried_legs = vec![CarryLegsIn {
            account: AccountId(100),
            symbol: spot,
            long: (5, 1),
            short: (-5, -1),
        }];
        assert_eq!(odd.validate(), Ok(()));
        let (mut venue, mut clock) = crate::rfull::fresh_venue(&odd);
        clock.set(odd.start).expect("clock");
        let out = venue.apply(
            xynthex_types::Seq(1),
            odd.start,
            &VenueInput::Step(VenueStep::GridListing),
        );
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        let held: Vec<_> = venue.exchange().ledger().all_legs().iter().collect();
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!((held[0].1.long.q, held[0].1.short.q), (0, -4));
        // Legs that do not add up to the position are refused, not run.
        let mut bad = cfg.clone();
        bad.carried_legs[0].long.0 += 1;
        assert_eq!(bad.validate(), Err("carried_legs"));
        let mut bad = cfg.clone();
        bad.hedged.clear();
        assert_eq!(bad.validate(), Err("carried_legs"));
    }
}
