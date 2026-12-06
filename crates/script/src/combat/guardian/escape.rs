//! The Guardian's escape walk: the tile its first click goes to, the bound it is
//! priced by, the upkeep request that serves it, and the lock gate that holds
//! upkeep back while the walk is out.
use super::super::frame::Frame;
use crate::native::{ActionContext, WalkAllow, WalkGoals, WalkRequest};
use crate::reach_rules::flood;
use api::random::{FightEscape, FightReason};

/// The walk the Guardian's escape takes from the observed player tile, priced
/// from the live scene (design V11D 5.3). It is a walk that goes out in one
/// movement packet, so it ends on its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EscapeWalk {
    /// The tile the Guardian's first escape click goes to.
    pub(crate) target: api::WorldTile,
    /// The client's own route to it over the live scene, in steps.
    pub(crate) steps: u32,
    /// The conservative walking bound of those steps, in ticks
    /// (`(3 * steps + 1) / 2`, the bound the risk model prices a route by).
    pub(crate) ticks: u16,
}

/// The walking bound of the client's `route` to `target`. It covers the one
/// walk a single movement packet sends: the client writes the first 25
/// waypoints of its route (its corners, then its end) and the engine walks
/// only those ([`flood::MOVE_PACKET_WAYPOINTS`]). A route with more
/// stops at its 25th corner, still inside the chase area, and the Guardian
/// then picks a new tile and a new route from there: the walk out is several
/// routes, and no bound of the first one covers it. The posted flood starts
/// only on the player and knows no second route, so such a route has no
/// bound: `None`, and the fight is Flee.
fn price(target: api::WorldTile, route: flood::Route) -> Option<EscapeWalk> {
    if route.steps == 0 || !route.in_one_packet() {
        return None;
    }
    let ticks = super::super::risk::walk_ticks(usize::try_from(route.steps).ok()?).ok()?;
    Some(EscapeWalk {
        target,
        steps: route.steps,
        ticks: u16::try_from(ticks).ok()?,
    })
}

/// The walk the Guardian's escape sends its first click to from this frame,
/// and what it costs. The tile is the first outward candidate the client
/// accepts, chosen by the very function the Guardian's walk uses
/// ([`api::random::first_escape_target`]); the cost is the length of the
/// client's own route to it over the live scene's collision, so a closed
/// door is a wall and a candidate that another wall closes off is skipped.
/// That tile is the click's target even when its route is too long to price:
/// the child never prices another tile than the one the Guardian clicks. The
/// posted flood must start on the player. `None` when it does not, when no
/// candidate can be walked to, and when the route to the first one needs more
/// than one movement packet ([`price`]): an unknown walk is never an instant
/// escape.
pub(crate) fn escape_walk(escape: &FightEscape, frame: &Frame<'_>) -> Option<EscapeWalk> {
    let here = frame.here;
    let view = flood::live(frame.reach, Some(here))?;
    let player = (here.x, here.z);
    let distance = api::random::escape_distance(escape.anchor, escape.radius, player);
    let mut route = None;
    let (x, z) = api::random::first_escape_target(escape.anchor, player, distance, |(x, z)| {
        route = flood::route_to(
            view,
            api::WorldTile {
                x,
                z,
                level: here.level,
            },
        );
        route.is_some()
    })?;
    price(
        api::WorldTile {
            x,
            z,
            level: here.level,
        },
        route?,
    )
}

/// The walk the upkeep guard serves: the Guardian's own walk out, described as
/// a walk to its outward candidates. The guard reads only whether food is
/// allowed.
pub(super) fn escape_request(
    escape: &FightEscape,
    here: api::WorldTile,
    cx: &ActionContext<'_>,
) -> Result<WalkRequest, FightReason> {
    let player = (here.x, here.z);
    let distance = api::random::escape_distance(escape.anchor, escape.radius, player);
    let goals = api::random::escape_candidates(escape.anchor, player, distance)
        .map(|(x, z)| api::WorldTile {
            x,
            z,
            level: here.level,
        })
        .collect::<Vec<_>>();
    let goals = WalkGoals::new(goals).map_err(|_| FightReason::UnknownFacts)?;
    let target = goals.as_slice()[0];
    Ok(WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: Some(goals),
        loc_id: None,
        radius: 0,
        arrival: nav_planner::contract::ArrivalKind::Area,
        options: Default::default(),
        required_after: cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::default(),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: WalkAllow::default(),
    })
}

/// The lock-wait ticks the walk out may spend after its first click (design
/// V11D 6.2): the priced bound `W` less the movement ticks of the route (its
/// steps), saturating at zero. An exact-step bound has none.
pub(crate) fn escape_allowance(route_ticks: u32, route_moves: u32) -> u16 {
    u16::try_from(route_ticks.saturating_sub(route_moves)).unwrap_or(u16::MAX)
}

/// Whether the walk out admits no lock-producing upkeep ahead of its next
/// click (design V11D 6.2). Before the first click it admits one, the prefix
/// the reserve priced; after it, upkeep waits once the allowance is spent.
pub(super) fn defers_locks(clicked: bool, allowance: u16, lock_ops: u8) -> bool {
    if clicked {
        allowance == 0
    } else {
        lock_ops > 0
    }
}
