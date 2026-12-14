//! The live session path of the hosts (XM4-07b-2; `docs/design/gateway.md`
//! 4 and 5): the class 3 payload that carries either an agent's arrival or
//! an admitted session command or close, and the session handles a host
//! makes from its declared external accounts.
//!
//! The session item is the driver's [`IngressSession`], the one type the
//! hosts and the gateway share; its identity is
//! stamped from the producer ([`core_input`], F1). An open goes on the
//! class 0 path at `t_adm` with no latency; a command and a close arrive at
//! `t_adm + L`. The trace and the admission time stay in the payload for
//! the dispatch notice and `diag/`, and are dropped when the core input is
//! built: no record carries them.

use xynthex_core::exchange::CoreInput;
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::VenueInput;
use xynthex_driver::agent::AgentArrival;
use xynthex_driver::scheduler::{
    ArrivalFromIngress, IngressHandles, PendingHandle, SessionAdmitted, SessionHandle, Trace,
};
pub use xynthex_driver::session::{IngressSession, core_input};
use xynthex_types::{AccountId, SessionId, SimDuration};

/// The class 3 payload of a host with live sessions. The session variant is
/// boxed, so an agent's arrival, the common case, keeps the size of
/// [`AgentArrival`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    /// An in-process agent's command.
    Agent(AgentArrival),
    /// An admitted session command or close.
    Session(Box<SessionAdmitted<IngressSession>>),
}

impl From<AgentArrival> for Arrival {
    fn from(a: AgentArrival) -> Self {
        Self::Agent(a)
    }
}

impl Arrival {
    /// The core input; the trace and `t_adm` are dropped here.
    #[must_use]
    pub fn input(self) -> VenueInput {
        match self {
            Self::Agent(a) => VenueInput::Order(CoreInput::Order(a.command)),
            Self::Session(s) => core_input(s.session, s.from),
        }
    }
}

impl ArrivalFromIngress<IngressSession> for Arrival {
    fn from_session(admitted: SessionAdmitted<IngressSession>) -> Self {
        Self::Session(Box::new(admitted))
    }

    fn ingress_trace(&self) -> Option<Trace> {
        match self {
            Self::Agent(_) => None,
            Self::Session(s) => Some(s.trace),
        }
    }
}

/// The session handles of a run, made only for its declared external
/// accounts and with each account's declared inbound latency:
/// no caller can give another latency. Until the gateway
/// registry is the only maker of session handles, a host's edge goes
/// through this.
pub struct DeclaredHandles {
    handles: IngressHandles<IngressSession>,
    declared: Vec<(AccountId, SimDuration)>,
}

impl DeclaredHandles {
    /// The handles of `handles` for the accounts of `external`.
    #[must_use]
    pub fn new(handles: IngressHandles<IngressSession>, external: &[ExternalAccount]) -> Self {
        Self {
            handles,
            declared: external
                .iter()
                .map(|e| (e.account, SimDuration(e.inbound_latency_ns)))
                .collect(),
        }
    }

    fn latency(&self, account: AccountId) -> Option<SimDuration> {
        self.declared
            .iter()
            .find(|(a, _)| *a == account)
            .map(|(_, l)| *l)
    }

    /// The pending handle of a logon to `account`; `None` if the account is
    /// not declared.
    #[must_use]
    pub fn pending(&self, account: AccountId) -> Option<PendingHandle<IngressSession>> {
        self.latency(account)
            .map(|l| self.handles.pending(account, l))
    }

    /// The handle of open session `session` of `account`; `None` if the
    /// account is not declared.
    ///
    /// It checks the account, not that `session` is that account's: it is
    /// the stand-in until the gateway registry, which makes a session handle
    /// only from the `SessionOpened` it paired with its open (gateway.md
    /// 5.2). Tests use the id the core assigned to their own open (dense from
    /// 1 in seq order, CORE 7.1), never another session's.
    #[must_use]
    pub fn session(
        &self,
        session: SessionId,
        account: AccountId,
    ) -> Option<SessionHandle<IngressSession>> {
        self.latency(account)
            .map(|l| self.handles.session(session, account, l))
    }

    /// The operator's handle.
    #[must_use]
    pub fn operator(&self) -> xynthex_driver::scheduler::OperatorHandle<IngressSession> {
        self.handles.operator()
    }
}
