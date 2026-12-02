//! The compat spell machines' observation for the shared spell-requirement
//! core ([`api::spell_requirements`]): `Game.teleport` and the posted-row
//! `Game.castOnLoc` / `castOnItem` read the isolate scene's posted pages and
//! ask the same core as the native callers.
//!
//! A cast the core proves unmet (members world, Magic level, runes after the
//! right-hand staff's supply, a required worn item) never dispatches: the
//! server would refuse it, so the compat method answers `false` at once. A fact
//! the posts do not carry yet is not proof: the cast goes out as before and the
//! server decides.
//!
//! The world type is the host fact the native cast step reads: the slot's
//! bound profile truth, posted to the isolate when it spawns
//! ([`crate::scene::selected_data::world_members`]). A known world gets the full
//! check. An unknown one is not refused for that alone (the rs2b0t API
//! contract): the core still checks every other requirement. A members staff
//! that may pay a rune on a members world is not proof of a missing rune, so
//! the verdict then waits for the world type and the cast goes out. The cast
//! is refused only on a proved unmet requirement. The native step keeps
//! refusing an unknown world.

use crate::scene::observed::{self, Lens};
use api::game_data::SelectedGameData;
use api::selected::Truth;
use api::spell_requirements::{check, SpellCheck, SpellNeed, SpellObserver, RIGHT_HAND_SLOT};

/// The posted pages since login as a spell observer, with the slot's world
/// type.
struct SceneObserver<'a>(Lens<'a>);

impl SpellObserver for SceneObserver<'_> {
    fn magic_level(&self) -> Option<i32> {
        self.0.stats()?.magic.map(|row| row.effective)
    }

    fn members_world(&self) -> Truth {
        crate::scene::selected_data::world_members()
    }

    fn pack_count(&self, id: i32) -> Option<i32> {
        Some(
            self.0
                .inv()?
                .iter()
                .filter(|row| row.id == id)
                .fold(0_i32, |total, row| total.saturating_add(row.count.max(0))),
        )
    }

    fn right_hand(&self) -> Option<Option<i32>> {
        Some(
            self.0
                .equipment()?
                .iter()
                .find(|row| row.slot_or_unset() == RIGHT_HAND_SLOT)
                .map(|row| row.id),
        )
    }

    fn worn(&self, id: i32) -> Option<bool> {
        Some(self.0.equipment()?.iter().any(|row| row.id == id))
    }
}

/// Whether the posted pages prove the cast's requirements unmet.
pub(crate) fn proved_unmet(need: &SpellNeed<'_>, selected: &SelectedGameData) -> bool {
    observed::with(|scene| {
        matches!(
            check(need, selected, &SceneObserver(scene.since_login())),
            SpellCheck::Unmet(_)
        )
    })
}
