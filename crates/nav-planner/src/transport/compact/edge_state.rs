//! Sparse per-row state attributes, separate from both compact row arrays.

use crate::transport::{Condition, StateTables};

pub(crate) struct RowState {
    pub(crate) conditions: Box<[Condition]>,
    pub(crate) walk_through: bool,
    pub(crate) sequence: Option<u16>,
}

impl std::fmt::Debug for RowState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeExtra")
            .field("conditions", &self.conditions)
            .field("walk_through", &self.walk_through)
            .field("sequence", &self.sequence)
            .finish()
    }
}

/// Sparse state attributes, separate from both compact row arrays.
#[derive(Debug)]
pub(crate) struct GraphState {
    pub(crate) rows: Box<[(u32, RowState)]>,
    pub(crate) tables: StateTables,
    pub(crate) result_extra: usize,
}
