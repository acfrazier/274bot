//! Root-wide launch roster, hydrated by the process writer before selection.

mod edit;
mod import;
mod roster;
mod rows;
mod service;
mod writer;

pub(crate) use roster::{ServerEditJob, ServerState};
pub use roster::{
    ServerRoster, ServerRosterEdit, ServerRosterError, ServerRosterMutation,
    ServerRosterMutationError,
};
pub(crate) use roster::{SCHEMA, SEEN_PRESET_SCHEMA};

use super::sql::{self, SqlFailure};

pub(super) fn db_error(error: rusqlite::Error, what: &str) -> SqlFailure {
    sql::wait_of(&error).map_or_else(|| sql::refused_by(error, what), SqlFailure::Wait)
}
