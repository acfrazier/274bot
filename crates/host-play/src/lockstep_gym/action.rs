//! `MultiDiscrete([18, 5, 7, 17])` action space, `[bool; 47]` legality mask, host-side combat
//! cooldown schedule, and canonical rev-289 intra-tick serializer (`<= 5` `USER_EVENT`s + `NO_TIMEOUT`).

use api::interact::{self, ActionSpec, Driver, Interactions, OpTarget, SendResult};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use nav_planner::world::NavWorld;
use script::combat::schedule::{reached, InputEffect, OpKind, Schedule};
use script::combat::tables::{FoodFact, PrayerRole, StyleMask};
use script::combat::{attack_label, CombatTables};

use super::action_items::{
    available_escape_teleport, best_melee_switch, best_ranged_switch, best_spec_switch,
    best_standard_food, first_charged_glory, first_combo_food, first_cure_or_boost_potion,
    first_prayer_potion, npc_is_attackable, sorted_nearby_npcs, sorted_nearby_players, varp_value,
    worn_obj_at_slot,
};
pub use super::action_mask::compute_action_mask;
pub(crate) use super::action_mask::player_attackable;
use super::action_mask::{active_protect_varp, best_offensive_prayer};
use super::observer::queue_no_timeout;
use super::LockstepGymError;

/// Multi-discrete head cardinalities `[a_move, a_consume, a_pray, a_combat]`.
pub const ACTION_HEAD_SIZES: [usize; 4] = [18, 5, 7, 17];

/// Flattened boolean action-mask length (`18 + 5 + 7 + 17 = 47`).
pub const ACTION_MASK_LEN: usize = 47;

/// Lost City rev-289 per-tick `ClientGameProtCategory.USER_EVENT` decode ceiling (`NetworkPlayer.ts:69`).
pub const MAX_USER_EVENTS_PER_TICK: u8 = 5;

const STEP_DIRS: [(i32, i32); 8] = [
    (0, 1),
    (1, 1),
    (1, 0),
    (1, -1),
    (0, -1),
    (-1, -1),
    (-1, 0),
    (-1, 1),
];

/// Validated joint action in `MultiDiscrete([18, 5, 7, 17])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct GymAction {
    /// Movement head (`0`: hold, `1..=8`: 1-tile walk, `9..=16`: 2-tile run, `17`: retreat step).
    pub move_op: u8,
    /// Consumable head (`0`: none, `1`: eat food, `2`: combo eat, `3`: prayer pot, `4`: cure/boost pot).
    pub consume_op: u8,
    /// Prayer head (`0`: noop, `1..=3`: prot melee/missiles/magic, `4`: prots off, `5`: prot item, `6`: offensive).
    pub pray_op: u8,
    /// Combat/escape head (`0`: none, `1..=4`: attack player, `5..=10`: attack NPC, `11..=13`: switch/spec, `14..=16`: tele/glory/logout).
    pub combat_op: u8,
}

impl GymAction {
    /// Canonical all-zero hold action (still emits `ClientProt::NO_TIMEOUT` on the wire).
    pub const NOOP: Self = Self {
        move_op: 0,
        consume_op: 0,
        pray_op: 0,
        combat_op: 0,
    };

    /// Validate a 4-head discrete action against `MultiDiscrete([18, 5, 7, 17])`.
    pub fn new(
        move_op: u8,
        consume_op: u8,
        pray_op: u8,
        combat_op: u8,
    ) -> Result<Self, LockstepGymError> {
        check_head("move", usize::from(move_op), ACTION_HEAD_SIZES[0])?;
        check_head("consume", usize::from(consume_op), ACTION_HEAD_SIZES[1])?;
        check_head("pray", usize::from(pray_op), ACTION_HEAD_SIZES[2])?;
        check_head("combat", usize::from(combat_op), ACTION_HEAD_SIZES[3])?;
        Ok(Self {
            move_op,
            consume_op,
            pray_op,
            combat_op,
        })
    }

    /// Parse a 4-element index slice `[a_move, a_consume, a_pray, a_combat]`.
    pub fn from_slice(raw: &[usize]) -> Result<Self, LockstepGymError> {
        if raw.len() != 4 {
            return Err(LockstepGymError::InvalidActionHead {
                head: "tuple_len",
                value: raw.len(),
                arity: 4,
            });
        }
        check_head("move", raw[0], ACTION_HEAD_SIZES[0])?;
        check_head("consume", raw[1], ACTION_HEAD_SIZES[1])?;
        check_head("pray", raw[2], ACTION_HEAD_SIZES[2])?;
        check_head("combat", raw[3], ACTION_HEAD_SIZES[3])?;
        Ok(Self {
            move_op: raw[0] as u8,
            consume_op: raw[1] as u8,
            pray_op: raw[2] as u8,
            combat_op: raw[3] as u8,
        })
    }

    /// Return the 4 head indices as `[u8; 4]`.
    pub const fn to_array(self) -> [u8; 4] {
        [self.move_op, self.consume_op, self.pray_op, self.combat_op]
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
    /// Last local animation serial observed, used to detect fresh weapon swings.
    pub last_anim_serial: Option<u32>,
}

impl SlotCooldowns {
    /// Advance `episode_tick` and update swing/logout clocks from the newly drained `snapshot`.
    pub fn observe_post_tick(&mut self, snapshot: &GameSnapshot, tables: &CombatTables) {
        self.schedule.unlock_observed(self.episode_tick);
        if snapshot.taking_damage()
            || snapshot
                .local_player()
                .is_some_and(|lp| lp.player.actor.in_combat)
        {
            self.logout_ready_at = self.episode_tick.wrapping_add(16);
        }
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
        if anim.sequence >= 0 && tables.style_seq(anim.sequence).is_some() {
            let rate = current_weapon_rate(snapshot, tables);
            self.schedule.observe_swing(self.episode_tick, rate);
        }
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

fn rem_until(now: u16, deadline: u16, cap: u16) -> u16 {
    if deadline == 0 || reached(now, deadline) {
        0
    } else {
        deadline.wrapping_sub(now).min(cap)
    }
}

fn current_weapon_rate(snapshot: &GameSnapshot, tables: &CombatTables) -> u8 {
    worn_obj_at_slot(snapshot, 3)
        .and_then(|id| tables.weapon_style(id))
        .map_or(4, |ws| ws.attackrate)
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
    /// Whether the final movement or combat/escape op emitted on this tick.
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
}

/// Emit `ClientProt::NO_TIMEOUT` followed by `action` in canonical rev-289 intra-tick order:
/// `NO_TIMEOUT (0)` -> `a_pray (<=1)` -> `a_consume in {1,2} (<=2)` -> `a_combat in {11..=13} (<=2)`
/// -> `{a_consume in {3,4} (1) | a_combat in {1..=10,14..=16} (1..2) + optional a_move (1)}`.
pub fn decode_and_dispatch_action(
    action: GymAction,
    mut ctx: ActionDispatchCtx<'_>,
) -> Result<ActionDispatchReport, LockstepGymError> {
    queue_no_timeout(ctx.client)?;
    let mut report = ActionDispatchReport::default();
    if !ctx.snapshot.ingame() || ctx.snapshot.scene_state() != 2 {
        return Ok(report);
    }

    if action.pray_op > 0
        && report.user_events_emitted < MAX_USER_EVENTS_PER_TICK
        && dispatch_prayer(action.pray_op, &mut ctx)
    {
        report.pray_sent = true;
        report.user_events_emitted += 1;
    }

    if matches!(action.consume_op, 1 | 2) {
        let used = dispatch_food(
            action.consume_op,
            &mut ctx,
            MAX_USER_EVENTS_PER_TICK - report.user_events_emitted,
        );
        report.consume_sent = used;
        report.user_events_emitted += used;
    }

    if (11..=13).contains(&action.combat_op) {
        let used = dispatch_switch(
            action.combat_op,
            &mut ctx,
            MAX_USER_EVENTS_PER_TICK - report.user_events_emitted,
        );
        report.switch_sent = used;
        report.user_events_emitted += used;
    }

    dispatch_terminal_phase(action, &mut ctx, &mut report);
    Ok(report)
}

fn dispatch_terminal_phase(
    action: GymAction,
    ctx: &mut ActionDispatchCtx<'_>,
    report: &mut ActionDispatchReport,
) {
    if matches!(action.consume_op, 3 | 4) {
        if report.user_events_emitted < MAX_USER_EVENTS_PER_TICK
            && dispatch_potion(action.consume_op, ctx)
        {
            report.consume_sent += 1;
            report.user_events_emitted += 1;
        }
        return;
    }

    let mut used_movement_or_interaction = false;
    if matches!(action.combat_op, 1..=10 | 14..=16) {
        let rem = MAX_USER_EVENTS_PER_TICK - report.user_events_emitted;
        let used = dispatch_combat_or_escape(action.combat_op, ctx, rem);
        if used > 0 {
            report.user_events_emitted += used;
            report.terminal_op_sent = true;
            used_movement_or_interaction = true;
        }
    }

    if !used_movement_or_interaction
        && action.move_op > 0
        && report.user_events_emitted < MAX_USER_EVENTS_PER_TICK
        && dispatch_movement(action.move_op, ctx)
    {
        report.user_events_emitted += 1;
        report.terminal_op_sent = true;
    }
}

fn send_if_button(client: &mut Client, component_id: i32) -> bool {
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

fn dispatch_food(consume_op: u8, ctx: &mut ActionDispatchCtx<'_>, budget: u8) -> u8 {
    if budget == 0 || ctx.cooldowns.input_lock_rem() > 0 {
        return 0;
    }
    let rate = current_weapon_rate(ctx.snapshot, ctx.tables);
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

fn dispatch_potion(consume_op: u8, ctx: &mut ActionDispatchCtx<'_>) -> bool {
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
    let rate = current_weapon_rate(ctx.snapshot, ctx.tables);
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

fn dispatch_switch(combat_op: u8, ctx: &mut ActionDispatchCtx<'_>, budget: u8) -> u8 {
    if budget == 0 {
        return 0;
    }
    match combat_op {
        11 => best_melee_switch(ctx.snapshot, ctx.tables)
            .filter(|it| wear_held_item(ctx.snapshot, ctx.client, it))
            .map_or(0, |_| 1),
        12 => best_ranged_switch(ctx.snapshot, ctx.tables)
            .filter(|it| wear_held_item(ctx.snapshot, ctx.client, it))
            .map_or(0, |_| 1),
        13 => dispatch_spec_switch_and_arm(ctx, budget),
        _ => 0,
    }
}

fn dispatch_spec_switch_and_arm(ctx: &mut ActionDispatchCtx<'_>, budget: u8) -> u8 {
    let mut used = 0u8;
    let mut tab = worn_obj_at_slot(ctx.snapshot, 3)
        .and_then(|id| ctx.tables.selected().special_weapon(id))
        .map(|sp| sp.tab);
    if let Some((item, spec)) = best_spec_switch(ctx.snapshot, ctx.tables) {
        if wear_held_item(ctx.snapshot, ctx.client, item) {
            used += 1;
            tab = Some(spec.tab);
        }
    }
    if used < budget && varp_value(ctx.snapshot, 301) == 0 {
        if let Some(button) = tab.and_then(|t| ctx.tables.selected().special_button(t)) {
            if send_if_button(ctx.client, button) {
                used += 1;
            }
        }
    }
    used
}

fn dispatch_combat_or_escape(combat_op: u8, ctx: &mut ActionDispatchCtx<'_>, budget: u8) -> u8 {
    match combat_op {
        1..=4 if budget >= 2 => dispatch_attack_player(usize::from(combat_op - 1), ctx),
        5..=10 if budget >= 2 => dispatch_attack_npc(usize::from(combat_op - 5), ctx),
        14 if budget >= 1 && ctx.wilderness_level <= 20 => {
            available_escape_teleport(ctx.snapshot, ctx.tables)
                .filter(|sp| send_if_button(ctx.client, sp.component_id))
                .map_or(0, |_| 1)
        }
        15 if budget >= 1 && ctx.wilderness_level <= 30 => dispatch_rub_glory(ctx),
        16 if budget >= 1 && ctx.cooldowns.logout_lock_rem() == 0 => {
            u8::from(send_if_button(ctx.client, 2458))
        }
        _ => 0,
    }
}

fn dispatch_attack_player(rank: usize, ctx: &mut ActionDispatchCtx<'_>) -> u8 {
    let players = sorted_nearby_players(ctx.snapshot);
    let Some(target) = players.get(rank).copied() else {
        return 0;
    };
    if !player_attackable(ctx.snapshot, target, ctx.wilderness_level) {
        return 0;
    }
    let Some(label) = attack_label(&target.actor.actions) else {
        return 0;
    };
    let mut inter = Interactions::new(ctx.snapshot, ctx.client);
    let sent = matches!(
        inter.interact(
            OpTarget::Player(target),
            ActionSpec::Label(label.to_owned())
        ),
        SendResult::Sent { .. }
    );
    record_attack_admission(sent, ctx)
}

fn dispatch_attack_npc(rank: usize, ctx: &mut ActionDispatchCtx<'_>) -> u8 {
    let npcs = sorted_nearby_npcs(ctx.snapshot, ctx.tables);
    let Some(target) = npcs.get(rank).copied() else {
        return 0;
    };
    if !npc_is_attackable(target, ctx.tables) {
        return 0;
    }
    let mut inter = Interactions::new(ctx.snapshot, ctx.client);
    let sent = matches!(
        inter.interact(
            OpTarget::Npc(target),
            ActionSpec::Label("Attack".to_owned())
        ),
        SendResult::Sent { .. }
    );
    record_attack_admission(sent, ctx)
}

fn record_attack_admission(sent: bool, ctx: &mut ActionDispatchCtx<'_>) -> u8 {
    if !sent {
        return 0;
    }
    let rate = current_weapon_rate(ctx.snapshot, ctx.tables);
    let is_ranged = worn_obj_at_slot(ctx.snapshot, 3)
        .and_then(|id| ctx.tables.weapon_style(id))
        .is_some_and(|ws| ws.style & StyleMask::RANGED.bits() != 0);
    let effect = if is_ranged {
        InputEffect::RangedAttack
    } else {
        InputEffect::Standard
    };
    ctx.cooldowns.schedule.admitted(
        OpKind::Attack,
        ctx.cooldowns.episode_tick,
        rate,
        true,
        effect,
    );
    2
}

fn dispatch_rub_glory(ctx: &mut ActionDispatchCtx<'_>) -> u8 {
    let Some(item) = first_charged_glory(ctx.snapshot, ctx.tables) else {
        return 0;
    };
    let mut inter = Interactions::new(ctx.snapshot, ctx.client);
    let sent = matches!(
        inter.interact(OpTarget::Item(item), ActionSpec::Label("Rub".to_owned())),
        SendResult::Sent { .. }
    ) || ProtSend::opheld4(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(ctx.client, &pkt))
        .is_ok();
    u8::from(sent)
}

fn dispatch_movement(move_op: u8, ctx: &mut ActionDispatchCtx<'_>) -> bool {
    let Some((x, z, level)) = ctx.snapshot.tile() else {
        return false;
    };
    let (tx, tz, ctrl_run) = match move_op {
        1..=8 => {
            let (dx, dz) = STEP_DIRS[usize::from(move_op - 1)];
            (x + dx, z + dz, false)
        }
        9..=16 => {
            let (dx, dz) = STEP_DIRS[usize::from(move_op - 9)];
            (x + 2 * dx, z + 2 * dz, true)
        }
        17 => {
            let dest =
                retreat_step_target(WorldTile::new(x, z, level), ctx.retreat_anchor, ctx.world);
            (dest.x, dest.z, true)
        }
        _ => return false,
    };
    let prev_ctrl = ctx.client.shell.key_held[5];
    ctx.client.shell.key_held[5] = i32::from(ctrl_run);
    let sent = interact::walk_nearest(ctx.client, tx, tz);
    ctx.client.shell.key_held[5] = prev_ctrl;
    sent
}

fn retreat_step_target(
    here: WorldTile,
    anchor: Option<WorldTile>,
    world: Option<&NavWorld>,
) -> WorldTile {
    let goal = anchor.unwrap_or_else(|| WorldTile::new(here.x, 3519, here.level));
    let dx = (goal.x - here.x).clamp(-2, 2);
    let dz = (goal.z - here.z).clamp(-2, 2);
    let cand = WorldTile::new(here.x + dx, here.z + dz, here.level);
    if let Some(nav_world) = world {
        if nav_world.collision.walkable(cand) {
            return cand;
        }
        return nav_world
            .collision
            .nearest_walkable(cand, dx.signum(), dz.signum());
    }
    cand
}
