use super::*;

pub(super) struct MembersSource<'a>(pub(super) &'a crate::WorldMembersFact);
impl fmt::Display for MembersSource<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use crate::{WorldMembersFact, WorldMembersSource};
        f.write_str(match self.0 {
            WorldMembersFact::Unknown => "unknown",
            WorldMembersFact::Known { source, .. } => match source {
                WorldMembersSource::ExplicitOverride => "explicit",
                WorldMembersSource::Rs2b2tWorlds => "rs2b2t",
                WorldMembersSource::FairyRingBetaWorlds => "fr-r377-beta",
                WorldMembersSource::LocalWorldJson { .. } => "local-world-json",
            },
        })
    }
}

pub(super) struct WalkTile(pub(super) Option<Tile>);
impl fmt::Display for WalkTile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_tile(f, self.0.map(|tile| (tile.x, tile.z, tile.level)))
    }
}

pub(super) struct WalkOutcome<'a>(pub(super) &'a Result<WalkActionOutcome, ActionError>);
impl fmt::Display for WalkOutcome<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let admitted = match self.0 {
            Ok(WalkActionOutcome::PrerequisiteStarted) => {
                return f.write_str("prerequisite_started")
            }
            Ok(WalkActionOutcome::Walking(admitted)) => admitted,
            Err(reason) => return write!(f, "refused={}", reason.log_tag()),
        };
        let route = &admitted.route;
        let steps: usize = route
            .legs
            .iter()
            .map(|leg| match leg {
                nav_planner::router::Leg::Walk { tiles } => tiles.len().saturating_sub(1),
                nav_planner::router::Leg::Transport { .. }
                | nav_planner::router::Leg::Operate { .. } => 0,
            })
            .sum();
        write!(
            f,
            "success legs={} walk_steps={steps} transports=[",
            route.legs.len()
        )?;
        let mut separator = "";
        for leg in &route.legs {
            match leg {
                Leg::Walk { .. } => continue,
                Leg::Transport { edge } => write!(
                    f,
                    "{separator}{:?}:{}@({},{},{})",
                    edge.kind, edge.loc_id, edge.at.x, edge.at.z, edge.at.level
                )?,
                Leg::Operate { action } => write!(
                    f,
                    "{separator}Operate:{}@({},{},{})",
                    action.loc_id, action.at.x, action.at.z, action.at.level
                )?,
            }
            separator = ",";
        }
        write!(
            f,
            "] risk={:?} reason={}",
            admitted.assessment.verdict, admitted.assessment.reason
        )
    }
}

/// Emit the one terminal receipt for an armed operator WalkTo. The caller
/// supplies the exact [`nav_executor::TravelOutcome`] before clearing the
/// route; the original route supplies the failing leg's transport identity.
pub(crate) fn emit_walk_terminal(
    slot: Option<&str>,
    destination: WorldTile,
    outcome: &nav_executor::TravelOutcome,
    leg: Option<usize>,
    route: &Route,
    legacy_zones_unavailable: bool,
) {
    if !api::hostlog::enabled(api::hostlog::Category::NavEvent) {
        return;
    }
    api::hostlog::emit(
        api::hostlog::Emit {
            category: api::hostlog::Category::NavEvent,
            level: api::hostlog::Level::Info,
            slot,
            always_stderr: false,
        },
        format_args!(
            "WalkTo outcome={} destination={} at={} reason={} leg={} transport={}{}",
            TerminalStatus(outcome),
            WorldWalkTile(Some(destination)),
            WorldWalkTile(Some(terminal_at(outcome))),
            TerminalReason(outcome),
            LegNumber(leg),
            TerminalTransport { route, leg },
            if legacy_zones_unavailable {
                " zones: unavailable (legacy grid pack)"
            } else {
                ""
            },
        ),
    );
}

/// Close an armed operator WalkTo that was replaced or lost with its session.
pub(crate) fn emit_walk_cancelled(
    slot: Option<&str>,
    destination: WorldTile,
    at: Option<WorldTile>,
    route_generation: u64,
    reason: &'static str,
) {
    if !api::hostlog::enabled(api::hostlog::Category::NavEvent) {
        return;
    }
    api::hostlog::emit(
        api::hostlog::Emit {
            category: api::hostlog::Category::NavEvent,
            level: api::hostlog::Level::Info,
            slot,
            always_stderr: false,
        },
        format_args!(
            "WalkTo outcome=cancelled destination={} at={} reason={} leg=- transport=- route_generation={}{}",
            WorldWalkTile(Some(destination)),
            WorldWalkTile(at),
            reason,
            route_generation,
            if reason == "UserInput" { " (cancelled by user input)" } else { "" },
        ),
    );
}

/// Close an operator WalkTo whose host-side prerequisite phase failed before
/// the traveller could produce a [`nav_executor::TravelOutcome`].
pub(crate) fn emit_walk_aborted(
    slot: Option<&str>,
    destination: WorldTile,
    at: Option<WorldTile>,
    reason: &str,
    legacy_zones_unavailable: bool,
) {
    if !api::hostlog::enabled(api::hostlog::Category::NavEvent) {
        return;
    }
    api::hostlog::emit(
        api::hostlog::Emit {
            category: api::hostlog::Category::NavEvent,
            level: api::hostlog::Level::Info,
            slot,
            always_stderr: false,
        },
        format_args!(
            "WalkTo outcome=aborted destination={} at={} reason={} leg=- transport=-{}",
            WorldWalkTile(Some(destination)),
            WorldWalkTile(at),
            reason,
            if legacy_zones_unavailable {
                " zones: unavailable (legacy grid pack)"
            } else {
                ""
            },
        ),
    );
}

pub(super) fn emit_walk_rejected(
    slot: Option<&str>,
    destination: Option<Tile>,
    at: Option<Tile>,
    reason: &ActionError,
) {
    if !api::hostlog::enabled(api::hostlog::Category::NavEvent) {
        return;
    }
    api::hostlog::emit(
        api::hostlog::Emit {
            category: api::hostlog::Category::NavEvent,
            level: api::hostlog::Level::Info,
            slot,
            always_stderr: false,
        },
        format_args!(
            "WalkTo outcome=aborted destination={} at={} reason={} leg=- transport=-",
            WalkTile(destination),
            WalkTile(at),
            reason.log_tag(),
        ),
    );
}

fn terminal_at(outcome: &nav_executor::TravelOutcome) -> WorldTile {
    use nav_executor::TravelOutcome;
    match outcome {
        TravelOutcome::Arrived { at }
        | TravelOutcome::Stalled { at, .. }
        | TravelOutcome::Refused { at, .. }
        | TravelOutcome::Blocked { at, .. }
        | TravelOutcome::EvidenceUnproven { at, .. }
        | TravelOutcome::EntranceRefused { at, .. }
        | TravelOutcome::GateRefused { at, .. }
        | TravelOutcome::GaveUp { at, .. }
        | TravelOutcome::Relocated { at, .. } => *at,
    }
}

struct WorldWalkTile(Option<WorldTile>);
impl fmt::Display for WorldWalkTile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_tile(f, self.0.map(|tile| (tile.x, tile.z, tile.level)))
    }
}

/// `(x,z,level)`, or `unknown` for a tile that is not observed.
fn write_tile(
    f: &mut fmt::Formatter<'_>,
    tile: Option<(impl fmt::Display, impl fmt::Display, impl fmt::Display)>,
) -> fmt::Result {
    match tile {
        Some((x, z, level)) => write!(f, "({x},{z},{level})"),
        None => f.write_str("unknown"),
    }
}

struct TerminalStatus<'a>(&'a nav_executor::TravelOutcome);
impl fmt::Display for TerminalStatus<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if matches!(self.0, nav_executor::TravelOutcome::Arrived { .. }) {
            f.write_str("arrived")
        } else {
            f.write_str("aborted")
        }
    }
}

struct TerminalReason<'a>(&'a nav_executor::TravelOutcome);
impl fmt::Display for TerminalReason<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use nav_executor::TravelOutcome;
        match self.0 {
            TravelOutcome::Arrived { .. } => f.write_str("-"),
            TravelOutcome::Stalled { why, .. } => write!(f, "Stalled({why:?})"),
            TravelOutcome::Refused { reason, .. } => write!(f, "{reason:?}"),
            TravelOutcome::Blocked { .. } => f.write_str("Blocked"),
            TravelOutcome::EvidenceUnproven { verdict, .. } => {
                write!(f, "EvidenceUnproven({verdict:?})")
            }
            TravelOutcome::EntranceRefused { requirement, .. } => {
                write!(f, "EntranceRefused({requirement})")
            }
            TravelOutcome::GateRefused { crossing, .. } => {
                write!(f, "GateRefused({crossing:?})")
            }
            TravelOutcome::GaveUp { .. } => f.write_str("GaveUp"),
            TravelOutcome::Relocated { from, .. } => {
                write!(f, "Relocated(from {},{},{})", from.x, from.z, from.level)
            }
        }
    }
}

struct LegNumber(Option<usize>);
impl fmt::Display for LegNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(index) => write!(f, "{}", index + 1),
            None => f.write_str("-"),
        }
    }
}

struct TerminalTransport<'a> {
    route: &'a Route,
    leg: Option<usize>,
}
impl fmt::Display for TerminalTransport<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.leg.and_then(|index| self.route.legs.get(index)) {
            Some(Leg::Transport { edge }) => write!(f, "{:?}:{}", edge.kind, edge.loc_id),
            Some(Leg::Operate { action }) => write!(f, "Operate:{}", action.loc_id),
            Some(Leg::Walk { .. }) | None => f.write_str("-"),
        }
    }
}
