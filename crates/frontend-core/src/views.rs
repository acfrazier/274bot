//! Small typed projections of the operator session, shared by the panel
//! and the TUI: one [`FleetRow`] per fleet member (phase, queue place,
//! script state, walking, a retained error, the current login notice, the
//! newest operation) and a [`SlotDetail`] for the selected slot only.
//!
//! [`crate::OperatorSession::poll`] refreshes them from the status rows it
//! already polled and the front end's walk arms. A row whose facts did not
//! change is left alone (no label rebuilt, no allocation), and the
//! generations move only when something a front end shows changed, so a
//! front end copies or redraws only then. Rows hold identifiers and scalar
//! summaries, never chat, paint or world data. Colours, wrapping and layout
//! stay with each front end.

mod derive;
mod detail;
mod fleet_row;
mod fleet_row_status;
mod ops;
mod phases;
mod random;
mod refresh;
mod script;
mod slot_detail;
mod slot_detail_native;
mod text;

/// Longest error or operation reason a row keeps, in bytes; longer text
/// keeps its head and ends in `…`.
pub const REASON_CAP: usize = 256;

pub use fleet_row::FleetRow;
pub use fleet_row_status::{FleetCounts, FleetView};
pub use ops::OpBrief;
pub use phases::{Light, Phase, QueuePlace};
pub use random::{random_kind_name, write_random_response};
pub use script::{
    run_state_label, script_status_label, script_status_reason, script_status_rows, ReasonLine,
    ScriptPhase,
};
pub use slot_detail::SlotDetail;

pub(crate) use ops::{log_class, tracked};
pub(crate) use refresh::{Inputs, Views};
