//! Owned native journal reads.

#[path = "quest_journal/dragon_stage.rs"]
pub mod dragon_stage;
#[path = "quest_journal/native.rs"]
mod native;
#[path = "quest_journal/normalize.rs"]
mod normalize;
pub use native::ROOT_289;
pub use native::{title_matches, TITLE_289};
pub use native::{JournalMachine, JournalRequest};
pub use normalize::{normalize_journal, normalize_text};
