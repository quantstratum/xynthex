//! The scheduler (CORE 2): the order key, the same-instant table, the event
//! queue and the dispatch loop.
//!
//! - [`slot`]: the CORE 2.2 table as types, the only definition of the
//!   same-instant order.
//! - [`queue`]: the order key `(t, class, sub, ins)` and the binary heap
//!   (CORE 2.1), with the rule 7 watermark and the class 1 and 2
//!   reservations (rule 5).
//! - [`run`]: the dispatch loop (CORE 2.3), its write-ahead step, the
//!   capability contexts of routers, calendars and agents, and AFAP
//!   (CORE 4.1).
//! - [`ingress`]: the bounded ingress queue, its handles and admission
//!   (CORE 2.3, 7.3).
//! - [`paced`]: paced real time (CORE 4.3): the pacing map, the injected
//!   wall source, re-anchoring on a speed change and the lag report.

pub mod hub;
pub mod ingress;
pub mod paced;
pub mod queue;
pub mod run;
pub mod slot;

pub use hub::{HUB_CAPACITY, HubGone, HubNotice, HubSender, HubSink, hub_queue};
pub use ingress::{
    AdmissionLine, Admitted, ArrivalFromIngress, BadLimits, FromIngress, Ingress, IngressDiag,
    IngressHandles, IngressItem, IngressKind, IngressLimits, IngressLine, IngressPort, ItemKind,
    NoSession, OperatorHandle, PendingHandle, Producer, PushError, SessionAdmitted, SessionHandle,
    SessionItem, SessionKind, Trace, TraceCounter,
};
pub use paced::{
    DriverStatus, JsonLines, LagSample, NoDiag, Paced, PacedDiag, PacedLine, PushSignal,
    ScriptedWall, Speed, SpeedError, SystemWall, WallNanos, WallScript, WallSource, Woke,
};
#[doc(hidden)]
pub use paced::{PacedAbort, Slowed};
pub use queue::{CoreEvent, Dispatch, EventQueue, OrderKey, Position, Reservation, ScheduleError};
pub use run::{
    AbortCause, Afap, AgentCx, CalendarCx, ClockMode, ControlEvent, CoreMachine, CoreOutput,
    Dispatcher, Hooks, IngressClock, InputTape, Limits, RouteCx, RunEnd, RunError, RunResults,
    StepError, TapeStage, Wait, step_core,
};
pub use slot::{Slot, SystemStep};
