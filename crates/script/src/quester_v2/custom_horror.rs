//! Elemental-phase boss handler for Dagannoth Mother (`custom: "horror_mother"`).
//!
//! Matches her live form (`1351..=1356`) to the required elemental spell or melee
//! attack, keeps Protect from Missiles active against her double-hit spines, and
//! eats/drinks prayer potion as needed until `horror_casket` or quest completion.

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::schema::resolve_item_id;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick};
use api::game_data::SelectedGameData;
use api::snapshot::{ItemView, NpcView, SnapshotView};

const MOTHER_IDS: [usize; 6] = [1351, 1352, 1353, 1354, 1355, 1356];
const PROTECT_MISSILES_COM: i32 = 5622;
const WIND_STRIKE: i32 = 1152;
const WATER_STRIKE: i32 = 1154;
const EARTH_STRIKE: i32 = 1156;
const FIRE_STRIKE: i32 = 1158;
const WIND_BLAST: i32 = 1172;
const WATER_BLAST: i32 = 1175;
const EARTH_BLAST: i32 = 1177;
const FIRE_BLAST: i32 = 1181;
const AIR_RUNE: i32 = 556;
const WATER_RUNE: i32 = 555;
const EARTH_RUNE: i32 = 557;
const FIRE_RUNE: i32 = 554;
const DEATH_RUNE: i32 = 560;

#[derive(Default)]
pub struct HorrorMotherExec {
    emit: PendingEmit,
    seen_mother: bool,
    missing_since: Option<u64>,
    last_cast_tick: Option<u64>,
    last_eat_tick: Option<u64>,
}

impl HorrorMotherExec {
    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let req = {
            let snap = tick.cx.snapshot();
            if mother_done(&snap, selected) {
                return Ok(StepPoll::Done);
            }
            if let Some(eat) = self.maybe_eat_or_drink(&snap, now) {
                Some(eat)
            } else {
                match find_mother(&snap) {
                    Some(mother) => {
                        self.seen_mother = true;
                        self.missing_since = None;
                        self.attack_mother(&snap, mother, now)
                            .or_else(|| maybe_pray(&snap, selected, mother))
                    }
                    None if self.seen_mother => {
                        let since = *self.missing_since.get_or_insert(now);
                        if now.saturating_sub(since) >= 15 {
                            return Ok(StepPoll::Done);
                        }
                        None
                    }
                    None => None,
                }
            }
        };
        if let Some(req) = req {
            self.emit.send(tick.actions, &mut tick.cx, req);
        }
        Ok(idle())
    }

    fn maybe_eat_or_drink(&mut self, snap: &SnapshotView<'_>, now: u64) -> Option<InteractReq> {
        let eat_at = stat_base(snap, 3).saturating_sub(14).max(20);
        if stat_effective(snap, 3) <= eat_at && self.last_eat_tick.is_none_or(|t| now >= t + 3) {
            if let Some(food) = find_edible(snap) {
                self.last_eat_tick = Some(now);
                return Some(held_req(food, "Eat"));
            }
        }
        if stat_effective(snap, 5) <= 20 && self.last_eat_tick.is_none_or(|t| now >= t + 3) {
            if let Some(pot) = find_prayer_pot(snap) {
                self.last_eat_tick = Some(now);
                return Some(held_req(pot, "Drink"));
            }
        }
        None
    }

    fn attack_mother(
        &mut self,
        snap: &SnapshotView<'_>,
        mother: &NpcView,
        now: u64,
    ) -> Option<InteractReq> {
        if self.last_cast_tick.is_some_and(|t| now < t + 4) {
            return None;
        }
        let form = mother.r#type?;
        let req = match form {
            1351..=1354 => {
                let spell = pick_spell(snap, form);
                InteractReq::UseWidgetOn {
                    component_id: spell,
                    kind: "npc".to_owned(),
                    target_name: mother.name.clone(),
                    x: mother.tile.x,
                    z: mother.tile.z,
                    level: mother.tile.level,
                    index: Some(mother.index as i32),
                    target_id: mother.r#type.map(|t| t as i32),
                    target_item_id: None,
                    target_item_slot: None,
                }
            }
            1356 => InteractReq::Npc {
                index: Some(mother.index as i32),
                name: mother
                    .name
                    .clone()
                    .unwrap_or_else(|| "Dagannoth mother".to_owned()),
                action: "Attack".to_owned(),
            },
            _ => return None,
        };
        self.last_cast_tick = Some(now);
        Some(req)
    }
}

fn maybe_pray(
    snap: &SnapshotView<'_>,
    selected: &SelectedGameData,
    _mother: &NpcView,
) -> Option<InteractReq> {
    if stat_effective(snap, 5) <= 0 || prayer_active(snap, selected, PROTECT_MISSILES_COM) {
        return None;
    }
    Some(InteractReq::IfButton {
        component_id: PROTECT_MISSILES_COM,
    })
}

fn mother_done(snap: &SnapshotView<'_>, selected: &SelectedGameData) -> bool {
    resolve_item_id(selected, "horror_casket")
        .is_some_and(|id| snap.stock().held(id).unwrap_or(0) > 0)
}

fn is_mother_npc(npc: &NpcView) -> bool {
    npc.r#type.is_some_and(|t| MOTHER_IDS.contains(&t))
}

fn find_mother<'a>(snap: &'a SnapshotView<'_>) -> Option<&'a NpcView> {
    snap.npcs()?.value.iter().find(|n| is_mother_npc(n))
}

fn pick_spell(snap: &SnapshotView<'_>, form: usize) -> i32 {
    let magic = stat_effective(snap, 6);
    let deaths = held_count(snap, DEATH_RUNE);
    let air = held_count(snap, AIR_RUNE);
    match form {
        1351 if magic >= 41 && deaths >= 1 && air >= 3 => WIND_BLAST,
        1351 => WIND_STRIKE,
        1352 if magic >= 47 && deaths >= 1 && air >= 3 && held_count(snap, WATER_RUNE) >= 3 => {
            WATER_BLAST
        }
        1352 => WATER_STRIKE,
        1353 if magic >= 59 && deaths >= 1 && air >= 4 && held_count(snap, FIRE_RUNE) >= 5 => {
            FIRE_BLAST
        }
        1353 => FIRE_STRIKE,
        1354 if magic >= 53 && deaths >= 1 && air >= 3 && held_count(snap, EARTH_RUNE) >= 4 => {
            EARTH_BLAST
        }
        _ => EARTH_STRIKE,
    }
}

fn stat_effective(snap: &SnapshotView<'_>, index: i32) -> i32 {
    let Some(stats) = snap.stats() else {
        return 99;
    };
    stats
        .value
        .iter()
        .find(|r| r.index == index)
        .map_or(99, |r| r.effective)
}

fn stat_base(snap: &SnapshotView<'_>, index: i32) -> i32 {
    let Some(stats) = snap.stats() else {
        return 99;
    };
    stats
        .value
        .iter()
        .find(|r| r.index == index)
        .map_or(99, |r| r.base)
}

fn held_count(snap: &SnapshotView<'_>, item_id: i32) -> i32 {
    snap.stock().held(item_id).unwrap_or(0)
}

fn prayer_active(snap: &SnapshotView<'_>, selected: &SelectedGameData, button_com: i32) -> bool {
    let Some(row) = selected
        .prayers()
        .iter()
        .find(|p| p.button_com == button_com)
    else {
        return false;
    };
    let Some(varps) = snap.varps() else {
        return false;
    };
    varps
        .value
        .iter()
        .any(|r| r.index == row.varp && r.value != 0)
}

fn is_edible_item(row: &ItemView) -> bool {
    row.count > 0
        && row
            .actions
            .iter()
            .flatten()
            .any(|a| a.eq_ignore_ascii_case("Eat"))
}

fn find_edible<'a>(snap: &'a SnapshotView<'_>) -> Option<&'a ItemView> {
    snap.inventory()?.value.iter().find(|r| is_edible_item(r))
}

fn is_prayer_pot_item(row: &ItemView) -> bool {
    row.count > 0
        && row
            .def
            .name
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().contains("prayer potion"))
}

fn find_prayer_pot<'a>(snap: &'a SnapshotView<'_>) -> Option<&'a ItemView> {
    snap.inventory()?
        .value
        .iter()
        .find(|r| is_prayer_pot_item(r))
}

fn held_req(item: &ItemView, action: &str) -> InteractReq {
    InteractReq::Held {
        name: item.def.name.clone().unwrap_or_default(),
        action: action.to_owned(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    }
}
