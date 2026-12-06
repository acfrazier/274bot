//! Push geometry of a herd step: the tiles a Prod pushes through, the cardinal stands it can be
//! made from, and the walks along the posted reach flood.
use super::*;

pub(super) struct PushOccupants<'a> {
    pub(super) snapshot: api::snapshot::SnapshotView<'a>,
    pub(super) tile: WorldTile,
}
impl PushOccupants<'_> {
    fn occupied(&self) -> bool {
        // The local player must leave the push tile to reach the opposite stand.
        // Count other actors while planning; at Prod time the local player is
        // already on that exact stand, never on this tile.
        let local_index = self
            .snapshot
            .local_player()
            .map(|player| player.value.player.index);
        self.snapshot
            .npcs()
            .is_some_and(|npcs| npc_on_tile(npcs.value, self.tile))
            || self
                .snapshot
                .players()
                .is_some_and(|players| player_on_tile(players.value, self.tile, local_index))
    }
}

fn npc_on_tile(npcs: &[api::snapshot::NpcView], tile: WorldTile) -> bool {
    npcs.iter().any(|npc| npc.network == tile)
}

fn player_on_tile(
    players: &[api::snapshot::PlayerView],
    tile: WorldTile,
    local_index: Option<usize>,
) -> bool {
    players
        .iter()
        .any(|player| player.network == tile && Some(player.index) != local_index)
}

impl std::fmt::Debug for PushOccupants<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        if let Some(npcs) = self.snapshot.npcs() {
            for npc in npcs.value.iter().filter(|npc| npc.network == self.tile) {
                list.entry(&("npc", npc.index, npc.r#type));
            }
        }
        if let Some(players) = self.snapshot.players() {
            for player in players
                .value
                .iter()
                .filter(|player| player.network == self.tile)
            {
                list.entry(&("player", player.index));
            }
        }
        if let Some(player) = self.snapshot.local_player() {
            if player.value.player.network == self.tile {
                list.entry(&("local-player", player.value.player.index));
            }
        }
        list.finish()
    }
}

pub(super) fn push_tile(npc: WorldTile, stand: WorldTile) -> WorldTile {
    WorldTile {
        x: npc.x + (npc.x - stand.x).signum(),
        z: npc.z + (npc.z - stand.z).signum(),
        ..npc
    }
}

pub(super) fn distance(boxes: &[[i32; 5]], tile: WorldTile) -> Option<i32> {
    boxes
        .iter()
        .filter(|b| b[4] == tile.level)
        .map(|b| {
            (tile.x - tile.x.clamp(b[0], b[2])).abs() + (tile.z - tile.z.clamp(b[1], b[3])).abs()
        })
        .min()
}

/// Recover the existing flood's path length by following its least-rank legal
/// predecessor. This reads posted results; it runs no search and allocates
/// nothing. A predecessor's dequeue rank strictly decreases at every step.
pub(super) fn walk_length(
    view: &api::query::ReachQueryView,
    from: WorldTile,
    mut at: WorldTile,
) -> Option<u64> {
    if !view.available || exact_rank(view, from)? != 0 {
        return None;
    }
    let mut steps = 0;
    while at != from {
        let current = exact_rank(view, at)?;
        let mut best = None;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let previous = WorldTile {
                    x: at.x + dx,
                    z: at.z + dz,
                    ..at
                };
                let Some(previous_rank) = exact_rank(view, previous).filter(|&rank| rank < current)
                else {
                    continue;
                };
                if view.can_step(previous, at) && best.is_none_or(|(old, _)| previous_rank < old) {
                    best = Some((previous_rank, previous));
                }
            }
        }
        at = best?.1;
        steps += 1;
    }
    Some(steps)
}

/// The flood's exact rank at `tile`, when the tile lies in the flood's box on its level.
fn exact_rank(view: &api::query::ReachQueryView, tile: WorldTile) -> Option<u16> {
    let x = tile.x - view.base_x;
    let z = tile.z - view.base_z;
    if tile.level != view.level || x < 0 || z < 0 || x >= view.width || z >= view.height {
        return None;
    }
    view.exact_rank
        .get(x as usize * view.height as usize + z as usize)
        .copied()
        .filter(|&rank| rank != u16::MAX)
}

/// Cardinal stands only: a diagonal NPC click first approaches a cardinal
/// side, so it cannot preserve the chosen Prod direction (Player.ts:1150-1170).
pub(super) fn stand(
    boxes: &[[i32; 5]],
    npc: WorldTile,
    here: WorldTile,
    view: &api::query::ReachQueryView,
    snapshot: Option<api::snapshot::SnapshotView<'_>>,
) -> Option<WorldTile> {
    let before = distance(boxes, npc)?;
    let options = api::query::SceneReachOptions {
        max_steps: Some(u32::MAX),
        adjacent_ok: false,
    };
    let mut best = None;
    for (dx, dz) in [(-1, 0), (0, -1), (0, 1), (1, 0)] {
        let push = WorldTile {
            x: npc.x + dx,
            z: npc.z + dz,
            ..npc
        };
        let at = WorldTile {
            x: npc.x - dx,
            z: npc.z - dz,
            ..npc
        };
        let Some(after) = distance(boxes, push).filter(|after| before == 0 || *after < before)
        else {
            continue;
        };
        if !view.can_step(npc, push)
            || !view.can_step(at, npc)
            || !view.walkable(at)
            || !view.can_reach(at, &options)
            || snapshot.is_some_and(|snapshot| {
                PushOccupants {
                    snapshot,
                    tile: push,
                }
                .occupied()
            })
        {
            continue;
        }
        let approach = (at.x - here.x).abs().max((at.z - here.z).abs());
        let key = if before == 0 {
            // Arrival is already proven. Preserve a live cardinal stand for
            // the final content operation rather than spending a timer slot.
            (approach, after)
        } else {
            (after, approach)
        };
        if best.is_none_or(|(old, _)| key < old) {
            best = Some((key, at));
        }
    }
    best.map(|(_, tile)| tile)
}
