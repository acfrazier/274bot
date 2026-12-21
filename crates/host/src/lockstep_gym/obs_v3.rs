//! Version-3 flat `2,276`-byte observation encoder (`[f32; 288]` + `[i32; 281]`, zero heap
//! allocations) extending [`Obs2196`] with `20` append-only PvE + PvP features (`f32[268..288]`).
//!
//! Appending after `OBS_F32_LEN` (`268`) guarantees:
//! - Existing `RLG1`/`RLG2` checkpoints read `&f32s[..268]` with bit-exact parity.
//! - PyTorch warm-starts from `RLG2 -> RLG3` with zero-initialized columns `268..288` produce
//!   identical tick-0 logits on both PvE and PvP checkpoints.

use api::game_data::NpcAttackKind;
use api::snapshot::{ActorKind, ActorTargetView, GameSnapshot, NpcView, PlayerView};
use api::spell_requirements::RIGHT_HAND_SLOT;
use script::combat::tables::StyleMask;
use script::combat::CombatTables;

use super::action_items::{
    sorted_nearby_npcs_for_target, sorted_nearby_players_with_friendly, stat_base, stat_effective,
    varp_value, worn_obj_at_slot,
};
use super::obs::{
    canonical_f32, fill_v2_obs_buffers, Obs2196, ObsEncodeInput, OBS_F32_LEN, OBS_I32_LEN,
};

/// Number of `f32` scalars appended by `ObsV3` beyond [`OBS_F32_LEN`].
pub const OBS_V3_EXTRA_F32_LEN: usize = 20;

/// Total `f32` scalar count in [`ObsV3`] (`268 + 20 = 288`).
pub const OBS_V3_F32_LEN: usize = OBS_F32_LEN + OBS_V3_EXTRA_F32_LEN;

/// Total canonical little-endian byte length of [`ObsV3`] (`288 * 4 + 281 * 4 = 2,276`).
pub const OBS_V3_BYTE_LEN: usize = OBS_V3_F32_LEN * 4 + OBS_I32_LEN * 4;

const UNLOADED_COLLISION_FLAG: i32 = 0x0100_0000;

/// Fixed-layout `2,276`-byte v3 observation buffer (`[f32; 288]` + `[i32; 281]`).
#[derive(Clone, PartialEq)]
pub struct ObsV3 {
    f32s: [f32; OBS_V3_F32_LEN],
    i32s: [i32; OBS_I32_LEN],
    bytes: [u8; OBS_V3_BYTE_LEN],
}

impl std::fmt::Debug for ObsV3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObsV3")
            .field("byte_len", &OBS_V3_BYTE_LEN)
            .field("f32_head", &&self.f32s[..8])
            .field("v3_extra", &&self.f32s[OBS_F32_LEN..])
            .finish()
    }
}

impl Default for ObsV3 {
    fn default() -> Self {
        let mut i32s = [0i32; OBS_I32_LEN];
        for flag in &mut i32s[56..281] {
            *flag = UNLOADED_COLLISION_FLAG;
        }
        let f32s = [0.0f32; OBS_V3_F32_LEN];
        let mut bytes = [0u8; OBS_V3_BYTE_LEN];
        pack_v3_le_bytes(&f32s, &i32s, &mut bytes);
        Self { f32s, i32s, bytes }
    }
}

impl ObsV3 {
    /// Decode a `2,276`-byte canonical little-endian buffer (`[f32; 288]` + `[i32; 281]`).
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() != OBS_V3_BYTE_LEN {
            return None;
        }
        let mut f32s = [0.0f32; OBS_V3_F32_LEN];
        for (idx, slot) in f32s.iter_mut().enumerate() {
            let off = idx * 4;
            let bits = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
            *slot = canonical_f32(f32::from_bits(bits));
        }
        let mut i32s = [0i32; OBS_I32_LEN];
        let i32_base = OBS_V3_F32_LEN * 4;
        for (idx, slot) in i32s.iter_mut().enumerate() {
            let off = i32_base + idx * 4;
            *slot = i32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        }
        let mut bytes = [0u8; OBS_V3_BYTE_LEN];
        pack_v3_le_bytes(&f32s, &i32s, &mut bytes);
        Some(Self { f32s, i32s, bytes })
    }

    /// Promote a legacy [`Obs2196`] into [`ObsV3`] with zero-filled v3 tail (`f32[268..288]`).
    pub fn from_obs2196(obs: &Obs2196) -> Self {
        let mut f32s = [0.0f32; OBS_V3_F32_LEN];
        f32s[..OBS_F32_LEN].copy_from_slice(obs.f32_slice());
        let i32s = *obs.i32_slice();
        let mut bytes = [0u8; OBS_V3_BYTE_LEN];
        pack_v3_le_bytes(&f32s, &i32s, &mut bytes);
        Self { f32s, i32s, bytes }
    }

    /// Project the leading `268` floats and `281` ints back to a canonical [`Obs2196`].
    pub fn to_obs2196(&self) -> Obs2196 {
        let mut f32s = [0.0f32; OBS_F32_LEN];
        f32s.copy_from_slice(&self.f32s[..OBS_F32_LEN]);
        Obs2196::from_canonical_parts(&f32s, &self.i32s)
    }

    /// Canonical `2,276`-byte little-endian payload.
    pub const fn as_bytes(&self) -> &[u8; OBS_V3_BYTE_LEN] {
        &self.bytes
    }

    /// Canonicalized `288`-element `f32` feature slice (`[0..268]` v2 + `[268..288]` v3).
    pub const fn f32_slice(&self) -> &[f32; OBS_V3_F32_LEN] {
        &self.f32s
    }

    /// Appended `20`-element `ObsV3` tail slice (`f32[268..288]`).
    pub fn extra_f32_slice(&self) -> &[f32] {
        &self.f32s[OBS_F32_LEN..]
    }

    /// Raw `281`-element `i32` feature slice (`56` inv tokens + `225` collision flags).
    pub const fn i32_slice(&self) -> &[i32; OBS_I32_LEN] {
        &self.i32s
    }
}

/// Encode [`ObsV3`] without NPC target pinning.
pub fn encode_obs_v3(input: ObsEncodeInput<'_>) -> ObsV3 {
    encode_obs_v3_with_target(input, None)
}

/// Encode [`ObsV3`] while pinning live instances of `target_npc_id` into NPC slot 0.
pub fn encode_obs_v3_with_target(input: ObsEncodeInput<'_>, target_npc_id: Option<i32>) -> ObsV3 {
    let mut v2_f32s = [0.0f32; OBS_F32_LEN];
    let mut i32s = [0i32; OBS_I32_LEN];
    fill_v2_obs_buffers(&mut v2_f32s, &mut i32s, input, target_npc_id);

    let mut f32s = [0.0f32; OBS_V3_F32_LEN];
    f32s[..OBS_F32_LEN].copy_from_slice(&v2_f32s);
    encode_v3_tail(&mut f32s[OBS_F32_LEN..], input, target_npc_id);
    for slot in &mut f32s[OBS_F32_LEN..] {
        *slot = canonical_f32(*slot);
    }

    let mut bytes = [0u8; OBS_V3_BYTE_LEN];
    pack_v3_le_bytes(&f32s, &i32s, &mut bytes);
    ObsV3 { f32s, i32s, bytes }
}

/// True when the local player's rev-289 autocast varp reports an armed spell (`289.json:autocast`).
pub(crate) fn autocast_is_armed(snapshot: &GameSnapshot, tables: &CombatTables) -> bool {
    let Some(ctrl) = tables.selected().autocast_controls() else {
        return false;
    };
    ctrl.magic_varp >= 0 && varp_value(snapshot, ctrl.magic_varp) == ctrl.armed_value
}

fn encode_v3_tail(out: &mut [f32], input: ObsEncodeInput<'_>, target_npc_id: Option<i32>) {
    let max_hp = encode_v3_vitals(&mut out[0..4], input);
    encode_v3_temporal(&mut out[4..11], input);
    encode_v3_slot0(&mut out[11..20], input, target_npc_id, max_hp);
}

fn encode_v3_vitals(out: &mut [f32], input: ObsEncodeInput<'_>) -> f32 {
    let hp = stat_effective(input.snapshot, 3).max(0) as f32;
    let max_hp = stat_base(input.snapshot, 3).max(1) as f32;
    let pray = stat_effective(input.snapshot, 5).max(0) as f32;
    let max_pray = stat_base(input.snapshot, 5).max(1) as f32;
    let best_heal = best_backpack_food_heal(input.snapshot, input.tables) as f32;
    out[0] = (hp / max_hp).clamp(0.0, 1.5);
    out[1] = (pray / max_pray).clamp(0.0, 1.5);
    out[2] = ((max_hp - hp).max(0.0) / 99.0).clamp(0.0, 1.5);
    out[3] = (best_heal / max_hp).clamp(0.0, 2.0);
    max_hp
}

fn encode_v3_temporal(out: &mut [f32], input: ObsEncodeInput<'_>) {
    let last = input.cooldowns.last_action;
    out[0] = (input.cooldowns.ticks_since_attack() as f32 / 8.0).clamp(0.0, 1.0);
    out[1] = (f32::from(last.move_op) / 17.0).clamp(0.0, 1.0);
    out[2] = (f32::from(last.consume_op) / 4.0).clamp(0.0, 1.0);
    out[3] = (f32::from(last.pray_op) / 6.0).clamp(0.0, 1.0);
    out[4] = (f32::from(last.equip_op) / 4.0).clamp(0.0, 1.0);
    out[5] = (f32::from(last.combat_op) / 15.0).clamp(0.0, 1.0);
    out[6] = f32::from(u8::from(autocast_is_armed(input.snapshot, input.tables)));
}

fn encode_v3_slot0(
    out: &mut [f32],
    input: ObsEncodeInput<'_>,
    target_npc_id: Option<i32>,
    max_hp: f32,
) {
    let slot0 = resolve_primary_slot0(input, target_npc_id, max_hp);
    out[0] = f32::from(u8::from(slot0.ego_targeting));
    out[1] = slot0.max_hit_hp_ratio;
    out[2] = slot0.threat_melee;
    out[3] = slot0.threat_ranged;
    out[4] = slot0.threat_magic;
    out[5] = (input.cooldowns.self_frozen_rem() as f32 / 24.0).clamp(0.0, 1.0);
    out[6] = (slot0.frozen_rem as f32 / 24.0).clamp(0.0, 1.0);
    out[7] = f32::from(u8::from(slot0.overhead_matches_my_weapon));
    out[8] = f32::from(u8::from(slot0.is_npc));
}

#[derive(Default)]
struct PrimarySlot0Facts {
    ego_targeting: bool,
    max_hit_hp_ratio: f32,
    threat_melee: f32,
    threat_ranged: f32,
    threat_magic: f32,
    frozen_rem: u16,
    overhead_matches_my_weapon: bool,
    is_npc: bool,
}

fn resolve_primary_slot0(
    input: ObsEncodeInput<'_>,
    target_npc_id: Option<i32>,
    max_hp: f32,
) -> PrimarySlot0Facts {
    let my_target = input
        .snapshot
        .local_player()
        .and_then(|lp| lp.player.actor.target);
    let my_style = ego_weapon_style_bits(input.snapshot, input.tables);
    let players = sorted_nearby_players_with_friendly(input.snapshot, input.friendly);
    let npcs = sorted_nearby_npcs_for_target(input.snapshot, input.tables, target_npc_id);

    let prefer_player =
        target_npc_id.is_none() && input.wilderness_level > 0 && !players.is_empty();
    if prefer_player {
        return player_slot0_facts(players[0], my_target, my_style, max_hp, input);
    }
    if let Some(&npc) = npcs.first() {
        return npc_slot0_facts(npc, my_target, my_style, max_hp, input);
    }
    if let Some(&player) = players.first() {
        return player_slot0_facts(player, my_target, my_style, max_hp, input);
    }
    PrimarySlot0Facts::default()
}

fn npc_slot0_facts(
    npc: &NpcView,
    my_target: Option<ActorTargetView>,
    my_style: u8,
    max_hp: f32,
    input: ObsEncodeInput<'_>,
) -> PrimarySlot0Facts {
    let ego_targeting = my_target
        == Some(ActorTargetView {
            kind: ActorKind::Npc,
            index: npc.index,
        });
    let here = input
        .snapshot
        .tile()
        .map_or(api::snapshot::WorldTile::new(0, 0, 0), |(x, z, l)| {
            api::snapshot::WorldTile::new(x, z, l)
        });
    let dist = super::top_refs::npc_footprint_cheb_dist(here, npc.network, npc.size);
    let (threat_melee, threat_ranged, threat_magic, approx_max, headicon) =
        npc_unconflated_threat(npc, dist, input);
    PrimarySlot0Facts {
        ego_targeting,
        max_hit_hp_ratio: (approx_max as f32 / max_hp).clamp(0.0, 2.0),
        threat_melee,
        threat_ranged,
        threat_magic,
        frozen_rem: input.cooldowns.npc_frozen_rem(npc.index),
        overhead_matches_my_weapon: npc_headicon_blocks_style(headicon, my_style),
        is_npc: true,
    }
}

fn player_slot0_facts(
    p: &PlayerView,
    my_target: Option<ActorTargetView>,
    my_style: u8,
    max_hp: f32,
    input: ObsEncodeInput<'_>,
) -> PrimarySlot0Facts {
    let ego_targeting = my_target
        == Some(ActorTargetView {
            kind: ActorKind::Player,
            index: p.index,
        });
    let (threat_melee, threat_ranged, threat_magic) = player_weapon_threat_flags(input.tables, p);
    let approx_max = ((p.combat_level.max(3) as f32) * 0.25).clamp(2.0, 35.0);
    PrimarySlot0Facts {
        ego_targeting,
        max_hit_hp_ratio: (approx_max / max_hp).clamp(0.0, 2.0),
        threat_melee,
        threat_ranged,
        threat_magic,
        frozen_rem: input.cooldowns.player_frozen_rem(p.index),
        overhead_matches_my_weapon: player_headicon_blocks_style(p.headicons, my_style),
        is_npc: false,
    }
}

fn npc_unconflated_threat(
    npc: &NpcView,
    dist: i32,
    input: ObsEncodeInput<'_>,
) -> (f32, f32, f32, i32, Option<i32>) {
    let Some(npc_type) = npc.r#type else {
        return (1.0, 0.0, 0.0, 1, None);
    };
    let headicon = npc_resolved_headicon(npc_type, input);
    let Ok(npc_id) = i32::try_from(npc_type) else {
        return (1.0, 0.0, 0.0, 1, headicon);
    };
    let Some(fact) = input.tables.npc(npc_id) else {
        return (1.0, 0.0, 0.0, 1, headicon);
    };
    let (mut mel, mut rng, mut mag) = match fact.attack_kind {
        None => (1.0, 0.0, 0.0),
        Some(NpcAttackKind::Ranged) => (0.0, 1.0, 0.0),
        Some(NpcAttackKind::Magic) => (0.0, 0.0, 1.0),
        Some(NpcAttackKind::Mixed) => (
            1.0,
            f32::from(u8::from(fact.ranged.unwrap_or(0) > 1)),
            f32::from(u8::from(fact.magic > 1 || fact.dragonfire.is_some())),
        ),
    };
    if fact.ranged.unwrap_or(0) >= 40 && (fact.attack_kind.is_some() || fact.bespoke || dist > 1) {
        rng = 1.0;
    }
    if fact.magic >= 40 {
        mag = 1.0;
    }
    if rng == 0.0 && mag == 0.0 {
        mel = 1.0;
    }
    let approx_max = fact
        .forced_max_hit
        .unwrap_or_else(|| (fact.strength.unwrap_or(fact.attack).max(1) + 5) / 6)
        .max(1);
    (mel, rng, mag, approx_max, headicon)
}

fn npc_resolved_headicon(npc_type: usize, input: ObsEncodeInput<'_>) -> Option<i32> {
    if let Ok(id) = i32::try_from(npc_type) {
        if let Some(icon) = input.tables.npc(id).and_then(|f| f.headicon) {
            return Some(icon);
        }
    }
    input
        .client
        .cache()
        .npcs
        .get(npc_type)
        .and_then(|nt| (nt.headicon >= 0).then_some(nt.headicon))
}

fn player_weapon_threat_flags(tables: &CombatTables, p: &PlayerView) -> (f32, f32, f32) {
    let Some(obj_id) = p.weapon else {
        return (1.0, 0.0, 0.0);
    };
    let Some(ws) = tables.weapon_style(obj_id) else {
        return (1.0, 0.0, 0.0);
    };
    if ws.style & StyleMask::MAGIC.bits() != 0 {
        (0.0, 0.0, 1.0)
    } else if ws.style & StyleMask::RANGED.bits() != 0 {
        (0.0, 1.0, 0.0)
    } else {
        (1.0, 0.0, 0.0)
    }
}

fn ego_weapon_style_bits(snapshot: &GameSnapshot, tables: &CombatTables) -> u8 {
    let Some(obj_id) = worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT) else {
        return StyleMask::MELEE.bits();
    };
    tables
        .weapon_style(obj_id)
        .map_or(StyleMask::MELEE.bits(), |ws| ws.style)
}

fn npc_headicon_blocks_style(headicon: Option<i32>, my_style: u8) -> bool {
    // CONTENT: `headicon.constant:4-6` & `kalphite.npc:202,246`:
    // `3` = Protect Melee, `4` = Protect Missiles, `5` = Protect Magic, `8` = Missiles + Magic.
    match headicon {
        Some(3) => my_style & StyleMask::MELEE.bits() != 0,
        Some(4) => my_style & StyleMask::RANGED.bits() != 0,
        Some(5) => my_style & StyleMask::MAGIC.bits() != 0,
        Some(8) => my_style & (StyleMask::RANGED.bits() | StyleMask::MAGIC.bits()) != 0,
        _ => false,
    }
}

fn player_headicon_blocks_style(headicons: i32, my_style: u8) -> bool {
    let blocks_melee = (headicons & (1 << 3)) != 0 && (my_style & StyleMask::MELEE.bits() != 0);
    let blocks_ranged = (headicons & (1 << 4)) != 0 && (my_style & StyleMask::RANGED.bits() != 0);
    let blocks_magic = (headicons & (1 << 5)) != 0 && (my_style & StyleMask::MAGIC.bits() != 0);
    blocks_melee || blocks_ranged || blocks_magic
}

fn best_backpack_food_heal(snapshot: &GameSnapshot, tables: &CombatTables) -> i32 {
    snapshot
        .inventory()
        .iter()
        .filter(|it| it.def.id >= 0 && (0..28).contains(&it.slot))
        .filter_map(|it| tables.food(it.def.id))
        .map(|f| f.heal)
        .max()
        .unwrap_or(0)
}

fn pack_v3_le_bytes(
    f32s: &[f32; OBS_V3_F32_LEN],
    i32s: &[i32; OBS_I32_LEN],
    out: &mut [u8; OBS_V3_BYTE_LEN],
) {
    for (idx, &val) in f32s.iter().enumerate() {
        let clean = canonical_f32(val);
        let offset = idx * 4;
        out[offset..offset + 4].copy_from_slice(&clean.to_le_bytes());
    }
    let i32_base = OBS_V3_F32_LEN * 4;
    for (idx, &val) in i32s.iter().enumerate() {
        let offset = i32_base + idx * 4;
        out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }
}

#[cfg(test)]
#[path = "obs_v3_tests.rs"]
mod tests;
