//! Per-game-tick frame construction: the facts the oracle judges.

use api::obj_names::ObjNames;
use api::random::FightOutcome;
use api::snapshot::{ActorKind, GameSnapshot, NpcView, StatView};

use super::{cheb, event_npc_name, Oracle, RandomEventCell};

/// One NPC the oracle cares about (only NPCs named like the event).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameNpc {
    pub index: usize,
    pub type_id: Option<usize>,
    pub tile: (i32, i32),
    pub targets_local: bool,
    /// The health bar, `(health, total)`: it shows the damage dealt to the
    /// actor, which only the actor's own row can tell.
    pub health: (i32, i32),
}

/// The per-game-tick facts the oracle judges. Built from the live snapshot by
/// [`Frame::from_snapshot`]; unit tests build them directly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Frame {
    pub tick: u32,
    pub ready: bool,
    pub tile: Option<(i32, i32, i32)>,
    pub hold: bool,
    pub fight_outcome: Option<FightOutcome>,
    pub no_progress_ticks: Option<u16>,
    pub hp: Option<i32>,
    pub skill_xp: Option<i32>,
    pub strength_xp: Option<i32>,
    /// Newest first, `(sequence, text)`.
    pub chat: Vec<(i32, String)>,
    pub npcs: Vec<FrameNpc>,
    /// Inventory plus equipment, `(id, count)`, summed per id.
    pub held: Vec<(i32, i32)>,
    pub fruit: bool,
    /// A chat continue page or a main/chat modal is open.
    pub modal: bool,
    /// Any NPC targeting the local player, `(name, Chebyshev distance)`, for
    /// HP-drop trace rows.
    pub targeting_npcs: Vec<(String, i32)>,
    /// The NPC the local player itself targets (auto-retaliate), if any.
    pub local_target: Option<String>,
}

impl Frame {
    pub(crate) fn from_snapshot(
        snap: &GameSnapshot,
        cell: &RandomEventCell,
        hold: bool,
        names: Option<&ObjNames>,
        fight_outcome: Option<FightOutcome>,
        no_progress_ticks: Option<u16>,
    ) -> Self {
        let self_slot = snap.self_slot();
        let npcs = event_npcs(snap, event_npc_name(cell.oracle), self_slot);
        let held = held_items(snap);
        let fruit = matches!(cell.oracle, Oracle::Pick)
            && crate::proof::Proof::Item {
                name: "Strange fruit",
                count: 1,
            }
            .check(snap, names);
        let modals = snap.modals();
        let here = snap.tile();
        let targeting_npcs = targeting_npc_rows(snap, self_slot, here);
        let local_target = local_target_name(snap);
        Self {
            targeting_npcs,
            local_target,
            modal: snap.chat_continue_component_id() != -1
                || modals.main != -1
                || modals.chat != -1,
            tick: snap.tick(),
            ready: snap.ingame() && snap.scene_state() == 2,
            tile: snap.tile(),
            fight_outcome,
            no_progress_ticks,
            hold,
            hp: stat_view(snap, super::HITPOINTS_STAT).map(|s| s.effective),
            skill_xp: stat_view(snap, cell.skill).map(|s| s.xp),
            strength_xp: stat_view(snap, super::STRENGTH_STAT).map(|s| s.xp),
            chat: snap
                .chat_lines()
                .iter()
                .map(|line| (line.sequence, line.text.clone()))
                .collect(),
            npcs,
            held,
            fruit,
        }
    }

    pub(crate) fn count(&self, id: i32) -> i32 {
        self.held
            .iter()
            .filter(|(held, _)| *held == id)
            .map(|(_, count)| *count)
            .sum()
    }

    pub(crate) fn holds_any(&self, ids: &[i32]) -> bool {
        ids.iter().any(|id| self.count(*id) > 0)
    }

    /// Chat lines newer than `seq`, newest first.
    pub(crate) fn chat_after(&self, seq: i32) -> impl Iterator<Item = &(i32, String)> {
        self.chat.iter().take_while(move |(line, _)| *line > seq)
    }

    pub(crate) fn head(&self) -> i32 {
        self.chat.first().map(|(seq, _)| *seq).unwrap_or(0)
    }
}

/// The snapshot's stat row for `id`, if present.
fn stat_view(snap: &GameSnapshot, id: i32) -> Option<&StatView> {
    snap.stats().iter().find(|s| s.index == id)
}

/// One event NPC row: identity, tile, health bar and the target latch.
fn event_npc_row(npc: &NpcView, self_slot: i32) -> FrameNpc {
    FrameNpc {
        index: npc.index,
        type_id: npc.r#type,
        tile: (npc.tile.x, npc.tile.z),
        health: (npc.health, npc.total_health),
        targets_local: targets_local_player(npc, self_slot),
    }
}

/// Whether `npc` currently targets the local player at `self_slot`.
fn targets_local_player(npc: &NpcView, self_slot: i32) -> bool {
    self_slot >= 0
        && npc.target.is_some_and(|target| {
            target.kind == ActorKind::Player && target.index == self_slot as usize
        })
}

/// The event NPCs named like the event, empty when the oracle tracks none.
fn event_npcs(snap: &GameSnapshot, want: Option<&'static str>, self_slot: i32) -> Vec<FrameNpc> {
    let Some(want) = want else {
        return Vec::new();
    };
    snap.npcs()
        .iter()
        .filter(|npc| name_is_event(npc, want))
        .map(|npc| event_npc_row(npc, self_slot))
        .collect()
}

/// Whether `npc`'s name matches the event name, case-insensitively.
fn name_is_event(npc: &NpcView, want: &str) -> bool {
    npc.name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(want))
}

/// Inventory plus equipment, `(id, count)`, summed per id.
fn held_items(snap: &GameSnapshot) -> Vec<(i32, i32)> {
    let mut held: Vec<(i32, i32)> = Vec::new();
    for item in snap.inventory().iter().chain(snap.equipment().iter()) {
        match held.iter_mut().find(|(id, _)| *id == item.def.id) {
            Some((_, count)) => *count += item.count,
            None => held.push((item.def.id, item.count)),
        }
    }
    held
}

/// Every NPC targeting the local player, `(name, Chebyshev distance)`, for
/// HP-drop trace rows.
fn targeting_npc_rows(
    snap: &GameSnapshot,
    self_slot: i32,
    here: Option<(i32, i32, i32)>,
) -> Vec<(String, i32)> {
    snap.npcs()
        .iter()
        .filter(|npc| targets_local_player(npc, self_slot))
        .map(|npc| {
            (
                npc.name.clone().unwrap_or_default(),
                distance_from(here, npc),
            )
        })
        .collect()
}

/// Chebyshev distance from `here` to `npc`'s tile, or -1 when the tile is
/// unknown.
fn distance_from(here: Option<(i32, i32, i32)>, npc: &NpcView) -> i32 {
    here.map_or(-1, |(x, z, _)| cheb((x, z), (npc.tile.x, npc.tile.z)))
}

/// The NPC the local player itself targets (auto-retaliate), if any.
fn local_target_name(snap: &GameSnapshot) -> Option<String> {
    snap.local_player()
        .and_then(|local| local.player.actor.target)
        .filter(|target| target.kind == ActorKind::Npc)
        .and_then(|target| npc_name_by_index(snap, target.index))
}

/// The name of the NPC at `index`, if the snapshot carries that NPC.
fn npc_name_by_index(snap: &GameSnapshot, index: usize) -> Option<String> {
    snap.npcs()
        .iter()
        .find(|npc| npc.index == index)
        .map(|npc| npc.name.clone().unwrap_or_default())
}
