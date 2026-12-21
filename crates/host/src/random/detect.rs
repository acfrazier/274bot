//! Snapshot-only random-event detection (guardian spec
//! `2026-09-01-random-event-guardian-design.md`, the Detect / Ours / Kinds
//! locks): which event the snapshot shows first, and whether it is ours.

use super::act::{binned, has_lost_tool, lost_gear, GearLoss, PlantActor, HAZARD_LOCS};
use super::{CooldownMap, IDS, LAMP_OBJ, PICK_NAME, STRANGE_BOX_OBJ};
use api::random::{DetectedRandom, FightEvent, RandomKind};
use api::snapshot::{ActorKind, ActorTargetView, GameSnapshot, NpcView, WorldTile};

/// Dialog act-set names, lowercase (`NpcView.name`).
const DIALOG_NAMES: &[&str] = &[
    "genie",
    "drunken dwarf",
    "mysterious old man",
    "sandwich lady",
    "frog",
];

/// Detect the first random event the snapshot shows, in rs2b0t
/// `detectRaw` order: maze/mime by map square, then scene NPCs/locs,
/// then inv-held box/lamp, then lost-gear / lost-tool. Returns `None`
/// when nothing applies. NPC kinds are owner-gated (except `pick`, which
/// the TUI may show as not ours). Stateless `detect` cannot prove gear
/// ownership, so unowned ground fishing gear fails closed. Box/lamp must
/// beat lost-gear so a trapped hold is not hidden by ground fishing gear.
pub fn detect(snap: &GameSnapshot, now_ms: u64, cooldown: &CooldownMap) -> Option<DetectedRandom> {
    detect_ignoring_plants(snap, now_ms, cooldown, &[], None)
}

pub fn detect_ignoring_plants(
    snap: &GameSnapshot,
    now_ms: u64,
    cooldown: &CooldownMap,
    ignored_plants: &[PlantActor],
    gear_loss: Option<&GearLoss>,
) -> Option<DetectedRandom> {
    if let Some(kind) = snap
        .tile()
        .and_then(|(x, z, level)| api::random::trapped_area(x, z, level))
    {
        let name = if kind == RandomKind::Maze {
            "maze"
        } else {
            "mime"
        };
        return Some(no_npc_event(kind, name));
    }
    if let Some(ev) = detect_scene(snap, now_ms, cooldown) {
        return Some(ev);
    }
    if let Some(ev) = held_event(snap) {
        return Some(ev);
    }
    if let Some(ev) = ground_event(snap, now_ms, gear_loss) {
        return Some(ev);
    }
    detect_adjacent_featureless_plant(snap, now_ms, cooldown, ignored_plants)
}

/// A map-square or inventory-held event: ours by position/possession.
pub fn no_npc_event(kind: RandomKind, name: &str) -> DetectedRandom {
    DetectedRandom {
        kind,
        name: name.to_string(),
        ours: true,
        npc_index: None,
    }
}

/// The inventory-held box / lamp candidates, in rs2b0t order.
fn held_event(snap: &GameSnapshot) -> Option<DetectedRandom> {
    if snap.inv().iter().any(|(id, _)| *id == STRANGE_BOX_OBJ) {
        return Some(no_npc_event(RandomKind::Box, "strange box"));
    }
    if snap.inv().iter().any(|(id, _)| *id == LAMP_OBJ) {
        return Some(no_npc_event(RandomKind::Lamp, "lamp"));
    }
    None
}

/// The lost-gear / lost-tool ground candidates, in rs2b0t order.
fn ground_event(
    snap: &GameSnapshot,
    now_ms: u64,
    gear_loss: Option<&GearLoss>,
) -> Option<DetectedRandom> {
    if let Some(gear) = lost_gear(snap, now_ms, gear_loss) {
        return Some(no_npc_event(RandomKind::LostGear, &gear));
    }
    if has_lost_tool(snap) {
        return Some(no_npc_event(RandomKind::LostTool, "lost tool"));
    }
    None
}

/// Match a runtime name to a lowercase event literal without allocating.
/// The event literals are ASCII; the Unicode path preserves lowercase
/// mappings that can produce ASCII, such as the Kelvin sign's `k`.
pub fn matches_lower_name(name: &str, lowercase: &str) -> bool {
    matches_any_lower_name(name, std::slice::from_ref(&lowercase))
}

pub fn matches_any_lower_name(name: &str, lowercase: &[&str]) -> bool {
    if name.is_ascii() {
        lowercase
            .iter()
            .any(|&expected| name.eq_ignore_ascii_case(expected))
    } else {
        lowercase.iter().any(|&expected| {
            if expected.is_ascii() {
                name.chars()
                    .flat_map(char::to_lowercase)
                    .eq(expected.chars())
            } else {
                name.to_lowercase() == expected
            }
        })
    }
}

/// Scene NPCs and locs, in rs2b0t `detectSceneEvents` order: dialog /
/// pick / evade over the NPC pass, then hazard locs. Cooled NPC slots
/// (the 45 s wrong-talk bin) are skipped.
pub fn detect_scene(
    snap: &GameSnapshot,
    now_ms: u64,
    cooldown: &CooldownMap,
) -> Option<DetectedRandom> {
    let self_slot = snap.self_slot();
    let display_name = snap
        .local_player()
        .and_then(|lp| lp.player.actor.name.clone());
    for npc in snap.npcs() {
        if cooldown
            .get(&npc.index)
            .is_some_and(|until| now_ms < *until)
        {
            continue;
        }
        let Some(raw) = npc.name.as_deref() else {
            continue;
        };
        if let Some(ev) = npc_event(snap, npc, raw, self_slot, display_name.as_deref()) {
            return Some(ev);
        }
    }
    detect_scene_loc_hazard(snap)
}

fn detect_scene_loc_hazard(snap: &GameSnapshot) -> Option<DetectedRandom> {
    use std::cell::RefCell;
    use std::sync::{Arc, Weak};

    type LocHazardCacheEntry = (Weak<Vec<api::snapshot::LocView>>, Option<&'static str>);

    thread_local! {
        static LAST_LOC_HAZARD: RefCell<Option<LocHazardCacheEntry>> = const { RefCell::new(None) };
    }

    let rows = &snap.loc.rows;
    let cached = LAST_LOC_HAZARD.with(|cell| {
        let borrow = cell.borrow();
        let (weak, hazard) = borrow.as_ref()?;
        let stored = weak.upgrade()?;
        Arc::ptr_eq(&stored, rows).then_some(*hazard)
    });
    let hazard = match cached {
        Some(hit) => hit,
        None => {
            let found = scan_loc_hazard_name(rows);
            LAST_LOC_HAZARD.with(|cell| {
                *cell.borrow_mut() = Some((Arc::downgrade(rows), found));
            });
            found
        }
    };
    hazard.map(|name| no_npc_event(RandomKind::Hazard, name))
}

fn scan_loc_hazard_name(locs: &[api::snapshot::LocView]) -> Option<&'static str> {
    for loc in locs {
        let Some(raw) = loc.name.as_deref() else {
            continue;
        };
        for &(source, display) in &HAZARD_LOCS {
            if matches_lower_name(raw, source) {
                return Some(display.unwrap_or(source));
            }
        }
    }
    None
}

/// One NPC pass candidate: evade, then dialog, then pick, in that order.
fn npc_event(
    snap: &GameSnapshot,
    npc: &NpcView,
    raw: &str,
    self_slot: i32,
    display_name: Option<&str>,
) -> Option<DetectedRandom> {
    let ours = is_ours(npc, self_slot, display_name);
    if snap.ingame()
        && snap.local_player().is_some()
        && is_evade_npc(npc)
        && event_npc_targets_player(npc, self_slot)
    {
        return Some(DetectedRandom {
            kind: RandomKind::Evade,
            name: raw.to_lowercase(),
            ours: true,
            npc_index: Some(npc.index),
        });
    }
    if ours
        && matches_any_lower_name(raw, DIALOG_NAMES)
        && !event_npc_targets_another_player(npc, self_slot)
    {
        return Some(DetectedRandom {
            kind: RandomKind::Dialog,
            name: raw.to_lowercase(),
            ours: true,
            npc_index: Some(npc.index),
        });
    }
    if matches_lower_name(raw, PICK_NAME) && owned_pickable_plant(npc, self_slot, display_name) {
        return Some(DetectedRandom {
            kind: RandomKind::Pick,
            name: raw.to_lowercase(),
            ours: true,
            npc_index: Some(npc.index),
        });
    }
    None
}

/// The angry plant and swarm require evasion but are not fightable.
pub fn is_evade_type(type_id: Option<usize>) -> bool {
    type_id.is_some_and(|id| {
        id == IDS.angry_plant_npc || id == IDS.swarm_npc || FightEvent::of_npc_type(id).is_some()
    })
}

pub fn is_evade_npc(npc: &NpcView) -> bool {
    is_evade_type(npc.r#type)
        && (npc.r#type != Some(IDS.angry_plant_npc) || plant_offers_attack(npc))
}

/// Whether a talking random explicitly follows a different known player.
/// An absent target or unknown local slot cannot prove that it is foreign,
/// matching frozen `eventNpcTargetsAnotherPlayer` (`RandomEvents.ts:39-44`).
pub fn event_npc_targets_another_player(npc: &NpcView, self_slot: i32) -> bool {
    self_slot >= 0
        && npc.target.is_some_and(|target| {
            target.kind == ActorKind::Player && target.index != self_slot as usize
        })
}

pub fn event_npc_targets_player(npc: &NpcView, self_slot: i32) -> bool {
    self_slot >= 0
        && npc.target
            == Some(ActorTargetView {
                kind: ActorKind::Player,
                index: self_slot as usize,
            })
}

/// The spec's hard owner: the NPC faces the local player, or its
/// overhead text contains the local display name. No distance grab.
pub fn is_ours(npc: &NpcView, self_slot: i32, display_name: Option<&str>) -> bool {
    if npc.target
        == Some(ActorTargetView {
            kind: ActorKind::Player,
            index: self_slot.max(0) as usize,
        })
    {
        return true;
    }
    match (display_name, npc.overhead_text.as_deref()) {
        (Some(name), Some(text)) => text.contains(name),
        _ => false,
    }
}

/// Whether this actor is a *currently* ours, pickable strange plant: the
/// name, the ownership evidence and the offered op are all re-read at the
/// call site, so a reused actor slot, a lost ownership tell or the
/// aggressive type (`antimacro.npc` `macro_triffidseed_angry` offers only
/// `Attack`) stops the pick instead of chasing another player's plant.
/// Aggression, proximity, the name alone and a cached slot index are all
/// insufficient on their own.
pub fn owned_pickable_plant(npc: &NpcView, self_slot: i32, display_name: Option<&str>) -> bool {
    npc.name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(PICK_NAME))
        && is_ours(npc, self_slot, display_name)
        && plant_offers_pick(npc)
}

/// Whether the actor's cached ops offer the plant's `Pick` (the pick arm
/// of rs2b0t `plantStrategy`). The growing seed offers `Pick`/`Take`; the
/// aggressive type offers `Attack` only.
pub fn plant_offers_pick(npc: &NpcView) -> bool {
    npc.actions
        .iter()
        .any(|action| action_offers(action, &["pick", "take"]))
}

pub fn plant_offers_attack(npc: &NpcView) -> bool {
    npc.actions
        .iter()
        .any(|action| action_offers(action, &["attack"]))
        && !plant_offers_pick(npc)
}

/// Whether one cached op label is one of `names` (case and surrounding
/// space ignored).
fn action_offers(action: &Option<String>, names: &[&str]) -> bool {
    let Some(label) = action.as_deref().map(str::trim) else {
        return false;
    };
    names.iter().any(|name| label.eq_ignore_ascii_case(name))
}

/// Last-priority ownership probe candidate. A server-authenticated probe is
/// safe only for a passive, featureless plant already within interaction
/// range; all established random candidates (especially held box/lamp) win.
pub fn detect_adjacent_featureless_plant(
    snap: &GameSnapshot,
    now_ms: u64,
    cooldown: &CooldownMap,
    ignored_plants: &[PlantActor],
) -> Option<DetectedRandom> {
    let (px, pz, level) = snap.tile()?;
    let player = WorldTile {
        x: px,
        z: pz,
        level,
    };
    snap.npcs()
        .iter()
        .find(|npc| adjacent_plant_candidate(npc, player, now_ms, cooldown, ignored_plants))
        .map(|npc| DetectedRandom {
            kind: RandomKind::Pick,
            name: PICK_NAME.to_string(),
            ours: false,
            npc_index: Some(npc.index),
        })
}

/// The adjacency probe's per-NPC test: not cooled, featureless and
/// pickable, not already ignored, and within interaction range.
fn adjacent_plant_candidate(
    npc: &NpcView,
    player: WorldTile,
    now_ms: u64,
    cooldown: &CooldownMap,
    ignored_plants: &[PlantActor],
) -> bool {
    !binned(npc.index, now_ms, cooldown)
        && featureless_pickable_plant(npc)
        && PlantActor::from_npc(npc).is_some_and(|actor| !ignored_plants.contains(&actor))
        && api::query::chebyshev_to(player, npc.network) <= 1
}

pub fn featureless_pickable_plant(npc: &NpcView) -> bool {
    PlantActor::from_npc(npc).is_some()
        && npc.target.is_none()
        && npc.overhead_text.as_deref().is_none()
}
