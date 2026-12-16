//! File-scenario admission and checks. This layer has no script runtime authority.

macro_rules! matcher_kind {
    ($vis:vis) => {
        $vis fn kind(&self) -> RecordKind {
            match self {
                Self::Stat(_) => RecordKind::Stat,
                Self::Inventory(_) => RecordKind::Inventory,
                Self::Message(_) => RecordKind::Message,
                Self::Var(_) => RecordKind::Varp,
            }
        }
    };
}

mod args;
mod check;
mod check_dispatch;
mod check_native;
mod check_rejected;
mod check_snapshot;
mod check_snapshot_presence;
mod check_snapshot_progress;
mod container;
mod header;
mod journal_check;
mod matcher_parse;
mod root_domain;
mod snapshot_check;
mod snapshot_proof;

pub use crate::file_journal::{FileJournal, Mark};
pub use args::{empty, take_string};
pub use check::{CheckField, CheckSignature, FileCheck, FILE_CHECK_ENTRIES, FILE_CHECK_SIGNATURES};
pub(crate) use container::Slots;
pub use container::{
    Amount, Container, CountEnd, Exactness, InventoryMatcher, Item, MessageMatcher, RecordMatcher,
    SilentMessageFilter, StatMatcher, TextMatcher, VarMatcher,
};
pub use header::{
    capture_label, file_scenario, FilePreamble, FileRole, FileScenario, FileSubject, FileVisual,
    NavPaintSource, QuiescePolicy, VisualProfile, FILE_HEADER_FIELDS,
};
pub use root_domain::RootDomain;
