//! The Cell observation: the posted scene rows the machine reads, and the
//! predicates over them (lair, cell, key holding, the Velrak and door
//! picks).

use super::super::fight::{in_area_body, SiteBox, Tile};
use super::super::geometry::live_dist;
use super::super::scene::{self, Scene};
use super::{
    CellInv, CellLoc, CellNpc, CellObservation, CellProj, DUSTY_KEY_ID, JAIL_KEY_ID, VELRAK_NAME,
};
use std::ops::ControlFlow;
use std::rc::Rc;

const DOOR_LOC_ID: i32 = 2631;
const DOOR_WITHIN: i32 = 5;
const KBD_LOCS: [i32; 4] = [1765, 1766, 1816, 1817];
const CELL: SiteBox = SiteBox {
    min_x: 2928,
    max_x: 2934,
    min_z: 9683,
    max_z: 9689,
    level: 0,
};

pub(super) fn observation() -> CellObservation {
    scene::with_scene(CellObservation::from_scene)
}

impl CellObservation {
    /// Fields read from the isolate scene over the `empty` defaults. A
    /// logout clears `here` (a tile posted with the logout still counts);
    /// every other page keeps its last posted value. The rows are
    /// converted once, straight from the borrowed lens.
    pub(super) fn from_scene(scene: &dyn Scene) -> Self {
        let empty = Self::empty();
        let latest = scene.latest();
        let session = scene.since_login();
        let inv = collect_inv(latest);
        let locs = collect_locs(latest);
        let npcs = collect_npcs(latest);
        Self {
            here: session.here(),
            ingame: latest.ingame().unwrap_or(empty.ingame),
            hold: latest.hold().unwrap_or(empty.hold),
            ours: latest.ours().unwrap_or(empty.ours),
            inv,
            locs,
            npcs,
            chat_modal_id: latest.chat_modal_id().unwrap_or(empty.chat_modal_id),
            chat_continue: latest.chat_continue().unwrap_or(empty.chat_continue),
            chat_options: latest.chat_options(),
        }
    }

    fn empty() -> Self {
        Self {
            here: None,
            ingame: true,
            hold: false,
            ours: false,
            inv: Vec::new(),
            locs: Vec::new(),
            npcs: Vec::new(),
            chat_modal_id: -1,
            chat_continue: false,
            chat_options: Vec::new(),
        }
    }
}

fn collect_inv(latest: &dyn scene::Pages) -> Vec<CellInv> {
    let mut inv = Vec::new();
    latest.for_each_inv(&mut |row| {
        let slot = row.slot_or_unset();
        inv.push(CellInv {
            id: row.id,
            count: row.count,
            name: row.name_or_empty().to_string(),
            slot,
            has_slot: row.slot.is_some() && slot >= 0,
        });
        ControlFlow::Continue(())
    });
    inv
}

fn collect_locs(latest: &dyn scene::Pages) -> Vec<CellLoc> {
    let mut locs = Vec::new();
    latest.for_each_loc(&mut |loc| {
        locs.push(CellLoc {
            id: loc.id,
            tile: loc.tile(),
        });
        ControlFlow::Continue(())
    });
    locs
}

fn collect_npcs(latest: &dyn scene::Pages) -> Vec<CellNpc> {
    let mut npcs = Vec::new();
    latest.for_each_npc(&mut |npc| {
        npcs.push(CellNpc {
            index: npc.index,
            name: npc.name.to_string(),
            actions: action_list(npc.actions),
            tile: npc.tile(),
            network: npc.network_tile(),
        });
        ControlFlow::Continue(())
    });
    npcs
}

fn action_list(actions: &[Rc<str>]) -> Vec<String> {
    actions.iter().map(|action| action.to_string()).collect()
}

pub(super) fn in_lair(proj: &CellProj, obs: &CellObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    proj.area.contains(here, 1)
}

pub(super) fn in_cell(obs: &CellObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    in_area_body(here, 1, &[CELL])
}

pub(super) fn holds(obs: &CellObservation, id: i32) -> bool {
    obs.inv.iter().any(|row| row.id == id && row.count > 0)
}

pub(super) fn complete(obs: &CellObservation) -> bool {
    holds(obs, DUSTY_KEY_ID) && obs.here.is_some_and(|here| !in_area_body(here, 1, &[CELL]))
}

pub(super) fn is_kbd(proj: &CellProj, obs: &CellObservation) -> bool {
    proj.key == "kbd-lair"
        || proj.route_present
        || proj.loc_ids.iter().any(|id| KBD_LOCS.contains(id))
        || obs.locs.iter().any(|loc| KBD_LOCS.contains(&loc.id))
}

pub(super) fn talk_action(actions: &[String]) -> Option<&str> {
    actions
        .iter()
        .find(|action| action.to_ascii_lowercase().starts_with("talk"))
        .map(String::as_str)
}

pub(super) fn nearest_door(obs: &CellObservation) -> Option<CellLoc> {
    let here = obs.here?;
    obs.locs
        .iter()
        .filter(|loc| loc.id == DOOR_LOC_ID && live_dist(here, loc.tile) <= DOOR_WITHIN)
        .min_by_key(|loc| live_dist(here, loc.tile))
        .cloned()
}

pub(super) fn nearest_velrak(obs: &CellObservation) -> Option<CellNpc> {
    let here = obs.here?;
    obs.npcs
        .iter()
        .filter(|npc| {
            npc.name.eq_ignore_ascii_case(VELRAK_NAME) && talk_action(&npc.actions).is_some()
        })
        .filter_map(|npc| velrak_distance(npc, here))
        .min_by_key(|(_, distance)| *distance)
        .map(|(npc, _)| npc.clone())
}

fn velrak_distance(npc: &CellNpc, here: Tile) -> Option<(&CellNpc, i32)> {
    npc.network
        .map(|network| (npc, scene::network_distance(here, network)))
}

pub(super) fn usable_jail_key(obs: &CellObservation) -> Option<CellInv> {
    obs.inv
        .iter()
        .find(|row| {
            row.id == JAIL_KEY_ID
                && row.count > 0
                && row.has_slot
                && row.slot >= 0
                && !row.name.is_empty()
        })
        .cloned()
}

pub(super) fn dialog_ready(obs: &CellObservation) -> bool {
    obs.chat_modal_id != -1 || obs.chat_continue
}

pub(super) fn dialog_closed(obs: &CellObservation) -> bool {
    obs.chat_modal_id == -1 && !obs.chat_continue && obs.chat_options.is_empty()
}
