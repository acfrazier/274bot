//! Target picks: the attackable actor a request selects, the single-way retarget
//! and the blocker that holds the bot in single-way combat.
use super::super::frame::Frame;
use super::super::request::{ActorKind, ActorRef, CombatRequest, Pick, Style, Target};
use super::super::tables::CombatTables;
use super::super::threats::{Threat, ThreatSet};
use super::{
    actor_attackable, corpse, health_rank, npc_actor, player_actor, stand_pending,
    taken_by_another, tile_distance,
};
use api::gather_methods::SceneRegionInput;
use api::snapshot::NpcView;

/// Pick an attackable target without allocating or weakening actor identity.
/// The parent machine retains a selected actor/type while it remains valid.
/// Reach filtering follows the executable style, not the authored opening style.
pub fn pick_target(
    request: &CombatRequest,
    executable_style: Style,
    frame: &Frame<'_>,
    threats: &ThreatSet,
    _tables: &CombatTables,
    seed: u64,
) -> Option<ActorRef> {
    match &request.target {
        Target::Npc {
            types,
            pick,
            not_targeting_others,
        } => pick_npc(
            request,
            executable_style,
            frame,
            seed,
            NpcPick {
                types,
                pick,
                not_targeting_others: *not_targeting_others,
                attackers_only: false,
                unlisted: false,
                evidence: None,
                except: None,
            },
        ),
        Target::Attacker { npcs, players } => attacker_pick(
            request,
            frame,
            threats,
            AttackerKinds {
                npcs: *npcs,
                players: *players,
            },
        ),
        Target::ExactNpc { index, npc_type } => frame
            .npcs
            .iter()
            .find(|npc| {
                npc.index == usize::from(*index) && npc.r#type == usize::try_from(*npc_type).ok()
            })
            .filter(|npc| !corpse(npc))
            .and_then(npc_actor)
            .filter(|actor| actor_attackable(frame, *actor)),
        Target::Player { name } => frame
            .players
            .iter()
            .find(|player| {
                player.actor.name.as_deref() == Some(name.as_ref())
                    && within_search_bounds(player.network, request.search_bounds.as_deref())
                    && attackable_player(frame, player)
            })
            .and_then(player_actor),
    }
}

/// Which kinds of attacker a request may fight.
struct AttackerKinds {
    npcs: bool,
    players: bool,
}

/// The attacker the request fights: the NPCs or players that hit the bot, the
/// strongest recent hitter first.
fn attacker_pick(
    request: &CombatRequest,
    frame: &Frame<'_>,
    threats: &ThreatSet,
    kinds: AttackerKinds,
) -> Option<ActorRef> {
    threats
        .iter(frame.tick)
        .filter(|threat| match threat.actor.kind {
            ActorKind::Npc => kinds.npcs,
            ActorKind::Player => kinds.players,
        })
        .filter(|threat| {
            actor_in_search_bounds(frame, threat.actor, request.search_bounds.as_deref())
        })
        .filter(|threat| actor_attackable(frame, threat.actor))
        .max_by_key(|threat| strongest_key(threat, frame.tick))
        .map(|threat| threat.actor)
}

/// The order of attackers: the largest estimated hit, then the most recent.
fn strongest_key(threat: &Threat, tick: u16) -> (u8, u16) {
    let magnitude = threat.max_hit_est().unwrap_or(u8::MAX);
    (
        magnitude,
        u16::MAX.wrapping_sub(tick.wrapping_sub(threat.last_seen)),
    )
}

/// Whether a player row is inside the request's bounds and attackable.
fn attackable_player(frame: &Frame<'_>, player: &api::snapshot::PlayerView) -> bool {
    player_actor(player).is_some_and(|actor| actor_attackable(frame, actor))
}

/// What [`pick_npc`] chooses among.
#[derive(Clone, Copy)]
struct NpcPick<'a> {
    types: &'a [i32],
    pick: &'a Pick,
    not_targeting_others: bool,
    /// Keep only the rows whose target is the local player: the single-way
    /// retarget ([`single_way_attacker`]) chooses among the NPCs that are
    /// hitting the bot.
    attackers_only: bool,
    /// With `attackers_only`: the pick of [`single_way_blocker`]. The NPC is
    /// not the target, so the request's engage radius does not apply, and it
    /// is not listed: a type in `types` is skipped, because a listed NPC is
    /// never a blocker ([`single_way_attacker`] takes it). A posted reach flood
    /// rooted at the bot drops an NPC that has no route to it (it only faces
    /// the bot, as a skeleton behind a closed gate does, and cannot be the one
    /// that hits it).
    unlisted: bool,
    /// With `attackers_only`: the NPCs with attack evidence. The one that
    /// attacked last comes first, because it holds the single-way lock.
    evidence: Option<&'a ThreatSet>,
    /// With `attackers_only`: the actor the server just refused, which the
    /// retarget never picks again.
    except: Option<ActorRef>,
}

/// The authored-NPC pick of [`pick_target`].
fn pick_npc(
    request: &CombatRequest,
    executable_style: Style,
    frame: &Frame<'_>,
    seed: u64,
    filter: NpcPick<'_>,
) -> Option<ActorRef> {
    // Walk to the stand first: a target near the stand is not
    // engageable from wherever the player happens to be, and a
    // melee click from outside its walls or fence never lands. The stand
    // gates starting an engagement: an NPC that already hits the bot needs
    // neither the stand nor a route, because it reached the bot.
    if !filter.attackers_only && stand_pending(request, frame) {
        return None;
    }
    let origin = request.stand.unwrap_or(frame.here);
    let reach = pick_reach(frame, executable_style, &filter)?;
    let mut best: Option<(ActorRef, u64, u64)> = None;
    let mut random_state = seed | 1;
    let mut seen = 0u64;
    for npc in frame.npcs.iter() {
        let Some((actor, route_steps)) = candidate(request, &filter, frame, origin, reach, npc)
        else {
            continue;
        };
        seen = seen.saturating_add(1);
        let distance = candidate_distance(request, &filter, frame, npc, actor, route_steps);
        let health = health_rank(npc);
        let replace = match (filter.pick, best) {
            (Pick::Nearest, Some((_, best_distance, _))) => distance < best_distance,
            (Pick::LowestHealth, Some((_, _, best_health))) => health < best_health,
            (Pick::Random, _) => {
                random_state ^= random_state << 13;
                random_state ^= random_state >> 7;
                random_state ^= random_state << 17;
                random_state.is_multiple_of(seen)
            }
            (_, None) => true,
        };
        if replace || best.is_none() {
            best = Some((actor, distance, health));
        }
    }
    best.map(|(actor, _, _)| actor)
}

/// The reach flood the pick measures routes on, when it applies. The outer
/// `None` means a stale posted flood gives no pick this poll.
fn pick_reach<'a>(
    frame: &Frame<'a>,
    executable_style: Style,
    filter: &NpcPick<'_>,
) -> Option<Option<&'a api::query::ReachQueryView>> {
    // Melee uses the posted reach flood when it starts at the
    // network tile. A stale posted flood gives no pick this poll.
    // Only a missing flood keeps straight-line picks.
    if filter.unlisted {
        return Some(crate::reach_rules::flood::live(
            frame.reach,
            Some(frame.local.player.network),
        ));
    }
    if executable_style == Style::Melee && !filter.attackers_only {
        if let Some(view) = frame.reach {
            return Some(Some(crate::reach_rules::flood::live(
                Some(view),
                Some(frame.local.player.network),
            )?));
        }
    }
    Some(None)
}

/// The NPC row as a candidate: its actor and its route steps when a flood
/// measures them. `None` when the row is filtered out.
fn candidate(
    request: &CombatRequest,
    filter: &NpcPick<'_>,
    frame: &Frame<'_>,
    origin: api::WorldTile,
    reach: Option<&api::query::ReachQueryView>,
    npc: &NpcView,
) -> Option<(ActorRef, Option<u32>)> {
    if corpse(npc)
        || listed(npc, filter.types) == filter.unlisted
        || !within_search_bounds(npc.network, request.search_bounds.as_deref())
        || (!filter.unlisted
            && tile_distance(npc.network, origin) > u32::from(request.engage_radius))
    {
        return None;
    }
    if filter.attackers_only && !attacker_row(npc, frame, filter.except) {
        return None;
    }
    let route_steps = match reach {
        Some(view) => crate::reach_rules::Target::npc(npc).steps_in(view),
        None => None,
    };
    if reach.is_some() && route_steps.is_none() {
        return None;
    }
    if filter.not_targeting_others && taken_by_another(npc, None, frame.me()) {
        return None;
    }
    let actor = npc_actor(npc)?;
    actor_attackable(frame, actor).then_some((actor, route_steps))
}

/// Whether the NPC row is one the single-way retarget may take: it targets the
/// local player and is not the refused actor.
fn attacker_row(npc: &NpcView, frame: &Frame<'_>, except: Option<ActorRef>) -> bool {
    let refused = match except {
        Some(skip) => npc_actor(npc) == Some(skip),
        None => false,
    };
    targets_player(npc, frame.me()) && !refused
}

/// Whether the NPC's type is one of the listed `types`.
fn listed(npc: &NpcView, types: &[i32]) -> bool {
    match npc.r#type {
        Some(id) => types
            .iter()
            .any(|wanted| usize::try_from(*wanted).ok() == Some(id)),
        None => false,
    }
}

/// The ordering key of a candidate: lower is preferred.
fn candidate_distance(
    request: &CombatRequest,
    filter: &NpcPick<'_>,
    frame: &Frame<'_>,
    npc: &NpcView,
    actor: ActorRef,
    route_steps: Option<u32>,
) -> u64 {
    if filter.attackers_only {
        // The NPC that attacked last comes first: it holds the single-way
        // lock, because every other NPC is refused while it attacks. Then
        // the NPC in combat with the bot, then the nearest to the bot.
        let age = filter
            .evidence
            .map_or(0, |set| evidence_age(set, frame.tick, actor));
        return (u64::from(age) << 40)
            | (u64::from(!npc.in_combat) << 32)
            | u64::from(tile_distance(npc.network, frame.here));
    }
    let origin = request.stand.unwrap_or(frame.here);
    let near = match route_steps {
        Some(steps) => u64::from(steps),
        None => u64::from(tile_distance(npc.network, origin)),
    };
    // In single-way combat an attack on any NPC but the one that last hit the
    // bot is refused for 8 ticks (`player_combat.rs2:115`), so the nearest
    // pick takes an NPC that is already in combat with the bot first. Another
    // pick order is the request's own, and a multiway map has no such rule.
    let attacker_first = matches!(filter.pick, Pick::Nearest) && !frame.world.multi_combat;
    if attacker_first {
        (u64::from(!(npc.in_combat && targets_player(npc, frame.me()))) << 32) | near
    } else {
        near
    }
}

/// Ticks since `actor` last showed attack evidence in `threats`; `u16::MAX`
/// when it shows none.
pub fn evidence_age(threats: &ThreatSet, tick: u16, actor: ActorRef) -> u16 {
    threats
        .iter(tick)
        .find(|threat| threat.actor == actor)
        .map_or(u16::MAX, |threat| tick.wrapping_sub(threat.last_seen))
}

/// True when the NPC row's target is the local player.
fn targets_player(npc: &NpcView, local_slot: usize) -> bool {
    npc.target
        .is_some_and(|target| target.kind == ActorKind::Player && target.index == local_slot)
}

/// The NPC that holds the bot in single-way combat: an attackable NPC the
/// request may fight whose target is the local player, other than `refused`
/// (the engaged actor whose attack the server just refused). In single-way
/// combat the attack is refused unless its target is the NPC that last
/// attacked the player (`player_combat.rs2:115`, `npc_combat.rs2:367-370`),
/// so after a refusal this is the target the content allows. The pick keeps
/// the authored NPC filters (types, search bounds, engage radius) and takes
/// the NPC that attacked last first (it holds the lock, listed or not), then
/// the NPC in combat with the bot, then the nearest. `None` when no such NPC
/// is observed.
pub fn single_way_attacker(
    request: &CombatRequest,
    executable_style: Style,
    frame: &Frame<'_>,
    threats: &ThreatSet,
    refused: Option<ActorRef>,
) -> Option<ActorRef> {
    match &request.target {
        Target::Npc { types, .. } => pick_npc(
            request,
            executable_style,
            frame,
            0,
            NpcPick {
                types,
                pick: &Pick::Nearest,
                not_targeting_others: false,
                attackers_only: true,
                unlisted: false,
                evidence: Some(threats),
                except: refused,
            },
        ),
        Target::Attacker { npcs: true, .. } => threats
            .iter(frame.tick)
            .filter(|threat| threat.actor.kind == ActorKind::Npc)
            .filter(|threat| Some(threat.actor) != refused)
            .filter(|threat| targets_local_npc(frame, threat.actor))
            .filter(|threat| {
                actor_in_search_bounds(frame, threat.actor, request.search_bounds.as_deref())
            })
            .filter(|threat| actor_attackable(frame, threat.actor))
            .max_by_key(|threat| strongest_key(threat, frame.tick))
            .map(|threat| threat.actor),
        // The exact actor is the only legal target: a refusal never retargets.
        Target::Attacker { npcs: false, .. } | Target::Player { .. } | Target::ExactNpc { .. } => {
            None
        }
    }
}

/// Whether the NPC row of `actor` is in the frame and targets the local player.
fn targets_local_npc(frame: &Frame<'_>, actor: ActorRef) -> bool {
    frame
        .npcs
        .iter()
        .find(|row| row.index == usize::from(actor.index))
        .is_some_and(|row| targets_player(row, frame.me()))
}

/// The NPC that holds the bot in single-way combat although the request does
/// not list it: an attackable NPC whose target is the local player, other than
/// `refused`. An NPC the request lists is never a blocker; it is a target, and
/// [`single_way_attacker`] takes it. Only an authored NPC request has such a
/// blocker (an attacker request fights every NPC that hits it). While this NPC
/// hits the bot, the content refuses every attack on the listed target
/// (`player_combat.rs2:115`) and the listed target cannot attack the bot
/// either (`npc_combat.rs2:63`, `372-381`), so the fight can go on only by
/// fighting this NPC or leaving. The NPC that attacked last (the newest attack
/// evidence in `threats`) comes first, then the NPC in combat with the bot,
/// then the nearest, like [`single_way_attacker`]. An NPC with no route to the
/// bot in the posted reach flood is never taken: it faces the bot but cannot
/// hit it.
pub fn single_way_blocker(
    request: &CombatRequest,
    executable_style: Style,
    frame: &Frame<'_>,
    threats: &ThreatSet,
    refused: Option<ActorRef>,
) -> Option<ActorRef> {
    let Target::Npc { types, .. } = &request.target else {
        return None;
    };
    pick_npc(
        request,
        executable_style,
        frame,
        0,
        NpcPick {
            types,
            pick: &Pick::Nearest,
            not_targeting_others: false,
            attackers_only: true,
            unlisted: true,
            evidence: Some(threats),
            except: refused,
        },
    )
}

#[inline]
pub(super) fn actor_in_search_bounds(
    frame: &Frame<'_>,
    actor: ActorRef,
    bounds: Option<&[SceneRegionInput]>,
) -> bool {
    match actor.kind {
        ActorKind::Npc => frame
            .npcs
            .iter()
            .find(|row| row.index == usize::from(actor.index))
            .is_some_and(|row| within_search_bounds(row.network, bounds)),
        ActorKind::Player => frame
            .players
            .iter()
            .find(|row| row.index == usize::from(actor.index))
            .is_some_and(|row| within_search_bounds(row.network, bounds)),
    }
}

#[inline]
fn within_search_bounds(tile: api::WorldTile, bounds: Option<&[SceneRegionInput]>) -> bool {
    let Some(regions) = bounds else {
        return true;
    };
    regions.iter().any(|region| {
        region.level == tile.level
            && (region.min_x..=region.max_x).contains(&tile.x)
            && (region.min_z..=region.max_z).contains(&tile.z)
    })
}
