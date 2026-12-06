//! The operator log shared by the panel and the TUI.
//!
//! One process-wide [`LogStore`] holds a bounded ring per slot plus a
//! process ring for lines no slot owns. Host code reaches it through the
//! `api::hostlog` routing facade (allowlisted categories only); the operator
//! session adds status transitions and script lines; front ends add their
//! own few sources (audio, vault errors). Front ends read it through a
//! [`LogView`]: a filtered, incrementally refreshed copy whose steady-state
//! refresh is one atomic load.
//!
//! Every message passes through secret redaction before it is stored or
//! written, so passwords never reach a view, a copy, a save or the
//! per-session file.

mod entry;
mod filter;
mod save;
mod store;
mod time;
mod view;

pub use api::hostlog::{Level, Record, Source};

pub use entry::{
    Clock, LogEntry, LogScope, ALL_VIEW_CAP, MESSAGE_CAP, PROCESS_RING_CAP, SLOT_RING_CAP,
};
pub use filter::{LogFilter, ALL_SOURCES};
pub(crate) use save::save_text;
pub use save::{PaneScope, PendingSave, SaveTicket};
pub use store::{classify_script_line, global, stderr_dropped, LogStore};
pub(crate) use time::LocalTime;
pub use time::{default_save_path, logs_dir};
pub use view::LogView;
