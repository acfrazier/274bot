//! Combat, `OPPLAYERT` PvP magic, Wilderness escape, and movement packet emission for
//! Action Space `v3` (`crates/host-play/src/lockstep_gym/action.rs`).

use api::interact::{self, ActionSpec, Driver, Interactions, OpTarget, SendResult};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::attack_label;
use script::combat::schedule::{InputEffect, OpKind};
use script::combat::tables::StyleMask;

use super::action::{
    player_attackable_with_friendly, send_if_button, weapon_rate_for, ActionDispatchCtx,
    COMBAT_OP_CAST_COMBAT, COMBAT_OP_CAST_FREEZE, COMBAT_OP_CLEAN_LOGOUT, COMBAT_OP_ESCAPE_TELE,
    COMBAT_OP_RUB_GLORY,
};
use super::action_items::{
    available_escape_teleport, first_charged_glory, npc_is_attackable,
    sorted_nearby_npcs_for_target, sorted_nearby_players_with_friendly,
};
use super::action_spells::{best_pvp_combat_spell, best_pvp_freeze_spell};

/// Sentinel returned by [`dispatch_combat_or_escape`] when manual PvE spellcasting skips
/// re-sending `opnpct` during its 5-tick cast cooldown (`opnpct` clears `actor.target` after firing).
pub(super) const MAGIC_COOLDOWN_HOLD: u8 = u8::MAX;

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

pub(super) fn dispatch_combat_or_escape(
    combat_op: u8,
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    effective_rhand: Option<i32>,
    target_npc_id: Option<i32>,
) -> u8 {
    if combat_op == COMBAT_OP_CLEAN_LOGOUT && budget >= 1 && ctx.cooldowns.logout_lock_rem() == 0 {
        return u8::from(send_if_button(ctx.client, 2458));
    }
    if budget == 0 || ctx.cooldowns.input_lock_rem() > 0 {
        return 0;
    }
    match combat_op {
        1..=4 => dispatch_attack_player(usize::from(combat_op - 1), ctx, budget, effective_rhand),
        5..=10 => dispatch_attack_npc(
            usize::from(combat_op - 5),
            ctx,
            budget,
            effective_rhand,
            target_npc_id,
        ),
        COMBAT_OP_CAST_COMBAT => dispatch_pvp_spell(ctx, effective_rhand, false),
        COMBAT_OP_CAST_FREEZE => dispatch_pvp_spell(ctx, effective_rhand, true),
        COMBAT_OP_ESCAPE_TELE if ctx.wilderness_level <= 20 => {
            available_escape_teleport(ctx.snapshot, ctx.tables)
                .filter(|sp| send_if_button(ctx.client, sp.component_id))
                .map_or(0, |_| 1)
        }
        COMBAT_OP_RUB_GLORY if ctx.wilderness_level <= 30 => dispatch_rub_glory(ctx),
        _ => 0,
    }
}

fn dispatch_attack_player(
    rank: usize,
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    effective_rhand: Option<i32>,
) -> u8 {
    let players = sorted_nearby_players_with_friendly(ctx.snapshot, ctx.friendly);
    let Some(target) = players.get(rank).copied() else {
        return 0;
    };
    if !player_attackable_with_friendly(ctx.snapshot, target, ctx.wilderness_level, ctx.friendly) {
        return 0;
    }
    let Some(label) = attack_label(&target.actor.actions) else {
        return 0;
    };
    let used = emit_player_attack_packets(ctx.snapshot, ctx.client, target, label, budget);
    record_attack_admission(used, effective_rhand, false, ctx)
}

fn emit_player_attack_packets(
    snapshot: &GameSnapshot,
    client: &mut Client,
    target: &api::snapshot::PlayerView,
    label: &str,
    _budget: u8,
) -> u8 {
    if snapshot.attached() {
        let Some(op_idx) = action_slot_of(&target.actor.actions, label) else {
            return 0;
        };
        return u8::from(
            player_operation_packet(op_idx, target.index as i32)
                .and_then(|pkt| Driver::send_packet(client, &pkt))
                .is_ok(),
        );
    }
    u8::from(
        ProtSend::opplayer2(target.index as i32)
            .and_then(|pkt| Driver::send_packet(client, &pkt))
            .is_ok(),
    )
}

fn player_operation_packet(op_idx: i32, index: i32) -> Result<ProtSend, api::prot::PacketError> {
    match op_idx {
        1 => ProtSend::opplayer1(index),
        2 => ProtSend::opplayer2(index),
        3 => ProtSend::opplayer3(index),
        4 => ProtSend::opplayer4(index),
        _ => ProtSend::opplayer5(index),
    }
}

fn dispatch_attack_npc(
    rank: usize,
    ctx: &mut ActionDispatchCtx<'_>,
    budget: u8,
    effective_rhand: Option<i32>,
    target_npc_id: Option<i32>,
) -> u8 {
    let npcs = sorted_nearby_npcs_for_target(ctx.snapshot, ctx.tables, target_npc_id);
    let Some(target) = npcs.get(rank).copied() else {
        return 0;
    };
    if !npc_is_attackable(target, ctx.tables) {
        return 0;
    }
    if should_cast_pve_magic(ctx, effective_rhand) {
        if let Some(com_id) = best_pvp_combat_spell(ctx.snapshot, ctx.tables, effective_rhand) {
            if ctx.cooldowns.attack_rem() > 0 {
                return MAGIC_COOLDOWN_HOLD;
            }
            let used = u8::from(
                ProtSend::opnpct(target.index as i32, com_id)
                    .and_then(|pkt| Driver::send_packet(ctx.client, &pkt))
                    .is_ok(),
            );
            return record_attack_admission(used, effective_rhand, true, ctx);
        }
    }
    let used = emit_npc_attack_packets(ctx.snapshot, ctx.client, target, budget);
    record_attack_admission(used, effective_rhand, false, ctx)
}

fn should_cast_pve_magic(ctx: &ActionDispatchCtx<'_>, effective_rhand: Option<i32>) -> bool {
    if super::obs_v3::autocast_is_armed(ctx.snapshot, ctx.tables) && effective_rhand.is_some() {
        return false;
    }
    let Some(id) = effective_rhand else {
        return true;
    };
    ctx.tables.selected().staves().iter().any(|s| s.id == id)
        || ctx
            .tables
            .weapon_style(id)
            .is_some_and(|ws| ws.style & StyleMask::MAGIC.bits() != 0)
}

/// Send the attack on `target`. An attached slot goes only through the
/// engine's verified `"Attack"` operation slot (never guessing `OPNPC2` on a
/// non-attackable NPC), and sends the 1-packet `OPNPC` directly without
/// `Client::do_action`'s `tryMove(1, 1)` SW-corner walk so live combat matches
/// `lockstep_gym` training and never pulls ranged or multi-tile boss spacing
/// back onto the NPC's south-west tile. Only an unattached (offline test) slot
/// sends `OPNPC2` unchecked.
pub(super) fn emit_npc_attack_packets(
    snapshot: &GameSnapshot,
    client: &mut Client,
    target: &api::snapshot::NpcView,
    _budget: u8,
) -> u8 {
    if snapshot.attached() {
        let Some(op_idx) = action_slot_of(&target.actions, "Attack") else {
            return 0;
        };
        return u8::from(
            npc_operation_packet(op_idx, target.index as i32)
                .and_then(|pkt| Driver::send_packet(client, &pkt))
                .is_ok(),
        );
    }
    u8::from(
        ProtSend::opnpc2(target.index as i32)
            .and_then(|pkt| Driver::send_packet(client, &pkt))
            .is_ok(),
    )
}

fn npc_operation_packet(op_idx: i32, index: i32) -> Result<ProtSend, api::prot::PacketError> {
    match op_idx {
        1 => ProtSend::opnpc1(index),
        2 => ProtSend::opnpc2(index),
        3 => ProtSend::opnpc3(index),
        4 => ProtSend::opnpc4(index),
        _ => ProtSend::opnpc5(index),
    }
}

fn action_slot_of(actions: &[Option<String>], want: &str) -> Option<i32> {
    for (idx, entry) in actions.iter().enumerate() {
        if let Some(label) = entry.as_deref() {
            if label.eq_ignore_ascii_case(want) {
                return i32::try_from(idx + 1).ok();
            }
        }
    }
    None
}

fn dispatch_pvp_spell(
    ctx: &mut ActionDispatchCtx<'_>,
    effective_rhand: Option<i32>,
    freeze: bool,
) -> u8 {
    let players = sorted_nearby_players_with_friendly(ctx.snapshot, ctx.friendly);
    let Some(&target) = players.first() else {
        return 0;
    };
    if !player_attackable_with_friendly(ctx.snapshot, target, ctx.wilderness_level, ctx.friendly) {
        return 0;
    }
    let spell_com = if freeze {
        best_pvp_freeze_spell(ctx.snapshot, ctx.tables, effective_rhand)
    } else {
        best_pvp_combat_spell(ctx.snapshot, ctx.tables, effective_rhand)
    };
    let Some(com_id) = spell_com else {
        return 0;
    };
    let sent = u8::from(
        ProtSend::opplayert(target.index as i32, com_id)
            .and_then(|pkt| Driver::send_packet(ctx.client, &pkt))
            .is_ok(),
    );
    record_attack_admission(sent, effective_rhand, true, ctx)
}

fn record_attack_admission(
    sent: u8,
    effective_rhand: Option<i32>,
    is_magic_cast: bool,
    ctx: &mut ActionDispatchCtx<'_>,
) -> u8 {
    if sent == 0 {
        return 0;
    }
    let rate = if is_magic_cast {
        5
    } else {
        weapon_rate_for(effective_rhand, ctx.tables)
    };
    let is_ranged = !is_magic_cast
        && effective_rhand
            .and_then(|id| ctx.tables.weapon_style(id))
            .is_some_and(|ws| ws.style & StyleMask::RANGED.bits() != 0);
    let effect = if is_ranged {
        InputEffect::RangedAttack
    } else {
        InputEffect::Standard
    };
    ctx.cooldowns.last_attack_tick = Some(ctx.cooldowns.episode_tick);
    ctx.cooldowns.schedule.admitted(
        OpKind::Attack,
        ctx.cooldowns.episode_tick,
        rate,
        true,
        effect,
    );
    sent
}

fn dispatch_rub_glory(ctx: &mut ActionDispatchCtx<'_>) -> u8 {
    let Some(item) = first_charged_glory(ctx.snapshot, ctx.tables) else {
        return 0;
    };
    let mut inter = Interactions::new(ctx.snapshot, ctx.client);
    let sent = matches!(
        inter.interact(OpTarget::Item(item), ActionSpec::Operation(4)),
        SendResult::Sent { .. }
    ) || ProtSend::opheld4(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(ctx.client, &pkt))
        .is_ok();
    u8::from(sent)
}

pub(super) fn dispatch_movement(move_op: u8, ctx: &mut ActionDispatchCtx<'_>) -> bool {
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
    let prev_ctrl = ctx.client.input_shell().key_held[5];
    ctx.client.input_shell_mut().key_held[5] = i32::from(ctrl_run);
    let sent = interact::walk_nearest(ctx.client, tx, tz);
    ctx.client.input_shell_mut().key_held[5] = prev_ctrl;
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
