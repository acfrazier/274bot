//! The landed verb builders the Entrana strip and restore send, one step each.

use super::*;

/// The landed `unequip` step: the host's worn-row `Remove` by resolved display
/// name, which is the only verb that can take a worn restricted row off. The
/// landed `wear` resolves inventory rows alone, so it can put a name back on
/// and can never take one off. No row id and no slot: the host resolves the
/// name it is handed.
pub(in crate::clue) fn unequip_verb(name: &str, token: u64) -> Value {
    json!({ "kind": "unequip", "token": token, "name": name })
}

/// The landed `wear` step: the landed equip-from-pack verb the shim's own
/// `Equipment.equip` queues, and the one the restore's wear-back rides. No row
/// id and no slot: the host resolves the name it is handed.
pub(in crate::clue) fn wear_verb(name: &str, token: u64) -> Value {
    json!({ "kind": "wear", "token": token, "name": name })
}

/// The landed `deposit` step, one restricted name at a time: the first posted
/// pack row with a positive count whose selected category is restricted under
/// the monk's rule — whether this strip just unequipped it or the player
/// already carried it — and never the ordinary loot deposit.
pub(in crate::clue) fn deposit_verb(name: &str, token: u64) -> Value {
    json!({ "kind": "deposit", "token": token, "name": name })
}

/// The landed `withdraw` step for one missing listed name: the frozen
/// `Bank.withdraw(name, 'Withdraw-1')`, one chunk of one.
pub(in crate::clue) fn withdraw_verb(name: &str, token: u64) -> Value {
    json!({ "kind": "withdraw", "token": token, "name": name, "action": WITHDRAW_ONE })
}

/// The landed `walk-nearest-bank` step: Rust picks the stand from the packed
/// world, so this machine sends no tile of its own and never a frozen one.
pub(in crate::clue) fn walk_nearest_bank_verb(token: u64) -> Value {
    json!({ "kind": "walk-nearest-bank", "token": token })
}

pub(in crate::clue) fn bank_stand_walk_verb(tile: Tile, token: u64) -> Value {
    json!({
        "kind": "walk",
        "token": token,
        "x": tile.x,
        "z": tile.z,
        "level": tile.level,
    })
}

/// The landed `close` step: the open bank interface's own close, once the
/// strip's deposit or the restore's claim is done with it.
pub(in crate::clue) fn close_verb(token: u64) -> Value {
    json!({ "kind": "close", "token": token })
}

/// The landed `open-booth` step over the posted booth: its own tile, id and —
/// when the page posted them — name and action, the way the landed bank
/// helpers enqueue it. Nothing about it is invented and no stand is picked
/// here.
pub(in crate::clue) fn open_booth_verb(booth: &BoothRef<'_>, token: u64) -> Value {
    let mut step = json!({
        "kind": "open-booth",
        "token": token,
        "x": booth.x,
        "z": booth.z,
        "level": booth.level,
        "id": booth.id,
    });
    if let Some(name) = booth.name {
        step["name"] = json!(name);
    }
    if let Some(action) = booth.action {
        step["action"] = json!(action);
    }
    step
}
