//! The Enter observation: the posted scene rows the machine reads, and the
//! predicates over them (area, coins, the gate picks, the fee readiness).

use super::projection::EnterProj;
use super::runtime::EnterRuntime;
use super::{fee_paid_for, KBD_LOCS};
use crate::hunt::scene::{self, Scene};
use crate::hunt::wire::contains_ignore;

pub(super) fn observation() -> super::EnterObservation {
    scene::with_scene(super::EnterObservation::from_scene)
}

impl super::EnterObservation {
    /// Fields read from the isolate scene over the `empty` defaults. A
    /// logout clears `here` (a tile posted with the logout still counts);
    /// every other page keeps its last posted value. The rows are
    /// converted once, straight from the borrowed lens.
    pub(super) fn from_scene(scene: &dyn Scene) -> Self {
        let empty = Self::empty();
        let latest = scene.latest();
        let session = scene.since_login();
        let chat_lines = collect_chat_lines(latest);
        let npcs = collect_npcs(latest);
        let locs = collect_locs(latest);
        let inv = collect_inv(latest);
        Self {
            here: session.here(),
            ingame: latest.ingame().unwrap_or(empty.ingame),
            hold: latest.hold().unwrap_or(empty.hold),
            ours: latest.ours().unwrap_or(empty.ours),
            chat_continue: latest.chat_continue().unwrap_or(empty.chat_continue),
            chat_open: latest.chat_open().unwrap_or(empty.chat_open),
            chat_lines,
            chat_options: latest.chat_options(),
            main_modal_id: latest.main_modal_id().unwrap_or(empty.main_modal_id),
            npcs,
            locs,
            inv,
            tick: scene.tick().unwrap_or(empty.tick),
        }
    }

    fn empty() -> Self {
        Self {
            here: None,
            ingame: true,
            hold: false,
            ours: false,
            chat_continue: false,
            chat_open: false,
            chat_lines: Vec::new(),
            chat_options: Vec::new(),
            main_modal_id: -1,
            npcs: Vec::new(),
            locs: Vec::new(),
            inv: Vec::new(),
            tick: 1,
        }
    }
}

fn collect_chat_lines(latest: &dyn scene::Pages) -> Vec<super::EnterChatLine> {
    let mut chat_lines = Vec::new();
    latest.for_each_chat_line(&mut |line| {
        chat_lines.push(super::EnterChatLine {
            seq: line.seq,
            text: line.text.to_string(),
        });
        std::ops::ControlFlow::Continue(())
    });
    chat_lines
}

fn collect_npcs(latest: &dyn scene::Pages) -> Vec<super::EnterNpc> {
    let mut npcs = Vec::new();
    latest.for_each_npc(&mut |n| {
        npcs.push(npc_row(n));
        std::ops::ControlFlow::Continue(())
    });
    npcs
}

fn npc_row(n: scene::NpcRef<'_>) -> super::EnterNpc {
    super::EnterNpc {
        index: n.index,
        name: n.name.to_string(),
        actions: n.actions.iter().map(|action| action.to_string()).collect(),
        distance: n.distance,
        network: n.network_tile(),
    }
}

fn collect_locs(latest: &dyn scene::Pages) -> Vec<super::EnterLoc> {
    let mut locs = Vec::new();
    latest.for_each_loc(&mut |loc| {
        locs.push(super::EnterLoc {
            id: loc.id,
            x: loc.x,
            z: loc.z,
            level: loc.level,
            distance: loc.distance,
        });
        std::ops::ControlFlow::Continue(())
    });
    locs
}

fn collect_inv(latest: &dyn scene::Pages) -> Vec<super::EnterInv> {
    let mut inv = Vec::new();
    latest.for_each_inv(&mut |row| {
        inv.push(super::EnterInv {
            id: row.id,
            count: row.count,
            slot: row.slot_or_unset(),
            name: row.name_or_empty().to_string(),
        });
        std::ops::ControlFlow::Continue(())
    });
    inv
}

pub(super) fn in_area(proj: &EnterProj, obs: &super::EnterObservation) -> bool {
    obs.here.is_some_and(|here| proj.area.contains(here, 1))
}

pub(super) fn coin_count(obs: &super::EnterObservation) -> i32 {
    obs.inv
        .iter()
        .filter(|row| row.name == "Coins")
        .map(|row| row.count)
        .sum()
}

pub(super) fn has_item(obs: &super::EnterObservation, id: i32) -> bool {
    obs.inv.iter().any(|row| row.id == id && row.count > 0)
}

pub(super) fn key_missing(proj: &EnterProj, obs: &super::EnterObservation) -> bool {
    proj.key_item
        .as_ref()
        .is_some_and(|(id, _)| !has_item(obs, *id))
}

pub(super) fn is_kbd(proj: &EnterProj) -> bool {
    proj.key == "kbd-lair" || proj.loc_ids.iter().any(|id| KBD_LOCS.contains(id))
}

pub(super) fn signal(obs: &super::EnterObservation) -> bool {
    obs.hold || obs.ours
}

pub(super) fn nearest_npc<'a>(
    obs: &'a super::EnterObservation,
    name: &str,
    action: &str,
) -> Option<&'a super::EnterNpc> {
    let here = obs.here?;
    obs.npcs
        .iter()
        .filter(|n| npc_matches(n, name, action))
        .filter_map(|n| npc_distance(n, here))
        .min_by_key(|(_, distance)| *distance)
        .map(|(npc, _)| npc)
}

fn npc_matches(npc: &super::EnterNpc, name: &str, action: &str) -> bool {
    npc.name.eq_ignore_ascii_case(name)
        && npc.actions.iter().any(|a| a.eq_ignore_ascii_case(action))
}

fn npc_distance(
    npc: &super::EnterNpc,
    here: crate::hunt::fight::Tile,
) -> Option<(&super::EnterNpc, i32)> {
    npc.network
        .map(|target| (npc, scene::network_distance(here, target)))
}

pub(super) fn loc_by_id(
    obs: &super::EnterObservation,
    id: i32,
    within: i32,
) -> Option<&super::EnterLoc> {
    obs.locs
        .iter()
        .filter(|loc| loc.id == id && loc.distance <= within)
        .min_by_key(|loc| loc.distance)
}

pub(super) fn held_key(obs: &super::EnterObservation, id: i32) -> Option<&super::EnterInv> {
    obs.inv.iter().find(|row| row.id == id && row.count > 0)
}

pub(super) fn fragment_index(options: &[String], fragment: &str) -> Option<usize> {
    options.iter().position(|opt| opt.contains(fragment))
}

/// The frozen `feePrepaid(site)` read: this site's fee was paid on an
/// attempt the entrance did not follow.
pub(super) fn prepaid(_rt: &EnterRuntime, proj: &EnterProj) -> bool {
    fee_paid_for(&proj.key)
}

pub(super) fn need_coins(
    rt: &EnterRuntime,
    proj: &EnterProj,
    obs: &super::EnterObservation,
) -> bool {
    proj.fee
        .as_ref()
        .is_some_and(|fee| !prepaid(rt, proj) && coin_count(obs) < fee.coins)
}

pub(super) fn paid_now(rt: &EnterRuntime, proj: &EnterProj, obs: &super::EnterObservation) -> bool {
    let Some(fee) = proj.fee.as_ref() else {
        return false;
    };
    let line = obs.chat_lines.iter().any(|line| {
        line.seq > rt.chat_mark
            && (contains_ignore(&line.text, &fee.paid_line)
                || contains_ignore(&line.text, &fee.prepaid_line))
    });
    line || coin_count(obs) < rt.coin_mark
}

/// The validate read: the run is ready when the cell is not parked, the
/// shield is up, the party is outside the lair, the hp fraction holds, the
/// fee is coverable and the key is held.
pub(super) fn validate_inner(
    rt: &EnterRuntime,
    proj: &EnterProj,
    obs: &super::EnterObservation,
) -> bool {
    if proj.parked || !proj.shield_ready || in_area(proj, obs) || proj.hp_fraction < proj.panic_hp {
        return false;
    }
    if need_coins(rt, proj, obs) || key_missing(proj, obs) {
        return false;
    }
    true
}
