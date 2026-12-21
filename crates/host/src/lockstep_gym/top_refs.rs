//! Stack-only fixed-capacity top-$N$ reference selection and deterministic player/NPC sorting
//! (`0` heap allocations).

use api::snapshot::{ActorKind, ActorTargetView, GameSnapshot, NpcView, PlayerView, WorldTile};
use script::combat::CombatTables;

use crate::friendly::FriendlySet;

/// Chebyshev distance between two world tiles on the horizontal plane.
pub(crate) fn cheb_dist(a: WorldTile, b: WorldTile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

/// Fixed-capacity stack slice holding up to `N` sorted references (`0` heap allocations).
pub(crate) struct TopRefs<'a, T, const N: usize> {
    items: Option<([&'a T; N], usize)>,
}

impl<'a, T, const N: usize> TopRefs<'a, T, N> {
    /// Borrow the populated prefix `0..len` (`<= N`).
    pub(crate) fn as_slice(&self) -> &[&'a T] {
        match &self.items {
            Some((arr, len)) => &arr[..*len],
            None => &[],
        }
    }
}

impl<'a, T, const N: usize> std::ops::Deref for TopRefs<'a, T, N> {
    type Target = [&'a T];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

pub(crate) fn select_top_refs<'a, T, K, const N: usize>(
    iter: impl Iterator<Item = &'a T>,
    mut key_fn: impl FnMut(&'a T) -> K,
) -> TopRefs<'a, T, N>
where
    K: Ord + Copy,
{
    let mut slots: Option<([&'a T; N], [K; N], usize)> = None;
    for item in iter {
        let key = key_fn(item);
        match &mut slots {
            None => slots = Some(([item; N], [key; N], 1)),
            Some((arr, keys, len)) => insert_top_ref(arr, keys, len, item, key),
        }
    }
    TopRefs {
        items: slots.map(|(arr, _, len)| (arr, len)),
    }
}

fn insert_top_ref<'a, T, K: Ord + Copy, const N: usize>(
    arr: &mut [&'a T; N],
    keys: &mut [K; N],
    len: &mut usize,
    item: &'a T,
    key: K,
) {
    if *len == N && key >= keys[N - 1] {
        return;
    }
    let pos = keys[..*len].partition_point(|existing| *existing <= key);
    if pos >= N {
        return;
    }
    let new_len = (*len + 1).min(N);
    let mut idx = new_len - 1;
    while idx > pos {
        arr[idx] = arr[idx - 1];
        keys[idx] = keys[idx - 1];
        idx -= 1;
    }
    arr[pos] = item;
    keys[pos] = key;
    *len = new_len;
}

/// Nearest 4 remote players sorted deterministically by `(is_friendly, cheb_dist, player.index)`,
/// placing non-friendly (hostile) players ahead of friendly teammates (`0` heap allocations).
pub(crate) fn sorted_nearby_players_with_friendly<'a>(
    snapshot: &'a GameSnapshot,
    friendly: Option<&FriendlySet>,
) -> TopRefs<'a, PlayerView, 4> {
    let here = snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l));
    select_top_refs(
        snapshot
            .players()
            .iter()
            .filter(|p| p.network.level == here.level),
        |p| player_sort_key(p, here, friendly),
    )
}

fn player_sort_key(
    player: &PlayerView,
    here: WorldTile,
    friendly: Option<&FriendlySet>,
) -> (bool, i32, usize) {
    let is_friendly = match friendly {
        Some(set) => set.contains_player(player),
        None => false,
    };
    (is_friendly, cheb_dist(here, player.network), player.index)
}

/// Top 6 nearby NPCs sorted deterministically by boss/threat priority (`0` heap allocations):
/// `(!attackable, boss_tier, !targeting_me, footprint_cheb_dist, npc.index)`, where
/// `size >= 5` bosses (KQ, KBD) always outrank `size == 4` adds (Kalphite Guardians) and
/// smaller NPCs.
#[cfg(test)]
pub(crate) fn sorted_nearby_npcs<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> TopRefs<'a, NpcView, 6> {
    sorted_nearby_npcs_for_target(snapshot, tables, None)
}

/// Threat-sorted nearby NPCs (`<= 6`), pinning live instances of `target_npc_id`
/// to slot 0 so boss/quest neural PvE never gets distracted by adjacent mobs
/// behind dungeon walls or locked doors.
pub(crate) fn sorted_nearby_npcs_for_target<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
    target_npc_id: Option<i32>,
) -> TopRefs<'a, NpcView, 6> {
    let here = snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l));
    let self_target = snapshot.local_player().map(|lp| ActorTargetView {
        kind: ActorKind::Player,
        index: lp.player.index,
    });
    let want_type = target_npc_id.and_then(|id| usize::try_from(id).ok());
    let multi = snapshot.world().multi_combat;
    select_top_refs(
        snapshot.npcs().iter().filter(|n| {
            let targeting_me = self_target.is_some() && n.target == self_target;
            n.network.level == here.level
                && (npc_is_attackable(n, tables) || targeting_me)
                && (multi || want_type.is_none() || n.r#type == want_type || targeting_me)
        }),
        |n| npc_threat_key(n, here, self_target, tables, want_type),
    )
}

fn npc_threat_key(
    npc: &NpcView,
    here: WorldTile,
    self_target: Option<ActorTargetView>,
    tables: &CombatTables,
    want_type: Option<usize>,
) -> (bool, bool, bool, u8, bool, i32, usize) {
    let attackable = npc_is_attackable(npc, tables);
    let dying = want_type.is_some() && npc.total_health > 0 && npc.health <= 0;
    let is_target = want_type.is_some_and(|want| npc.r#type == Some(want));
    let boss_tier = if npc.size >= 5 {
        0
    } else if npc.size == 4 {
        1
    } else {
        2
    };
    let targeting_me = self_target.is_some() && npc.target == self_target;
    let dist = npc_footprint_cheb_dist(here, npc.network, npc.size);
    (
        !attackable,
        dying,
        !is_target,
        boss_tier,
        !targeting_me,
        dist,
        npc.index,
    )
}

pub(crate) fn npc_footprint_cheb_dist(here: WorldTile, sw: WorldTile, size: i32) -> i32 {
    let span = size.max(1) - 1;
    let nearest_x = here.x.clamp(sw.x, sw.x + span);
    let nearest_z = here.z.clamp(sw.z, sw.z + span);
    (here.x - nearest_x).abs().max((here.z - nearest_z).abs())
}

/// True when `npc` exposes an `"Attack"` action in either its live snapshot actions or `CombatTables`.
pub(crate) fn npc_is_attackable(npc: &NpcView, tables: &CombatTables) -> bool {
    let action_attack = npc
        .actions
        .iter()
        .flatten()
        .any(|a| a.eq_ignore_ascii_case("Attack"));
    action_attack
        || npc
            .r#type
            .and_then(|t| i32::try_from(t).ok())
            .is_some_and(|id| tables.npc_attackable(id))
}
