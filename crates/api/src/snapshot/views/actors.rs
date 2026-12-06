use serde::Serialize;

use super::*;
use client::client::Skill;

/// The client login identity for a saved or displayed player name.
/// Spaces and underscores produce the same base-37 identity. Zero is invalid.
pub fn player_account_id(name: &str) -> Option<u64> {
    let id = client::util::JString::to_userhash(name);
    (id != 0).then_some(id)
}

/// Owned view of one live NPC slot, keyed by its slot index in
/// `Client.npc`. The reader's copy is independent of later in-place walk
/// mutations, so identity (the slot index) is stable across rebuilds.
#[derive(Debug, Clone, Serialize)]
pub struct NpcView {
    pub index: usize,
    pub r#type: Option<usize>,
    pub name: Option<String>,
    pub actions: Vec<Option<String>>,
    pub tile: WorldTile,
    pub distance: i32,
    pub animation: i32,
    pub animation_frame: i32,
    pub pose_animation: i32,
    pub orientation: i32,
    pub target_orientation: i32,
    pub overhead_text: Option<String>,
    pub spot_animation: i32,
    pub spot_animation_stamp: i32,
    pub health: i32,
    pub total_health: i32,
    pub face_entity: i32,
    pub target: Option<ActorTargetView>,
    pub moving: bool,
    pub running: bool,
    pub in_combat: bool,
    pub level: i32,
    pub size: i32,
    /// Path-head network SW: `map_build_base + route[0]`, same level as `tile`.
    /// Packet-time at `rebuild_npcs`; not an alias of rendered `tile`.
    pub network: WorldTile,
    /// Legacy position aliases (`query::npcs_at` and older tests read them).
    /// These are the raw entity pixel coords, not the world `tile` above.
    pub x: i32,
    pub z: i32,
    pub yaw: i32,
}

/// A remote player, keyed by its `players` table slot index.
#[derive(Debug, Clone, Serialize)]
pub struct PlayerView {
    pub index: usize,
    pub actor: ActorView,
    /// Path-head network SW: `map_build_base + route[0]`, same level as `actor.tile`.
    /// Packet-time at player rebuild; not the interpolated rendered pose.
    pub network: WorldTile,
    pub combat_level: i32,
    pub skill_level: i32,
    /// Client appearance headicon bitmask (protect melee/missiles/magic are bits 3/4/5).
    pub headicons: i32,
    /// Worn right-hand obj id decoded from appearance slot 3 when encoded
    /// as `0x200 + obj id`; unavailable appearance data is `None`.
    pub weapon: Option<i32>,
}

/// The most recent server animation instruction, independent of rendered frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AnimationUpdateView {
    /// Local-player reception serial; repeated instructions with the same ID differ.
    pub serial: u32,
    /// Sequence ID in the server instruction, including `-1` for cancellation.
    pub sequence: i32,
}

/// The local player: a `PlayerView` at `self_slot` plus the run/weight
/// stats. `distance` is always 0.
#[derive(Debug, Clone, Serialize)]
pub struct LocalPlayerView {
    pub player: PlayerView,
    pub energy: i32,
    pub weight: i32,
    /// Most recent local PLAYER_INFO animation instruction, if one was received.
    /// Rendering and remote actors cannot change this observation.
    pub animation_update: Option<AnimationUpdateView>,
}

/// One live projectile copied from the client's projectile list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProjectileView {
    pub spotanim: i32,
    pub level: i32,
    /// World tile where the projectile was launched.
    pub src: WorldTile,
    /// Decoded actor index; zero on the wire means the projectile has no target.
    pub target: Option<ActorTargetView>,
    pub t1: i32,
    pub t2: i32,
}

/// One raw hitmark slot on the local player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HitmarkView {
    pub value: i32,
    pub kind: i32,
    pub cycle: i32,
}

/// The four local hitmark slots and client cycle used for their freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HitmarksView {
    pub marks: [HitmarkView; 4],
    pub loop_cycle: i32,
}

/// One skill slot of the client's 25-entry table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatView {
    pub index: i32,
    pub name: String,
    pub effective: i32,
    pub base: i32,
    pub xp: i32,
    pub used: bool,
}

/// The number of slots in the client's fixed skill table.
pub fn stat_count() -> usize {
    Skill::names.len()
}

/// The client's name for stat slot `index` (`Skill::names`); empty outside
/// the table.
pub fn stat_name(index: usize) -> &'static str {
    Skill::names.get(index).copied().unwrap_or("")
}

/// Whether the client's skill table uses stat slot `index` (`Skill::used`).
pub fn stat_used(index: usize) -> bool {
    Skill::used.get(index).copied().unwrap_or(false)
}

/// One varp's value from the client's `var` table (the m8aq
/// `VarpSnapshot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VarpView {
    pub index: i32,
    pub value: i32,
}
