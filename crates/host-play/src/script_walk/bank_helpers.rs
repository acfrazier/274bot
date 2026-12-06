use super::super::{BankFetchFlight, FlightTarget, NavBot, PendingBankFetch};
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::bank_fetch::{bank_access_tiles, is_bank_access, BankStep, SAME_BANK};
use nav_planner::router::{
    find_first_blocking_zones, find_first_with_avoid, FindOptions, Route, RouteError, SearchEnv,
};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

/// Whether a latched BankBudget session must freeze [`Traveller::follow`].
/// Walk with the access sub-route armed does **not** freeze; Open /
/// Withdraw / Withdraw-X / Wear / Close do. Mid-session `final_route` is
/// never followed.
pub(crate) fn bank_fetch_freezes_follow(bot: &NavBot) -> bool {
    session_freezes_follow_destination(bot.bank_fetch.as_ref(), bot.route_destination())
}

/// [`bank_fetch_freezes_follow`] over a session and the route armed with
/// it, for an owner that keeps them apart (the panel/TUI `WalkArm`).
pub(crate) fn session_freezes_follow(
    pending: Option<&PendingBankFetch>,
    route: Option<&Route>,
) -> bool {
    session_freezes_follow_destination(pending, route.map(|route| route.dest))
}

pub(crate) fn session_freezes_follow_destination(
    pending: Option<&PendingBankFetch>,
    route: Option<WorldTile>,
) -> bool {
    let Some(pending) = pending else {
        return false;
    };
    match pending.steps.front() {
        Some(BankStep::Walk { x, z, level }) => {
            // Freeze until the access sub-route is armed.
            !route.is_some_and(|route| route.x == *x && route.z == *z && route.level == *level)
        }
        Some(_) => true,
        None => false,
    }
}

pub(super) fn walk_arrived(
    here: Option<(i32, i32, i32)>,
    dest: WorldTile,
    world: Option<&NavWorld>,
) -> bool {
    let Some((hx, hz, hl)) = here else {
        return false;
    };
    if (hx, hz, hl) == (dest.x, dest.z, dest.level) {
        return true;
    }
    let Some(world) = world else {
        return false;
    };
    let here_tile = WorldTile {
        x: hx,
        z: hz,
        level: hl,
    };
    world.banks().iter().any(|stand| {
        stand.tile.level == dest.level
            && (stand.tile.x - dest.x)
                .abs()
                .max((stand.tile.z - dest.z).abs())
                <= SAME_BANK
            && is_bank_access(&world.collision, stand, here_tile)
    })
}

pub(super) fn arm_access_fallback(
    world: &NavWorld,
    from: WorldTile,
    dest: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    avoid: &[nav_planner::router::AvoidRect],
) -> Result<Route, Option<Vec<nav_planner::zones::ZoneKey>>> {
    let mut targets: Vec<WorldTile> = world
        .banks()
        .iter()
        .filter(|stand| {
            stand.tile.level == dest.level
                && (stand.tile.x - dest.x)
                    .abs()
                    .max((stand.tile.z - dest.z).abs())
                    <= SAME_BANK * 2
        })
        .flat_map(|stand| bank_access_tiles(&world.collision, stand))
        .collect();
    if targets.is_empty() {
        targets = world
            .banks()
            .iter()
            .flat_map(|stand| bank_access_tiles(&world.collision, stand))
            .collect();
    }
    if targets.is_empty() {
        return Err(None);
    }
    match find_first_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state,
            avoid,
        },
        from,
        &targets,
        opts,
    )
    .into_route()
    {
        Ok(route) => Ok(route),
        Err(RouteError::NoPath) => Err(find_first_blocking_zones(
            SearchEnv {
                collision: &world.collision,
                graph: &world.graph,
                state,
                avoid,
            },
            from,
            &targets,
            opts,
        )
        .filter(|keys| !keys.is_empty())),
        Err(_) => Err(None),
    }
}

impl BankFetchFlight {
    /// Capture the bank session and target facts that a send uses to track progress.
    pub(super) fn of(snapshot: &GameSnapshot, step: &BankStep) -> Self {
        let target = match *step {
            BankStep::Withdraw { id, .. }
            | BankStep::WithdrawX { id }
            | BankStep::WithdrawXAmount { id, .. } => FlightTarget::Obj {
                id,
                carried: backpack_count(snapshot, id),
                banked: bank_count(snapshot, id),
                bank_packet_generation: snapshot.bank_snapshot_generation(),
            },
            BankStep::Wear { id } => FlightTarget::Wear {
                id,
                carried: inventory_count(snapshot, id),
                worn: wearing(snapshot, id),
            },
            BankStep::Open | BankStep::Close | BankStep::Walk { .. } => FlightTarget::Bank,
        };
        BankFetchFlight {
            bank_gen: snapshot.bank_session_generation(),
            bank_com: snapshot.bank_component_id(),
            target,
        }
    }

    /// Whether the send remains in flight. A withdrawal stays latched in the same
    /// bank session. Wear tracks its inventory target because its own close changes
    /// that session. This comparison makes no per-pump copy.
    pub(super) fn matches(&self, snapshot: &GameSnapshot) -> bool {
        let bank_matches = matches!(&self.target, FlightTarget::Wear { .. })
            || (self.bank_gen == snapshot.bank_session_generation()
                && self.bank_com == snapshot.bank_component_id());
        bank_matches
            && match &self.target {
                FlightTarget::Bank => true,
                FlightTarget::Obj { .. } => true,
                FlightTarget::Wear { id, carried, worn } => {
                    inventory_count(snapshot, *id) == *carried && wearing(snapshot, *id) == *worn
                }
            }
    }
}

/// The backpack's own rows `(obj id, count)`, one per filled slot. While a
/// bank is open the client shows the pack in the bank's side panel
/// (`bank_side`); otherwise it is the inv tab (`inventory`). Not
/// [`GameSnapshot::inv`]: with no inv tab bound, its fallback reads the
/// first filled TYPE_INV, which need not be the pack.
pub(super) fn backpack(snapshot: &GameSnapshot) -> impl Iterator<Item = (i32, i32)> + '_ {
    let rows = if snapshot.bank_component_id() >= 0 {
        snapshot.bank_side()
    } else {
        snapshot.inventory()
    };
    rows.iter()
        .filter(|item| item.count >= 1)
        .map(|item| (item.def.id, item.count))
}

/// The obj's total over the backpack's slots (an unstackable obj fills one
/// slot per item).
pub(super) fn backpack_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    backpack(snapshot)
        .filter(|&(got, _)| got == id)
        .fold(0, |total, (_, n)| total.saturating_add(n))
}

/// The inv-tab rows targeted by `Interactions::wear`. These remain the
/// carried-item observation while the bank-side panel is rebuilt or closed.
pub(super) fn inventory_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    snapshot
        .inventory()
        .iter()
        .filter(|item| item.def.id == id && item.count >= 1)
        .fold(0, |total, item| total.saturating_add(item.count))
}

pub(super) fn worn(snapshot: &GameSnapshot) -> impl Iterator<Item = i32> + '_ {
    snapshot
        .equipment()
        .iter()
        .filter(|item| item.count >= 1)
        .map(|item| item.def.id)
}

pub(super) fn bank_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    snapshot
        .bank()
        .iter()
        .filter(|item| item.def.id == id)
        .fold(0, |total, item| total.saturating_add(item.count))
}

pub(super) fn bank_holds(snapshot: &GameSnapshot, id: i32) -> bool {
    bank_count(snapshot, id) >= 1
}

pub(super) fn wearing(snapshot: &GameSnapshot, id: i32) -> bool {
    worn(snapshot).any(|got| got == id)
}
