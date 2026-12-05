//! Stop forced Ent chopping without claiming a nearby Ent known to belong to
//! another player. `macro_event_ent.rs2:18` adds the NPC for 60 ticks and
//! `:20` calls `p_opnpc(1)`. `PlayerOps.ts:404-415` stores that interaction;
//! `PathingEntity.ts:514-531` exposes it as `face_entity`, which the snapshot
//! decodes at `decode.rs:1397-1410`. Until that FACE_ENTITY update reaches the
//! client, ownership is not observable: the five-tile fallback is a bounded
//! guess, not proof. Cap every hold at the content's 60 ticks and never
//! reacquire an exhausted visible slot.
//!
//! An ordinary host walk cancels the interaction:
//! `MoveClickHandler.ts:26-32` → `Player.ts:969-972` → `clearInteraction`.
//! Holding the script prevents it from selecting the Ent again; slot removal
//! or type change releases it to select the restored tree.

use api::ent::is_ent_npc_id;
use api::game_data::SelectedGameData;
use api::interact::{walk, Driver};
use api::query::npc_by_index;
use api::snapshot::{ActorKind, GameSnapshot};

/// Size-3 footprint approach (`antimacro.npc:1285,1325`) plus the two engine
/// running steps in `PathingEntity.ts:144-148`; a fallback range, not ownership.
const ENT_OWNERSHIP_RADIUS: i32 = 5;
/// Content `macro_event_ent.rs2:18` gives each Ent exactly 60 ticks.
const MAX_ENT_HOLD_TICKS: u8 = 60;

/// One latched Ent: the client NPC slot, its cache type id, and its current
/// world tile. No allocation; the display name is deliberately not stored
/// (it is a tree name, not an identity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntSight {
    index: usize,
    npc_type: usize,
    tile: (i32, i32),
}

/// What a held Ent pass decided: drop the latch and detect afresh, stop
/// for this pass with the expired slot retired, or keep / release the
/// latch with the updated hold.
enum HeldOutcome {
    Drop,
    Expired,
    Keep(EntLatch),
    Release(EntLatch),
}

#[derive(Clone, Copy)]
/// The two pass flags the Ent hold reads: whether random events are
/// enabled this tick, and whether the snapshot is a fresh observation.
struct HoldPhase {
    enabled: bool,
    fresh: bool,
}

/// The bundled inputs of one Ent guard pass: the latch to advance, the
/// snapshot and content data to read, and the two pass flags.
pub(super) struct EntPass<'a> {
    pub(super) latch: &'a mut Option<EntLatch>,
    pub(super) snap: &'a GameSnapshot,
    pub(super) game_data: Option<&'a SelectedGameData>,
    pub(super) enabled: bool,
    pub(super) fresh: bool,
}

/// The live Ent guard: the latched slot, the fresh ticks it has held and
/// whether its stop step went out. It is host work, so it lives in the
/// Guardian's active event; only the expired-slot exclusion ([`EntGuard`])
/// outlives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntLatch {
    sight: EntSight,
    ticks: u8,
    stop_sent: bool,
}

/// The Ent guard's history: an expired slot stays excluded until the client
/// observes its reversion or removal; otherwise the proximity fallback could
/// immediately relatch it. It sends nothing and holds nothing.
pub(super) struct EntGuard {
    expired: Option<(usize, usize)>,
}

impl EntGuard {
    /// No expired slot.
    pub(super) fn new() -> Self {
        Self { expired: None }
    }

    /// Retain the exact slot of `latch` until reversion or the 60-tick
    /// content bound; only fresh ticks send or retry. Returns whether the
    /// guard holds the slot this pass.
    pub(super) fn tick<D: Driver>(&mut self, pass: EntPass<'_>, driver: &mut D) -> bool {
        let EntPass {
            latch,
            snap,
            game_data,
            enabled,
            fresh,
        } = pass;
        if self.expired_visible(snap, game_data) {
            *latch = None;
            return false;
        }
        let phase = HoldPhase { enabled, fresh };
        if let Some(held) = latch.take() {
            match self.advance_held(held, driver, snap, game_data, phase) {
                HeldOutcome::Keep(held) => {
                    *latch = Some(held);
                    return true;
                }
                HeldOutcome::Release(held) => {
                    *latch = Some(held);
                    return false;
                }
                HeldOutcome::Expired => return false,
                HeldOutcome::Drop => {}
            }
        }
        self.acquire(latch, driver, snap, game_data, phase)
    }

    /// Retire the expired slot once the client shows its reversion or
    /// removal; returns whether the slot is still visibly an Ent (the
    /// latch must then drop).
    fn expired_visible(
        &mut self,
        snap: &GameSnapshot,
        game_data: Option<&SelectedGameData>,
    ) -> bool {
        let Some((index, npc_type)) = self.expired else {
            return false;
        };
        let still_visible = npc_by_index(snap.npcs(), index)
            .is_some_and(|npc| npc.r#type == Some(npc_type) && is_ent_slot(npc.r#type, game_data));
        if !still_visible {
            self.expired = None;
        }
        still_visible
    }

    /// Continue holding a latched Ent that is still the same visible
    /// slot: `Keep` retains the hold, `Release` drops it after the
    /// disabled pass, `Expired` retires the slot for the 60-tick bound,
    /// and `Drop` hands the pass to fresh detection.
    fn advance_held<D: Driver>(
        &mut self,
        mut held: EntLatch,
        driver: &mut D,
        snap: &GameSnapshot,
        game_data: Option<&SelectedGameData>,
        phase: HoldPhase,
    ) -> HeldOutcome {
        let Some(npc) = npc_by_index(snap.npcs(), held.sight.index) else {
            return HeldOutcome::Drop;
        };
        if npc.r#type != Some(held.sight.npc_type)
            || !is_ent_slot(npc.r#type, game_data)
            || target_conflict(snap, held.sight.index)
        {
            return HeldOutcome::Drop;
        }
        if phase.fresh && held.ticks >= MAX_ENT_HOLD_TICKS {
            self.expired = Some((held.sight.index, held.sight.npc_type));
            return HeldOutcome::Expired;
        }
        if phase.fresh {
            held.ticks = held.ticks.saturating_add(1);
        }
        held.sight.tile = (npc.network.x, npc.network.z);
        if !phase.enabled {
            held.stop_sent = false;
            return HeldOutcome::Release(held);
        }
        if !held.stop_sent && phase.fresh && stop_step(driver, snap, held.sight.tile) {
            held.stop_sent = true;
        }
        HeldOutcome::Keep(held)
    }

    /// Latch a freshly detected Ent, or return false when the pass may
    /// not send anything.
    fn acquire<D: Driver>(
        &mut self,
        latch: &mut Option<EntLatch>,
        driver: &mut D,
        snap: &GameSnapshot,
        game_data: Option<&SelectedGameData>,
        phase: HoldPhase,
    ) -> bool {
        if !phase.enabled {
            return false;
        }
        let Some(seen) = detect_ent(snap, game_data) else {
            return false;
        };
        let stop_sent = phase.fresh && stop_step(driver, snap, seen.tile);
        *latch = Some(EntLatch {
            sight: seen,
            ticks: u8::from(phase.fresh),
            stop_sent,
        });
        true
    }
}

/// Whether a cache NPC type id is an Ent, plus the selected-content
/// `macro_ent_*` config when game data is available (fail closed on an
/// unbound id). Name never consulted.
fn is_ent_slot(type_id: Option<usize>, game_data: Option<&SelectedGameData>) -> bool {
    let Some(id_i32) = type_id.and_then(|id| i32::try_from(id).ok()) else {
        return false;
    };
    if !is_ent_npc_id(id_i32) {
        return false;
    }
    match game_data {
        Some(data) => data
            .npc_name(id_i32)
            .is_some_and(|row| row.config.starts_with("macro_ent_")),
        None => true,
    }
}

/// Whether the local player's target (or, when it is unknown, another
/// player's visible target) means this Ent is not ours to hold.
fn target_conflict(snap: &GameSnapshot, ent_index: usize) -> bool {
    match snap.local_player().and_then(|lp| lp.player.actor.target) {
        Some(target) => target.kind != ActorKind::Npc || target.index != ent_index,
        None => another_player_targets_ent(snap, ent_index),
    }
}

/// Prefer the content's observable `p_opnpc` target. Proximity only applies
/// while the local target is unknown and no remote player visibly targets the
/// candidate Ent; such a fallback is still only a bounded guess.
fn detect_ent(snap: &GameSnapshot, game_data: Option<&SelectedGameData>) -> Option<EntSight> {
    let (px, pz, level) = snap.tile()?;
    let player = api::snapshot::WorldTile {
        x: px,
        z: pz,
        level,
    };
    let player_target = snap.local_player().and_then(|lp| lp.player.actor.target);
    if let Some(target) = player_target {
        if target.kind != ActorKind::Npc {
            return None;
        }
        let npc = npc_by_index(snap.npcs(), target.index)?;
        if !is_ent_slot(npc.r#type, game_data) {
            return None;
        }
        return Some(EntSight {
            index: npc.index,
            npc_type: npc.r#type?,
            tile: (npc.network.x, npc.network.z),
        });
    }

    let mut best: Option<EntSight> = None;
    let mut best_dist = ENT_OWNERSHIP_RADIUS + 1;
    for npc in snap.npcs() {
        let Some(type_id) = npc.r#type else {
            continue;
        };
        if !is_ent_slot(Some(type_id), game_data) || another_player_targets_ent(snap, npc.index) {
            continue;
        }
        let dist = api::query::chebyshev_to(player, npc.network);
        if dist > ENT_OWNERSHIP_RADIUS {
            continue;
        }
        if dist < best_dist {
            best_dist = dist;
            best = Some(EntSight {
                index: npc.index,
                npc_type: type_id,
                tile: (npc.network.x, npc.network.z),
            });
        }
    }
    best
}

/// The snapshot includes remote players' FACE_ENTITY targets. If one visibly
/// targets this Ent, a proximity-only local sighting is not our ownership.
fn another_player_targets_ent(snap: &GameSnapshot, ent_index: usize) -> bool {
    snap.players().iter().any(|player| {
        matches!(
            player.actor.target,
            Some(target) if target.kind == ActorKind::Npc && target.index == ent_index
        )
    })
}

/// One stop step away from the Ent tile through the player (1 tile, or
/// (+1,0) when stacked). Returns the walk's acceptance; a refusal retries on
/// the next fresh pass. No tile available → false.
fn stop_step<D: Driver>(driver: &mut D, snap: &GameSnapshot, ent: (i32, i32)) -> bool {
    let Some((px, pz, _)) = snap.tile() else {
        return false;
    };
    let dx = (px - ent.0).signum();
    let dz = (pz - ent.1).signum();
    let (tx, tz) = if dx == 0 && dz == 0 {
        (px + 1, pz)
    } else {
        (px + dx, pz + dz)
    };
    walk(driver, tx, tz)
}
