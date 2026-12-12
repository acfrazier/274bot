//! Script-card fixtures for front-end tests (see the parent module).
//!
//! Panel and TUI tests build assignments, card snapshots, schemas, stores,
//! native statuses and admission holders here, so they never name the crates
//! below the operator seam. Everything here panics on failure: a fixture is
//! a test's given, not its fallible production path.

mod admission;
mod assignment;
mod bare;
mod card_snapshot;
mod library_schema;
mod store_status;

pub use admission::{saturate_work_admission, SaturatedAdmission};
#[cfg(feature = "js")]
pub use assignment::assign_loaded;
pub use assignment::{assign_compiled, compiled_identity_key, Assignment};
pub use bare::bare_scripts;
pub use card_snapshot::poll_play_start;
#[cfg(feature = "js")]
pub(crate) use card_snapshot::prepared_test_start;
#[cfg(feature = "js")]
pub use card_snapshot::{
    catalogue_references_at, install_catalog_cards, live_example_path,
    nothing_changed_reload_message, play_start_load, raw_content_fingerprint, LoadedCardSnapshot,
    TestLibrary,
};
pub use library_schema::{reset_quester_registry, unavailable_quest, TestSchema};
pub use store_status::{
    file_identity, session_script_bag, NativeSnapshot, NativeStatus, TestStore,
};
