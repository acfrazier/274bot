//! Gear-kitting, wear, and login retry helpers split from `slot_kit.rs`.

use std::thread;
use std::time::{Duration, Instant};

use api::interact::{self, Driver, Interactions, SendResult};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;

use super::{LiveDuelSlot, LOGIN_RETRY_TIMEOUT};

const ITEM_WIZARD_HAT: i32 = 579;
const ITEM_AMULET_OF_STRENGTH: i32 = 1725;
const ITEM_MAGIC_SHORTBOW: i32 = 861;
const ITEM_ZAMORAK_ROBE_TOP: i32 = 1035;
const ITEM_ZAMORAK_ROBE_BOTTOM: i32 = 1033;
const ITEM_CLIMBING_BOOTS: i32 = 3105;
const ITEM_RUNE_ARROW: i32 = 892;
const ITEM_RUNE_MED_HELM: i32 = 1147;
const ITEM_RUNE_CHAINBODY: i32 = 1113;
const ITEM_RUNE_PLATELEGS: i32 = 1079;

// Exact WildySwarm-v1 / WildyPvP-v3 Pure Tribrid worn gear (+6 Magic Atk, +16 with Staff of Fire).
const TRIBRID_WORN_IDS: [i32; 7] = [
    ITEM_WIZARD_HAT,
    ITEM_AMULET_OF_STRENGTH,
    ITEM_MAGIC_SHORTBOW,
    ITEM_ZAMORAK_ROBE_TOP,
    ITEM_ZAMORAK_ROBE_BOTTOM,
    ITEM_CLIMBING_BOOTS,
    ITEM_RUNE_ARROW,
];

pub(super) fn kit_pure_hybrid_at_safe_bank(
    slot: &mut LiveDuelSlot,
    safe_x: i32,
) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, safe_x, 3493);
    // Exact WildySwarm-v1 / WildyPvP-v3 Pure Tribrid stats, worn gear, and slot order
    // (train_wildy_swarm_v1.py:550-613): unlocks Fire Wave (75), Earth Wave (70), Entangle (79).
    slot.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "setvar zanaris 6",
        "setvar death_equiproom 80",
        "setstat attack 75",
        "setstat defence 1",
        "setstat strength 92",
        "setstat hitpoints 88",
        "setstat ranged 99",
        "setstat prayer 52",
        "setstat magic 99",
        "setvar com_mode 1",
        "setvar autocast_spell 0",
        "setvar attackstyle_magic 0",
        "setvar poison 0",
        "setvar frozen 0",
        "give bluewizhat 1",
        "give amulet_of_strength 1",
        "give magic_shortbow 1",
        "give zamrobetop 1",
        "give zamrobebottom 1",
        "give death_climbingboots 1",
        "give rune_arrow 200",
    ])?;
    slot.wear_inventory_ids(&TRIBRID_WORN_IDS)?;
    slot.run_cheat_batches(&[
        "give dragon_dagger 1",
        "give rune_scimitar 1",
        "give staff_of_fire 1",
        "give shark 4",
        "give tbwt_cooked_karambwan 2",
        "give 4doseprayerrestore 1",
        "give airrune 400",
        "give bloodrune 80",
        "give waterrune 200",
        "give earthrune 200",
        "give naturerune 60",
        "~energy",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "~skull 500",
    ])?;
    slot.ensure_run_orb_on()
}

pub(super) fn kit_alice(alice: &mut LiveDuelSlot, spawn: WorldTile) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, 3093, 3493);
    let wild_tele = interact::tele_args(spawn.level, spawn.x, spawn.z);
    alice.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "~clearskull",
        "setstat attack 75",
        "setstat defence 40",
        "setstat strength 78",
        "setstat hitpoints 68",
        "setstat ranged 70",
        "setstat prayer 43",
        "setstat magic 70",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "setvar com_mode 1",
        "setvar poison 0",
        "setvar frozen 0",
        "give rune_med_helm 1",
        "give rune_chainbody 1",
        "give rune_platelegs 1",
    ])?;
    alice.wear_inventory_ids(&[ITEM_RUNE_MED_HELM, ITEM_RUNE_CHAINBODY, ITEM_RUNE_PLATELEGS])?;
    alice.run_cheat_batches(&[
        "give shark 1",
        "give lobster 1",
        "give tbwt_cooked_karambwan 1",
        "give 4doseprayerrestore 1",
        "~energy",
        &wild_tele,
    ])
}

pub(super) fn kit_bob(bob: &mut LiveDuelSlot, spawn: WorldTile) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, 3094, 3493);
    let wild_tele = interact::tele_args(spawn.level, spawn.x, spawn.z);
    bob.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "setvar zanaris 6",
        "setvar death_equiproom 80",
        "setstat attack 75",
        "setstat defence 1",
        "setstat strength 92",
        "setstat hitpoints 88",
        "setstat ranged 99",
        "setstat prayer 52",
        "setstat magic 99",
        "setvar com_mode 1",
        "setvar autocast_spell 0",
        "setvar attackstyle_magic 0",
        "setvar poison 0",
        "setvar frozen 0",
        "give bluewizhat 1",
        "give amulet_of_strength 1",
        "give magic_shortbow 1",
        "give zamrobetop 1",
        "give zamrobebottom 1",
        "give death_climbingboots 1",
        "give rune_arrow 200",
    ])?;
    bob.wear_inventory_ids(&TRIBRID_WORN_IDS)?;
    bob.run_cheat_batches(&[
        "give dragon_longsword 1",
        "give staff_of_fire 1",
        "give shark 2",
        "give airrune 400",
        "give bloodrune 80",
        "give waterrune 200",
        "give earthrune 200",
        "give naturerune 60",
        "~energy",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "~skull 500",
        &wild_tele,
    ])
}

pub(super) fn wear_one_item(
    snapshot: &GameSnapshot,
    client: &mut Client,
    obj_id: i32,
) -> Result<(), String> {
    let item = snapshot
        .inventory()
        .iter()
        .find(|it| it.def.id == obj_id)
        .ok_or_else(|| format!("missing inventory item id {obj_id} before equip"))?;
    let mut inter = Interactions::new(snapshot, client);
    if matches!(
        inter.wear_at(item.def.id, Some(item.slot)),
        SendResult::Sent { .. }
    ) {
        return Ok(());
    }
    ProtSend::opheld2(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(client, &pkt))
        .map_err(|e| format!("opheld2 wear failed for {obj_id}: {e}"))
}

pub(super) fn login_with_retry(
    client: &mut Client,
    username: &str,
    password: &str,
) -> Result<(), String> {
    let deadline = Instant::now() + LOGIN_RETRY_TIMEOUT;
    loop {
        match client.login(username, password, false) {
            Ok(()) => return Ok(()),
            Err(err) if err.code == 5 && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(format!("login `{username}` failed: {err:?}")),
        }
    }
}
