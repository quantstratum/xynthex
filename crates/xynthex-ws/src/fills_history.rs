//! The accounts' rows into the history store (ADR 0026 addendum: fills
//! history): the hub's [`AccountSink`], rendering each fill's report as
//! `GET /api/v1/fills` does, and the run marks `serve` sends.
//!
//! Every send is a `try_send` on the history writer's bounded channel: a
//! full channel drops the rows and counts them (`accountDropped` in the
//! status), it never holds the hub.

use serde_json::json;
use xynthex_core::outputs::Liquidity;
use xynthex_gateway::account_log::{AccountRows, AccountSink, FillEntry};
use xynthex_gateway::reports::SessionDirectory;
use xynthex_history::{AccountItem, CashRow, FillRow, HistorySender};
use xynthex_types::{AccountId, InstrumentId};

use crate::wire::{Digits, Digits128};
use crate::wire_orders::Signed;

/// The hub's sink of the accounts' rows of run `run_id`.
#[derive(Debug, Clone)]
pub struct HistorySink {
    sender: HistorySender,
    run_id: String,
}

impl HistorySink {
    /// The sink of run `run_id` into the store behind `sender`.
    #[must_use]
    pub fn new(sender: HistorySender, run_id: &str) -> Self {
        Self {
            sender,
            run_id: run_id.to_owned(),
        }
    }

    /// The run started at Unix ns `wall_ns`, simulated `start_t`.
    pub fn started(&self, wall_ns: u64, start_t: u64) {
        self.sender.send_account(AccountItem::RunStarted {
            run_id: self.run_id.clone(),
            wall_ns,
            start_t,
        });
    }

    /// The run sealed at Unix ns `wall_ns`, its last instant simulated
    /// `end_t`: `ended`, with the last report store position of each of
    /// `accounts` in `dir` (QA 50: an earlier run's `latest`, as the run
    /// served it). A run that does not end so stays `running` until the
    /// next run's start marks it `interrupted`.
    pub fn ended(
        &self,
        wall_ns: u64,
        end_t: u64,
        dir: &impl SessionDirectory,
        accounts: impl IntoIterator<Item = AccountId>,
    ) {
        let latest = accounts
            .into_iter()
            .filter_map(|a| dir.store(a).map(|s| (a.0, s.latest())))
            .filter(|(_, l)| *l > 0)
            .collect();
        self.sender.send_account(AccountItem::RunEnded {
            run_id: self.run_id.clone(),
            wall_ns,
            end_t,
            status: "ended".to_owned(),
            latest,
        });
    }
}

const fn side(s: xynthex_core::orders::Side) -> &'static str {
    match s {
        xynthex_core::orders::Side::Buy => "buy",
        xynthex_core::orders::Side::Sell => "sell",
    }
}

const fn liquidity(l: Liquidity) -> &'static str {
    match l {
        Liquidity::Maker => "maker",
        Liquidity::Taker => "taker",
    }
}

/// The fill's report as `GET /api/v1/fills` renders it; without its
/// record (the store dropped it), the fields the output alone gives.
fn report(f: &FillEntry, seq: u64, t: u64) -> String {
    let k = f.k_cash;
    let rendered = f.record.as_ref().and_then(|r| {
        crate::render::record(r, false, &|_: InstrumentId| k)
            .and_then(|frame| serde_json::to_string(&frame).ok())
    });
    rendered.unwrap_or_else(|| {
        json!({
            "type": if f.adl { "adlClose" } else { "fill" },
            "seq": Digits(seq),
            "index": f.index,
            "t": Digits(t),
            "instrument": f.instrument.0,
            "side": side(f.side),
            "liquidity": f.liquidity.map(liquidity),
            "price": f.price.map(Digits128),
            "qty": Digits(f.qty),
            "fee": Signed(f.fee),
        })
        .to_string()
    })
}

impl AccountSink for HistorySink {
    fn rows(&mut self, rows: AccountRows) {
        let t = rows.t.0;
        let fills = rows
            .fills
            .iter()
            .map(|f| FillRow {
                account: f.account.0,
                seq: rows.seq,
                index: f.index,
                acct_seq: f.record.as_ref().map_or(0, |r| r.acct_seq),
                t,
                kind: if f.adl { "adlClose" } else { "fill" }.to_owned(),
                symbol: f.symbol.clone(),
                side: side(f.side).to_owned(),
                liquidity: f.liquidity.map(|l| liquidity(l).to_owned()),
                price: f.price,
                qty: f.qty,
                fee: f.fee,
                realised: f.realised,
                report: report(f, rows.seq, t),
            })
            .collect();
        let cash = rows
            .cash
            .iter()
            .map(|c| CashRow {
                account: c.account.0,
                seq: rows.seq,
                index: c.index,
                kind: c.kind.name().to_owned(),
                symbol: c.symbol.clone(),
                position_side: c.leg.map(|l| crate::render::position_side(l).to_owned()),
                t,
                lots: c.lots,
                price: c.price.map(|p| p.to_string()),
                amount: c.amount,
            })
            .collect();
        self.sender.send_account(AccountItem::Rows {
            run_id: self.run_id.clone(),
            fills,
            cash,
        });
    }
}
