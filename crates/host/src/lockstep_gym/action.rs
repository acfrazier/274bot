//! `MultiDiscrete([18, 5, 7, 5, 16])` action space (`v3`), `[bool; 51]` legality mask, host-side
//! combat cooldown schedule, and canonical rev-289 1-tick intra-tick serializer (`<= 5`
//! `USER_EVENT`s + `NO_TIMEOUT`).

use std::time::Instant;

use api::game_data::{ExtraDelay, SpecialEffect};
use api::interact::{ActionSpec, Driver, Interactions, OpTarget, SendResult};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use api::spell_requirements::RIGHT_HAND_SLOT;
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::schedule::{reached, InputEffect, OpKind, Schedule};
use script::combat::tables::{FoodFact, PrayerRole, StyleMask};
use script::combat::CombatTables;

use crate::friendly::FriendlySet;

use super::action_combat::{dispatch_combat_or_escape, dispatch_movement};
use super::action_items::{
    best_melee_switch, best_ranged_switch, best_standard_food, first_combo_food,
    first_cure_or_boost_potion, first_prayer_potion, select_inventory_spec_switch, varp_value,
    worn_obj_at_slot,
};
pub(crate) use super::action_mask::player_attackable_with_friendly;
use super::action_mask::{active_protect_varp, best_offensive_prayer};
pub use super::action_mask::{
    compute_action_mask, compute_action_mask_with_friendly, compute_action_mask_with_scope,
    CombatMaskScope,
};
use super::action_spells::best_magic_switch;
use super::LockstepGymError;

/// Multi-discrete v3 head cardinalities `[a_move, a_consume, a_pray, a_equip, a_combat]`.
pub const ACTION_HEAD_SIZES: [usize; 5] = [18, 5, 7, 5, 16];

/// Flattened v3 boolean action-mask length (`18 + 5 + 7 + 5 + 16 = 51`).
pub const ACTION_MASK_LEN: usize = 51;

/// `combat_op` index for casting the highest available PvP combat spell (`OPPLAYERT`) on Player rank `0`.
pub const COMBAT_OP_CAST_COMBAT: u8 = 11;

/// `combat_op` index for casting the highest available PvP freeze spell (`Entangle`/`Snare`/`Bind`) on Player rank `0`.
pub const COMBAT_OP_CAST_FREEZE: u8 = 12;

/// `combat_op` index for standard spellbook escape teleport (`wilderness_level <= 20`).
pub const COMBAT_OP_ESCAPE_TELE: u8 = 13;

/// `combat_op` index for rubbing a charged Amulet of glory (`wilderness_level <= 30`).
pub const COMBAT_OP_RUB_GLORY: u8 = 14;

/// `combat_op` index for clean `IF_BUTTON 2458` logout (`logout_lock_rem == 0`).
pub const COMBAT_OP_CLEAN_LOGOUT: u8 = 15;

/// Lost City rev-289 per-tick `ClientGameProtCategory.USER_EVENT` decode ceiling (`NetworkPlayer.ts:69`).
pub const MAX_USER_EVENTS_PER_TICK: u8 = 5;

/// Validated joint action in `MultiDiscrete([18, 5, 7, 5, 16])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct GymAction {
    /// Movement head (`0`: hold, `1..=8`: 1-tile walk, `9..=16`: 2-tile run, `17`: retreat step).
    pub move_op: u8,
    /// Consumable head (`0`: none, `1`: eat food, `2`: combo eat, `3`: prayer pot, `4`: cure/boost pot).
    pub consume_op: u8,
    /// Prayer head (`0`: noop, `1..=3`: prot melee/missiles/magic, `4`: prots off, `5`: prot item, `6`: offensive).
    pub pray_op: u8,
    /// Equipment switch head (`0`: keep, `1`: melee, `2`: ranged, `3`: magic staff, `4`: spec switch & arm).
    pub equip_op: u8,
    /// Combat/magic/escape head (`0`: none, `1..=4`: attack player, `5..=10`: attack NPC, `11`: cast wave/god, `12`: cast freeze, `13..=15`: tele/glory/logout).
    pub combat_op: u8,
}

impl GymAction {
    /// Canonical all-zero hold action (still emits `ClientProt::NO_TIMEOUT` on the wire).
    pub const NOOP: Self = Self {
        move_op: 0,
        consume_op: 0,
        pray_op: 0,
        equip_op: 0,
        combat_op: 0,
    };

    /// Validate a 5-head discrete action against `MultiDiscrete([18, 5, 7, 5, 16])`.
    pub fn new(
        move_op: u8,
        consume_op: u8,
        pray_op: u8,
        equip_op: u8,
        combat_op: u8,
    ) -> Result<Self, LockstepGymError> {
        check_head("move", usize::from(move_op), ACTION_HEAD_SIZES[0])?;
        check_head("consume", usize::from(consume_op), ACTION_HEAD_SIZES[1])?;
        check_head("pray", usize::from(pray_op), ACTION_HEAD_SIZES[2])?;
        check_head("equip", usize::from(equip_op), ACTION_HEAD_SIZES[3])?;
        check_head("combat", usize::from(combat_op), ACTION_HEAD_SIZES[4])?;
        Ok(Self {
            move_op,
            consume_op,
            pray_op,
            equip_op,
            combat_op,
        })
    }

    /// Translate a legacy 4-head `MultiDiscrete([18, 5, 7, 17])` action tuple into Action Space `v3`.
    pub fn from_legacy_v2(
        move_op: u8,
        consume_op: u8,
        pray_op: u8,
        legacy_combat_op: u8,
    ) -> Result<Self, LockstepGymError> {
        check_head("move", usize::from(move_op), ACTION_HEAD_SIZES[0])?;
        check_head("consume", usize::from(consume_op), ACTION_HEAD_SIZES[1])?;
        check_head("pray", usize::from(pray_op), ACTION_HEAD_SIZES[2])?;
        check_head("legacy_combat", usize::from(legacy_combat_op), 17)?;
        Ok(Self::from_legacy_v2_unchecked(
            move_op,
            consume_op,
            pray_op,
            legacy_combat_op,
        ))
    }

    pub(crate) const fn from_legacy_v2_unchecked(
        move_op: u8,
        consume_op: u8,
        pray_op: u8,
        legacy_combat_op: u8,
    ) -> Self {
        let (equip_op, combat_op) = match legacy_combat_op {
            1..=10 => (0, legacy_combat_op),
            11 => (1, 0),
            12 => (2, 0),
            13 => (4, 0),
            14 => (0, COMBAT_OP_ESCAPE_TELE),
            15 => (0, COMBAT_OP_RUB_GLORY),
            16 => (0, COMBAT_OP_CLEAN_LOGOUT),
            _ => (0, 0),
        };
        Self {
            move_op,
            consume_op,
            pray_op,
            equip_op,
            combat_op,
        }
    }

    /// Parse a 5-element index slice `[a_move, a_consume, a_pray, a_equip, a_combat]`.
    pub fn from_slice(raw: &[usize]) -> Result<Self, LockstepGymError> {
        if raw.len() != 5 {
            return Err(LockstepGymError::InvalidActionHead {
                head: "tuple_len",
                value: raw.len(),
                arity: 5,
            });
        }
        for (idx, (name, &arity)) in ["move", "consume", "pray", "equip", "combat"]
            .into_iter()
            .zip(ACTION_HEAD_SIZES.iter())
            .enumerate()
        {
            check_head(name, raw[idx], arity)?;
        }
        Ok(Self {
            move_op: raw[0] as u8,
            consume_op: raw[1] as u8,
            pray_op: raw[2] as u8,
            equip_op: raw[3] as u8,
            combat_op: raw[4] as u8,
        })
    }

    /// Return the 5 head indices as `[u8; 5]`.
    pub const fn to_array(self) -> [u8; 5] {
        [
            self.move_op,
            self.consume_op,
            self.pray_op,
            self.equip_op,
            self.combat_op,
        ]
    }
}

fn check_head(head: &'static str, value: usize, arity: usize) -> Result<(), LockstepGymError> {
    if value >= arity {
        return Err(LockstepGymError::InvalidActionHead { head, value, arity });
    }
    Ok(())
}

/// Host-side combat & logout cooldown tracker (required because `%eat_delay`, `%action_delay`,
/// and `%lastcombat` have `transmit=no` in rev-289 `all.varp`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SlotCooldowns {
    /// Shared 274bot combat timing schedule.
    pub schedule: Schedule,
    /// Monotonic episode tick counter (`0` after `reset`, `1..` across `step`s).
    pub episode_tick: u16,
    /// Earliest episode tick when `%eat_delay` permits standard food (`consume.rs2:123-126`).
    pub eat_ready_at: u16,
    /// Earliest episode tick when prayer activation lock clears.
    pub prayer_ready_at: u16,
    /// Earliest episode tick when clean logout lock clears (`16` ticks after combat hit, `logout.rs2:26`).
    pub logout_ready_at: u16,
    /// Last local animation serial observed, used to detect fresh weapon swings and spell casts.
    pub last_anim_serial: Option<u32>,
    /// Most recent 5-head joint action dispatched on this slot (`ObsV3` previous-action feedback).
    pub last_action: GymAction,
    /// Episode tick of the most recent emitted attack or combat/freeze spell packet.
    pub last_attack_tick: Option<u16>,
    /// Earliest episode tick when local player freeze (`Bind`/`Snare`/`Entangle`) clears.
    pub self_frozen_until: u16,
    /// Last observed local player `spot_animation_stamp` to avoid re-arming one freeze impact.
    pub last_self_spot_stamp: i32,
    /// Per-remote-player freeze slots `(player_index, last_spot_stamp, frozen_until)` (`0` allocs).
    pub player_freezes: [(usize, i32, u16); 4],
}

impl SlotCooldowns {
    /// Advance `episode_tick` and update swing/cast/logout/freeze clocks from `snapshot`.
    pub fn observe_post_tick(&mut self, snapshot: &GameSnapshot, tables: &CombatTables) {
        self.schedule.unlock_observed(self.episode_tick);
        if snapshot.taking_damage()
            || snapshot
                .local_player()
                .is_some_and(|lp| lp.player.actor.in_combat)
        {
            self.logout_ready_at = self.episode_tick.wrapping_add(16);
        }
        self.observe_freeze_timers(snapshot);
        let Some(local) = snapshot.local_player() else {
            return;
        };
        let Some(anim) = local.animation_update else {
            return;
        };
        if self.last_anim_serial == Some(anim.serial) {
            return;
        }
        self.last_anim_serial = Some(anim.serial);
        if anim.sequence >= 0 {
            if let Some(rate) = observed_swing_rate(snapshot, tables, anim.sequence) {
                self.schedule.observe_swing(self.episode_tick, rate);
            }
        }
    }

    fn observe_freeze_timers(&mut self, snapshot: &GameSnapshot) {
        if let Some(local) = snapshot.local_player() {
            let actor = &local.player.actor;
            if actor.spot_animation_stamp != self.last_self_spot_stamp {
                if let Some(ticks) = freeze_ticks_for_spotanim(actor.spot_animation) {
                    self.last_self_spot_stamp = actor.spot_animation_stamp;
                    self.self_frozen_until = self.episode_tick.wrapping_add(ticks);
                }
            }
        }
        for p in snapshot.players() {
            let Some(ticks) = freeze_ticks_for_spotanim(p.actor.spot_animation) else {
                continue;
            };
            self.record_player_freeze(p.index, p.actor.spot_animation_stamp, ticks);
        }
    }

    fn record_player_freeze(&mut self, player_index: usize, stamp: i32, ticks: u16) {
        if let Some(entry) = self
            .player_freezes
            .iter_mut()
            .find(|e| e.0 == player_index && e.1 != 0)
        {
            if entry.1 != stamp {
                entry.1 = stamp;
                entry.2 = self.episode_tick.wrapping_add(ticks);
            }
            return;
        }
        let slot = self
            .player_freezes
            .iter()
            .position(|e| e.1 == 0 || reached(self.episode_tick, e.2))
            .unwrap_or(0);
        self.player_freezes[slot] = (player_index, stamp, self.episode_tick.wrapping_add(ticks));
    }

    /// Ticks elapsed since the last emitted attack or spell command (`0..=8`; `8` if none yet).
    pub fn ticks_since_attack(&self) -> u16 {
        self.last_attack_tick
            .map_or(8, |t| self.episode_tick.wrapping_sub(t).min(8))
    }

    /// Remaining local freeze ticks from `Bind`/`Snare`/`Entangle` (`0..=24`).
    pub fn self_frozen_rem(&self) -> u16 {
        if self.last_self_spot_stamp == 0 {
            0
        } else {
            rem_until(self.episode_tick, self.self_frozen_until, 24)
        }
    }

    /// Remaining freeze ticks on remote player `player_index` (`0..=24`).
    pub fn player_frozen_rem(&self, player_index: usize) -> u16 {
        self.player_freezes
            .iter()
            .find(|e| e.0 == player_index && e.1 != 0)
            .map_or(0, |e| rem_until(self.episode_tick, e.2, 24))
    }

    /// Remaining ticks on `%action_delay` (`0..=8`).
    pub fn attack_rem(&self) -> u16 {
        if !self.schedule.cycle.known || reached(self.episode_tick, self.schedule.cycle.deadline) {
            0
        } else {
            self.schedule
                .cycle
                .deadline
                .wrapping_sub(self.episode_tick)
                .min(8)
        }
    }

    /// Remaining ticks on `%eat_delay` (`0..=3`).
    pub fn eat_rem(&self) -> u16 {
        rem_until(self.episode_tick, self.eat_ready_at, 3)
    }

    /// Remaining ticks on `input_lock` / `p_delay` (`0..=3`).
    pub fn input_lock_rem(&self) -> u16 {
        if self.schedule.locked(self.episode_tick) {
            self.schedule
                .input_lock
                .wrapping_sub(self.episode_tick)
                .min(3)
        } else {
            0
        }
    }

    /// Remaining ticks on prayer cooldown (`0..=3`).
    pub fn prayer_rem(&self) -> u16 {
        rem_until(self.episode_tick, self.prayer_ready_at, 3)
    }

    /// Remaining ticks on combat logout lock (`0..=16`).
    pub fn logout_lock_rem(&self) -> u16 {
        rem_until(self.episode_tick, self.logout_ready_at, 16)
    }
}

// CONTENT: `spotanim.pack:180-182` & `magic_combat_spells.dbrow:317-355`:
// `bind_impact = 181` (8 ticks), `snare_impact = 180` (16 ticks), `entangle_impact = 179` (24 ticks).
const fn freeze_ticks_for_spotanim(spotanim: i32) -> Option<u16> {
    match spotanim {
        181 => Some(8),
        180 => Some(16),
        179 => Some(24),
        _ => None,
    }
}

fn rem_until(now: u16, deadline: u16, cap: u16) -> u16 {
    if deadline == 0 || reached(now, deadline) {
        0
    } else {
        deadline.wrapping_sub(now).min(cap)
    }
}

pub(super) fn weapon_rate_for(right_hand: Option<i32>, tables: &CombatTables) -> u8 {
    right_hand
        .and_then(|id| tables.weapon_style(id))
        .map_or(4, |ws| ws.attackrate)
}

fn observed_swing_rate(snapshot: &GameSnapshot, tables: &CombatTables, seq: i32) -> Option<u8> {
    if let Some(style) = tables.style_seq(seq) {
        // CONTENT: `pvp_magic.rs2:230` sets `%action_delay = add(map_clock, 5)` on every PvP spell cast.
        let rate = if style.bits() & StyleMask::MAGIC.bits() != 0 {
            5
        } else {
            weapon_rate_for(worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT), tables)
        };
        return Some(rate);
    }
    special_attack_swing_rate(snapshot, tables, seq)
}

fn special_attack_swing_rate(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    seq: i32,
) -> Option<u8> {
    let base_rate = weapon_rate_for(worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT), tables);
    for sp in tables.selected().special_weapons() {
        if sp.attribution.anim != Some(seq) {
            continue;
        }
        return match sp.effect {
            SpecialEffect::Instant { .. } => None,
            SpecialEffect::Damage {
                delay: ExtraDelay::NextDecisionPlusOne,
                ..
            } => Some(base_rate.saturating_add(1)),
            SpecialEffect::Damage { .. } | SpecialEffect::Shove { .. } => Some(base_rate),
        };
    }
    None
}

/// Receipt describing what the canonical intra-tick serializer emitted on a slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionDispatchReport {
    /// Count of `USER_EVENT`-category packets emitted (`0..=5`; excludes `NO_TIMEOUT`).
    pub user_events_emitted: u8,
    /// Whether `a_pray` emitted a prayer `IF_BUTTON`.
    pub pray_sent: bool,
    /// Number of consumable `OPHELD1` packets emitted (`0..=2`).
    pub consume_sent: u8,
    /// Number of equipment switch / spec-bar packets emitted (`0..=2`).
    pub switch_sent: u8,
    /// Whether the final movement or combat/magic/escape op emitted on this tick.
    pub terminal_op_sent: bool,
}

/// Borrowed per-slot collaborators for `decode_and_dispatch_action`.
pub struct ActionDispatchCtx<'a> {
    /// Live slot `Client` receiving encrypted packets.
    pub client: &'a mut Client,
    /// Current drained `GameSnapshot` for this slot.
    pub snapshot: &'a GameSnapshot,
    /// Immutable rev-289 combat tables.
    pub tables: &'a CombatTables,
    /// Mutable per-slot combat/logout cooldown schedule.
    pub cooldowns: &'a mut SlotCooldowns,
    /// Current Wilderness level at the ego tile (`0` outside Wilderness).
    pub wilderness_level: i32,
    /// Optional `NavWorld` for `a_move == 17` retreat routing.
    pub world: Option<&'a NavWorld>,
    /// Optional retreat anchor override (defaults to Wilderness ditch `z = 3519`).
    pub retreat_anchor: Option<WorldTile>,
    /// Optional friend-or-foe hard lockout set.
    pub friendly: Option<&'a FriendlySet>,
}

/// Refresh `Client::last_response` and `Client::last_outbound` so `SERVER_TIMEOUT` (15 s) and
/// wall-clock 1 s keepalive injection never trigger during policy pauses.
pub fn refresh_watchdog_timestamps(client: &mut Client) {
    client.refresh_watchdog(Instant::now());
}

/// Queue `ClientProt::NO_TIMEOUT` (0 body, 0 `USER_EVENT` budget) into `client.out`.
pub fn queue_no_timeout(client: &mut Client) -> Result<(), LockstepGymError> {
    refresh_watchdog_timestamps(client);
    Driver::finish_pending_packet(client);
    Driver::send_packet(client, &ProtSend::no_timeout())
        .map_err(|err| LockstepGymError::Packet(err.to_string()))?;
    Driver::finish_pending_packet(client);
    Ok(())
}

/// Emit `ClientProt::NO_TIMEOUT` followed by `action` in canonical rev-289 1-tick order:
/// `NO_TIMEOUT (0)` -> `equip_op (1..=2)` -> `pray_op (<=1)` -> `consume_op (<=2)` ->
/// `combat_op (1..=2)` -> `move_op (<=1, skipped when combat_op emitted)`.
pub fn decode_and_dispatch_action(
    action: GymAction,
    ctx: ActionDispatchCtx<'_>,
) -> Result<ActionDispatchReport, LockstepGymError> {
    decode_and_dispatch_action_with_target(action, ctx, None)
}

/// Emit `ClientProt::NO_TIMEOUT` followed by `action`, pinning `target_npc_id` into NPC rank 0.
pub fn decode_and_dispatch_action_with_target(
    action: GymAction,
    mut ctx: ActionDispatchCtx<'_>,
    target_npc_id: Option<i32>,
) -> Result<ActionDispatchReport, LockstepGymError> {
    queue_no_timeout(ctx.client)?;
    let mut report = ActionDispatchReport::default();
    if !ctx.snapshot.ingame() || ctx.snapshot.scene_state() != 2 {
        return Ok(report);
    }

    let mut effective_rhand = worn_obj_at_slot(ctx.snapshot, RIGHT_HAND_SLOT);
    if action.equip_op > 0 && ctx.cooldowns.input_lock_rem() == 0 {
        let (used, new_rhand) = dispatch_equip(
            action.equip_op,
            &mut ctx,
            MAX_USER_EVENTS_PER_TICK - report.user_events_emitted,
            effective_rhand,
        );
        effective_rhand = new_rhand;
        report.switch_sent = used;
        report.user_events_emitted += used;
    }

    if action.pray_op > 0
        && report.user_events_emitted < MAX_USER_EVENTS_PER_TICK
        && dispatch_prayer(action.pray_op, &mut ctx)
    {
        report.pray_sent = true;
        report.user_events_emitted += 1;
    }

    dispatch_consume_phase(action.consume_op, &mut ctx, &mut report, effective_rhand);
    dispatch_combat_and_move_phase(
        action,
        &mut ctx,
        &mut report,
        effective_rhand,
        target_npc_id,
    );
    ctx.cooldowns.last_action = action;
    Ok(report)
}

fn dispatch_consume_phase(
    consume_op: u8,
    ctx: &mut ActionDispatchCtx<'_>,
    report: &mut ActionDispatchReport,
    effective_rhand: Option<i32>,
) {
    let rem = MAX_USER_EVENTS_PER_TICK - report.user_events_emitted;
    if matches!(consume_op, 1 | 2) {
        let used = dispatch_food(consume_op, ctx, rem, effective_rhand);
        report.consume_sent += used;
        report.user_events_emitted += used;
    } else if matches!(consume_op, 3 | 4)
        && rem > 0
        && dispatch_potion(consume_op, ctx, effective_rhand)
    {
        report.consume_sent += 1;
        report.user_events_emitted += 1;
    }
}

fn dispatch_combat_and_move_phase(
    action: GymAction,
    ctx: &mut ActionDispatchCtx<'_>,
    report: &mut ActionDispatchReport,
    effective_rhand: Option<i32>,
    target_npc_id: Option<i32>,
) {
    let mut used_terminal = false;
    if action.combat_op > 0 && report.user_events_emitted < MAX_USER_EVENTS_PER_TICK {
        let rem = MAX_USER_EVENTS_PER_TICK - report.user_events_emitted;
        let used =
            dispatch_combat_or_escape(action.combat_op, ctx, rem, effective_rhand, target_npc_id);
        if used > 0 {
            report.user_events_emitted += used;
            report.terminal_op_sent = true;
            used_terminal = true;
        }
    }

    // ENGINE: `MoveClickHandler.ts:30-32` calls `player.clearPendingAction()` on `MOVE_GAMECLICK`,
    // so movement is emitted only when `combat_op` did not install an interaction on this tick.
    if !used_terminal
        && action.move_op > 0
        && ctx.cooldowns.input_lock_rem() == 0
        && report.user_events_emitted < MAX_USER_EVENTS_PER_TICK
        && dispatch_movement(action.move_op, ctx)
    {
        report.user_events_emitted += 1;
        report.terminal_op_sent = true;
    }
}

pub(super) fn send_if_button(client: &mut Client, component_id: i32) -> bool {
    ProtSend::if_button(component_id)
        .and_then(|pkt| Driver::send_packet(client, &pkt))
        .is_ok()
}

fn dispatch_prayer(pray_op: u8, ctx: &mut ActionDispatchCtx<'_>) -> bool {
    let Some((com_id, should_press)) = prayer_target_for_op(pray_op, ctx.snapshot, ctx.tables)
    else {
        return false;
    };
    if !should_press || !send_if_button(ctx.client, com_id) {
        return false;
    }
    ctx.cooldowns.prayer_ready_at = ctx.cooldowns.episode_tick.wrapping_add(1);
    true
}

fn prayer_target_for_op(
    pray_op: u8,
    snapshot: &GameSnapshot,
    tables: &CombatTables,
) -> Option<(i32, bool)> {
    match pray_op {
        1 => protect_prayer_target(snapshot, tables, 2),
        2 => protect_prayer_target(snapshot, tables, 1),
        3 => protect_prayer_target(snapshot, tables, 0),
        4 => {
            let (_, tier) = active_protect_varp(snapshot)?;
            let p = tables.prayer(PrayerRole::Protect, tier)?;
            Some((p.button_com, true))
        }
        5 => {
            let p = tables.selected().prayer_by_name("Protect Item")?;
            Some((p.button_com, true))
        }
        6 => {
            let (com, _) =
                best_offensive_prayer(tables, super::action_items::stat_base(snapshot, 5))?;
            Some((com, true))
        }
        _ => None,
    }
}

fn protect_prayer_target(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    tier: u8,
) -> Option<(i32, bool)> {
    let p = tables.prayer(PrayerRole::Protect, tier)?;
    Some((p.button_com, varp_value(snapshot, p.varp) == 0))
}

fn admit_food_eat(cooldowns: &mut SlotCooldowns, food: &FoodFact, rate: u8) {
    let tick = cooldowns.episode_tick;
    if let Some(delay) = food.eat_delay_arg {
        cooldowns.eat_ready_at = tick.wrapping_add((delay.max(0) as u16).saturating_add(1));
    }
    cooldowns
        .schedule
        .admitted(OpKind::Eat, tick, rate, true, InputEffect::Food(food));
}

fn click_held_op1(
    snapshot: &GameSnapshot,
    client: &mut Client,
    item: &api::snapshot::ItemView,
) -> bool {
    let mut inter = Interactions::new(snapshot, client);
    let res = inter.interact(OpTarget::Item(item), ActionSpec::Operation(1));
    if matches!(res, SendResult::Sent { .. }) {
        return true;
    }
    ProtSend::opheld1(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(client, &pkt))
        .is_ok()
}

fn dispatch_food(
    consume_op: u8,
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    effective_rhand: Option<i32>,
) -> u8 {
    if budget == 0 || ctx.cooldowns.input_lock_rem() > 0 {
        return 0;
    }
    let rate = weapon_rate_for(effective_rhand, ctx.tables);
    let mut sent = 0u8;
    if ctx.cooldowns.eat_rem() == 0 {
        if let Some((item, food)) = best_standard_food(ctx.snapshot, ctx.tables) {
            if click_held_op1(ctx.snapshot, ctx.client, item) {
                admit_food_eat(ctx.cooldowns, food, rate);
                sent += 1;
            }
        }
    }
    if consume_op == 2 && sent < budget {
        if let Some((combo_item, combo_food)) = first_combo_food(ctx.snapshot, ctx.tables) {
            if click_held_op1(ctx.snapshot, ctx.client, combo_item) {
                admit_food_eat(ctx.cooldowns, combo_food, rate);
                sent += 1;
            }
        }
    }
    sent
}

fn dispatch_potion(
    consume_op: u8,
    ctx: &mut ActionDispatchCtx<'_>,
    effective_rhand: Option<i32>,
) -> bool {
    if ctx.cooldowns.input_lock_rem() > 0 {
        return false;
    }
    let item = if consume_op == 3 {
        first_prayer_potion(ctx.snapshot, ctx.tables)
    } else {
        first_cure_or_boost_potion(ctx.snapshot, ctx.tables)
    };
    let Some(item) = item else {
        return false;
    };
    if !click_held_op1(ctx.snapshot, ctx.client, item) {
        return false;
    }
    let rate = weapon_rate_for(effective_rhand, ctx.tables);
    ctx.cooldowns.schedule.admitted(
        OpKind::Drink,
        ctx.cooldowns.episode_tick,
        rate,
        true,
        InputEffect::Standard,
    );
    true
}

fn wear_held_item(
    snapshot: &GameSnapshot,
    client: &mut Client,
    item: &api::snapshot::ItemView,
) -> bool {
    let mut inter = Interactions::new(snapshot, client);
    if matches!(
        inter.wear_at(item.def.id, Some(item.slot)),
        SendResult::Sent { .. }
    ) {
        return true;
    }
    ProtSend::opheld2(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(client, &pkt))
        .is_ok()
}

fn dispatch_equip(
    equip_op: u8,
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    current_rhand: Option<i32>,
) -> (u8, Option<i32>) {
    if budget == 0 {
        return (0, current_rhand);
    }
    let candidate = match equip_op {
        1 => best_melee_switch(ctx.snapshot, ctx.tables),
        2 => best_ranged_switch(ctx.snapshot, ctx.tables),
        3 => best_magic_switch(ctx.snapshot, ctx.tables),
        4 => return dispatch_spec_switch_and_arm(ctx, budget, current_rhand),
        _ => None,
    };
    match candidate {
        Some(it) if wear_held_item(ctx.snapshot, ctx.client, it) => (1, Some(it.def.id)),
        _ => (0, current_rhand),
    }
}

fn dispatch_spec_switch_and_arm(
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    current_rhand: Option<i32>,
) -> (u8, Option<i32>) {
    let mut used = 0u8;
    let mut rhand = current_rhand;
    let mut equipped_new = false;
    let mut tab = rhand
        .and_then(|id| ctx.tables.selected().special_weapon(id))
        .map(|sp| sp.tab);
    if let Some((item, spec)) =
        select_inventory_spec_switch(ctx.snapshot, ctx.tables, rhand, ctx.wilderness_level)
    {
        if wear_held_item(ctx.snapshot, ctx.client, item) {
            used += 1;
            rhand = Some(item.def.id);
            tab = Some(spec.tab);
            equipped_new = true;
        }
    }
    // CONTENT: `equip.rs2:97-99` resets `%sa_attack = ^false` whenever a `specwep` is unequipped.
    let need_arm = equipped_new || varp_value(ctx.snapshot, 301) == 0;
    if used < budget && need_arm {
        if let Some(button) = tab.and_then(|t| ctx.tables.selected().special_button(t)) {
            if send_if_button(ctx.client, button) {
                used += 1;
            }
        }
    }
    (used, rhand)
}
