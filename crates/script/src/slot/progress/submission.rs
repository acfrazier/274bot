//! The preparation submission: build the quest catalog and bind the v2 `QuestDoc`.

use super::*;

pub(super) struct ProgressSubmission {
    pub(super) slot: SlotKey,
    pub(super) input: PreparationInput,
    pub(super) selected: Arc<api::game_data::SelectedGameData>,
    pub(super) doc: Option<Arc<QuestDoc>>,
    pub(super) requested_name: Option<Arc<str>>,
}

fn prep_error(error: impl std::fmt::Debug) -> Arc<str> {
    Arc::from(format!("failed:{error:?}"))
}

pub(super) fn submit_progress(
    submission: ProgressSubmission,
) -> Result<ProgressJob, preparation::PreparationError> {
    let ProgressSubmission {
        slot,
        input,
        selected,
        doc,
        requested_name,
    } = submission;
    preparation::submit(
        PreparationKind::Profile,
        Scope::Slot(slot),
        input,
        move |_| {
            let revision = compiled::selected_revision(&selected).map_err(prep_error)?;
            let quests = Arc::new(
                QuestCatalog::from_identity(selected.quest_identity()).map_err(prep_error)?,
            );
            Ok(PreparedProgress {
                selected,
                revision,
                doc,
                requested_name,
                quests,
            })
        },
    )
}
