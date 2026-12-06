//! The preparation submission: lease the operator loadouts a compile needs,
//! then hand the bounded work to the slot worker.

use super::failure::compile_error_reason;
use super::*;

/// The operator's rows the compile overrides kits with, leased on the slot
/// thread from the bound state capability (absent when none is bound). A
/// cold domain refuses the read with its typed reason. The request and each
/// retry after temporary `Full` lease again: rows of an unchanged version are
/// shared, not copied, so the seat retains none of them while it waits.
pub(super) fn lease_operator_loadouts(
    state: Option<&crate::local_state::SlotState>,
) -> Result<crate::local_state::OperatorLoadouts, api::local_state::ErrorCode> {
    match state {
        Some(state) => state.operator_loadouts(),
        None => Ok(crate::local_state::OperatorLoadouts::absent()),
    }
}

/// The bounded arguments of one progress preparation, bundled so the submit
/// call stays within the positional-argument limit.
pub(super) struct ProgressSubmission {
    pub(super) slot: SlotKey,
    pub(super) input: PreparationInput,
    pub(super) selected: Arc<api::game_data::SelectedGameData>,
    pub(super) bytes: Option<&'static [u8]>,
    pub(super) requested_name: Option<Arc<str>>,
    pub(super) operator: Option<crate::local_state::OperatorLoadouts>,
    pub(super) nav: Option<nav_planner::contract::NavLease>,
}

/// The shared `failed:<debug>` reason a preparation step error carries. A named
/// function keeps the work closure free of nested closures.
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
        bytes,
        requested_name,
        operator,
        nav,
    } = submission;
    preparation::submit(
        PreparationKind::Profile,
        Scope::Slot(slot),
        input,
        move |cap| {
            let revision = compiled::selected_revision(&selected).map_err(prep_error)?;
            let quests = Arc::new(
                QuestCatalog::from_identity(selected.quest_identity()).map_err(prep_error)?,
            );
            let path = match bytes {
                Some(bytes) => Some(
                    crate::quester::compile::compile_path(
                        bytes,
                        &selected,
                        &quests,
                        cap,
                        operator
                            .as_ref()
                            .expect("path preparation has operator loadouts"),
                        nav.as_ref()
                            .and_then(nav_planner::contract::NavLease::zones),
                    )
                    .map_err(compile_error_reason)?,
                ),
                None => None,
            };
            Ok(PreparedProgress {
                selected,
                revision,
                path,
                requested_name,
                quests,
            })
        },
    )
}
