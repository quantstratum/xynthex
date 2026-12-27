//! The one session item type of ingress, shared by the hosts and the
//! gateway (`docs/design/gateway.md` 4.1, 5).
//!
//! An item carries only what the client decides. Its identity, the session
//! and the account, is stamped from the producer the handle set when the
//! core input is built (F1): a client cannot act as another session by
//! naming it in a command.

use crate::scheduler::{Producer, SessionItem, SessionKind};
use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::{OrderCommand, Owner};
use xynthex_core::sessions::{CloseReason, SessionClose, SessionOpen};
use xynthex_core::triggers::TriggerCommand;
use xynthex_core::venue::{PositionModeChange, VenueInput};
use xynthex_types::SessionId;

/// A session item, as an edge pushes it through its handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngressSession {
    /// Open a session on the pending handle's account (class 0, no
    /// latency).
    Open {
        /// Cancel the session's resting orders when it closes.
        cancel_on_disconnect: bool,
    },
    /// An order command (class 3 at `t_adm + L`). Its owner, and for a new
    /// order its account, are replaced by the session's.
    Command(OrderCommand),
    /// A trigger command (class 3 at `t_adm + L`, as an order command;
    /// XM8-15b). Its owner and account are replaced by the session's.
    Trigger(TriggerCommand),
    /// Set the position mode of the session's account (ADR 0028; class 3
    /// at `t_adm + L`, as an order command): it goes after the commands the
    /// session sent before it and before those it sent after it, also when
    /// one drain admits them all.
    PositionMode {
        /// Hedge mode, or one way.
        hedge: bool,
    },
    /// Close the session (class 3 at `t_adm + L`).
    Close(CloseReason),
}

impl SessionItem for IngressSession {
    fn kind(&self) -> SessionKind {
        match self {
            Self::Open { .. } => SessionKind::Open,
            Self::Command(_) | Self::Trigger(_) | Self::PositionMode { .. } => SessionKind::Command,
            Self::Close(_) => SessionKind::Close,
        }
    }
}

/// The core input of `item` pushed by `from`, with its identity stamped
/// from the producer. The handles make only these pairs: an open from a
/// pending session, a command, a mode or a close from an open session. Any other
/// pair cannot come from a handle (F7): it is a debug assertion, and in a
/// release build it maps to a record the core refuses (an open of an
/// unknown account, or an input of session 0, which is never open).
#[must_use]
pub fn core_input(item: IngressSession, from: Producer) -> VenueInput {
    match (item, from) {
        (
            IngressSession::Open {
                cancel_on_disconnect,
            },
            Producer::PendingSession { account, .. },
        ) => VenueInput::SessionOpen(SessionOpen {
            account,
            cancel_on_disconnect,
        }),
        (
            IngressSession::Command(command),
            Producer::Session {
                session, account, ..
            },
        ) => VenueInput::Order(CoreInput::Order(stamp(command, session, account))),
        (
            IngressSession::Trigger(command),
            Producer::Session {
                session, account, ..
            },
        ) => VenueInput::Trigger(stamp_trigger(command, session, account)),
        (IngressSession::PositionMode { hedge }, Producer::Session { account, .. }) => {
            VenueInput::PositionMode(PositionModeChange { account, hedge })
        }
        (IngressSession::Close(reason), Producer::Session { session, .. }) => {
            VenueInput::SessionClose(SessionClose { session, reason })
        }
        (item, from) => {
            debug_assert!(
                false,
                "a session item no handle can push: {item:?} from {from:?}"
            );
            match item {
                IngressSession::Open {
                    cancel_on_disconnect,
                } => VenueInput::SessionOpen(SessionOpen {
                    account: xynthex_core::sessions::RESERVED_ACCOUNT,
                    cancel_on_disconnect,
                }),
                IngressSession::Command(command) => VenueInput::Order(CoreInput::Order(stamp(
                    command,
                    SessionId(0),
                    xynthex_core::sessions::RESERVED_ACCOUNT,
                ))),
                IngressSession::Trigger(command) => VenueInput::Trigger(stamp_trigger(
                    command,
                    SessionId(0),
                    xynthex_core::sessions::RESERVED_ACCOUNT,
                )),
                IngressSession::PositionMode { hedge } => {
                    VenueInput::PositionMode(PositionModeChange {
                        account: xynthex_core::sessions::RESERVED_ACCOUNT,
                        hedge,
                    })
                }
                IngressSession::Close(reason) => VenueInput::SessionClose(SessionClose {
                    session: SessionId(0),
                    reason,
                }),
            }
        }
    }
}

/// `command` with the session as its owner and, for a new order, the
/// session's account.
fn stamp(
    command: OrderCommand,
    session: SessionId,
    account: xynthex_types::AccountId,
) -> OrderCommand {
    let owner = Owner::Session(session);
    match command {
        OrderCommand::New(mut o) => {
            o.owner = owner;
            o.account = account;
            OrderCommand::New(o)
        }
        OrderCommand::Cancel(mut c) => {
            c.owner = owner;
            OrderCommand::Cancel(c)
        }
        OrderCommand::Replace(mut r) => {
            r.owner = owner;
            OrderCommand::Replace(r)
        }
        OrderCommand::MassCancel(mut m) => {
            m.owner = owner;
            m.account = account;
            OrderCommand::MassCancel(m)
        }
    }
}

/// `command` with the session as its owner and the session's account.
const fn stamp_trigger(
    command: TriggerCommand,
    session: SessionId,
    account: xynthex_types::AccountId,
) -> TriggerCommand {
    let owner = Owner::Session(session);
    match command {
        TriggerCommand::Place(mut p) => {
            p.owner = owner;
            p.account = account;
            TriggerCommand::Place(p)
        }
        TriggerCommand::Cancel(mut c) => {
            c.owner = owner;
            c.account = account;
            TriggerCommand::Cancel(c)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::orders::{CancelOrder, NewOrder, OrderKind, Side, Tif};
    use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, OrderId, SimDuration, Ticks};

    const A: Producer = Producer::Session {
        session: SessionId(1),
        account: AccountId(100),
        latency: SimDuration(0),
    };

    /// F1: a command names session 2 and account 101 through session 1's
    /// handle; the core input is session 1's, on account 100.
    #[test]
    fn identity_is_stamped_from_the_producer() {
        let new = OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(SessionId(2)),
            account: AccountId(101),
            cl_ord_id: ClOrdId(1),
            instrument: InstrumentId(1),
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(1),
                tif: Tif::Gtc,
            },
        });
        let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) =
            core_input(IngressSession::Command(new), A)
        else {
            panic!("a new order");
        };
        assert_eq!(
            (o.owner, o.account),
            (Owner::Session(SessionId(1)), AccountId(100))
        );
        let cancel = OrderCommand::Cancel(CancelOrder {
            owner: Owner::Session(SessionId(2)),
            order: OrderId(9),
        });
        assert_eq!(
            core_input(IngressSession::Command(cancel), A),
            VenueInput::Order(CoreInput::Order(OrderCommand::Cancel(CancelOrder {
                owner: Owner::Session(SessionId(1)),
                order: OrderId(9),
            })))
        );
        let open = core_input(
            IngressSession::Open {
                cancel_on_disconnect: true,
            },
            Producer::PendingSession {
                account: AccountId(100),
                latency: SimDuration(0),
            },
        );
        assert_eq!(
            open,
            VenueInput::SessionOpen(SessionOpen {
                account: AccountId(100),
                cancel_on_disconnect: true,
            })
        );
        assert_eq!(
            core_input(IngressSession::PositionMode { hedge: true }, A),
            VenueInput::PositionMode(PositionModeChange {
                account: AccountId(100),
                hedge: true,
            })
        );
        assert_eq!(
            core_input(IngressSession::Close(CloseReason::Logout), A),
            VenueInput::SessionClose(SessionClose {
                session: SessionId(1),
                reason: CloseReason::Logout,
            })
        );
    }

    /// F7: a pair no handle makes is a debug assertion.
    #[test]
    #[should_panic(expected = "no handle can push")]
    #[cfg(debug_assertions)]
    fn a_close_from_no_session_is_a_debug_assertion() {
        let _ = core_input(
            IngressSession::Close(CloseReason::Logout),
            Producer::Operator,
        );
    }
}
