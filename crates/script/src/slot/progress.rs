//! One-attempt progress policy over the shared Path resolvers and JournalMachine.
use super::*;
pub use crate::api_progress::{JournalEvidence, ProgressPage, QuestProgressRow};
pub use crate::native::{ActionError, ActionHandle, NativeActions};
pub use crate::preparation::{self, PreparationInput, PreparationKind, PreparedTask};
pub use crate::quest_journal::{
    title_matches, JournalMachine, JournalRequest, ROOT_289, TITLE_289,
};
pub use crate::quester::{
    compile::CompiledPath,
    progress::{quest_colour, resolve_colour, resolve_journal},
};
pub use api::identity::{Cancellation, Scope, SlotKey};
pub use api::quest_facts::QuestCatalog;
pub use api::selected::Knowledge;
pub use api::snapshot::QuestListStatus;
pub use std::{task::Poll, time::Duration};

pub(super) type ProgressJob = PreparedTask<Result<PreparedProgress, Arc<str>>>;

pub(super) struct PreparedProgress {
    selected: Arc<api::game_data::SelectedGameData>,
    revision: api::selected::ClientRevision,
    path: Option<Arc<CompiledPath>>,
    requested_name: Option<Arc<str>>,
    quests: Arc<QuestCatalog>,
}

#[derive(Default)]
pub(super) enum ProgressSeat {
    #[default]
    Idle,
    AwaitingAdmission {
        token: u64,
        run: RunKey,
        selected: Arc<api::game_data::SelectedGameData>,
        bytes: Option<&'static [u8]>,
        requested_name: Option<Arc<str>>,
        input: PreparationInput,
    },
    Preparing {
        token: u64,
        run: RunKey,
        job: ProgressJob,
    },
    Reading {
        token: u64,
        run: RunKey,
        prepared: PreparedProgress,
        since: Option<Duration>,
        // Only journal-rule reads pay for the large machine's storage.
        journal: Option<Box<ActionHandle<JournalMachine>>>,
        discarded: bool,
    },
}

impl ProgressSeat {
    pub(super) fn token(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::AwaitingAdmission { token, .. }
            | Self::Preparing { token, .. }
            | Self::Reading { token, .. } => Some(*token),
        }
    }
    pub(super) fn selected(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        match self {
            Self::Reading { prepared, .. } => Some(Arc::clone(&prepared.selected)),
            _ => None,
        }
    }
    pub(super) fn reset(&mut self, retiring: &mut Vec<ProgressJob>) {
        if let Self::Preparing { mut job, .. } = std::mem::take(self) {
            job.cancel(Cancellation::Superseded);
            retiring.push(job);
        }
    }
    pub(super) fn rekey(&mut self, session: u64) {
        match self {
            Self::AwaitingAdmission { run, .. }
            | Self::Preparing { run, .. }
            | Self::Reading { run, .. } => run.session = session,
            Self::Idle => {}
        }
    }
}

#[path = "progress/failure.rs"]
mod failure;
#[path = "progress/reading.rs"]
mod reading;
#[path = "progress/start.rs"]
mod start;
#[path = "progress/submission.rs"]
mod submission;
#[path = "progress/tick.rs"]
mod tick;
