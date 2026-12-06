use super::*;

pub(super) fn pair_near(snap: &GameSnapshot, dest: WorldTile, radius: i32) -> bool {
    snap.tile().is_some_and(|(x, z, level)| {
        level == dest.level && (x - dest.x).abs() <= radius && (z - dest.z).abs() <= radius
    })
}

pub(super) fn pair_inv_id(snap: &GameSnapshot, id: i32) -> i32 {
    snap.inv()
        .iter()
        .filter(|(item_id, _)| *item_id == id)
        .map(|(_, count)| *count)
        .sum()
}

pub(super) fn within(rect: (i32, i32, i32, i32), x: i32, z: i32) -> bool {
    (rect.0..=rect.1).contains(&x) && (rect.2..=rect.3).contains(&z)
}

pub(super) fn pair_inv_any(snap: &GameSnapshot) -> bool {
    snap.inv().iter().any(|(_, count)| *count > 0)
}

pub(super) fn pair_weapon_equipped(snap: &GameSnapshot) -> bool {
    snap.equipment()
        .iter()
        .any(|item| item.count > 0 && item.def.id > 0)
}

pub(super) fn pair_wear_first_inv(c: &mut Client, snap: &GameSnapshot) {
    let Some((id, _)) = snap.inv().iter().copied().find(|(_, count)| *count > 0) else {
        return;
    };
    match Interactions::new(snap, c).wear(id) {
        SendResult::Sent { .. } | SendResult::Refused { .. } => {}
    }
}

pub(super) fn pair_bank_id(snap: &GameSnapshot, id: i32) -> i32 {
    snap.bank()
        .iter()
        .filter(|row| row.def.id == id)
        .map(|row| row.count)
        .sum()
}

pub(super) fn pair_stat(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.base)
        .unwrap_or(0)
}

pub(super) fn pair_local_name(snap: &GameSnapshot) -> Option<&str> {
    snap.local_player()
        .and_then(|local| local.player.actor.name.as_deref())
}

/// Two posted player names are the same account: case and `_`/space
/// spelling differ between the login name and the displayed one.
pub(super) fn same_player(a: &str, b: &str) -> bool {
    fn fold(name: &str) -> impl Iterator<Item = char> + '_ {
        name.trim().chars().map(|c| {
            if c == '_' {
                ' '
            } else {
                c.to_ascii_lowercase()
            }
        })
    }
    fold(a).eq(fold(b))
}

pub(super) fn pair_effective_stat(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.effective)
        .unwrap_or(0)
}

/// Hitpoints (stat 3) observed from stats the server has sent since
/// login, or `None` when this snapshot carries no such observation.
///
/// The received signal is the snapshot's own: the native snapshot
/// treats the stat table as observed only when it is non-empty and no
/// used skill posts base 0 (`crates/api/src/snapshot/native.rs`,
/// `NativeSnapshot::stats`). That test separates a sent table from the
/// client's initial state, because the client arrays start at 0
/// (`vendor/fr-client-rust/crates/client/src/client/client.rs`,
/// `stat_base_level: vec![0; Skill::count]`) and a stat packet writes
/// a base of at least 1 for the skill it carries (the same file's
/// `UPDATE_STAT` arm: `let mut base: i32 = 1`). A stat rebuild alone
/// does not prove receipt: it copies all 25 rows from those arrays
/// (`crates/api/src/snapshot/decode.rs`, `rebuild_stat`), zeros
/// included, and a scene rebuild re-arms it. A dead account still
/// passes the signal: death sets hitpoints effective 0, never its
/// base. Unlike [`pair_effective_stat`], an absent hitpoints row is
/// missing data here, not 0.
pub(super) fn pair_observed_hp(snap: &GameSnapshot) -> Option<i32> {
    let stats = snap.stats();
    if stats.is_empty() || stats.iter().any(|row| row.used && row.base <= 0) {
        return None;
    }
    stats
        .iter()
        .find(|row| row.index == 3 && row.used && row.base > 0)
        .map(|row| row.effective)
}

pub(super) fn pair_xp(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.xp)
        .unwrap_or(0)
}

pub(super) fn pair_varp(snap: &GameSnapshot, id: i32) -> Option<i32> {
    snap.varps()
        .iter()
        .find(|varp| varp.index == id)
        .map(|varp| varp.value)
}

pub(super) fn pair_inv_named(snap: &GameSnapshot, name: &str) -> i32 {
    snap.inventory()
        .iter()
        .filter(|item| item.def.name.as_deref() == Some(name))
        .map(|item| item.count)
        .sum()
}

pub(super) fn pair_equipped_ids(snap: &GameSnapshot, ids: &[i32]) -> bool {
    ids.iter().all(|id| pair_has_equipped(snap, *id))
}

fn pair_has_equipped(snap: &GameSnapshot, id: i32) -> bool {
    snap.equipment()
        .iter()
        .any(|item| item.def.id == id && item.count > 0)
}

pub(super) fn pair_visible_peers(snap: &GameSnapshot) -> usize {
    snap.players()
        .iter()
        .filter(|player| !player.actor.name.as_deref().unwrap_or("").is_empty())
        .count()
}
