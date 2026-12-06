//! The fleet's mark vocabulary: the mark operations over the shown rows,
//! the row-status predicates they filter by, the tri-state shown-mark
//! summary, and the mark and row counts.

use crate::views::{FleetRow, Phase};

/// A mark operation over the fleet model's shown rows (rows the filter
/// hides keep their marks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkOp {
    /// Mark every shown row.
    Shown,
    /// Unmark every shown row.
    UnmarkShown,
    /// Flip every shown row's mark.
    InvertShown,
    /// Mark every shown row the predicate matches (other marks stay).
    Where(MarkPredicate),
}

/// A row status for [`MarkOp::Where`]: a predicate over the row's
/// state, never its rendered text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkPredicate {
    /// Loaded and logged in.
    Ready,
    /// Logged in with no script running (idle, stopped or failed).
    Idle,
    /// A script is starting or running.
    Running,
    /// Loaded but not logged in (offline or logged out).
    LoggedOut,
    /// Loaded, and its login failed.
    LoginError,
    /// A vault profile that is not loaded.
    NotLoaded,
}

impl MarkPredicate {
    /// Every predicate, in menu order.
    pub const ALL: [MarkPredicate; 6] = [
        Self::Ready,
        Self::Idle,
        Self::Running,
        Self::LoggedOut,
        Self::LoginError,
        Self::NotLoaded,
    ];

    /// The menu label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Idle => "idle",
            Self::Running => "running",
            Self::LoggedOut => "logged out",
            Self::LoginError => "login error",
            Self::NotLoaded => "not loaded",
        }
    }

    /// Whether `row` is in this status.
    pub fn matches(self, row: &FleetRow) -> bool {
        let loaded = row.loaded();
        let phase = row.phase();
        match self {
            Self::Ready => loaded && phase == Phase::Ready,
            Self::Idle => loaded && phase == Phase::Ready && !row.script().is_live() && !row.busy(),
            Self::Running => loaded && row.busy(),
            Self::LoggedOut => loaded && matches!(phase, Phase::Offline | Phase::LoggedOut),
            Self::LoginError => loaded && matches!(phase, Phase::LoginError | Phase::Failed),
            Self::NotLoaded => !loaded,
        }
    }
}

/// How many of the shown rows are marked (the tri-state box).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownMarks {
    /// No shown row is marked.
    None,
    /// Some shown rows are marked.
    Some,
    /// Every shown row is marked (and at least one row is shown).
    All,
}

/// Mark and row counts over the fleet model's universe and shown rows,
/// recomputed with the shown rows or the marks, never per frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FleetMarkCounts {
    pub(super) rows: usize,
    pub(super) marked: usize,
    pub(super) shown: usize,
    pub(super) shown_marked: usize,
    pub(super) shown_loaded: usize,
    pub(super) shown_unloaded: usize,
}

impl FleetMarkCounts {
    /// Rows in the universe (every profile, loaded or not).
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Marked rows, shown or hidden by the filter.
    pub fn marked(&self) -> usize {
        self.marked
    }

    /// Rows the filter shows.
    pub fn shown(&self) -> usize {
        self.shown
    }

    /// Marked rows the filter shows.
    pub fn shown_marked(&self) -> usize {
        self.shown_marked
    }

    /// Marked rows the filter hides ("5 marked, 2 not shown").
    pub fn hidden_marked(&self) -> usize {
        self.marked - self.shown_marked
    }

    /// Shown rows of loaded profiles (rail tiles, Grid cells).
    pub fn shown_loaded(&self) -> usize {
        self.shown_loaded
    }

    /// Shown rows of profiles that are not loaded (the rail's folded
    /// "not loaded" group).
    pub fn shown_unloaded(&self) -> usize {
        self.shown_unloaded
    }
}
