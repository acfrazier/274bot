use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use api::snapshot::{ActorKind, GameSnapshot, ItemContainer};
#[cfg(all(feature = "live-harness", feature = "test-support"))]
use client::client::Client;
use client::io::ClientProt289;
use script::interact::InteractReq;
use script::native::{HostAuthority, NativePhase, ScriptStatus, StatusValue};
use serde_json::{json, Value};

static CAPTURES: LazyLock<Mutex<HashMap<String, Arc<Mutex<CombatCapture>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static THREAT_TABLES: LazyLock<Option<Arc<script::combat::CombatTables>>> = LazyLock::new(|| {
    api::game_data::for_revision(api::selected::ClientRevision::R289)
        .ok()
        .and_then(|data| script::combat::CombatTables::build(data).ok())
});

fn captures() -> &'static Mutex<HashMap<String, Arc<Mutex<CombatCapture>>>> {
    &CAPTURES
}

#[derive(Default)]
pub(crate) struct CombatCapture {
    pub(crate) frames: Vec<Value>,
    pub(crate) statuses: Vec<Value>,
    pub(crate) actions: Vec<Value>,
    pub(crate) random_events: Vec<Value>,
    pub(crate) observations: Vec<Value>,
    pub(crate) prayer_facts: Vec<Value>,
    pub(crate) magic_setup: Option<Value>,
    pub(crate) magic_npc_events: Vec<Value>,
    pub(crate) start_baseline: Option<Value>,
    pub(crate) m1_completion: Option<Value>,
    pub(crate) invalid_reason: Option<String>,
    pub(crate) inject_maze_after_imp_attack: bool,
    pub(crate) maze_pending: bool,
    pub(crate) maze_injected: bool,
    pub(crate) started: bool,
    pub(crate) maze_owner_live_before: Option<bool>,
    pub(crate) maze_owner_live_after: Option<bool>,
    last_frame: Option<String>,
    last_status: Option<String>,
    m5_attack_owner: Option<HostAuthority>,
    m5_protect_raise_owner: Option<HostAuthority>,
}

pub(crate) struct CaptureRegistration {
    account: String,
    capture: Arc<Mutex<CombatCapture>>,
}

impl CaptureRegistration {
    pub(crate) fn install(account: &str, capture: Arc<Mutex<CombatCapture>>) -> Self {
        let mut registered = captures().lock().expect("combat capture registry");
        assert!(
            registered
                .insert(account.to_owned(), Arc::clone(&capture))
                .is_none(),
            "duplicate combat proof account"
        );
        Self {
            account: account.to_owned(),
            capture,
        }
    }
}

impl Drop for CaptureRegistration {
    fn drop(&mut self) {
        let mut registered = captures().lock().unwrap_or_else(|e| e.into_inner());
        if registered
            .get(&self.account)
            .is_some_and(|current| Arc::ptr_eq(current, &self.capture))
        {
            registered.remove(&self.account);
        }
    }
}

fn capture_for(account: &str) -> Option<Arc<Mutex<CombatCapture>>> {
    captures()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account)
        .cloned()
}

pub(crate) fn capture_enabled(account: &str) -> bool {
    capture_for(account).is_some()
}

pub(crate) fn record_frame(account: &str, tick: u64, snapshot: &GameSnapshot) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let facts = snapshot_facts(snapshot, Some(tick));
    let signature = serde_json::to_string(&facts).unwrap_or_default();
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    if capture.last_frame.as_deref() != Some(&signature) {
        capture.last_frame = Some(signature);
        capture.frames.push(facts);
    }
}

pub(crate) fn record_start_baseline(account: &str, snapshot: &GameSnapshot) {
    if let Some(capture) = capture_for(account) {
        capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .start_baseline = Some(snapshot_facts(snapshot, None));
    }
}

pub(crate) fn record_status(account: &str, status: &ScriptStatus, host_tick: Option<u64>) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let mut value = status_value(status);
    let signature = serde_json::to_string(&value).unwrap_or_default();
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    if capture.last_status.as_deref() != Some(&signature) {
        capture.last_status = Some(signature);
        value["observed_tick"] = host_tick
            .map(Value::from)
            .or_else(|| capture.frames.last().map(|frame| frame["tick"].clone()))
            .unwrap_or(Value::Null);
        capture.statuses.push(value);
    }
}

pub(crate) fn record_observation(
    account: &str,
    host_tick: u64,
    snapshot: &GameSnapshot,
    exclusive: bool,
    tick_edge: bool,
) {
    if let Some(capture) = capture_for(account) {
        capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observations
            .push(json!({
                "tick": host_tick,
                "host_tick": host_tick,
                "snapshot_tick": snapshot.tick(),
                "exclusive": exclusive,
                "native_tick_edge": tick_edge,
                "equipment": snapshot.equipment().iter().map(|item| item.def.id).collect::<Vec<_>>(),
                "combat_root_id": snapshot.side_tabs().iter()
                    .find(|tab| tab.index == 0).map(|tab| tab.root_component_id),
            }));
    }
}

pub(crate) fn mark_invalid(account: &str, reason: impl Into<String>) {
    if let Some(capture) = capture_for(account) {
        let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
        capture.invalid_reason.get_or_insert_with(|| reason.into());
    }
}

pub(crate) fn record_interaction(
    account: &str,
    tick: u64,
    (request_id, batch): (u64, u64),
    authority: &HostAuthority,
    request: &InteractReq,
    (accepted, decoded, wire_opcodes): (bool, bool, &[u8]),
    snapshot: &GameSnapshot,
) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let request_value = interaction_value(request, snapshot);
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    let sequence = capture.actions.len() as u64 + 1;
    capture.actions.push(json!({
        "sequence": sequence,
        "kind": "interaction",
        "tick": tick,
        "host_tick": tick,
        "snapshot_tick": snapshot.tick(),
        "run": format!("{:?}", authority.run()),
        "action_id": authority.action_id().get(),
        "request_id": request_id,
        "batch": batch,
        "request": request_value,
        "accepted": accepted,
        "wire_decoded": decoded,
        "wire_opcodes": wire_opcodes,
        "snapshot": snapshot_facts(snapshot, Some(tick)),
    }));
    if capture.inject_maze_after_imp_attack && !capture.maze_pending && !capture.maze_injected {
        if accepted
            && decoded
            && authority.owner_live()
            && m5_is_real_imp_attack(request)
            && m5_attack_wire_valid(wire_opcodes)
        {
            capture.m5_attack_owner = Some(authority.clone());
        }
        if accepted
            && decoded
            && authority.owner_live()
            && m5_is_protect_raise(&capture, request, snapshot)
            && wire_opcodes == [ClientProt289::IF_BUTTON.id as u8]
        {
            capture.m5_protect_raise_owner = Some(authority.clone());
        }
        capture.maze_pending = capture
            .m5_attack_owner
            .as_ref()
            .zip(capture.m5_protect_raise_owner.as_ref())
            .is_some_and(|(attack, raise)| {
                attack.run() == raise.run()
                    && attack.action_id() == raise.action_id()
                    && attack.owner_live()
                    && raise.owner_live()
            });
    }
}

fn m5_is_real_imp_attack(request: &InteractReq) -> bool {
    matches!(
        request,
        InteractReq::Npc { name, action, .. }
            if name.eq_ignore_ascii_case("imp") && action.eq_ignore_ascii_case("attack")
    )
}

fn m5_attack_wire_valid(wire_opcodes: &[u8]) -> bool {
    wire_opcodes == [ClientProt289::OPNPC2.id as u8]
        || wire_opcodes
            == [
                ClientProt289::MOVE_OPCLICK.id as u8,
                ClientProt289::OPNPC2.id as u8,
            ]
}

fn m5_is_protect_raise(
    capture: &CombatCapture,
    request: &InteractReq,
    snapshot: &GameSnapshot,
) -> bool {
    let Some(prayer) = capture.prayer_facts.iter().find(|fact| {
        fact["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("Protect from Melee"))
            && fact["varp"] == json!(97)
    }) else {
        return false;
    };
    let Some(component_id) = prayer["button_com"].as_i64() else {
        return false;
    };
    matches!(
        request,
        InteractReq::IfButton {
            component_id: requested
        } if i64::from(*requested) == component_id
    ) && snapshot
        .varps()
        .iter()
        .any(|row| row.index == 97 && row.value == 0)
}

pub(crate) fn record_shim_interactions(
    account: &str,
    tick: u64,
    requests: &[InteractReq],
    snapshot: &GameSnapshot,
) {
    if requests.is_empty() {
        return;
    }
    let Some(capture) = capture_for(account) else {
        return;
    };
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    for request in requests {
        let sequence = capture.actions.len() as u64 + 1;
        capture.actions.push(json!({
            "sequence": sequence,
            "kind": "other-interaction",
            "origin": "shim",
            "tick": tick,
            "host_tick": tick,
            "snapshot_tick": snapshot.tick(),
            "batch": 0,
            "request_id": null,
            "request": interaction_value(request, snapshot),
            "accepted": null,
            "wire_decoded": false,
            "wire_opcodes": [],
            "snapshot": snapshot_facts(snapshot, Some(tick)),
        }));
    }
}

pub(crate) fn record_guard(
    account: &str,
    snapshot: &GameSnapshot,
    op: &str,
    component_id: Option<i32>,
    item: Option<&str>,
) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    let sequence = capture.actions.len() as u64 + 1;
    capture.actions.push(json!({
        "sequence": sequence,
        "kind": "guard",
        "op": op,
        "item": item,
        "component_id": component_id,
        "accepted": true,
        "dispatch": "sent",
        "tick": snapshot.tick(),
        "host_tick": snapshot.tick(),
        "snapshot_tick": snapshot.tick(),
        "batch": 0,
        "request_id": null,
        "snapshot": snapshot_facts(snapshot, Some(u64::from(snapshot.tick()))),
    }));
}

pub(crate) fn record_other_request(
    account: &str,
    host_tick: Option<u64>,
    snapshot: &GameSnapshot,
    origin: &str,
    request: &str,
) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    let sequence = capture.actions.len() as u64 + 1;
    let snapshot_tick = u64::from(snapshot.tick());
    capture.actions.push(json!({
        "sequence": sequence,
        "kind": "other-request",
        "origin": origin,
        "tick": host_tick.unwrap_or(snapshot_tick),
        "host_tick": host_tick,
        "snapshot_tick": snapshot.tick(),
        "batch": 0,
        "request_id": null,
        "request": request,
        "accepted": null,
        "wire_decoded": false,
        "wire_opcodes": [],
        "snapshot": snapshot_facts(snapshot, host_tick),
    }));
}

pub(crate) fn record_walk(
    account: &str,
    tick: u64,
    run: impl std::fmt::Debug,
    request_id: u64,
    action_id: u64,
    request: &script::native::WalkRequest,
    snapshot: &GameSnapshot,
) {
    let Some(capture) = capture_for(account) else {
        return;
    };
    let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    let sequence = capture.actions.len() as u64 + 1;
    capture.actions.push(json!({
        "sequence": sequence,
        "kind": "walk",
        "tick": tick,
        "host_tick": tick,
        "snapshot_tick": snapshot.tick(),
        "run": format!("{run:?}"),
        "request_id": request_id,
        "action_id": action_id,
        "request": {
            "target": { "x": request.target.x, "z": request.target.z, "level": request.target.level },
            "radius": request.radius,
            "protect": request.protect,
            "food_guard": request.food_guard,
            "cure_guard": request.cure_guard,
            "allow": {
                "prayer": request.allow.prayer,
                "food": request.allow.food,
            },
        },
        "dispatch": "queued",
        "accepted": null,
        "wire_decoded": false,
        "wire_opcodes": [],
        "snapshot": snapshot_facts(snapshot, Some(tick)),
    }));
}

pub(crate) fn maze_injection_pending(account: &str) -> bool {
    capture_for(account).is_some_and(|capture| {
        let capture = capture.lock().unwrap_or_else(|e| e.into_inner());
        capture.maze_pending
            && capture
                .m5_attack_owner
                .as_ref()
                .is_some_and(HostAuthority::owner_live)
            && capture
                .m5_protect_raise_owner
                .as_ref()
                .is_some_and(HostAuthority::owner_live)
    })
}

pub(crate) fn maze_attack_owner_live(account: &str) -> Option<bool> {
    let capture = capture_for(account)?;
    let capture = capture.lock().unwrap_or_else(|e| e.into_inner());
    capture
        .m5_attack_owner
        .as_ref()
        .map(HostAuthority::owner_live)
}

/// Protect from Melee is varp 97 (`prayer14`). M5 may interrupt only while it is on.
pub(crate) fn protect_from_melee_active(snapshot: &GameSnapshot) -> bool {
    snapshot
        .varps()
        .iter()
        .any(|row| row.index == 97 && row.value == 1)
}

pub(crate) fn record_maze_injection(
    account: &str,
    host_tick: Option<u64>,
    snapshot: &GameSnapshot,
    claim: impl std::fmt::Debug,
    owner_live_before: Option<bool>,
    owner_live_after: Option<bool>,
) {
    if let Some(capture) = capture_for(account) {
        let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
        capture.maze_pending = false;
        capture.maze_injected = true;
        capture.maze_owner_live_before = owner_live_before;
        capture.maze_owner_live_after = owner_live_after;
        let action_sequence_at_injection = capture.actions.len() as u64;
        // record_frame runs after this observe's injection check, so
        // frames.last() is the previous tick (often still all-off). Use the
        // same snapshot that gated protect_from_melee_active.
        let facts = snapshot_facts(snapshot, host_tick);
        let prayer_varps_at_injection = facts["prayer_varps"].clone();
        let active_combat_owner = capture.m5_attack_owner.as_ref().map(|authority| {
            json!({
                "run": format!("{:?}", authority.run()),
                "action_id": authority.action_id().get(),
                "request_id": authority.request_id().get(),
            })
        });
        capture.random_events.push(json!({
            "kind": "Maze",
            "name": "combat-live-proof synthetic Maze hold",
            "observer_tick": snapshot.tick(),
            "host_tick": host_tick,
            "snapshot_tick": snapshot.tick(),
            "claim": format!("{claim:?}"),
            "delivery": "Play.observe -> PlaySlotScript.on_random",
            "hold": true,
            "active_combat_owner_live_before": owner_live_before,
            "active_combat_owner_live_after": owner_live_after,
            "active_combat_owner": active_combat_owner,
            "active_combat_owner_liveness_basis": "native action owner revocation bit",
            "action_sequence_at_injection": action_sequence_at_injection,
            "prayer_varps_at_injection": prayer_varps_at_injection,
        }));
    }
}

pub(crate) fn record_maze_injection_failure(account: &str, reason: impl Into<String>) {
    if let Some(capture) = capture_for(account) {
        let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
        let reason = reason.into();
        capture.maze_pending = false;
        capture.invalid_reason.get_or_insert_with(|| reason.clone());
        capture.random_events.push(json!({
            "kind": "Maze",
            "delivery": "Play.observe -> PlaySlotScript.on_random",
            "error": reason,
        }));
    }
}

fn interaction_value(request: &InteractReq, snapshot: &GameSnapshot) -> Value {
    match request {
        InteractReq::Npc {
            name,
            action,
            index,
        } => json!({"op": "npc", "name": name, "action": action, "index": index}),
        InteractReq::Held {
            name, action, slot, ..
        } => {
            json!({"op": "held", "name": name, "action": action, "slot": slot})
        }
        InteractReq::OpenStand {
            x,
            z,
            level,
            kind,
            name,
            stand_op,
            choose,
        } => json!({
            "op": "open-stand",
            "x": x,
            "z": z,
            "level": level,
            "kind": kind,
            "name": name,
            "stand_op": stand_op,
            "choose": choose,
        }),
        InteractReq::Obj {
            x,
            z,
            level,
            name,
            action,
            id,
        } => json!({
            "op": "obj",
            "x": x,
            "z": z,
            "level": level,
            "name": name,
            "action": action,
            "id": id,
        }),
        InteractReq::Loc {
            x,
            z,
            level,
            action,
            id,
        } => {
            let name = snapshot
                .locs()
                .iter()
                .find(|loc| {
                    loc.tile.x == *x
                        && loc.tile.z == *z
                        && loc.tile.level == *level
                        && id.is_none_or(|id| loc.id == id)
                        && loc
                            .actions
                            .iter()
                            .any(|candidate| candidate.as_deref() == Some(action.as_str()))
                })
                .and_then(|loc| loc.name.as_deref());
            json!({
                "op": "loc",
                "x": x,
                "z": z,
                "level": level,
                "name": name,
                "action": action,
                "id": id,
            })
        }
        InteractReq::IfButton { component_id } => {
            json!({"op": "if-button", "component_id": component_id})
        }
        InteractReq::SideTab { tab } => json!({"op": "side-tab", "tab": tab}),
        InteractReq::UseWidgetOn {
            component_id,
            kind,
            target_name,
            x,
            z,
            level,
            index,
            target_id,
            target_item_id,
            target_item_slot,
        } => json!({
            "op": "use-widget-on",
            "component_id": component_id,
            "kind": kind,
            "target_name": target_name,
            "x": x,
            "z": z,
            "level": level,
            "index": index,
            "target_id": target_id,
            "target_item_id": target_item_id,
            "target_item_slot": target_item_slot,
        }),
        InteractReq::Wear { name, .. } => json!({"op": "wear", "name": name}),
        InteractReq::SetRetaliate { on } => json!({"op": "set-retaliate", "on": on}),
        InteractReq::WalkTo { x, z, level } => {
            json!({"op": "walk-to", "x": x, "z": z, "level": level})
        }
        _ => json!({"debug": format!("{request:?}")}),
    }
}

fn status_value(status: &ScriptStatus) -> Value {
    let fields = status
        .fields
        .iter()
        .map(|field| (field.key.to_owned(), status_field_value(&field.value)))
        .collect::<serde_json::Map<_, _>>();
    json!({
        "run": format!("{:?}", status.run),
        "card": format!("{:?}", status.card),
        "phase": phase_name(status.phase),
        "fields": fields,
        "failure": status.failure.as_ref().map(|failure| format!("{failure:?}")),
    })
}

fn phase_name(phase: NativePhase) -> &'static str {
    match phase {
        NativePhase::Preparing => "Preparing",
        NativePhase::Working => "Working",
        NativePhase::Waiting => "Waiting",
        NativePhase::Blocked => "Blocked",
        NativePhase::Complete => "Complete",
    }
}

fn status_field_value(value: &StatusValue) -> Value {
    match value {
        StatusValue::Text(value) => json!(value.as_ref()),
        StatusValue::Integer(value) => json!(value),
        StatusValue::Tile(value) => json!(value),
        StatusValue::Truth(value) => json!(format!("{value:?}")),
        StatusValue::Quest(value) => json!({"debug": format!("{value:?}")}),
    }
}

fn npc_network_distance(snapshot: &GameSnapshot, npc: &api::snapshot::NpcView) -> Option<i32> {
    snapshot.tile().map(|(x, z, level)| {
        if level != npc.network.level {
            return i32::MAX;
        }
        let size = npc.size.max(1);
        let closest_x = x.clamp(npc.network.x, npc.network.x + size - 1);
        let closest_z = z.clamp(npc.network.z, npc.network.z + size - 1);
        (x - closest_x).abs().max((z - closest_z).abs())
    })
}

/// Receipts retain every NPC within this network footprint distance, plus any
/// NPC in combat or targeting the local player at any distance.
pub(crate) const NPC_RECEIPT_RADIUS: i32 = 12;

pub(crate) fn snapshot_facts(snapshot: &GameSnapshot, host_tick: Option<u64>) -> Value {
    let local_slot = snapshot.self_slot();
    let nearby_npcs = snapshot
        .npcs()
        .iter()
        .filter(|npc| {
            npc_network_distance(snapshot, npc)
                .is_some_and(|distance| distance <= NPC_RECEIPT_RADIUS)
                || npc.in_combat
                || npc.target.is_some_and(|target| {
                    target.kind == ActorKind::Player && target.index == local_slot as usize
                })
        })
        .map(|npc| {
            let threat = THREAT_TABLES.as_ref().map(|tables| {
                script::combat::threats::npc_local_attack_evidence(
                    npc,
                    local_slot as usize,
                    snapshot.hitmarks(),
                    tables,
                )
            });
            json!({
                "index": npc.index,
                "type": npc.r#type,
                "name": npc.name,
                "tile": npc.tile,
                "network": npc.network,
                "size": npc.size,
                // Match the launch oracle's packet-time nearest-footprint distance.
                // Retain the rendered tile above only as visual evidence.
                "distance": npc_network_distance(snapshot, npc),
                "health": npc.health,
                "total_health": npc.total_health,
                "face_entity": npc.face_entity,
                "target": npc.target.map(|target| {
                    json!({"kind": format!("{:?}", target.kind), "index": target.index})
                }),
                "in_combat": npc.in_combat,
                "targets_local": threat.as_ref().map(|facts| facts.targets_local),
                "attack_animation": threat.as_ref().map(|facts| facts.attack_animation),
                "attack_spot": threat.as_ref().map(|facts| facts.attack_spot),
                "local_hitmark_recent": threat.as_ref().map(|facts| facts.local_hitmark_recent),
                "animation": npc.animation,
                "spot_animation": npc.spot_animation,
                "spot_animation_stamp": npc.spot_animation_stamp,
                "actions": npc.actions,
            })
        })
        .collect::<Vec<_>>();
    let inventory = snapshot
        .inventory()
        .iter()
        .filter(|item| item.container == ItemContainer::Inventory)
        .map(|item| {
            json!({
                "id": item.def.id,
                "slot": item.slot,
                "count": item.count,
                "actions": item.actions,
            })
        })
        .collect::<Vec<_>>();
    let equipment = snapshot
        .equipment()
        .iter()
        .map(|item| {
            json!({
                "id": item.def.id,
                "slot": item.slot,
                "count": item.count,
                "actions": item.actions,
            })
        })
        .collect::<Vec<_>>();
    let stats = snapshot
        .stats()
        .iter()
        .map(|stat| {
            json!({
                "index": stat.index,
                "name": stat.name,
                "base": stat.base,
                "effective": stat.effective,
                "xp": stat.xp,
            })
        })
        .collect::<Vec<_>>();
    let prayer_varps = (83..=97)
        .map(|index| json!({"index": index, "value": snapshot.varps().iter().find(|row| row.index == index).map(|row| row.value)}))
        .collect::<Vec<_>>();
    let modals = snapshot.modals();
    let roots = json!({
        "main": modals.main,
        "side": modals.side,
        "chat": modals.chat,
        "tutorial": modals.tutorial,
        "side_tabs": snapshot.side_tabs().iter().map(|tab| json!({
            "index": tab.index,
            "root": tab.root_component_id,
            "available": tab.available,
            "active": tab.active,
            "visible": tab.visible,
        })).collect::<Vec<_>>(),
    });
    let magicvarp = snapshot
        .varps()
        .iter()
        .find(|row| row.index == 108)
        .map(|row| row.value);
    let mut run_varps = snapshot
        .varps()
        .iter()
        .filter(|row| row.index == 173)
        .map(|row| row.value);
    let run_varp = run_varps.next().filter(|_| run_varps.next().is_none());
    let local = snapshot.local_player().map(|player| {
        json!({
            "name": player.player.actor.name,
            "tile": player.player.actor.tile,
            "network": player.player.network,
            "energy_percent": player.energy,
            "weight_kg": player.weight,
            "in_combat": player.player.actor.in_combat,
            "target": player.player.actor.target.map(|target| {
                json!({"kind": format!("{:?}", target.kind), "index": target.index})
            }),
            "animation": player.player.actor.animation,
            "animation_frame": player.player.actor.animation_frame,
            "spot_animation": player.player.actor.spot_animation,
        })
    });
    json!({
        "tick": host_tick.unwrap_or_else(|| u64::from(snapshot.tick())),
        "host_tick": host_tick,
        "snapshot_tick": snapshot.tick(),
        "player_generation": snapshot.gens().player,
        "npc_generation": snapshot.gens().npc,
        "ingame": snapshot.ingame(),
        "scene_state": snapshot.scene_state(),
        "tile": snapshot.tile(),
        "self_slot": local_slot,
        "local_player": local,
        "stats": stats,
        "prayer_varps": prayer_varps,
        "run_varp_173": run_varp,
        "active_side_tab": snapshot.active_side_tab(),
        "magicvarp": magicvarp,
        "roots": roots,
        "inventory": inventory,
        "equipment": equipment,
        "npc_receipt_radius": NPC_RECEIPT_RADIUS,
        "nearby_npcs": nearby_npcs,
        "projectiles": snapshot.projectiles().iter().map(|projectile| json!({
            "spotanim": projectile.spotanim,
            "level": projectile.level,
            "src": projectile.src,
            "t1": projectile.t1,
            "t2": projectile.t2,
            "target": projectile.target.map(|target| {
                json!({"kind": format!("{:?}", target.kind), "index": target.index})
            }),
        })).collect::<Vec<_>>(),
        // New receipts distinguish an observed bead drop from inventory-only
        // absence; old receipts cannot establish that a colour never dropped.
        "ground_items": snapshot.ground_items().iter().map(|item| json!({
            "id": item.def.id, "count": item.count, "tile": item.tile,
            "actions": item.actions,
        })).collect::<Vec<_>>(),
    })
}

/// Maximum Driver packets an oracle accepts in one observed game tick.
///
/// Measured, not derived from content: the Engine L buy-reply probe's real
/// encrypted sink peaked at 4 packets per PLAYER_INFO tick, so five keeps one
/// packet of headroom (`GATHERER-SHOP/buy-reply/README.md:59`; the same bound
/// is stated in `docs/dev/harness.md:710`).
#[cfg(all(feature = "live-harness", feature = "test-support"))]
pub(crate) const MAX_DRIVER_PACKETS_PER_TICK: usize = 5;

#[derive(Default)]
pub(crate) struct DriverPacketTrace {
    packets_by_tick: BTreeMap<u32, Vec<u8>>,
    complete: bool,
}

impl DriverPacketTrace {
    pub(crate) fn from_actions(actions: &[Value]) -> Self {
        let mut trace = Self {
            complete: true,
            ..Self::default()
        };
        for action in actions
            .iter()
            .filter(|action| action["kind"].as_str() == Some("interaction"))
        {
            trace.complete &= action["wire_decoded"].as_bool() == Some(true);
            // Sink counters use the PLAYER_INFO snapshot clock, not host
            // action ticks, which can have a different origin after login.
            let (Some(tick), Some(opcodes)) = (
                action["snapshot_tick"].as_u64(),
                action["wire_opcodes"].as_array(),
            ) else {
                trace.complete = false;
                continue;
            };
            let Ok(tick) = u32::try_from(tick) else {
                trace.complete = false;
                continue;
            };
            let packets = trace.packets_by_tick.entry(tick).or_default();
            for opcode in opcodes {
                if let Some(opcode) = opcode.as_u64().and_then(|opcode| u8::try_from(opcode).ok()) {
                    packets.push(opcode);
                } else {
                    trace.complete = false;
                }
            }
        }
        trace.complete &= !trace.packets_by_tick.is_empty();
        trace
    }

    pub(crate) fn value(&self) -> (Value, usize, bool) {
        let rows = self
            .packets_by_tick
            .iter()
            .map(
                |(tick, packets)| json!({"tick": tick, "count": packets.len(), "opcodes": packets}),
            )
            .collect::<Vec<_>>();
        let max = self
            .packets_by_tick
            .values()
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        (json!(rows), max, self.complete)
    }
}
/// Real sink commits that the host attributes to Driver writes. Test-only
/// Driver scopes include Traveller writes and exclude client background traffic.
pub(crate) struct DriverPacketCounts {
    packets_by_tick: BTreeMap<u32, u64>,
    last: Option<(u32, u64)>,
    complete: bool,
    started: bool,
    finished: bool,
    tick_progressed: bool,
}

impl Default for DriverPacketCounts {
    fn default() -> Self {
        Self::new()
    }
}

impl DriverPacketCounts {
    pub(crate) fn new() -> Self {
        Self {
            packets_by_tick: BTreeMap::new(),
            last: None,
            complete: true,
            started: false,
            finished: false,
            tick_progressed: false,
        }
    }

    #[cfg(all(feature = "live-harness", feature = "test-support"))]
    pub(crate) fn observe(&mut self, client: &Client, tick: u32) {
        let count = client
            .out
            .has_observer()
            .then(api::interact::classified_driver_packet_count_for_test);
        self.record_count(count, tick);
    }

    #[cfg(all(feature = "live-harness", feature = "test-support"))]
    pub(crate) fn begin(&mut self, client: &Client, tick: u32) {
        if !self.started() {
            self.observe(client, tick);
        }
    }

    #[cfg(all(feature = "live-harness", feature = "test-support"))]
    pub(crate) fn started(&self) -> bool {
        self.started
    }

    #[cfg(all(feature = "live-harness", feature = "test-support"))]
    pub(crate) fn finish(&mut self, client: &Client, tick: u32) {
        self.observe(client, tick);
        self.mark_finished();
    }

    fn mark_finished(&mut self) {
        self.finished = true;
    }

    pub(crate) fn finished(&self) -> bool {
        self.finished
    }

    fn record_count(&mut self, count: Option<u64>, tick: u32) {
        if self.finished() {
            return;
        }
        self.started = true;
        let Some(count) = count else {
            self.complete = false;
            return;
        };
        if let Some((previous_tick, previous_count)) = self.last {
            if tick < previous_tick {
                self.complete = false;
            } else if tick > previous_tick {
                self.tick_progressed = true;
            }
            if let Some(delta) = count.checked_sub(previous_count) {
                *self.packets_by_tick.entry(previous_tick).or_default() += delta;
            } else {
                self.complete = false;
            }
        }
        self.last = Some((tick, count));
    }

    /// Prove a finalized window with real monotone sink counts and no commits.
    pub(crate) fn trustworthy_idle_window(&self) -> bool {
        self.started
            && self.finished()
            && self.complete
            && self.tick_progressed
            && !self.packets_by_tick.is_empty()
            && self.packets_by_tick.values().all(|count| *count == 0)
    }

    pub(crate) fn includes_interactions(&self, interactions: &DriverPacketTrace) -> bool {
        interactions.complete
            && interactions.packets_by_tick.iter().all(|(tick, opcodes)| {
                self.packets_by_tick.get(tick).copied().unwrap_or(0) >= opcodes.len() as u64
            })
    }

    pub(crate) fn value(&self) -> (Value, usize, bool) {
        let rows = self
            .packets_by_tick
            .iter()
            .map(|(tick, count)| {
                json!({"tick": tick, "count": count, "source": if cfg!(feature = "test-support") {
                    "host-classified-driver-commits"
                } else {
                    "real-encrypted-sink-commits"
                }})
            })
            .collect::<Vec<_>>();
        let maximum = self.packets_by_tick.values().copied().max().unwrap_or(0);
        let maximum = usize::try_from(maximum);
        let complete =
            self.complete && maximum.is_ok() && maximum.as_ref().is_ok_and(|count| *count > 0);
        (json!(rows), maximum.unwrap_or(usize::MAX), complete)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use api::snapshot::{NpcView, WorldTile};

    #[test]
    fn ground_receipt_preserves_optional_selected_id() {
        let snapshot = GameSnapshot::new();
        for id in [Some(1053), Some(1055), Some(1057), None] {
            let request = InteractReq::Obj {
                x: 5,
                z: 6,
                level: 0,
                name: Some("Halloween mask".into()),
                action: "Take".into(),
                id,
            };
            let value = interaction_value(&request, &snapshot);
            assert_eq!(value["op"], "obj");
            assert_eq!(value["id"], json!(id));
            assert_eq!(value["x"], 5);
            assert_eq!(value["z"], 6);
            assert_eq!(value["level"], 0);
            assert_eq!(value["action"], "Take");
        }
    }

    #[test]
    fn loc_receipt_preserves_structured_target_identity() {
        let tile = WorldTile {
            x: 5,
            z: 6,
            level: 0,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_locs(vec![api::snapshot::LocView {
            typecode: 10,
            info: 0,
            id: 1309,
            name: Some("Yew".into()),
            description: None,
            actions: vec![Some("Chop down".into())],
            tile,
            distance: 0,
            layer: api::snapshot::LocLayer::Ground,
            shape: 10,
            angle: 0,
            width: 1,
            length: 1,
            footprint_width: 1,
            footprint_length: 1,
            block_walk: false,
            block_range: false,
            active: true,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        }]);
        let request = InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: "Chop down".into(),
            id: Some(1309),
        };

        assert_eq!(
            interaction_value(&request, &snapshot),
            json!({
                "op": "loc",
                "x": 5,
                "z": 6,
                "level": 0,
                "name": "Yew",
                "action": "Chop down",
                "id": 1309,
            })
        );
    }

    #[test]
    fn combat_receipt_retains_network_nearby_npc_outside_rendered_cutoff() {
        let here = WorldTile {
            x: 100,
            z: 100,
            level: 0,
        };
        let rendered = WorldTile { x: 113, ..here };
        let network = WorldTile { x: 109, ..here };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_tile(here);
        snapshot.seed_npcs(vec![NpcView {
            index: 7,
            r#type: Some(477),
            name: Some("Khazard Warlord".into()),
            actions: vec![Some("Attack".into())],
            tile: rendered,
            distance: 13,
            animation: -1,
            animation_frame: -1,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 170,
            total_health: 170,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 112,
            size: 1,
            network,
            x: 0,
            z: 0,
            yaw: 0,
        }]);
        let facts = snapshot_facts(&snapshot, None);
        assert_eq!(facts["nearby_npcs"][0]["distance"], 9);
        assert_eq!(facts["nearby_npcs"][0]["network"], json!(network));
        assert_eq!(facts["nearby_npcs"][0]["tile"], json!(rendered));
        assert_eq!(facts["nearby_npcs"][0]["size"], 1);
    }
    #[test]
    fn probe_packet_trace_counts_dispatch_bound_opcodes_per_player_info_tick() {
        let actions = [
            json!({"kind": "interaction", "tick": 107, "snapshot_tick": 7, "wire_decoded": true, "wire_opcodes": [155]}),
            json!({"kind": "interaction", "tick": 107, "snapshot_tick": 7, "wire_decoded": true, "wire_opcodes": [183]}),
            json!({"kind": "status", "tick": 107}),
            json!({"kind": "interaction", "tick": 108, "snapshot_tick": 8, "wire_decoded": true, "wire_opcodes": [248, 155]}),
        ];
        let (rows, max, complete) = DriverPacketTrace::from_actions(&actions).value();
        assert!(complete);
        assert_eq!(max, 2);
        assert_eq!(
            rows[0],
            json!({"tick": 7, "count": 2, "opcodes": [155, 183]})
        );
        assert_eq!(
            rows[1],
            json!({"tick": 8, "count": 2, "opcodes": [248, 155]})
        );
    }

    #[test]
    fn probe_packet_trace_rejects_missing_or_undecodable_dispatch_evidence() {
        for actions in [
            Vec::new(),
            vec![
                json!({"kind": "interaction", "tick": 7, "snapshot_tick": 7, "wire_opcodes": [155]}),
            ],
            vec![
                json!({"kind": "interaction", "tick": 7, "snapshot_tick": 7, "wire_decoded": false, "wire_opcodes": [155]}),
            ],
            vec![
                json!({"kind": "interaction", "tick": 7, "snapshot_tick": 7, "wire_decoded": true, "wire_opcodes": [256]}),
            ],
            vec![
                json!({"kind": "interaction", "tick": 7, "wire_decoded": true, "wire_opcodes": [155]}),
            ],
            vec![
                json!({"kind": "interaction", "tick": 7, "snapshot_tick": u64::MAX, "wire_decoded": true, "wire_opcodes": [155]}),
            ],
        ] {
            assert!(!DriverPacketTrace::from_actions(&actions).value().2);
        }
    }

    #[test]
    fn probe_sink_counts_attribute_late_native_and_walk_writes_to_their_own_tick() {
        let mut counts = DriverPacketCounts::new();
        counts.record_count(Some(10), 7);
        counts.record_count(Some(12), 7);
        counts.record_count(Some(15), 8);
        counts.record_count(Some(16), 8);
        let (rows, maximum, complete) = counts.value();
        assert!(complete);
        assert_eq!(maximum, 5);
        assert_eq!(rows[0]["tick"], 7);
        assert_eq!(rows[0]["count"], 5);
        assert_eq!(rows[1]["tick"], 8);
        assert_eq!(rows[1]["count"], 1);
        let actions = [
            json!({"kind": "interaction", "tick": 107, "snapshot_tick": 7, "wire_decoded": true, "wire_opcodes": [67, 178]}),
            json!({"kind": "interaction", "tick": 108, "snapshot_tick": 8, "wire_decoded": true, "wire_opcodes": [155]}),
        ];
        assert!(counts.includes_interactions(&DriverPacketTrace::from_actions(&actions)));
        let omitted = [
            json!({"kind": "interaction", "tick": 108, "snapshot_tick": 8, "wire_decoded": true, "wire_opcodes": [67, 178]}),
        ];
        assert!(!counts.includes_interactions(&DriverPacketTrace::from_actions(&omitted)));
    }

    #[test]
    fn probe_sink_counts_reject_missing_or_reset_counters() {
        for ending in [None, Some(9)] {
            let mut counts = DriverPacketCounts::new();
            counts.record_count(Some(10), 7);
            counts.record_count(Some(11), 7);
            counts.record_count(ending, 8);
            assert!(!counts.value().2);
        }
        assert!(!DriverPacketCounts::new().value().2);
        let mut rewound = DriverPacketCounts::new();
        rewound.record_count(Some(10), 8);
        rewound.record_count(Some(11), 8);
        rewound.record_count(Some(12), 7);
        assert!(!rewound.value().2);

        let mut empty = DriverPacketCounts::new();
        empty.record_count(Some(10), 7);
        empty.record_count(Some(10), 8);
        assert!(!empty.value().2);
    }

    #[test]
    fn probe_sink_trusts_only_finalized_monotone_zero_commit_idle_windows() {
        let mut idle = DriverPacketCounts::new();
        idle.record_count(Some(10), 7);
        idle.record_count(Some(10), 8);
        assert!(!idle.trustworthy_idle_window());
        idle.mark_finished();
        assert!(idle.trustworthy_idle_window());
        let (rows, maximum, complete) = idle.value();
        assert_eq!(
            rows,
            json!([{"tick": 7, "count": 0, "source": if cfg!(feature = "test-support") {
                "host-classified-driver-commits"
            } else {
                "real-encrypted-sink-commits"
            }}])
        );
        assert_eq!(maximum, 0);
        assert!(!complete);

        let mut unavailable = DriverPacketCounts::new();
        unavailable.record_count(Some(10), 7);
        unavailable.record_count(None, 8);
        unavailable.record_count(Some(10), 9);
        unavailable.mark_finished();
        assert!(!unavailable.trustworthy_idle_window());

        let mut reset = DriverPacketCounts::new();
        reset.record_count(Some(10), 7);
        reset.record_count(Some(9), 8);
        reset.record_count(Some(9), 9);
        reset.mark_finished();
        assert!(!reset.trustworthy_idle_window());

        let mut rewound = DriverPacketCounts::new();
        rewound.record_count(Some(10), 7);
        rewound.record_count(Some(10), 8);
        rewound.record_count(Some(10), 7);
        rewound.record_count(Some(10), 9);
        rewound.mark_finished();
        assert!(!rewound.trustworthy_idle_window());

        let mut active = DriverPacketCounts::new();
        active.record_count(Some(10), 7);
        active.record_count(Some(11), 8);
        active.mark_finished();
        assert!(!active.trustworthy_idle_window());
        assert!(active.value().2);

        let mut no_progress = DriverPacketCounts::new();
        no_progress.record_count(Some(10), 7);
        no_progress.record_count(Some(10), 7);
        no_progress.mark_finished();
        assert!(!no_progress.trustworthy_idle_window());
    }
}
