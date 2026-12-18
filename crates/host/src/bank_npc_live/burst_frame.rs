use super::super::tele_args;
use super::burst_types::{
    send_bank_pick_burst_cheat, BankPickBurstGuest, BankPickBurstPrep, BANK_PICK_BURST_ORIGIN,
    BANK_PICK_BURST_TIMEOUT,
};
use super::teller_script::count_item;
use super::teller_types::LAW_RUNE_ID;
use api::snapshot::GameSnapshot;
use client_adapter::Client;
use client_adapter::SnapshotExt;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn bank_pick_burst_frame(
    client: &mut Client,
    account: &str,
    guests: &Mutex<HashMap<String, Arc<Mutex<BankPickBurstGuest>>>>,
    started: Instant,
) {
    let Some(guest) = guests.lock().get(account).cloned() else {
        return;
    };
    let now = Instant::now();
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(client);
    let mut guest = guest.lock();
    if guest.trace.outcome.is_some() {
        return;
    }
    if client.ingame() && client.scene_state() == 2 {
        guest
            .burst
            .initial_scene2_at_ms
            .get_or_insert_with(|| started.elapsed().as_millis());
    }
    if now.duration_since(started) >= BANK_PICK_BURST_TIMEOUT {
        guest.fail(
            format!("ten-guest run exceeded {BANK_PICK_BURST_TIMEOUT:?}"),
            started,
        );
        return;
    }
    let result = match guest.phase {
        BankPickBurstPrep::WaitLogin
        | BankPickBurstPrep::SkipTutorial
        | BankPickBurstPrep::Logout
        | BankPickBurstPrep::WaitRelog => advance_login_prep(client, &snapshot, &mut guest, now),
        _ => advance_street_prep(client, &snapshot, &mut guest, now, started),
    };
    if let Err(error) = result {
        guest.fail(error, started);
    }
}

/// The login and relog preparation phases of a burst guest.
fn advance_login_prep(
    client: &mut Client,
    snapshot: &GameSnapshot,
    guest: &mut BankPickBurstGuest,
    now: Instant,
) -> Result<(), String> {
    match guest.phase {
        BankPickBurstPrep::WaitLogin => {
            if client.ingame() && client.scene_state() == 2 && snapshot.local_player().is_some() {
                guest.phase = BankPickBurstPrep::SkipTutorial;
                guest.last_action = now;
            }
            Ok(())
        }
        BankPickBurstPrep::SkipTutorial
            if now.duration_since(guest.last_action) >= Duration::from_millis(400) =>
        {
            send_bank_pick_burst_cheat(client, scenario::tutorial::TUTORIAL_SETVAR).map(|()| {
                guest.phase = BankPickBurstPrep::Logout;
                guest.last_action = now;
            })
        }
        BankPickBurstPrep::Logout
            if now.duration_since(guest.last_action) >= Duration::from_secs(2) =>
        {
            let ifaces = Arc::clone(client.ifaces());
            if client_adapter::logout(client, &ifaces) {
                guest.offline_seen = false;
                guest.phase = BankPickBurstPrep::WaitRelog;
                guest.last_action = now;
                Ok(())
            } else {
                Err("tutorial relog logout interface was unavailable".into())
            }
        }
        BankPickBurstPrep::WaitRelog => {
            if !client.ingame() {
                guest.offline_seen = true;
            } else if guest.offline_seen
                && client.scene_state() == 2
                && snapshot.local_player().is_some()
                && snapshot.inventory_size() > 0
            {
                guest.phase = BankPickBurstPrep::Teleport;
                guest.last_action = now;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The street preparation phases of a burst guest: teleport, clear the inventory,
/// seed the law rune, and settle the ready frame.
fn advance_street_prep(
    client: &mut Client,
    snapshot: &GameSnapshot,
    guest: &mut BankPickBurstGuest,
    now: Instant,
    started: Instant,
) -> Result<(), String> {
    match guest.phase {
        BankPickBurstPrep::Teleport
        | BankPickBurstPrep::WaitStreet
        | BankPickBurstPrep::ClearInventory
        | BankPickBurstPrep::WaitClear => advance_street_arrival(client, snapshot, guest, now),
        BankPickBurstPrep::SeedLawRune | BankPickBurstPrep::WaitSeed => {
            advance_street_seed(client, snapshot, guest, now, started)
        }
        _ => Ok(()),
    }
}

/// The teleport, street-arrival and inventory-clear steps of the street preparation.
fn advance_street_arrival(
    client: &mut Client,
    snapshot: &GameSnapshot,
    guest: &mut BankPickBurstGuest,
    now: Instant,
) -> Result<(), String> {
    match guest.phase {
        BankPickBurstPrep::Teleport
            if now.duration_since(guest.last_action) >= Duration::from_millis(400) =>
        {
            send_bank_pick_burst_cheat(client, &tele_args(BANK_PICK_BURST_ORIGIN)).map(|()| {
                guest.phase = BankPickBurstPrep::WaitStreet;
                guest.last_action = now;
            })
        }
        BankPickBurstPrep::WaitStreet => {
            if !client.ingame() || client.scene_state() != 2 {
                Ok(())
            } else if snapshot.tile()
                == Some((
                    BANK_PICK_BURST_ORIGIN.x,
                    BANK_PICK_BURST_ORIGIN.z,
                    BANK_PICK_BURST_ORIGIN.level,
                ))
                && snapshot.bank_component_id() < 0
            {
                guest.phase = BankPickBurstPrep::ClearInventory;
                guest.last_action = now;
                Ok(())
            } else if snapshot.bank_component_id() >= 0 {
                Err("Draynor street preparation unexpectedly opened a bank".into())
            } else {
                Ok(())
            }
        }
        BankPickBurstPrep::ClearInventory
            if now.duration_since(guest.last_action) >= Duration::from_millis(400) =>
        {
            send_bank_pick_burst_cheat(client, "~clearinv").map(|()| {
                guest.phase = BankPickBurstPrep::WaitClear;
                guest.last_action = now;
            })
        }
        BankPickBurstPrep::WaitClear => {
            if snapshot.inventory().is_empty() {
                guest.phase = BankPickBurstPrep::SeedLawRune;
                guest.last_action = now;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The law-rune seed and ready-frame steps of the street preparation.
fn advance_street_seed(
    client: &mut Client,
    snapshot: &GameSnapshot,
    guest: &mut BankPickBurstGuest,
    now: Instant,
    started: Instant,
) -> Result<(), String> {
    match guest.phase {
        BankPickBurstPrep::SeedLawRune
            if now.duration_since(guest.last_action) >= Duration::from_millis(400) =>
        {
            send_bank_pick_burst_cheat(client, "give lawrune 1").map(|()| {
                guest.phase = BankPickBurstPrep::WaitSeed;
                guest.last_action = now;
            })
        }
        BankPickBurstPrep::WaitSeed => {
            let law_runes = count_item(snapshot.inventory(), LAW_RUNE_ID);
            let only_law_runes = snapshot
                .inventory()
                .iter()
                .all(|item| item.def.id == LAW_RUNE_ID);
            if client.ingame()
                && client.scene_state() == 2
                && snapshot.tile()
                    == Some((
                        BANK_PICK_BURST_ORIGIN.x,
                        BANK_PICK_BURST_ORIGIN.z,
                        BANK_PICK_BURST_ORIGIN.level,
                    ))
                && law_runes == 1
                && only_law_runes
                && snapshot.bank_component_id() < 0
            {
                guest.phase = BankPickBurstPrep::Ready;
                guest.burst.ready_scene2_at_ms = Some(started.elapsed().as_millis());
                guest.burst.ready_tile = snapshot.tile().map(|(x, z, level)| [x, z, level]);
                guest.burst.ready_law_runes = Some(law_runes);
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
