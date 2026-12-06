//! The shared spell-cast capability of the script crate: one compiled spell
//! (the magic-tab component to press, and what a cast needs), its readiness
//! against the observed account, and the two requests that cast it (`IfButton`
//! on the player, `UseWidgetOn` onto a target).
//!
//! What a cast needs is decided by one pure core,
//! [`api::spell_requirements::check`]: members world, Magic level, runes after
//! the right-hand staff's supply, and the worn item some spells require. This
//! module is the thin adapter that feeds it an [`ActionContext`] snapshot. The
//! combat readiness, the compat `Game.castOnLoc` / `castOnItem` / `teleport`
//! machines and the navigation traveller's spell-teleport press feed the same
//! core from their own observations.
//!
//! The Quester `cast` step (`quester::families::cast`) is a thin caller. The
//! combat machine builds its spell-on-target request here too.

use crate::interact::InteractReq;
use crate::native::ActionContext;
use api::game_data::{CastSpell, SelectedGameData, SpellRune};
use api::selected::Truth;
use api::snapshot::SnapshotView;
use api::spell_requirements::{
    self, SpellCheck, SpellNeed, SpellObserver, StaffSupply, Supply, Unobserved, WornNeed,
    RIGHT_HAND_SLOT,
};
use api::WorldTile;
use std::sync::Arc;

/// The request that presses a spell's magic-tab component, for a spell cast
/// on the player (a teleport).
pub fn press_request(component_id: i32) -> InteractReq {
    InteractReq::IfButton { component_id }
}

/// What a spell is cast onto. `kind` is the host's target kind (`npc`,
/// `player`, `loc`, `obj` or `held`).
///
/// A pack, ground or loc target names its exact row (`item_id`, and for a pack
/// row `item_slot`), so the host never picks another row of the same display
/// name.
#[derive(Debug, Clone, Copy)]
pub struct CastTarget<'a> {
    pub kind: &'a str,
    pub name: Option<&'a str>,
    pub tile: WorldTile,
    pub index: Option<i32>,
    pub item_id: Option<i32>,
    pub item_slot: Option<i32>,
}

/// The request that casts the spell on `component_id` onto one target.
pub fn target_request(component_id: i32, target: &CastTarget<'_>) -> InteractReq {
    InteractReq::UseWidgetOn {
        component_id,
        kind: target.kind.to_owned(),
        target_name: target.name.map(str::to_owned),
        x: target.tile.x,
        z: target.tile.z,
        level: target.tile.level,
        index: target.index,
        target_id: match target.kind {
            "loc" | "npc" => target.item_id,
            _ => None,
        },
        target_item_id: target.item_id,
        target_item_slot: target.item_slot,
    }
}

/// One staff that supplies one of the spell's runes when wielded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaffRow {
    pub staff: i32,
    pub rune: i32,
    /// The staff is a members item: it supplies the rune on a members world
    /// only (`magic.rs2:63-65`).
    pub members: bool,
}

/// The compiled staff table of one spell.
#[derive(Debug)]
struct SpellStaves(Box<[StaffRow]>);

impl StaffSupply for SpellStaves {
    fn supply(&self, staff: i32, rune: i32) -> Supply {
        match self
            .0
            .iter()
            .find(|row| row.staff == staff && row.rune == rune)
        {
            Some(row) if row.members => Supply::MembersOnly,
            Some(_) => Supply::Free,
            None => Supply::None,
        }
    }
}

/// A compiled spell: the component to press and what a cast needs.
#[derive(Debug)]
pub struct CastSource {
    name: Arc<str>,
    component_id: i32,
    level: i32,
    members: bool,
    runes: Box<[SpellRune]>,
    worn: Option<(i32, Option<Box<str>>)>,
    staves: SpellStaves,
}

/// Whether a cast may be sent now.
#[derive(Debug)]
pub enum Readiness {
    /// Level, runes and world are met, and the magic tab shows the spell.
    Ready,
    /// The stats, pack, worn items or the magic tab's spell are not observed yet.
    Unobserved,
    /// A requirement is not met; the reason names it.
    Blocked(Arc<str>),
}

impl CastSource {
    pub fn new(spell: &CastSpell<'_>, selected: &SelectedGameData) -> Self {
        let mut staves = Vec::new();
        for staff in selected.staves() {
            for rune in spell.runes {
                match selected.supply(staff.id, rune.id) {
                    Supply::None => {}
                    Supply::Free => staves.push(StaffRow {
                        staff: staff.id,
                        rune: rune.id,
                        members: false,
                    }),
                    Supply::MembersOnly => staves.push(StaffRow {
                        staff: staff.id,
                        rune: rune.id,
                        members: true,
                    }),
                }
            }
        }
        Self::with_staves(spell, staves)
    }

    /// A compiled spell with an explicit staff table.
    pub fn with_staves(spell: &CastSpell<'_>, staves: Vec<StaffRow>) -> Self {
        Self {
            name: Arc::from(spell.name),
            component_id: spell.component_id,
            level: spell.level,
            members: spell.members,
            runes: spell.runes.into(),
            worn: spell
                .worn
                .map(|worn| (worn.item_id, worn.message.map(Box::from))),
            staves: SpellStaves(staves.into_boxed_slice()),
        }
    }

    pub fn component_id(&self) -> i32 {
        self.component_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn need(&self) -> SpellNeed<'_> {
        SpellNeed {
            level: self.level,
            members: self.members,
            runes: &self.runes,
            worn: self.worn.as_ref().map(|(item_id, message)| WornNeed {
                item_id: *item_id,
                message: message.as_deref(),
            }),
        }
    }

    /// The content's cast requirements against this tick's observation, and
    /// whether the magic tab shows the spell.
    pub fn readiness(&self, cx: &ActionContext<'_>) -> Readiness {
        self.readiness_in(cx.snapshot())
    }

    /// [`Self::readiness`] over a snapshot view.
    pub fn readiness_in(&self, snapshot: SnapshotView<'_>) -> Readiness {
        match spell_requirements::check(&self.need(), &self.staves, &Observation(snapshot)) {
            SpellCheck::Met => {}
            SpellCheck::Unmet(unmet) => return self.blocked(&unmet.to_string()),
            // A world whose type is unknown never becomes known during a
            // step: refuse rather than wait out the deadline.
            SpellCheck::Unobserved(Unobserved::Membership) => {
                return self.blocked("the world type is not known, so a members check cannot pass")
            }
            SpellCheck::Unobserved(_) => return Readiness::Unobserved,
        }
        // The spell's own component must be on an available side tab (the
        // magic tab's widgets are posted with the tab, not with the open
        // roots); the host refuses a press on any other component.
        let shown = snapshot.side_tabs().is_some_and(|tabs| {
            for tab in tabs.value {
                if !tab.available {
                    continue;
                }
                for widget in &tab.widgets {
                    if widget.component_id == self.component_id && !widget.hidden {
                        return true;
                    }
                }
            }
            false
        });
        if shown {
            Readiness::Ready
        } else {
            Readiness::Unobserved
        }
    }

    fn blocked(&self, reason: &str) -> Readiness {
        Readiness::Blocked(Arc::from(format!("cast {}: {reason}", self.name)))
    }

    /// The request that casts the spell onto the chosen target. `target.kind`
    /// is the compiled target kind (`npc`, `loc`, `obj` or `item`); a pack
    /// item is the host's `held` kind.
    pub fn on_target(&self, target: &CastTarget<'_>) -> InteractReq {
        target_request(
            self.component_id,
            &CastTarget {
                kind: match target.kind {
                    "item" => "held",
                    other => other,
                },
                ..*target
            },
        )
    }
}

/// The [`ActionContext`] snapshot as a spell observer.
struct Observation<'a>(SnapshotView<'a>);

impl SpellObserver for Observation<'_> {
    fn magic_level(&self) -> Option<i32> {
        self.0
            .stats()?
            .value
            .iter()
            .find(|stat| stat.name.eq_ignore_ascii_case("Magic"))
            .map(|stat| stat.effective)
    }

    fn members_world(&self) -> Truth {
        self.0.world_members()
    }

    fn pack_count(&self, id: i32) -> Option<i32> {
        Some(
            self.0
                .inventory()?
                .value
                .iter()
                .filter(|row| row.def.id == id)
                .fold(0_i32, |total, row| total.saturating_add(row.count.max(0))),
        )
    }

    fn right_hand(&self) -> Option<Option<i32>> {
        Some(
            self.0
                .equipment()?
                .value
                .iter()
                .find(|row| row.slot == RIGHT_HAND_SLOT)
                .map(|row| row.def.id),
        )
    }

    fn worn(&self, id: i32) -> Option<bool> {
        Some(self.0.equipment()?.value.iter().any(|row| row.def.id == id))
    }
}
