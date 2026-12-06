//! NPC and ground-item checks for [`Proof`] predicates.

use api::snapshot::{ActorKind, GameSnapshot, WorldTile};

use super::Proof;

impl Proof {
    pub(super) fn check_npcs(&self, snap: &GameSnapshot) -> bool {
        match self {
            Proof::NpcAt { r#type, x, z } => npc_at(snap, *r#type, *x, *z),
            Proof::NpcNear { r#type, radius } => npc_near(snap, *r#type, *radius),
            Proof::NpcIdsAbsentNear { ids, radius } => npc_ids_absent_near(snap, ids, *radius),
            Proof::GroundItemIdsAbsentNear {
                x,
                z,
                level,
                radius,
                ..
            } => {
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.tile().is_some_and(|(px, pz, pl)| {
                        pl == *level && (px - x).abs().max((pz - z).abs()) <= *radius
                    })
                    && !snap
                        .ground_items()
                        .iter()
                        .any(|item| self.ground_guard_contains(item))
            }
            Proof::NpcNameNear {
                name,
                x,
                z,
                level,
                radius,
            } => npc_name_near(snap, name, *x, *z, *level, *radius),
            Proof::NpcNameTargetingLocal { name } => npc_name_targeting_local(snap, name),
            Proof::NpcNameUnengagedInSight { name, radius } => {
                npc_unengaged_in_sight(snap, name, *radius)
            }
            Proof::LocalTargetingNpcName { name } => local_targeting_npc_name(snap, name),
            _ => false,
        }
    }
}

/// Whether an npc of type `r#type` stands exactly at (`x`, `z`).
fn npc_at(snap: &GameSnapshot, r#type: usize, x: i32, z: i32) -> bool {
    snap.npcs()
        .iter()
        .any(|n| n.r#type == Some(r#type) && n.network.x == x && n.network.z == z)
}

/// Whether an npc of type `r#type` is within `radius` of the player tile.
fn npc_near(snap: &GameSnapshot, r#type: usize, radius: i32) -> bool {
    let Some((tx, tz, tl)) = snap.tile() else {
        return false;
    };
    let here = WorldTile {
        x: tx,
        z: tz,
        level: tl,
    };
    snap.npcs()
        .iter()
        .any(|n| n.r#type == Some(r#type) && api::query::chebyshev_to(here, n.network) <= radius)
}

/// Whether no npc whose type is in `ids` is within `radius` of the player
/// tile.
fn npc_ids_absent_near(snap: &GameSnapshot, ids: &[usize], radius: i32) -> bool {
    let Some((tx, tz, tl)) = snap.tile() else {
        return false;
    };
    let here = WorldTile {
        x: tx,
        z: tz,
        level: tl,
    };
    !snap.npcs().iter().any(|n| {
        matches!(n.r#type, Some(kind) if ids.contains(&kind))
            && api::query::chebyshev_to(here, n.network) <= radius
    })
}

/// Whether an npc named `name` is within `radius` of (`x`, `z`, `level`).
fn npc_name_near(snap: &GameSnapshot, name: &str, x: i32, z: i32, level: i32, radius: i32) -> bool {
    snap.npcs().iter().any(|npc| {
        npc.name.as_deref() == Some(name)
            && api::query::chebyshev_to(npc.network, WorldTile { x, z, level }) <= radius
    })
}

/// Whether an npc named `name` targets the local player.
fn npc_name_targeting_local(snap: &GameSnapshot, name: &str) -> bool {
    let slot = snap.self_slot();
    if slot < 0 {
        return false;
    }
    snap.npcs().iter().any(|npc| {
        npc.name.as_deref() == Some(name)
            && matches!(npc.target, Some(target)
                if target.kind == ActorKind::Player && target.index == slot as usize)
    })
}

/// Whether the local player targets the npc named `name`.
fn local_targeting_npc_name(snap: &GameSnapshot, name: &str) -> bool {
    if snap.self_slot() < 0 {
        return false;
    }
    let Some(target) = snap
        .local_player()
        .and_then(|player| player.player.actor.target)
    else {
        return false;
    };
    target.kind == ActorKind::Npc
        && snap
            .npcs()
            .iter()
            .any(|npc| npc.index == target.index && npc.name.as_deref() == Some(name))
}

fn npc_unengaged_in_sight(snap: &GameSnapshot, name: &str, radius: i32) -> bool {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    let Some((x, z, level)) = snap.tile() else {
        return false;
    };
    let scene = snap.scene();
    if !snap.ingame() || snap.scene_state() != 2 || !scene.available || scene.level != level {
        return false;
    }
    let flags = |lx: i32, lz: i32| {
        if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
            return None;
        }
        scene
            .collision_flags
            .get((lx * scene.height + lz) as usize)
            .copied()
    };
    let player_tile = WorldTile { x, z, level };
    let player = Footprint {
        lx: x - scene.base_x,
        lz: z - scene.base_z,
        size: 1,
    };
    if flags(player.lx, player.lz).is_none() {
        return false;
    }
    snap.npcs().iter().any(|npc| {
        let tile = npc.network;
        let source = Footprint {
            lx: tile.x - scene.base_x,
            lz: tile.z - scene.base_z,
            size: npc.size,
        };
        npc.name.as_deref() == Some(name)
            && tile.level == level
            && api::query::chebyshev_to(tile, player_tile) <= radius
            && !npc.in_combat
            && npc.target.is_none()
            && (npc.total_health == 0 || npc.health > 0)
            && flags(source.lx, source.lz).is_some()
            && has_line_of_sight_local(&flags, source, player)
    })
}
