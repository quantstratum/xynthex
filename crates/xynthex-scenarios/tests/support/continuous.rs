//! What a continuous run's outputs show (XM9-M4): the settlements and
//! rolls, the funding instants, the index range, orders that reached a
//! settled or unknown book, the live book count, the agents' last views
//! and the top ups. Shared by the short continuous test and the soak.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use xynthex_core::ledger::collateral::AccountState;
use xynthex_core::outputs::{CoreOutput, RejectReason};
use xynthex_core::venue::VenueOutput;
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::stable::Stable;
use xynthex_types::{AccountId, Decimal, SimTime};

/// An agent account's last collateral view: USDC, equity, state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastView {
    pub cash: i128,
    pub equity: i128,
    pub state: AccountState,
}

/// The observations of one run.
#[derive(Debug, Default)]
pub struct Observer {
    /// The agent accounts.
    pub agents: BTreeSet<AccountId>,
    /// Settled expiries (one per expiry instant) and settled instruments.
    pub expiries: BTreeSet<SimTime>,
    pub settled: u64,
    /// Rolls of the grid.
    pub rolls: u64,
    /// Instruments listed, and released by a settlement: the live count is
    /// their difference.
    pub listed: u64,
    /// Every funding instant.
    pub funding: Vec<SimTime>,
    /// The index range.
    pub index_min: Option<Decimal>,
    pub index_max: Option<Decimal>,
    pub last_index: Option<Decimal>,
    /// Order commands refused for an inactive or unknown instrument.
    pub inactive_rejects: u64,
    /// Agent accounts' last views.
    pub views: BTreeMap<AccountId, LastView>,
    /// Agent views that were not healthy, or with negative cash.
    pub unhealthy_views: u64,
    /// Adjustments applied and refused, and the USDC and XYZ applied.
    pub adjusted: u64,
    pub adjust_refused: u64,
    pub adjusted_cash: i128,
    pub adjusted_base: i128,
    /// Trades on an instrument a roll or refresh listed (id at or above
    /// the initial listing's count).
    pub traded_new: u64,
    /// Fatal outputs.
    pub fatal: Vec<String>,
    /// The hash of the outputs of the inputs in `window`, `[from, to)`.
    pub window: Option<(SimTime, SimTime)>,
    window_hash: Option<blake3::Hasher>,
    pub window_inputs: u64,
}

impl Observer {
    #[must_use]
    pub fn new(agents: impl IntoIterator<Item = AccountId>) -> Self {
        Self {
            agents: agents.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Hashes the outputs of the inputs at instants in `[from, to)`.
    #[must_use]
    pub fn with_window(mut self, from: SimTime, to: SimTime) -> Self {
        self.window = Some((from, to));
        self.window_hash = Some(blake3::Hasher::new());
        self
    }

    /// The live book count: listed less settled.
    #[must_use]
    pub fn live(&self) -> u64 {
        self.listed - self.settled
    }

    /// The window's output hash.
    #[must_use]
    pub fn window_hash(&self) -> Option<String> {
        self.window_hash
            .as_ref()
            .map(|h| h.finalize().to_hex().to_string())
    }

    /// One input's outputs.
    pub fn outputs(&mut self, t: SimTime, outputs: &[Out]) {
        if let (Some((from, to)), Some(h)) = (self.window, &mut self.window_hash)
            && from <= t
            && t < to
        {
            self.window_inputs += 1;
            h.update(&t.0.to_le_bytes());
            for Out(o) in outputs {
                let bytes = xynthex_types::xenc::to_bytes(&Stable(o)).expect("stable line");
                h.update(&(bytes.len() as u64).to_le_bytes());
                h.update(&bytes);
            }
        }
        for Out(o) in outputs {
            match o {
                VenueOutput::Listed(..) => self.listed += 1,
                VenueOutput::Expiry(e) => {
                    self.expiries.insert(t);
                    self.settled += e.settlements.len() as u64;
                }
                VenueOutput::Roll(_) => self.rolls += 1,
                VenueOutput::Funding(_) => self.funding.push(t),
                VenueOutput::Index(i) => {
                    let v = i.value;
                    self.index_min = Some(self.index_min.map_or(v, |m| m.min(v)));
                    self.index_max = Some(self.index_max.map_or(v, |m| m.max(v)));
                    self.last_index = Some(v);
                }
                VenueOutput::Core(CoreOutput::Rejected {
                    reason: RejectReason::NotActive | RejectReason::UnknownInstrument,
                    ..
                }) => {
                    self.inactive_rejects += 1;
                }
                VenueOutput::Collateral(v) if self.agents.contains(&v.account) => {
                    if v.state != AccountState::Healthy || v.cash_usdc < 0 || v.equity <= 0 {
                        self.unhealthy_views += 1;
                    }
                    self.views.insert(
                        v.account,
                        LastView {
                            cash: v.cash_usdc,
                            equity: v.equity,
                            state: v.state,
                        },
                    );
                }
                VenueOutput::AccountAdjusted(a) => {
                    self.adjusted += 1;
                    self.adjusted_cash += a.cash;
                    self.adjusted_base += a.base;
                }
                VenueOutput::AccountAdjustRejected(_) => self.adjust_refused += 1,
                VenueOutput::Core(CoreOutput::Trade(tr))
                    if tr.instrument.0 >= xynthex_scenarios::rfull::BOOKS =>
                {
                    self.traded_new += 1;
                }
                VenueOutput::Fatal(f) => self.fatal.push(f.clone()),
                _ => {}
            }
        }
    }

    /// Every agent's last view healthy, with cash and equity positive.
    #[must_use]
    pub fn all_solvent(&self) -> bool {
        self.agents.iter().all(|a| {
            self.views
                .get(a)
                .is_some_and(|v| v.state == AccountState::Healthy && v.cash >= 0 && v.equity > 0)
        })
    }

    /// Every funding instant on 00, 08 or 16 UTC.
    #[must_use]
    pub fn funding_on_the_epoch_grid(&self) -> bool {
        const EIGHT_HOURS: u64 = 8 * 3_600_000_000_000;
        self.funding.iter().all(|t| t.0.is_multiple_of(EIGHT_HOURS))
    }
}
