//! Selected-cache slot for compat helper facts.

use api::game_data::SelectedGameData;
use api::selected::Truth;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

thread_local! {
    static GAME_DATA: RefCell<Option<Arc<SelectedGameData>>> = const { RefCell::new(None) };
    static RANDOM_EVENT_CASKET_ID: Cell<Option<i32>> = const { Cell::new(None) };
    /// The bound profile's world type, the fact the native cast step reads from
    /// the slot (`SlotScript::world_members`); `Unknown` until the slot posts it.
    static WORLD_MEMBERS: Cell<Truth> = const { Cell::new(Truth::Unknown) };
    static COMBAT: RefCell<Option<Result<Arc<script::combat::tables::CombatTables>, script::native::ActionError>>> = const { RefCell::new(None) };
}
/// The actionable explanation when selected content facts were not verified.
pub(crate) const GAME_DATA_UNAVAILABLE: &str =
    "game data unavailable: this server's content isn't verified (see profile/engine settings)";

pub fn configure(data: Option<Arc<SelectedGameData>>) {
    let casket_id = api::content::random_event_casket_id(data.as_deref());
    GAME_DATA.with(|slot| *slot.borrow_mut() = data);
    RANDOM_EVENT_CASKET_ID.with(|slot| slot.set(casket_id));
    WORLD_MEMBERS.with(|slot| slot.set(Truth::Unknown));

    COMBAT.with(|slot| slot.borrow_mut().take());
}

/// Use the slot's world type for this isolate (`IsolateCmd::WorldMembers`).
pub(crate) fn set_world_members(world: Truth) {
    WORLD_MEMBERS.with(|slot| slot.set(world));
}

/// The world type the slot posted: the host's profile fact, `Unknown` for a
/// connection with no profile and before the post.
pub(crate) fn world_members() -> Truth {
    WORLD_MEMBERS.with(Cell::get)
}

pub(crate) fn selected_data() -> Option<Arc<SelectedGameData>> {
    GAME_DATA.with(|slot| slot.borrow().clone())
}

/// Cache both the selected combat index and an actionable build failure until
/// this isolate's selected content is reconfigured.
pub(crate) fn combat_tables(
) -> Result<Arc<script::combat::tables::CombatTables>, script::native::ActionError> {
    COMBAT.with(|slot| {
        let mut cached = slot.borrow_mut();
        cached
            .get_or_insert_with(|| {
                selected_data()
                    .ok_or_else(|| {
                        script::native::ActionError::Unavailable(GAME_DATA_UNAVAILABLE.into())
                    })
                    .and_then(script::combat::tables::CombatTables::build)
            })
            .clone()
    })
}

pub(crate) fn random_event_casket_id() -> Option<i32> {
    RANDOM_EVENT_CASKET_ID.with(Cell::get)
}
