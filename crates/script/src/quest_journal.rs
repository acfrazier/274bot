//! Owned native journal reads.

#[path = "quest_journal/dragon_stage.rs"]
pub mod dragon_stage;
#[path = "quest_journal/native.rs"]
mod native;
pub(crate) use native::passive_modal_closeable;
pub use native::ROOT_289;
pub use native::{title_matches, TITLE_289};
pub use native::{JournalMachine, JournalRequest};
