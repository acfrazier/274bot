//! Flat `2,196`-byte observation encoder (`[f32; 268]` + `[i32; 281]`, zero heap allocations)
//! over [`api::snapshot::GameSnapshot`], [`client_adapter::Client`], and [`SlotCooldowns`].

use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::CombatTables;
use sha2::{Digest, Sha256};

use crate::friendly::FriendlySet;

use super::action::SlotCooldowns;
use super::action_items::{stat_base, stat_effective, varp_value};
use super::obs_actors::{
    encode_local_collision_grid, encode_nearby_npcs, encode_nearby_players, encode_projectiles,
};
use super::obs_supplies::{encode_backpack_and_tokens, encode_worn_and_supplies};

/// Number of `f32` scalars in the flat observation layout (`DESIGN.md` §2.1).
pub const OBS_F32_LEN: usize = 268;

/// Number of `i32` scalars in the flat observation layout (`56` inv tokens + `225` collision flags).
pub const OBS_I32_LEN: usize = 281;

/// Exact byte width of one serialized observation (`268 * 4 + 281 * 4 = 2,196` bytes).
pub const OBS_BYTE_LEN: usize = OBS_F32_LEN * 4 + OBS_I32_LEN * 4;

const UNLOADED_COLLISION_FLAG: i32 = 0x0100_0000;

/// Borrowed inputs required to materialize one deterministic [`Obs2196`].
#[derive(Clone, Copy)]
pub struct ObsEncodeInput<'a> {
    /// Current drained slot snapshot.
    pub snapshot: &'a GameSnapshot,
    /// Underlying slot `Client` (for remote actor appearance & hitmark arrays).
    pub client: &'a Client,
    /// Selected rev-289 combat fact tables.
    pub tables: &'a CombatTables,
    /// Host-tracked combat & logout cooldown schedule.
    pub cooldowns: &'a SlotCooldowns,
    /// Wilderness level at the ego tile (`0` outside Wilderness).
    pub wilderness_level: i32,
    /// Optional friend-or-foe hard lockout set.
    pub friendly: Option<&'a FriendlySet>,
}

/// Fixed-layout `2,196`-byte observation buffer (`[f32; 268]` + `[i32; 281]` in canonical LE bytes).
#[derive(Clone, PartialEq)]
pub struct Obs2196 {
    f32s: [f32; OBS_F32_LEN],
    i32s: [i32; OBS_I32_LEN],
    bytes: [u8; OBS_BYTE_LEN],
}

impl std::fmt::Debug for Obs2196 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Obs2196")
            .field("byte_len", &OBS_BYTE_LEN)
            .field("sha256", &self.sha256_hex())
            .finish()
    }
}

impl Default for Obs2196 {
    fn default() -> Self {
        let mut i32s = [0i32; OBS_I32_LEN];
        for flag in i32s.iter_mut().skip(56) {
            *flag = UNLOADED_COLLISION_FLAG;
        }
        let f32s = [0.0f32; OBS_F32_LEN];
        let mut bytes = [0u8; OBS_BYTE_LEN];
        pack_le_bytes(&f32s, &i32s, &mut bytes);
        Self { f32s, i32s, bytes }
    }
}

impl Obs2196 {
    /// Decode a `2,196`-byte canonical little-endian buffer (`[f32; 268]` + `[i32; 281]`).
    pub fn from_le_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() != OBS_BYTE_LEN {
            return None;
        }
        let mut f32s = [0.0f32; OBS_F32_LEN];
        for (idx, slot) in f32s.iter_mut().enumerate() {
            let off = idx * 4;
            let bytes = [raw[off], raw[off + 1], raw[off + 2], raw[off + 3]];
            *slot = canonical_f32(f32::from_le_bytes(bytes));
        }
        let mut i32s = [0i32; OBS_I32_LEN];
        let i32_base = OBS_F32_LEN * 4;
        for (idx, slot) in i32s.iter_mut().enumerate() {
            let off = i32_base + idx * 4;
            let bytes = [raw[off], raw[off + 1], raw[off + 2], raw[off + 3]];
            *slot = i32::from_le_bytes(bytes);
        }
        let mut bytes = [0u8; OBS_BYTE_LEN];
        pack_le_bytes(&f32s, &i32s, &mut bytes);
        Some(Self { f32s, i32s, bytes })
    }

    /// Zero-copy `2,196`-byte little-endian slice (`[f32; 268]` followed by `[i32; 281]`).
    pub const fn as_bytes(&self) -> &[u8; OBS_BYTE_LEN] {
        &self.bytes
    }

    /// Canonicalized `268`-element `f32` feature slice.
    pub const fn f32_slice(&self) -> &[f32; OBS_F32_LEN] {
        &self.f32s
    }

    /// `281`-element `i32` token & collision-flag slice.
    pub const fn i32_slice(&self) -> &[i32; OBS_I32_LEN] {
        &self.i32s
    }

    /// Raw 32-byte SHA-256 digest over the canonical `2,196`-byte buffer.
    pub fn sha256_bytes(&self) -> [u8; 32] {
        let digest = Sha256::digest(self.bytes);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// Lowercase 64-character hex SHA-256 digest over the `2,196`-byte buffer.
    pub fn sha256_hex(&self) -> String {
        let raw = self.sha256_bytes();
        let mut hex = String::with_capacity(64);
        for b in raw {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }
}

/// Normalize `-0.0` and non-finite `NaN`/`Inf` to canonical `+0.0` (`0x0000_0000`) for bit-exact hashing.
pub(crate) fn canonical_f32(val: f32) -> f32 {
    if !val.is_finite() || val == 0.0 {
        0.0
    } else {
        val
    }
}

fn pack_le_bytes(
    f32s: &[f32; OBS_F32_LEN],
    i32s: &[i32; OBS_I32_LEN],
    out: &mut [u8; OBS_BYTE_LEN],
) {
    for (idx, &val) in f32s.iter().enumerate() {
        let clean = canonical_f32(val);
        let offset = idx * 4;
        out[offset..offset + 4].copy_from_slice(&clean.to_le_bytes());
    }
    let i32_base = OBS_F32_LEN * 4;
    for (idx, &val) in i32s.iter().enumerate() {
        let offset = i32_base + idx * 4;
        out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }
}

/// Encode all 10 slices of `DESIGN.md` §2.1 into a fixed `2,196`-byte [`Obs2196`].
pub fn encode_obs2196(input: ObsEncodeInput<'_>) -> Obs2196 {
    encode_obs2196_with_target(input, None)
}

/// Encode [`Obs2196`] while pinning live instances of `target_npc_id` into NPC slot 0.
pub fn encode_obs2196_with_target(
    input: ObsEncodeInput<'_>,
    target_npc_id: Option<i32>,
) -> Obs2196 {
    let mut f32s = [0.0f32; OBS_F32_LEN];
    let mut i32s = [0i32; OBS_I32_LEN];
    fill_v2_obs_buffers(&mut f32s, &mut i32s, input, target_npc_id);
    let mut bytes = [0u8; OBS_BYTE_LEN];
    pack_le_bytes(&f32s, &i32s, &mut bytes);
    Obs2196 { f32s, i32s, bytes }
}

pub(crate) fn fill_v2_obs_buffers(
    f32s: &mut [f32; OBS_F32_LEN],
    i32s: &mut [i32; OBS_I32_LEN],
    input: ObsEncodeInput<'_>,
    target_npc_id: Option<i32>,
) {
    encode_ego_vitals(&mut f32s[0..14], input.snapshot);
    encode_wilderness_and_prayers(&mut f32s[14..26], input.snapshot, input.wilderness_level);
    encode_cooldowns_and_splat(&mut f32s[26..32], input.snapshot, input.cooldowns);
    encode_worn_and_supplies(&mut f32s[32..52], input.snapshot, input.tables);
    encode_backpack_and_tokens(
        &mut f32s[52..108],
        &mut i32s[0..56],
        input.snapshot,
        input.tables,
        input.cooldowns,
    );
    encode_nearby_players(&mut f32s[108..172], input);
    encode_nearby_npcs(&mut f32s[172..244], input, target_npc_id);
    encode_projectiles(
        &mut f32s[244..268],
        input.snapshot,
        input.client,
        input.tables,
    );
    encode_local_collision_grid(&mut i32s[56..281], input.snapshot);
    for slot in f32s.iter_mut() {
        *slot = canonical_f32(*slot);
    }
}

impl Obs2196 {
    pub(crate) fn from_canonical_parts(
        f32s: &[f32; OBS_F32_LEN],
        i32s: &[i32; OBS_I32_LEN],
    ) -> Self {
        let mut bytes = [0u8; OBS_BYTE_LEN];
        pack_le_bytes(f32s, i32s, &mut bytes);
        Self {
            f32s: *f32s,
            i32s: *i32s,
            bytes,
        }
    }
}

fn encode_ego_vitals(out: &mut [f32], snapshot: &GameSnapshot) {
    out[0] = stat_effective(snapshot, 3) as f32 / 99.0;
    out[1] = stat_base(snapshot, 3) as f32 / 99.0;
    out[2] = stat_effective(snapshot, 5) as f32 / 99.0;
    out[3] = stat_base(snapshot, 5) as f32 / 99.0;
    out[4] = stat_effective(snapshot, 0) as f32 / 99.0;
    out[5] = stat_effective(snapshot, 1) as f32 / 99.0;
    out[6] = stat_effective(snapshot, 2) as f32 / 99.0;
    out[7] = stat_effective(snapshot, 4) as f32 / 99.0;
    out[8] = stat_effective(snapshot, 6) as f32 / 99.0;
    let (energy, weight) = snapshot
        .local_player()
        .map_or((snapshot.runenergy(), 0), |lp| (lp.energy, lp.weight));
    out[9] = (energy.clamp(0, 100) as f32) / 100.0;
    out[10] = (weight.clamp(-64, 128) as f32) / 64.0;
    out[11] = if varp_value(snapshot, 173) == 1 {
        1.0
    } else {
        0.0
    };
    out[12] = (varp_value(snapshot, 300).clamp(0, 1000) as f32) / 1000.0;
    out[13] = if varp_value(snapshot, 301) == 1 {
        1.0
    } else {
        0.0
    };
}

fn ditch_z_rel(snapshot: &GameSnapshot, wilderness_level: i32) -> f32 {
    let (x, z, level) = snapshot.tile().unwrap_or((3200, 3200, 0));
    let near_wildy_ditch = wilderness_level > 0
        || (level == 0 && (2944..=3391).contains(&x) && (3456..=3967).contains(&z));
    if near_wildy_ditch {
        (((z - 3520) as f32) / 64.0).clamp(-1.0, 1.0)
    } else {
        -1.0
    }
}

fn encode_wilderness_and_prayers(out: &mut [f32], snapshot: &GameSnapshot, wilderness_level: i32) {
    let headicons = snapshot.local_player().map_or(0, |lp| lp.player.headicons);
    out[0] = (wilderness_level.clamp(0, 56) as f32) / 56.0;
    out[1] = ditch_z_rel(snapshot, wilderness_level);
    out[2] = f32::from(u8::from(snapshot.world().multi_combat));
    out[3] = f32::from(u8::from(wilderness_level > 20));
    out[4] = f32::from(u8::from(wilderness_level > 30));
    out[5] = f32::from(u8::from(
        (headicons & 1) != 0 || varp_value(snapshot, 78) > 0,
    ));
    out[6] = f32::from(u8::from(varp_value(snapshot, 97) == 1));
    out[7] = f32::from(u8::from(varp_value(snapshot, 96) == 1));
    out[8] = f32::from(u8::from(varp_value(snapshot, 95) == 1));
    out[9] = f32::from(u8::from(varp_value(snapshot, 91) == 1));
    out[10] = active_tier_norm(snapshot, [84, 87, 93]);
    out[11] = active_tier_norm(snapshot, [85, 88, 94]);
}

fn active_tier_norm(snapshot: &GameSnapshot, varps: [i32; 3]) -> f32 {
    if varp_value(snapshot, varps[2]) == 1 {
        1.0
    } else if varp_value(snapshot, varps[1]) == 1 {
        2.0 / 3.0
    } else if varp_value(snapshot, varps[0]) == 1 {
        1.0 / 3.0
    } else {
        0.0
    }
}

fn encode_cooldowns_and_splat(out: &mut [f32], snapshot: &GameSnapshot, cooldowns: &SlotCooldowns) {
    out[0] = (cooldowns.attack_rem() as f32) / 8.0;
    out[1] = (cooldowns.eat_rem() as f32) / 3.0;
    out[2] = (cooldowns.input_lock_rem() as f32) / 3.0;
    out[3] = (cooldowns.prayer_rem() as f32) / 3.0;
    out[4] = (cooldowns.logout_lock_rem() as f32) / 16.0;
    out[5] = (ego_fresh_splat_damage(snapshot) as f32 / 99.0).clamp(0.0, 1.5);
}

fn ego_fresh_splat_damage(snapshot: &GameSnapshot) -> i32 {
    let Some(hitmarks) = snapshot.hitmarks() else {
        return 0;
    };
    hitmarks
        .marks
        .iter()
        .filter(|m| m.value > 0 && m.cycle > hitmarks.loop_cycle)
        .map(|m| m.value)
        .sum()
}

/// Compute the Wilderness level (`0` outside Wilderness) at `snapshot.tile()`, consulting `world`
/// when available and falling back to mainland level-0 Wilderness coordinates otherwise.
pub fn snapshot_wilderness_level(world: Option<&NavWorld>, snapshot: &GameSnapshot) -> i32 {
    let Some((x, z, level)) = snapshot.tile() else {
        return 0;
    };
    let tile = WorldTile::new(x, z, level);
    if let Some(nav) = world {
        return nav.wilderness_rules().level(tile);
    }
    if level == 0 && (2944..=3391).contains(&x) && (3520..=3967).contains(&z) {
        ((z - 3520) / 8) + 1
    } else {
        0
    }
}
