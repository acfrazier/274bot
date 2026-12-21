//! Concurrent initial login, post-logout re-login with `LoginThread` save-flush retry, and
//! `playerLoop` reset-spec alignment for [`super::driver::LockstepGymEnv`].

use std::borrow::Cow;
use std::time::{Duration, Instant};

use crate::{Pump, SlotInput};
use api::snapshot::GameSnapshot;
use client_adapter::Client;
use serde_json::Value;

use crate::SharedClientTemplate;

use super::action::SlotCooldowns;
use super::action_items::{stat_base, stat_effective};
use super::driver::{LockstepSlot, LockstepSlotConfig};
use super::observer::{self, SyncTarget};
use super::rpc::{out_bytes_for_slot, LockstepRpcClient, WaitLoginReply};
use super::LockstepGymError;

const LOGOUT_FLUSH_RETRY_SLEEP: Duration = Duration::from_millis(5);

#[derive(Clone, Copy)]
struct ConnectedPreState {
    idx: usize,
    bytes_in: u64,
    pi: u64,
    ni: u64,
}

pub(crate) fn login_clients_concurrently(
    rpc: &mut LockstepRpcClient,
    template: &SharedClientTemplate,
    slot_configs: &[LockstepSlotConfig],
    timeout: Duration,
) -> Result<(Vec<Client>, WaitLoginReply), LockstepGymError> {
    let mut prepared = prepare_headless_clients(template, slot_configs)?;
    let targets: Vec<usize> = (1..=slot_configs.len()).collect();
    let (reply, login_error) = std::thread::scope(|scope| {
        run_scoped_initial_login(scope, rpc, &mut prepared, slot_configs, &targets, timeout)
    })?;
    if let Some(msg) = login_error {
        return Err(LockstepGymError::Setup(msg));
    }
    Ok((prepared, reply))
}

fn prepare_headless_clients(
    template: &SharedClientTemplate,
    slot_configs: &[LockstepSlotConfig],
) -> Result<Vec<Client>, LockstepGymError> {
    let mut prepared = Vec::with_capacity(slot_configs.len());
    for cfg in slot_configs {
        let mut client = template
            .prepare_client(cfg.uid, false)
            .map_err(LockstepGymError::Setup)?;
        client.set_draw(false);
        client.set_external_reconnect_owner(true);
        client.maininit();
        if client.error_loading() {
            return Err(LockstepGymError::Setup(format!(
                "client maininit failed for `{}`: {}",
                cfg.username,
                client.last_progress_message()
            )));
        }
        prepared.push(client);
    }
    Ok(prepared)
}

fn run_scoped_initial_login<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    rpc: &'env mut LockstepRpcClient,
    prepared: &mut [Client],
    slot_configs: &[LockstepSlotConfig],
    targets: &'env [usize],
    timeout: Duration,
) -> Result<(WaitLoginReply, Option<String>), LockstepGymError> {
    let waiter = scope.spawn(move || wait_login_targets(rpc, targets));
    let mut err_msg = None;
    for (client, cfg) in prepared.iter_mut().zip(slot_configs.iter()) {
        if let Err(msg) = login_with_save_flush_retry(client, &cfg.username, &cfg.password, timeout)
        {
            err_msg = Some(msg);
            break;
        }
    }
    let reply = waiter
        .join()
        .map_err(|_| LockstepGymError::Setup("wait_login worker panicked".to_owned()))??;
    Ok((reply, err_msg))
}

fn wait_login_targets(
    rpc: &mut LockstepRpcClient,
    targets: &[usize],
) -> Result<WaitLoginReply, LockstepGymError> {
    let mut last = None;
    for &count in targets {
        last = Some(rpc.wait_login(count)?);
    }
    last.ok_or_else(|| LockstepGymError::Setup("empty wait_login batch".to_owned()))
}

fn login_with_save_flush_retry(
    client: &mut Client,
    username: &str,
    password: &str,
    timeout: Duration,
) -> Result<(), String> {
    // ENGINE: World.ts:850-859,2308-2313 rejects re-login with code 5 until LoginThread finishes
    // writing the previous session's `.sav` and posts `player_logout` back to `onLoginMessage`.
    let deadline = Instant::now() + timeout;
    loop {
        match client.login_session(username, password, false) {
            Ok(()) => return Ok(()),
            Err(err) if err.code == 5 && Instant::now() < deadline => {
                std::thread::sleep(LOGOUT_FLUSH_RETRY_SLEEP);
            }
            Err(err) => return Err(format!("login `{username}` failed: {err:?}")),
        }
    }
}

pub(crate) fn initialize_logged_in_slots(
    clients: Vec<Client>,
    slot_configs: &[LockstepSlotConfig],
    login_reply: &WaitLoginReply,
    timeout: Duration,
) -> Result<Vec<LockstepSlot>, LockstepGymError> {
    let mut slots = Vec::with_capacity(clients.len());
    for (idx, (mut client, cfg)) in clients.into_iter().zip(slot_configs.iter()).enumerate() {
        let slot_input = SlotInput::new();
        let wire_observer = observer::bind_lockstep_observer(&mut client, &slot_input);
        let start_gens = client.api_session_start_gens();
        let mut pump = Pump::from_gens(start_gens);
        let mut snapshot = GameSnapshot::new();
        let fallback_slot = login_reply
            .slots
            .get(idx)
            .copied()
            .unwrap_or((idx as i32) + 1);
        let target_bytes = login_reply
            .out_bytes
            .get(&fallback_slot.to_string())
            .copied()
            .unwrap_or(0);
        observer::poll_client_until_synced(
            &cfg.username,
            &mut client,
            &mut pump,
            &mut snapshot,
            SyncTarget {
                target_out_bytes: target_bytes,
                target_player_info: start_gens.player_info + 1,
                target_npc_info: start_gens.npc_info + 1,
                require_scene_ready: true,
            },
            timeout,
        )?;
        let server_slot = resolved_server_slot(&snapshot, fallback_slot);
        let prev_hp_eff = stat_effective(&snapshot, 3);
        let prev_max_hp = stat_base(&snapshot, 3).max(1);
        slots.push(LockstepSlot {
            username: cfg.username.clone(),
            password: cfg.password.clone(),
            server_slot,
            client,
            slot_input,
            wire_observer,
            pump,
            snapshot,
            cooldowns: SlotCooldowns::default(),
            prev_hp_eff,
            prev_max_hp,
            logged_out: false,
            logged_out_this_step: false,
            friendly: None,
        });
    }
    Ok(slots)
}

struct ReloginPlan {
    disconnected: Vec<usize>,
    connected_pre: Vec<ConnectedPreState>,
    known_srv: Vec<i32>,
}

pub(crate) fn relogin_disconnected_slots(
    rpc: &mut LockstepRpcClient,
    slots: &mut [LockstepSlot],
    server_loop_order: &mut Vec<i32>,
    timeout: Duration,
) -> Result<bool, LockstepGymError> {
    let plan = prepare_slots_for_relogin(slots)?;
    if plan.disconnected.is_empty() {
        return Ok(false);
    }
    let connected_before = slots.len() - plan.disconnected.len();
    let targets: Vec<usize> = (1..=plan.disconnected.len())
        .map(|k| connected_before + k)
        .collect();
    let reply = std::thread::scope(|scope| {
        run_scoped_relogin(scope, rpc, slots, &plan.disconnected, &targets, timeout)
    })?;
    let new_srv: Vec<i32> = reply
        .slots
        .iter()
        .copied()
        .filter(|s| !plan.known_srv.contains(s))
        .collect();
    sync_relogged_slots(slots, &plan.disconnected, &new_srv, &reply, timeout)?;
    sync_surviving_slots(slots, &plan.connected_pre, &reply, timeout)?;
    *server_loop_order = reply.slots;
    Ok(true)
}

fn prepare_slots_for_relogin(slots: &mut [LockstepSlot]) -> Result<ReloginPlan, LockstepGymError> {
    let mut disconnected = Vec::new();
    let mut connected_pre = Vec::new();
    let mut known_srv = Vec::new();
    for (idx, slot) in slots.iter_mut().enumerate() {
        if slot.logged_out || !slot.client.ingame() || !slot.client.stream_connected() {
            slot.client.set_outbound_observer(None);
            if slot.client.ingame() || slot.client.stream_connected() {
                slot.client.logout();
            }
            disconnected.push(idx);
        } else {
            connected_pre.push(ConnectedPreState {
                idx,
                bytes_in: observer::stream_bytes_in(&slot.client),
                pi: slot.client.api_gens().player_info,
                ni: slot.client.api_gens().npc_info,
            });
            known_srv.push(slot.server_slot);
            observer::queue_no_timeout(&mut slot.client)?;
            let _ = observer::flush_outbound_wire(&mut slot.client, &slot.wire_observer)?;
        }
    }
    Ok(ReloginPlan {
        disconnected,
        connected_pre,
        known_srv,
    })
}

fn run_scoped_relogin<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    rpc: &'env mut LockstepRpcClient,
    slots: &mut [LockstepSlot],
    disconnected: &[usize],
    targets: &'env [usize],
    timeout: Duration,
) -> Result<WaitLoginReply, LockstepGymError> {
    let waiter = scope.spawn(move || wait_login_targets(rpc, targets));
    let mut login_err = None;
    for &idx in disconnected {
        let slot = &mut slots[idx];
        let res =
            login_with_save_flush_retry(&mut slot.client, &slot.username, &slot.password, timeout);
        if let Err(msg) = res {
            login_err = Some(msg);
            break;
        }
    }
    let reply_res = waiter
        .join()
        .map_err(|_| LockstepGymError::Setup("wait_login worker panicked".to_owned()))?;
    if let Some(msg) = login_err {
        return Err(LockstepGymError::Setup(msg));
    }
    reply_res
}

fn sync_relogged_slots(
    slots: &mut [LockstepSlot],
    disconnected: &[usize],
    new_srv: &[i32],
    reply: &WaitLoginReply,
    timeout: Duration,
) -> Result<(), LockstepGymError> {
    for (pos, &idx) in disconnected.iter().enumerate() {
        let slot = &mut slots[idx];
        let fallback_srv = new_srv.get(pos).copied().unwrap_or(slot.server_slot);
        slot.wire_observer = observer::bind_lockstep_observer(&mut slot.client, &slot.slot_input);
        let start_gens = slot.client.api_session_start_gens();
        slot.pump = Pump::from_gens(start_gens);
        slot.snapshot = GameSnapshot::new();
        let target_bytes = reply
            .out_bytes
            .get(&fallback_srv.to_string())
            .copied()
            .unwrap_or(0);
        observer::poll_client_until_synced(
            &slot.username,
            &mut slot.client,
            &mut slot.pump,
            &mut slot.snapshot,
            SyncTarget {
                target_out_bytes: target_bytes,
                target_player_info: start_gens.player_info + 1,
                target_npc_info: start_gens.npc_info + 1,
                require_scene_ready: true,
            },
            timeout,
        )?;
        slot.server_slot = resolved_server_slot(&slot.snapshot, fallback_srv);
        slot.logged_out = false;
        slot.logged_out_this_step = false;
    }
    Ok(())
}

fn sync_surviving_slots(
    slots: &mut [LockstepSlot],
    connected_pre: &[ConnectedPreState],
    reply: &WaitLoginReply,
    timeout: Duration,
) -> Result<(), LockstepGymError> {
    for pre in connected_pre {
        let slot = &mut slots[pre.idx];
        let target_bytes = out_bytes_for_slot(&reply.out_bytes, slot.server_slot)?;
        if target_bytes > pre.bytes_in {
            observer::poll_client_until_synced(
                &slot.username,
                &mut slot.client,
                &mut slot.pump,
                &mut slot.snapshot,
                SyncTarget {
                    target_out_bytes: target_bytes,
                    target_player_info: pre.pi + 1,
                    target_npc_info: pre.ni + 1,
                    require_scene_ready: true,
                },
                timeout,
            )?;
        }
    }
    Ok(())
}

fn resolved_server_slot(snapshot: &GameSnapshot, fallback: i32) -> i32 {
    if snapshot.self_slot() > 0 {
        snapshot.self_slot()
    } else {
        fallback
    }
}

/// Align `spec["players"]` (indexed by `slots[0..N]`) to Lost City's `playerLoop.all()` order
/// (`World.ts:970`, `HashTable.ts:33-46`) when a partial re-login rotated bucket order.
pub(crate) fn align_spec_players<'a>(
    spec: Option<&'a Value>,
    slots: &[LockstepSlot],
    server_loop_order: &[i32],
) -> Option<Cow<'a, Value>> {
    let val = spec?;
    if !loop_order_diverged(slots, server_loop_order) {
        return Some(Cow::Borrowed(val));
    }
    let Some(players) = val.get("players").and_then(Value::as_array) else {
        return Some(Cow::Borrowed(val));
    };
    let Some(reordered) = reorder_players_for_loop(players, slots, server_loop_order) else {
        return Some(Cow::Borrowed(val));
    };
    let mut cloned = val.clone();
    if let Some(obj) = cloned.as_object_mut() {
        obj.insert("players".to_owned(), Value::Array(reordered));
    }
    Some(Cow::Owned(cloned))
}

fn loop_order_diverged(slots: &[LockstepSlot], server_loop_order: &[i32]) -> bool {
    server_loop_order.len() == slots.len()
        && slots
            .iter()
            .zip(server_loop_order.iter())
            .any(|(s, &srv)| s.server_slot != srv)
}

fn reorder_players_for_loop(
    players: &[Value],
    slots: &[LockstepSlot],
    server_loop_order: &[i32],
) -> Option<Vec<Value>> {
    if players.len() != slots.len() {
        return None;
    }
    let mut reordered = Vec::with_capacity(players.len());
    for &srv_slot in server_loop_order {
        let idx = slots.iter().position(|s| s.server_slot == srv_slot)?;
        reordered.push(players[idx].clone());
    }
    Some(reordered)
}
