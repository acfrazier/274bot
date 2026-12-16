//! The target pickers: the posted npc, loc, ground and keeper rows a verb is
//! dispatched at, and the identity each one is joined to.

use super::*;
use std::ops::ControlFlow;

/// The frozen spawn filter over this call's posted npc page: a row whose
/// posted display name is one of the row family's cap-documented wizards,
/// whose posted actions carry `Attack`, and whose network path head is inside
/// the frozen radius of this call's network `here`. The row that targets the
/// player wins, else the nearest, then posted order — the scan only replaces
/// its best on a strict improvement, exactly like the landed loc picker.
///
/// A row without an index, without a posted name, without the action, without
/// a valid network tile, or without the posted local tile matches nothing. A
/// page with no match picks nothing: the encounter waits rather than Attacking
/// the nearest anything. The name compared is the posted one and the name the
/// verb carries is that same posted string — no frozen debugname is ever
/// substituted for it.
pub(in crate::clue) fn pick_npc<'a>(
    npc_type: Option<i32>,
    names: &[&str],
    pages: &'a dyn Pages,
    self_slot: Option<i32>,
    here: Option<Tile>,
) -> Option<(i32, &'a str)> {
    let mut best: Option<(i32, &'a str, i64, bool)> = None;
    pages.for_each_npc(&mut |row| {
        if let Some(candidate @ (_, _, distance, mine)) =
            npc_candidate(row, npc_type, names, self_slot, here)
        {
            let better = match &best {
                None => true,
                Some((_, _, best_distance, best_mine)) => {
                    (mine && !*best_mine) || (mine == *best_mine && distance < *best_distance)
                }
            };
            if better {
                best = Some(candidate);
            }
        }
        ControlFlow::Continue(())
    });
    best.map(|(index, name, _, _)| (index, name))
}

/// The picker's chosen row: the posted tile and id the verb is dispatched at,
/// the canonical action, and an optional native fact about operating it here.
pub(in crate::clue) struct Pick {
    pub(in crate::clue) tile: Tile,
    pub(in crate::clue) id: i32,
    pub(in crate::clue) action: &'static str,
    pub(in crate::clue) can_operate_here: Option<bool>,
}

/// The frozen `pickSearchLoc` rank: `Search` before `Open`, matched
/// case-insensitively on the posted action strings and emitted canonically.
pub(in crate::clue) const SEARCH_OPS: [&str; 2] = ["Search", "Open"];

/// The frozen `pickSearchLoc` rank: posted rows on the decoded tile's level,
/// within `ARRIVE_RADIUS` Chebyshev of the decoded tile (not of `here`), whose
/// actions carry `Search` then `Open`. Nearest wins, then the action rank, then
/// posted order — the scan only replaces the best on a strict improvement. The
/// verb keeps the row's own tile and posted id, so the host matches the type
/// identity it was posted with. Native Sherlock may also post
/// `can_operate_here`; absent or malformed facts remain unknown.
pub(in crate::clue) fn pick_loc(pages: &dyn Pages, tile: Tile) -> Option<Pick> {
    let mut best: Option<(Pick, i64, usize)> = None;
    pages.for_each_loc(&mut |row| {
        if let Some((pick, distance, rank)) = loc_candidate(row, tile) {
            let closer = match &best {
                None => true,
                Some((_, best_distance, best_rank)) => {
                    distance < *best_distance || (distance == *best_distance && rank < *best_rank)
                }
            };
            if closer {
                best = Some((pick, distance, rank));
            }
        }
        ControlFlow::Continue(())
    });
    best.map(|(pick, _, _)| pick)
}

/// One posted ground row a Take can be dispatched at: the posted id that tells
/// the row apart, the name the page posted beside it, and its own posted tile.
pub(in crate::clue) struct Ground<'a> {
    pub(in crate::clue) id: i32,
    pub(in crate::clue) name: &'a str,
    pub(in crate::clue) tile: Tile,
}

/// The frozen `collectReward` ground scan: the first posted row on the posted
/// `here` tile whose actions carry `Take` and whose id is neither the frozen
/// `SHARK_ID` nor an id this collect already Dropped.
///
/// A same-tile row is at Chebyshev zero from `here`, so nearest-then-posted is
/// posted order. A row that is not the marshalled
/// `{ id, name, x, z, level, actions }` shape, a row with no posted name, and
/// every row on another tile are skipped rather than guessed at: the verb is
/// the row's own tile and the name the host resolves by first name match.
pub(in crate::clue) fn pick_ground<'a>(
    pages: &'a dyn Pages,
    here: Tile,
    discarded: &[i32],
) -> Option<Ground<'a>> {
    let mut found = None;
    pages.for_each_ground(&mut |row| {
        if let Some(ground) = ground_candidate(row, here, discarded) {
            found = Some(ground);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

/// The posted ground row this key Take dispatches at: the posted row whose own
/// id is the key the key-keeper row names, whose actions carry the frozen
/// `Take`, and whose own posted tile is on the published spawn's level inside
/// `ARRIVE_RADIUS` of that tile. Posted order decides, so the first such row
/// wins, and the verb keeps that row's own tile and the name posted beside it.
///
/// The collect's own ground scan is not this read and is never reused: the
/// frozen `DROP_RADIUS` of twelve and the shark id are the jailer's and the
/// casket's, this row is identified by the key's own id rather than by the tile
/// the player stands on, and nothing about the pack's food is read. A row that
/// is not the marshalled shape, that posted no name and every row on another
/// tile or off the radius are skipped rather than guessed at.
pub(in crate::clue) fn pick_key(pages: &dyn Pages, key_id: i32, spawn: Tile) -> Option<Ground<'_>> {
    let mut found = None;
    pages.for_each_ground(&mut |row| {
        if let Some(ground) = key_candidate(row, key_id, spawn) {
            found = Some(ground);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

/// Whether this call's posted ground page still carries `id`: the settlement a
/// Take is read through, never an inventory count.
pub(in crate::clue) fn ground_posted(pages: &dyn Pages, id: i32) -> bool {
    let mut found = false;
    pages.for_each_ground(&mut |row| {
        found = row.id == Some(id);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// Whether this call's posted pack page carries the Dig verb's item: a row
/// with a positive count whose posted display name is the frozen `Spade`,
/// compared the way the landed collect compares a posted droppable name.
///
/// The page is the pack page the collect arm reads from the same posted
/// snapshot, and it is read at call time. A page that does not carry the name
/// is a `wait` — never a refusal token, never `abandon`, and never a reason
/// to fetch from a bank or scan a ground spawn.
pub(in crate::clue) fn spade_posted(pages: &dyn Pages) -> bool {
    let mut found = false;
    pages.for_each_inv(&mut |row| {
        found = positive_count(row.count) && named_as(row.name, SPADE_NAME);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// The identity one posted npc page row is joined to. The identity belongs to
/// the caller's own family — a landed talk step's npc, or one published
/// `trio_givers` row — and the *rule* around it (the posted scene index, the
/// posted display name the verb carries, the posted talk action) is this
/// machine's single read.
pub(in crate::clue) enum NpcIdentity<'a> {
    /// A landed talk step's own npc: the selected packed type id against the
    /// posted `id`, or the selected display name against the posted `name`, the
    /// way that arm has always joined them.
    Talk { id: i32, name: &'a str },
    /// A published `trio_givers` row, whose packed id is the identity: the
    /// posted display name is only the fallback a page that posted no id at all
    /// leaves. The `observatory_professor2` lookalike posts this giver's own
    /// display name under another packed id and is never this family.
    Giver(&'a TrioGiverRow),
    /// The toll keeper this token shops at: the selected packed type and
    /// display name of the Shantay spawn. Its verb is the one this arm
    /// dispatches — a posted `Trade`, never a talk op — so the action it rides
    /// is read by [`Self::action`] rather than by the landed `talk_op`.
    Shantay,
}

impl NpcIdentity<'_> {
    /// Whether this posted row's own identity is this one, matched exactly the
    /// way the variant names it.
    pub(in crate::clue) fn names(&self, row: &NpcRef<'_>, posted: &str) -> bool {
        match self {
            Self::Talk { id, name } => row.id == Some(*id) || posted.eq_ignore_ascii_case(name),
            Self::Giver(giver) => match row.id {
                Some(id) => id == giver.id,
                None => posted.eq_ignore_ascii_case(&giver.name),
            },
            Self::Shantay => match row.id {
                Some(id) => id == SHANTAY_NPC_ID,
                None => posted.eq_ignore_ascii_case(SHANTAY_NAME),
            },
        }
    }

    /// The posted action this identity's own verb rides: the talk arms read the
    /// page's own talk action (the landed `talk_op`), and the toll keeper must
    /// list the frozen `Trade` — a posted row without it is not a keeper this
    /// arm clicks. Neither arm ever invents an action the page did not post.
    pub(in crate::clue) fn action<'a>(&self, row: &NpcRef<'a>) -> Option<&'a str> {
        match self {
            Self::Shantay => row.actions.has(TRADE).then_some(TRADE),
            Self::Talk { .. } | Self::Giver(_) => row.actions.talk(),
        }
    }
}

/// One posted npc row that names the npc this caller is looking for, as the
/// pickers read it: the posted scene index the host matches, the posted display
/// name and the posted action this identity's verb rides — the landed talk
/// action for a talk step or a giver, the frozen `Trade` for the toll keeper.
///
/// The identity and its action are `NpcIdentity`'s, and the script alias is
/// never compared to a posted string: the page carries no alias at all. A row
/// that posted no index, no name, or no action this identity dispatches at is
/// not a row this arm can use.
pub(in crate::clue) fn named_row<'a>(
    row: NpcRef<'a>,
    identity: &NpcIdentity<'_>,
) -> Option<(i32, &'a str, &'a str)> {
    let index = row.index?;
    let posted = row.name.filter(|posted| !posted.is_empty())?;
    if !identity.names(&row, posted) {
        return None;
    }
    Some((index, posted, identity.action(&row)?))
}

/// One posted npc row the talk arm has picked: the posted scene index the host
/// matches, the posted name and posted talk action the verb carries, the
/// network path head a walk would go to, and the measure the pick was ranked
/// by.
pub(in crate::clue) struct TalkPick<'a> {
    pub(in crate::clue) index: i32,
    pub(in crate::clue) name: &'a str,
    pub(in crate::clue) action: &'a str,
    pub(in crate::clue) tile: Option<Tile>,
    pub(in crate::clue) distance: i64,
}

/// The identity-only picker: the nearest posted row that names this step's npc
/// and lists a talk action, ranked by network distance from this call's posted
/// `here`. The scan only replaces its best on a strict improvement, so ties
/// keep posted order.
///
/// The five steps whose jm2 spawn is not unique take this read, and it is the
/// posted page's own answer: no alias, no first-in-file row and no frozen
/// coordinate is ever picked, and a page with no match picks nothing.
pub(in crate::clue) fn pick_talk<'a>(
    identity: &NpcIdentity<'_>,
    pages: &'a dyn Pages,
    here: Tile,
) -> Option<TalkPick<'a>> {
    let mut best: Option<TalkPick<'a>> = None;
    pages.for_each_npc(&mut |row| {
        let Some((index, posted, action)) = named_row(row, identity) else {
            return ControlFlow::Continue(());
        };
        let Some((tile, distance)) = row.distance(Some(here)) else {
            return ControlFlow::Continue(());
        };
        let better = match &best {
            None => true,
            Some(best) => distance < best.distance,
        };
        if better {
            best = Some(TalkPick {
                index,
                name: posted,
                action,
                tile: Some(tile),
                distance,
            });
        }
        ControlFlow::Continue(())
    });
    best
}

/// The unique-spawn picker: the nearest posted row that names this npc, lists a
/// talk action, has a valid network path head on the published spawn's level,
/// and is within the frozen radius either of the local network tile or the
/// published spawn. Ranking is always the local-to-target network distance.
///
/// The radius is part of the membership and not only of the verb: a wanderer
/// outside it is not this step's npc, so the arm keeps the published tile and
/// waits instead of chasing a second target. Strict improvement only, so ties
/// keep posted order.
///
/// The talk arm's own unique-spawn steps and the trio acquire chain's givers are
/// both this read, each over its own family's `(id, name)`; neither ever
/// substitutes an alias for the posted name it dispatches.
pub(in crate::clue) fn pick_at_spawn<'a>(
    identity: &NpcIdentity<'_>,
    pages: &'a dyn Pages,
    spawn: Tile,
    here: Option<Tile>,
) -> Option<TalkPick<'a>> {
    let mut best: Option<TalkPick<'a>> = None;
    pages.for_each_npc(&mut |row| {
        let Some((index, posted, action)) = named_row(row, identity) else {
            return ControlFlow::Continue(());
        };
        let Some((tile, distance)) = row.distance(here) else {
            return ControlFlow::Continue(());
        };
        if tile.level != spawn.level {
            return ControlFlow::Continue(());
        }
        if distance > i64::from(ARRIVE_RADIUS) && chebyshev(tile, spawn) > i64::from(ARRIVE_RADIUS)
        {
            return ControlFlow::Continue(());
        }
        let better = match &best {
            None => true,
            Some(best) => distance < best.distance,
        };
        if better {
            best = Some(TalkPick {
                index,
                name: posted,
                action,
                tile: Some(tile),
                distance,
            });
        }
        ControlFlow::Continue(())
    });
    best
}

/// The keeper pick over this call's posted npc page: the posted row whose own
/// packed id — or, failing that, whose posted display name — is the keeper this
/// key row names, that lists the posted `Attack`, and that has a valid network
/// path head on the published spawn's level inside the frozen radius of either
/// the local network tile or the spawn.
///
/// The sibling of `pick_at_spawn`, and never a reuse of it: the identity here is
/// the keeper's packed type and the action is `Attack`, where the talk arm's own
/// pick reads a `talk_op` over its family's npc. Ranking uses local-to-target
/// network distance; ties keep posted order. Missing local or network facts
/// match nothing.
pub(in crate::clue) fn pick_keeper<'a>(
    id: i32,
    name: &str,
    pages: &'a dyn Pages,
    spawn: Tile,
    here: Option<Tile>,
) -> Option<(i32, &'a str)> {
    let mut best: Option<(i32, &'a str, i64)> = None;
    pages.for_each_npc(&mut |row| {
        if let Some(candidate @ (_, _, distance)) = keeper_candidate(row, id, name, spawn, here) {
            let better = match &best {
                None => true,
                Some((_, _, best)) => distance < *best,
            };
            if better {
                best = Some(candidate);
            }
        }
        ControlFlow::Continue(())
    });
    best.map(|(index, posted, _)| (index, posted))
}

/// The npc row the guardian pick may take: named or typed, attackable, and
/// inside the guardian radius of `here`. Yields its index, posted name,
/// distance, and whether it targets the player.
fn npc_candidate<'a>(
    row: NpcRef<'a>,
    npc_type: Option<i32>,
    names: &[&str],
    self_slot: Option<i32>,
    here: Option<Tile>,
) -> Option<(i32, &'a str, i64, bool)> {
    let index = row.index?;
    let name = non_empty_name(row.name)?;
    if !typed_npc(npc_type, row.id) && !any_name_matches(names, name) {
        return None;
    }
    if !row.actions.has(ATTACK) {
        return None;
    }
    let (_, distance) = row.distance(here)?;
    if distance > i64::from(GUARDIAN_RADIUS) {
        return None;
    }
    Some((index, name, distance, row.targets_me(self_slot)))
}

/// The loc row the search pick may take: on the decoded tile's level, inside
/// the arrival radius, and carrying a `SEARCH_OPS` action. Yields the pick, its
/// distance from `tile`, and its action rank.
fn loc_candidate(row: LocRef<'_>, tile: Tile) -> Option<(Pick, i64, usize)> {
    let (Some(id), Some(row_tile)) = (row.id, row.tile) else {
        return None;
    };
    if row_tile.level != tile.level {
        return None;
    }
    let distance = chebyshev(row_tile, tile);
    if distance > i64::from(ARRIVE_RADIUS) {
        return None;
    }
    let rank = search_rank(row.actions)?;
    let pick = Pick {
        tile: row_tile,
        id,
        action: SEARCH_OPS[rank],
        can_operate_here: row.can_operate_here,
    };
    Some((pick, distance, rank))
}

/// The first `SEARCH_OPS` action the row's posted actions carry.
fn search_rank(actions: Actions<'_>) -> Option<usize> {
    SEARCH_OPS.iter().position(|op| actions.has(op))
}

/// The ground row a Take may dispatch at on the `here` tile: not the shark, not
/// a discarded id, with a posted name and the Take action.
fn ground_candidate<'a>(row: GroundRef<'a>, here: Tile, discarded: &[i32]) -> Option<Ground<'a>> {
    let (Some(id), Some(tile)) = (row.id, row.tile) else {
        return None;
    };
    if id == SHARK_ID || discarded.contains(&id) || tile != here {
        return None;
    }
    let name = non_empty_name(row.name)?;
    if !row.actions.has(TAKE) {
        return None;
    }
    Some(Ground { id, name, tile })
}

/// The ground row a key Take may dispatch at: the key's own id, on the spawn's
/// level inside the arrival radius, with a posted name and the Take action.
fn key_candidate<'a>(row: GroundRef<'a>, key_id: i32, spawn: Tile) -> Option<Ground<'a>> {
    let (Some(id), Some(tile)) = (row.id, row.tile) else {
        return None;
    };
    if id != key_id || tile.level != spawn.level {
        return None;
    }
    if chebyshev(tile, spawn) > i64::from(ARRIVE_RADIUS) {
        return None;
    }
    let name = non_empty_name(row.name)?;
    if !row.actions.has(TAKE) {
        return None;
    }
    Some(Ground { id, name, tile })
}

/// The keeper row the keeper pick may take: the packed id or posted name the
/// key names, attackable, on the spawn's level, inside the arrival radius of
/// either the local tile or the spawn.
fn keeper_candidate<'a>(
    row: NpcRef<'a>,
    id: i32,
    name: &str,
    spawn: Tile,
    here: Option<Tile>,
) -> Option<(i32, &'a str, i64)> {
    let index = row.index?;
    let posted = non_empty_name(row.name)?;
    let named = row.id == Some(id) || posted.eq_ignore_ascii_case(name);
    if !named || !row.actions.has(ATTACK) {
        return None;
    }
    let (tile, distance) = row.distance(here)?;
    if tile.level != spawn.level {
        return None;
    }
    if distance > i64::from(ARRIVE_RADIUS) && chebyshev(tile, spawn) > i64::from(ARRIVE_RADIUS) {
        return None;
    }
    Some((index, posted, distance))
}

/// The posted display name when it is not empty.
fn non_empty_name(name: Option<&str>) -> Option<&str> {
    name.filter(|name| !name.is_empty())
}

/// Whether the posted display name is `wanted`, ignoring ASCII case.
fn named_as(name: Option<&str>, wanted: &str) -> bool {
    name.is_some_and(|name| name.eq_ignore_ascii_case(wanted))
}

/// Whether any of `names` is `name`, ignoring ASCII case.
fn any_name_matches(names: &[&str], name: &str) -> bool {
    names.iter().any(|wanted| name.eq_ignore_ascii_case(wanted))
}

/// Whether the posted npc type is `wanted`; a row that posted no type matches
/// nothing.
fn typed_npc(wanted: Option<i32>, id: Option<i32>) -> bool {
    wanted.is_some_and(|wanted| id == Some(wanted))
}

/// Whether a posted count is positive; an unposted count is not.
pub(in crate::clue) fn positive_count(count: Option<i32>) -> bool {
    count.is_some_and(|count| count > 0)
}
