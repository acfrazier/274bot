use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::bank_fetch::{plan_bank_fetch, BankFetchError, BankRows};
use nav_planner::contract::PackId;
use nav_planner::map::identity::Digest;
use nav_planner::map::spatial::{snap_walkable, GameTile};
use nav_planner::router::{FindOptions, Leg, Route};
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

use super::catalogue::{safe_standable, tile, world_tile};
use super::Catalogue;
use crate::admission::Admission;
use crate::walk_arm::WalkRoute;
use crate::{DangerDecision, Play, SlotArm, WalkArms, WalkGlobals, NET_AVAILABLE};
use script::combat::risk::RiskInput;
use script::native::RiskPolicy;

/// The route facts one manual Walk admits against.
pub struct WalkOnFacts<'a> {
    pub state: &'a WorldState,
    pub bank: &'a BankRows,
    pub admission: Admission,
    pub arms: &'a WalkArms,
}

/// The facts [`Play::map_walk`] borrows: the manual-arm owner registry and the
/// route's gating state.
pub struct MapWalkFacts<'a> {
    pub state: &'a WorldState,
    pub bank: &'a BankRows,
    pub input: RiskInput,
    pub arms: &'a WalkArms,
}

#[derive(Debug)]
pub enum WalkActionOutcome {
    Walking(WalkRoute),
    PrerequisiteStarted,
}
pub(crate) const LEGACY_ZONES_DETAIL: &str = "zones: unavailable (legacy grid pack)";

/// Process-unique slot lifetime plus the operator-selected world epoch. A uid
/// or a reused username alone is not a lifetime. No bot/map state is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusToken {
    lifetime: u64,
    world_epoch: u64,
}
impl FocusToken {
    pub fn capture(arm: &SlotArm) -> Self {
        Self {
            lifetime: arm.queue_owner,
            world_epoch: arm.world_generation(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapContext {
    pub focus: Option<FocusToken>,
    pub nav: PackId,
    pub overlay: Option<Digest>,
    /// Profile binding epoch. Slot login/session replacement is the focus
    /// token, not destination identity.
    pub generation: u64,
}

impl MapContext {
    /// Destination identity: tile/POI binding is nav, overlay, and profile
    /// generation. A focus token is a bot, not part of the destination.
    pub fn dest_eq(&self, other: &Self) -> bool {
        self.nav == other.nav
            && self.overlay == other.overlay
            && self.generation == other.generation
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Walk,
    Teleport,
}
/// The danger zones that refused a walk, in route order: one `label [name]`
/// item per zone key. The count and the first label feed the short notice;
/// every item goes to the log once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedZones {
    items: Vec<String>,
}

impl BlockedZones {
    /// The zones named by `items`, each `label [name]`, in route order.
    pub fn new(items: Vec<String>) -> Self {
        Self { items }
    }

    /// How many zone keys block the route.
    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// The first blocking zone, as `label [name]`.
    pub fn first(&self) -> Option<&str> {
        self.items.first().map(String::as_str)
    }

    /// Every blocking zone, as `label [name]`.
    pub fn items(&self) -> &[String] {
        &self.items
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    NoSelection,
    Blocked,
    NoOrigin,
    OriginNotStandable,
    NoFocus,
    Stale,
    NoNavigation,
    NoPath,
    SearchIncomplete {
        detail: String,
    },
    /// `zones` is `None` on a pack without a zone table.
    BlockedByZones {
        zones: Option<BlockedZones>,
    },
    InsufficientItems {
        detail: String,
    },
    RiskRefused {
        refusal: script::native::WalkRefusal,
        detail: String,
    },
    MembersOnly,
    Unauthorized,
    WrongAction,
    InvalidCoordinates,
    RunningScript,
}
impl ActionError {
    /// The whole text of a variant that carries no data.
    fn fixed_text(&self) -> Option<&'static str> {
        Some(match self {
            Self::NoSelection => "Select a map destination first",
            Self::Blocked => "No walkable tile within radius 16 (or no proven POI stand)",
            Self::NoOrigin => "Walk/Teleport unavailable: no observed player",
            Self::OriginNotStandable => "Walk unavailable: observed player tile is not standable",
            Self::NoFocus => "Walk/Teleport unavailable: no focused running slot",
            Self::Stale => "Map selection expired: nav identity or map binding changed",
            Self::NoNavigation => "Navigation unavailable",
            Self::NoPath => "No path to the selected destination with these routing options",
            Self::BlockedByZones { zones: None } => {
                "No path without crossing a danger zone; tick \"Route through danger zones\" to walk anyway"
            }
            Self::MembersOnly => "This route requires a members' world",
            Self::Unauthorized => "Debug Teleport requires a local loopback engine target",
            Self::WrongAction => "Map confirmation has a different action",
            Self::InvalidCoordinates => "Enter x,z,plane (plane 0–3)",
            Self::RunningScript => "running a script (stop the script to include it)",
            Self::SearchIncomplete { .. }
            | Self::BlockedByZones { zones: Some(_) }
            | Self::InsufficientItems { .. }
            | Self::RiskRefused { .. } => return None,
        })
    }
}
impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(text) = self.fixed_text() {
            return f.write_str(text);
        }
        match self {
            Self::SearchIncomplete { detail } => write!(f, "Route search incomplete: {detail}"),
            Self::BlockedByZones { zones: Some(zones) } => {
                f.write_str("blocked by danger zones: ")?;
                for (index, item) in zones.items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(item)?;
                }
                f.write_str("; tick \"Route through danger zones\" to walk anyway")
            }
            Self::InsufficientItems { detail } => {
                write!(f, "Insufficient route supplies: {detail}")
            }
            Self::RiskRefused { detail, .. } => f.write_str(detail),
            _ => Ok(()),
        }
    }
}
impl ActionError {
    /// The short reason a bulk report names for a slot this refused.
    pub fn short(&self) -> &'static str {
        match self {
            Self::NoSelection => "no destination selected",
            Self::Blocked => "destination blocked",
            Self::NoOrigin => "no position yet",
            Self::OriginNotStandable => "standing on a blocked tile",
            Self::NoFocus => "not logged in",
            Self::Stale => "stale",
            Self::NoNavigation => "navigation unavailable",
            Self::NoPath => "no path",
            Self::SearchIncomplete { .. } => "route search incomplete",
            Self::BlockedByZones { .. } => "blocked by danger zones",
            Self::InsufficientItems { .. } => "insufficient route supplies",
            Self::RiskRefused { .. } => "walk risk refused",
            Self::MembersOnly => "members-only path",
            Self::Unauthorized => "not authorised",
            Self::WrongAction => "wrong action",
            Self::InvalidCoordinates => "invalid coordinates",
            Self::RunningScript => "running a script",
        }
    }

    /// The variant name, with none of its payload: what the walk receipts
    /// (`refused=`, `reason=`) print. The payload text belongs to
    /// [`Self::detail_items`], written once by [`WalkRequest::run`].
    pub fn log_tag(&self) -> &'static str {
        match self {
            Self::NoSelection => "NoSelection",
            Self::Blocked => "Blocked",
            Self::NoOrigin => "NoOrigin",
            Self::OriginNotStandable => "OriginNotStandable",
            Self::NoFocus => "NoFocus",
            Self::Stale => "Stale",
            Self::NoNavigation => "NoNavigation",
            Self::NoPath => "NoPath",
            Self::SearchIncomplete { .. } => "SearchIncomplete",
            Self::BlockedByZones { .. } => "BlockedByZones",
            Self::InsufficientItems { .. } => "InsufficientItems",
            Self::RiskRefused { .. } => "RiskRefused",
            Self::MembersOnly => "MembersOnly",
            Self::Unauthorized => "Unauthorized",
            Self::WrongAction => "WrongAction",
            Self::InvalidCoordinates => "InvalidCoordinates",
            Self::RunningScript => "RunningScript",
        }
    }

    /// The operator-facing text: the cause and the count, at most
    /// [`api::hostlog::SUMMARY_CHARS`] characters, on one line. [`Display`]
    /// stays the whole text (scripts read it); this is what a front end shows.
    ///
    /// [`Display`]: fmt::Display
    pub fn summary(&self) -> Cow<'static, str> {
        use api::hostlog::{cut_chars, SUMMARY_CHARS};
        if let Some(text) = self.fixed_text() {
            return Cow::Borrowed(text);
        }
        let text = match self {
            Self::BlockedByZones { zones: Some(zones) } => format!(
                "Blocked by {} danger zone{}; tick \"Route through danger zones\" to walk anyway",
                zones.count(),
                if zones.count() == 1 { "" } else { "s" },
            ),
            Self::RiskRefused { refusal, .. } => format!("Walk refused: {refusal}"),
            Self::SearchIncomplete { .. } | Self::InsufficientItems { .. } => self.to_string(),
            _ => String::new(),
        };
        Cow::Owned(cut_chars(&single_line(&text), SUMMARY_CHARS).into_owned())
    }

    /// What the summary leaves out, to be logged once: every blocking zone,
    /// or the whole text when the summary cut it. Empty when the summary
    /// says everything.
    pub fn detail_items(&self) -> Vec<String> {
        match self {
            Self::BlockedByZones { zones: Some(zones) } => zones.items.clone(),
            Self::SearchIncomplete { .. }
            | Self::InsufficientItems { .. }
            | Self::RiskRefused { .. } => {
                let full = self.to_string();
                if self.summary() == single_line(&full) {
                    Vec::new()
                } else {
                    vec![full]
                }
            }
            _ => Vec::new(),
        }
    }
}

/// `text` with each line break or tab as one space.
fn single_line(text: &str) -> Cow<'_, str> {
    if text.contains(['\n', '\r', '\t']) {
        Cow::Owned(text.replace(['\n', '\r', '\t'], " "))
    } else {
        Cow::Borrowed(text)
    }
}
impl std::error::Error for ActionError {}

/// One thing a route needs that the account lacks, as the navigator names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteSupplyNeed<'a> {
    /// A carried stack of `count` of obj `id`.
    Carry { id: i32, count: i32 },
    /// Any one of these objs worn.
    WearAny { ids: &'a [i32] },
    /// Any one of these objs carried or worn (a tool the content accepts in
    /// the inventory or in the hand).
    CarryOrWearAny { ids: &'a [i32] },
}

impl<'a> From<&'a nav_planner::router::MissingReq> for RouteSupplyNeed<'a> {
    fn from(requirement: &'a nav_planner::router::MissingReq) -> Self {
        match requirement {
            nav_planner::router::MissingReq::Carry { id, count } => Self::Carry {
                id: *id,
                count: *count,
            },
            nav_planner::router::MissingReq::WearAny { ids } => Self::WearAny { ids },
            nav_planner::router::MissingReq::CarryOrWearAny { ids } => Self::CarryOrWearAny { ids },
        }
    }
}

impl<'a> From<nav_planner::router::MissingReqView<'a>> for RouteSupplyNeed<'a> {
    fn from(requirement: nav_planner::router::MissingReqView<'a>) -> Self {
        match requirement {
            nav_planner::router::MissingReqView::Carry { id, count } => Self::Carry { id, count },
            nav_planner::router::MissingReqView::WearAny { ids } => Self::WearAny { ids },
        }
    }
}

/// The refusal text for what a route still needs, one clause per shortfall:
/// a carried stack that is short, or an any-of worn requirement with none of
/// its alternatives worn. `None` when the state already holds everything.
pub(crate) fn route_supply_shortfall_detail<'a>(
    world: &NavWorld,
    state: &WorldState,
    requirements: impl IntoIterator<Item = RouteSupplyNeed<'a>>,
) -> Option<String> {
    let name = |id: i32| {
        world
            .transport_item_name(id)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("item #{id}"))
    };
    let shortfalls: Vec<_> = requirements
        .into_iter()
        .filter_map(|need| match need {
            RouteSupplyNeed::Carry { id, count } => {
                let carried = state.inv.get(&id).copied().unwrap_or(0);
                let short = count.saturating_sub(carried);
                (short > 0).then(|| {
                    format!(
                        "{short} more {} (need {count}, carrying {carried})",
                        name(id)
                    )
                })
            }
            RouteSupplyNeed::WearAny { ids } => {
                let none_worn = !ids.is_empty() && !ids.iter().any(|id| state.worn.contains(id));
                none_worn.then(|| {
                    let names: Vec<_> = ids.iter().map(|&id| name(id)).collect();
                    format!("wear one of {} (none is worn)", names.join(", "))
                })
            }
            RouteSupplyNeed::CarryOrWearAny { ids } => {
                let none_held = !ids.is_empty()
                    && !ids.iter().any(|id| {
                        state.worn.contains(id) || state.inv.get(id).copied().unwrap_or(0) > 0
                    });
                none_held.then(|| {
                    let names: Vec<_> = ids.iter().map(|&id| name(id)).collect();
                    format!(
                        "carry or wear one of {} (none is carried or worn)",
                        names.join(", ")
                    )
                })
            }
        })
        .collect();
    (!shortfalls.is_empty()).then(|| shortfalls.join("; "))
}

/// One operator WalkTo request, including refusals before a command can be
/// built. Frontends and group dispatch use this boundary once per requested
/// slot, never from availability checks or the traveller's frame pump.
pub struct WalkRequest<'a> {
    pub slot: Option<&'a str>,
    pub origin: Option<Tile>,
    pub destination: Option<Tile>,
    pub options: FindOptions,
    pub map_members: bool,
    pub members: &'a crate::WorldMembersFact,
}

impl WalkRequest<'_> {
    pub fn run(
        self,
        action: impl FnOnce() -> Result<WalkActionOutcome, ActionError>,
    ) -> Result<WalkActionOutcome, ActionError> {
        let outcome = action();
        if api::hostlog::enabled(api::hostlog::Category::NavEvent) {
            api::hostlog::emit(
                api::hostlog::Emit {
                    category: api::hostlog::Category::NavEvent,
                    level: api::hostlog::Level::Info,
                    slot: self.slot,
                    always_stderr: false,
                },
                format_args!(
                    "WalkTo origin={} destination={} teleports={} wilderness={} bank_fetch={} map_members={} members_source={} {}",
                    WalkTile(self.origin),
                    WalkTile(self.destination),
                    self.options.allow_teleports,
                    self.options.allow_wilderness,
                    self.options.allow_bank_fetch,
                    self.map_members,
                    MembersSource(self.members),
                    WalkOutcome(&outcome),
                ),
            );
        }
        if let Err(reason) = outcome.as_ref() {
            emit_walk_rejected(self.slot, self.destination, self.origin, reason);
            // The one writer of the refusal's detail (every blocking zone, the
            // whole route text): the receipts above carry only the tag, and
            // the front ends show only the summary.
            api::hostlog::emit_packed(
                api::hostlog::Emit {
                    category: api::hostlog::Category::NavEvent,
                    level: api::hostlog::Level::Info,
                    slot: self.slot,
                    always_stderr: false,
                },
                &format!("WalkTo refused detail ({}): ", reason.log_tag()),
                &reason.detail_items(),
            );
        }
        outcome
    }

    /// A group confirmation refused before dispatch still gets one receipt per
    /// selected slot. Both frontends use the host's current observed origins.
    pub fn refuse_group(
        play: Option<&crate::Play>,
        names: &[String],
        destination: Option<Tile>,
        options: FindOptions,
        members: &crate::WorldMembersFact,
        error: ActionError,
    ) {
        let origins: Vec<_> = {
            let statuses = play.map(|p| crate::play_status::lock_statuses(&p.statuses));
            names
                .iter()
                .map(|name| {
                    statuses.as_ref().and_then(|rows| {
                        rows.iter()
                            .find(|s| s.username == *name)
                            .and_then(|s| s.ready_tile())
                            .map(|(x, z, level)| Tile { x, z, level })
                    })
                })
                .collect()
        };
        // A sink may read slot status itself; never invoke it under that lock.
        for (name, origin) in names.iter().zip(origins) {
            let _ = WalkRequest {
                slot: Some(name),
                origin,
                destination,
                options,
                map_members: members.map_members(),
                members,
            }
            .run(|| Err(error.clone()));
        }
    }
}

struct MembersSource<'a>(&'a crate::WorldMembersFact);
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

struct WalkTile(Option<Tile>);
impl fmt::Display for WalkTile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(tile) => write!(f, "({},{},{})", tile.x, tile.z, tile.level),
            None => f.write_str("unknown"),
        }
    }
}

struct WalkOutcome<'a>(&'a Result<WalkActionOutcome, ActionError>);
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

fn emit_walk_rejected(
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
        match self.0 {
            Some(tile) => write!(f, "({},{},{})", tile.x, tile.z, tile.level),
            None => f.write_str("unknown"),
        }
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

/// Why a slot cannot take a group Walk. The panel only renders these codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkExclude {
    NotLoggedIn,
    NoPosition,
    RunningScript,
}

impl fmt::Display for WalkExclude {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl WalkExclude {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotLoggedIn => "not logged in",
            Self::NoPosition => "no position yet",
            Self::RunningScript => "running a script (stop the script to include it)",
        }
    }
}

/// Observed origin for an eligible Walk target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkSlotReady {
    pub origin: Tile,
}

/// Host eligibility for one slot. The panel greys `Excluded` rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkSlotStatus {
    Eligible(WalkSlotReady),
    Excluded(WalkExclude),
}

impl WalkSlotStatus {
    pub fn is_eligible(self) -> bool {
        matches!(self, Self::Eligible(_))
    }
}

/// One named slot for [`Play::map_walk_group`].
#[derive(Clone, Copy)]
pub struct WalkSlotRequest<'a> {
    pub name: &'a str,
    pub state: &'a WorldState,
    /// The slot's current observed snapshot; missing snapshots fail closed.
    pub snapshot: Option<&'a GameSnapshot>,
    /// The slot's bank memory rows ([`crate::Play::bank_rows`]).
    pub bank: &'a BankRows,
    pub risk_input: RiskInput,
}

impl fmt::Debug for WalkSlotRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WalkSlotRequest")
            .field("name", &self.name)
            .field("state", &self.state)
            .field("has_snapshot", &self.snapshot.is_some())
            .field("bank", &self.bank)
            .field("risk_input", &self.risk_input)
            .finish()
    }
}

/// Shared destination after the selection is consumed. Each bot gets its own
/// [`MapCommand`] from this plan (own origin and routing options).
#[derive(Debug, Clone, Copy)]
pub struct MapWalkPlan {
    dest: MapContext,
    destination: Tile,
    options: FindOptions,
    danger_override: bool,
}

impl MapWalkPlan {
    pub fn destination(&self) -> Tile {
        self.destination
    }

    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Carry the operator's one-walk danger override into each slot's command.
    pub fn with_danger_override(mut self, danger_override: bool) -> Self {
        self.danger_override = danger_override;
        self
    }

    /// One guarded Walk command for `name`. `origin` is that bot's observed tile.
    pub fn command(self, name: &str, origin: Tile) -> MapCommand {
        MapCommand {
            kind: ActionKind::Walk,
            context: MapContext {
                focus: None,
                nav: self.dest.nav,
                overlay: self.dest.overlay,
                generation: self.dest.generation,
            },
            origin,
            destination: self.destination,
            options: self.options,
            danger_override: self.danger_override,
            slot: name.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkSlotOutcomeKind {
    Walking,
    PrerequisiteStarted,
    Excluded(WalkExclude),
    Failed(ActionError),
}

impl WalkSlotOutcomeKind {
    /// The short reason a slot did not start walking, in the wording every
    /// front end shows; `None` for a slot that is walking.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Walking | Self::PrerequisiteStarted => None,
            Self::Excluded(WalkExclude::NotLoggedIn) => Some("not logged in"),
            Self::Excluded(WalkExclude::NoPosition) => Some("no position yet"),
            Self::Excluded(WalkExclude::RunningScript) => Some("running a script"),
            Self::Failed(error) => Some(error.short()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkSlotOutcome {
    pub name: String,
    pub kind: WalkSlotOutcomeKind,
}

/// Per-bot Walk results, in request order. Front ends fold them into their
/// bulk report (`frontend_core::MarkedWalkReport`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupWalkReport {
    pub outcomes: Vec<WalkSlotOutcome>,
    /// The selected world is a legacy grid pack without a zone catalog.
    pub legacy_zones_unavailable: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Layers {
    pub terrain: bool,
    pub banks: bool,
    pub transports: bool,
    pub teleports: bool,
    pub labels: bool,
    pub other_pois: bool,
    pub doors: bool,
    pub dots: bool,
    pub collision: bool,
    pub reach: bool,
}
impl Default for Layers {
    fn default() -> Self {
        Self {
            terrain: true,
            banks: true,
            transports: true,
            teleports: true,
            labels: true,
            other_pois: false,
            doors: false,
            dots: false,
            collision: false,
            reach: false,
        }
    }
}
/// One map click or search. `requested` is the exact tile; `target` is the
/// optional radius-16 walk snap. Walk needs `target`. Debug Teleport uses
/// `requested`, including blocked ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub requested: Tile,
    pub target: Option<Tile>,
    pub poi: Option<usize>,
    context: Option<MapContext>,
}
/// One operator view, independent of routing policy and independent of bots.
pub struct MapModel {
    pub center: [f64; 2],
    pub scale: f64,
    pub plane: u8,
    pub layers: Layers,
    context: Option<MapContext>,
    pending: Option<Selection>,
}
impl Default for MapModel {
    fn default() -> Self {
        Self {
            center: [3222.5, 3218.5],
            scale: 4.0,
            plane: 0,
            layers: Layers::default(),
            context: None,
            pending: None,
        }
    }
}
impl MapModel {
    pub fn bind(&mut self, context: MapContext) -> bool {
        if self.context.is_some_and(|c| c.dest_eq(&context)) {
            self.context = Some(context);
            return false;
        }
        self.context = Some(context);
        self.clear_selection();
        true
    }
    pub fn context(&self) -> Option<MapContext> {
        self.context
    }
    pub fn pending(&self) -> Option<&Selection> {
        self.pending.as_ref()
    }
    pub fn clear_selection(&mut self) {
        self.pending = None;
    }
    pub fn close(&mut self) {
        self.pending = None;
        self.context = None;
    }
    pub fn set_plane(&mut self, plane: u8) -> bool {
        if plane >= 4 || self.plane == plane {
            return false;
        }
        self.plane = plane;
        self.clear_selection();
        true
    }
    pub fn recenter(&mut self, observed: Option<Tile>) {
        self.clear_selection();
        let t = observed
            .filter(|t| (0..4).contains(&t.level))
            .unwrap_or(Tile {
                x: 3222,
                z: 3218,
                level: 0,
            });
        self.center = [f64::from(t.x) + 0.5, f64::from(t.z) + 0.5];
        self.plane = t.level as u8;
    }
    pub fn select_tile(&mut self, world: &NavWorld, requested: Tile) -> Option<Tile> {
        let target = u8::try_from(requested.level)
            .ok()
            .and_then(|plane| {
                snap_walkable(
                    GameTile {
                        x: requested.x,
                        z: requested.z,
                        plane,
                    },
                    |t| {
                        let t = t.into();
                        safe_standable(world, t) && world.collision.walkable(t)
                    },
                )
            })
            .map(|t| tile(t.into()));
        if (0..4).contains(&requested.level) {
            self.plane = requested.level as u8;
        }
        self.pending = Some(Selection {
            requested,
            target,
            poi: None,
            context: self.context,
        });
        target
    }
    pub fn parse_coordinates(input: &str) -> Result<Tile, ActionError> {
        let mut parts = input
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty());
        let mut next = || {
            parts
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .ok_or(ActionError::InvalidCoordinates)
        };
        let t = Tile {
            x: next()?,
            z: next()?,
            level: next()?,
        };
        if parts.next().is_some() || !(0..4).contains(&t.level) {
            return Err(ActionError::InvalidCoordinates);
        }
        Ok(t)
    }
    pub fn select_poi(&mut self, catalogue: &Catalogue, index: usize) -> Result<(), ActionError> {
        if self
            .context
            .is_none_or(|c| c.nav != catalogue.nav_pack_id() || c.overlay != Some(catalogue.key()))
        {
            self.clear_selection();
            return Err(ActionError::Stale);
        }
        let entry = catalogue.entry(index).ok_or(ActionError::NoSelection)?;
        let requested = entry.anchor();
        self.plane = requested.level as u8;
        self.center = [f64::from(requested.x) + 0.5, f64::from(requested.z) + 0.5];
        // Never radius-snap a label/annotation: it remains a view jump unless
        // the actual anchor (or the physical entity's separate stand) is valid.
        self.pending = Some(Selection {
            requested,
            target: entry.walk_target(),
            poi: Some(index),
            context: self.context,
        });
        Ok(())
    }
    /// Walk destination is the snapped target. Teleport destination is the
    /// requested tile. Does not consume the selection. Destination identity is
    /// nav/overlay/generation. Walk/Teleport use the bot focused at confirm.
    pub fn availability(
        &self,
        kind: ActionKind,
        current: &MapContext,
        origin: Option<Tile>,
    ) -> Result<Tile, ActionError> {
        let pending = self.pending.as_ref().ok_or(ActionError::NoSelection)?;
        if !pending.context.is_some_and(|c| c.dest_eq(current)) {
            return Err(ActionError::Stale);
        }
        let destination = match kind {
            ActionKind::Walk => pending.target.ok_or(ActionError::Blocked)?,
            ActionKind::Teleport => {
                let t = pending.requested;
                if !(0..4).contains(&t.level) || t.x < 0 || t.z < 0 {
                    return Err(ActionError::InvalidCoordinates);
                }
                t
            }
        };
        let origin = origin.ok_or(ActionError::NoOrigin)?;
        if !(0..4).contains(&origin.level) {
            return Err(ActionError::InvalidCoordinates);
        }
        current.focus.ok_or(ActionError::NoFocus)?;
        Ok(destination)
    }
    /// Consume even a refused confirmation; no login/focus change can execute a
    /// latent click. MapCommand is deliberately not Clone/Copy.
    /// Walk uses the snapped target (Blocked on a miss). Teleport uses the
    /// requested tile, including blocked ground.
    pub fn confirm(
        &mut self,
        kind: ActionKind,
        current: &MapContext,
        origin: Option<Tile>,
        options: FindOptions,
    ) -> Result<MapCommand, ActionError> {
        let result = self.availability(kind, current, origin);
        self.pending = None;
        let destination = result?;
        Ok(MapCommand {
            kind,
            context: *current,
            origin: origin.ok_or(ActionError::NoOrigin)?,
            destination,
            options,
            danger_override: false,
            slot: String::new(),
        })
    }

    /// Consume the pending Walk destination once. Each bot then gets its own
    /// command from the returned plan. Origin is per-bot, not part of dest.
    pub fn confirm_walk_plan(
        &mut self,
        current: &MapContext,
        options: FindOptions,
    ) -> Result<MapWalkPlan, ActionError> {
        let pending = self.pending.take().ok_or(ActionError::NoSelection)?;
        if !pending.context.is_some_and(|c| c.dest_eq(current)) {
            return Err(ActionError::Stale);
        }
        let destination = pending.target.ok_or(ActionError::Blocked)?;
        Ok(MapWalkPlan {
            dest: MapContext {
                focus: None,
                nav: current.nav,
                overlay: current.overlay,
                generation: current.generation,
            },
            destination,
            options,
            danger_override: false,
        })
    }
}

#[derive(Debug)]
pub struct MapCommand {
    kind: ActionKind,
    context: MapContext,
    origin: Tile,
    destination: Tile,
    options: FindOptions,
    danger_override: bool,
    slot: String,
}
fn blocking_zones_for_walk(
    world: &NavWorld,
    origin: Tile,
    destination: Tile,
    mut options: FindOptions,
    slot: &WalkSlotRequest<'_>,
    arms: &WalkArms,
) -> Option<Vec<nav_planner::zones::ZoneKey>> {
    options.essence = arms
        .lock()
        .expect("arms mutex poisoned")
        .get(slot.name)
        .and_then(|arm| arm.lock().expect("arm mutex poisoned").essence());
    let from = world_tile(origin);
    let destination = world_tile(destination);
    let direct = nav_planner::router::find_blocking_zones(
        &world.collision,
        &world.graph,
        from,
        destination,
        options,
        slot.state,
        &[],
    )
    .filter(|keys| !keys.is_empty());
    if direct.is_some() || !options.allow_bank_fetch {
        return direct;
    }
    let missing = nav_planner::router::find_missing_item_reqs_with_avoid(
        &world.collision,
        &world.graph,
        from,
        destination,
        options,
        slot.state,
        &[],
    )?;
    match plan_bank_fetch(
        &missing,
        slot.state,
        &nav_planner::bank_fetch::planning_rows(slot.bank.origin, &slot.bank.rows, &missing),
        world.banks(),
        from,
        &world.collision,
        &world.graph,
        options,
        &[],
    ) {
        Err(BankFetchError::Access { blocked_zones, .. }) if !blocked_zones.is_empty() => {
            Some(blocked_zones)
        }
        _ => None,
    }
}
impl MapCommand {
    /// Carry the operator's one-walk danger override, not the effective zone grant.
    pub fn with_danger_override(mut self, danger_override: bool) -> Self {
        self.danger_override = danger_override;
        self
    }

    pub(crate) fn resolve_manual_danger(
        &mut self,
        globals: WalkGlobals,
        net_available: bool,
    ) -> DangerDecision {
        let decision = globals.manual_decision_with_net(self.danger_override, net_available);
        // Only an explicit named subset is independent of the globals. The
        // frontends' all/none projection must agree with the admitted decision.
        if self.options.zones.is_all() || self.options.zones == nav_planner::zones::ZoneExempt::NONE
        {
            self.options.zones = decision.zones();
        }
        decision
    }

    pub fn destination(&self) -> Tile {
        self.destination
    }
    pub fn options(&self) -> FindOptions {
        self.options
    }
    pub fn context(&self) -> MapContext {
        self.context
    }
    pub fn origin(&self) -> Tile {
        self.origin
    }
    fn slot_name<'a>(&'a self, focused: Option<&'a str>) -> Result<&'a str, ActionError> {
        if self.slot.is_empty() {
            focused.ok_or(ActionError::NoFocus)
        } else {
            Ok(self.slot.as_str())
        }
    }
    fn check(&self, current: &MapContext, kind: ActionKind) -> Result<(), ActionError> {
        if self.kind != kind {
            return Err(ActionError::WrongAction);
        }
        if !self.context.dest_eq(current) {
            return Err(ActionError::Stale);
        }
        Ok(())
    }
    /// Shared offline/host seam. Production frontends use Play::map_walk, which
    /// additionally verifies the actual running slot and bound nav world.
    pub fn walk_on(
        self,
        world: &NavWorld,
        current: &MapContext,
        name: &str,
        facts: WalkOnFacts<'_>,
    ) -> Result<WalkRoute, ActionError> {
        self.walk_on_with_manual(world, current, name, facts, |_| None)
    }

    pub(crate) fn walk_on_with_manual(
        self,
        world: &NavWorld,
        current: &MapContext,
        name: &str,
        facts: WalkOnFacts<'_>,
        manual_prereq: impl FnOnce(&Route) -> Option<Box<crate::ManualWalkPrereqContext>>,
    ) -> Result<WalkRoute, ActionError> {
        let WalkOnFacts {
            state,
            bank,
            admission,
            arms,
        } = facts;
        self.check(current, ActionKind::Walk)?;
        if !safe_standable(world, world_tile(self.origin)) {
            return Err(ActionError::OriginNotStandable);
        }
        if !safe_standable(world, world_tile(self.destination)) {
            return Err(ActionError::Blocked);
        }
        let result = crate::walk_arm::arm_walk_on_with_prereq(
            crate::walk_arm::ArmRoute {
                world,
                from: self.origin,
                dest: self.destination,
                options: self.options,
                state,
                bank,
                admission,
                travellers: arms,
                focused: Some(name),
            },
            manual_prereq,
        );
        if let Err(crate::NoPath {
            incomplete_search,
            refusal,
            detail,
            ..
        }) = &result
        {
            if *incomplete_search
                || matches!(
                    refusal.as_ref(),
                    Some(script::native::WalkRefusal::SearchIncomplete { .. })
                )
            {
                return Err(ActionError::SearchIncomplete {
                    detail: detail.as_deref().map(str::to_owned).unwrap_or_else(|| {
                        "Search stopped before it could determine whether a route exists".to_owned()
                    }),
                });
            }
        }
        let result = match result {
            Err(crate::NoPath {
                detail,
                refusal: Some(refusal),
                ..
            }) if !matches!(
                &refusal,
                script::native::WalkRefusal::NoRouteWithinBounds { .. }
            ) =>
            {
                let detail = detail
                    .as_deref()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{refusal:?}"));
                return Err(ActionError::RiskRefused { refusal, detail });
            }
            result => result,
        };
        if result.is_err() {
            // Diagnose a legal item-gated route before an all-exempt zone
            // detour: a cheaper unsafe walk must not hide an unpaid fare.
            if let Some(missing) = nav_planner::router::find_missing_item_reqs(
                &world.collision,
                &world.graph,
                world_tile(self.origin),
                world_tile(self.destination),
                self.options,
                state,
            ) {
                let shortfalls =
                    route_supply_shortfall_detail(world, state, missing.iter().map(Into::into));
                if let Some(detail) = shortfalls {
                    return Err(ActionError::InsufficientItems { detail });
                }
            }
            if let Err(crate::NoPath {
                detail,
                refusal: Some(refusal),
                ..
            }) = result
            {
                let detail = detail
                    .as_deref()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{refusal:?}"));
                return Err(ActionError::RiskRefused { refusal, detail });
            }
            if let Some(keys) = blocking_zones_for_walk(
                world,
                self.origin,
                self.destination,
                self.options,
                &WalkSlotRequest {
                    name,
                    state,
                    snapshot: None,
                    bank,
                    risk_input: admission.input,
                },
                arms,
            ) {
                let zones = world
                    .graph
                    .zones
                    .as_ref()
                    .map(|table| BlockedZones::new(crate::zone_witness_items(table, &keys)));
                return Err(ActionError::BlockedByZones { zones });
            }
        }
        match result {
            Ok(route) => Ok(route),
            Err(_) if !state.map_members => {
                let members_state = state.clone().with_map_members(true);
                if nav_planner::router::find_with(
                    &world.collision,
                    &world.graph,
                    world_tile(self.origin),
                    world_tile(self.destination),
                    self.options,
                    &members_state,
                )
                .is_ok()
                {
                    Err(ActionError::MembersOnly)
                } else {
                    Err(ActionError::NoPath)
                }
            }
            Err(_) => Err(ActionError::NoPath),
        }
    }
}
fn manual_outer_walk(
    destination: Tile,
    find: FindOptions,
    intent_seq: u64,
    globals: WalkGlobals,
    decision: DangerDecision,
) -> (script::native::OuterWalk, bool) {
    let permission = |allowed| {
        if allowed {
            script::native::WalkBit::Allow
        } else {
            script::native::WalkBit::Inherit
        }
    };
    let handover_enabled =
        find.zones == nav_planner::zones::ZoneExempt::NONE || find.zones.is_all();
    (
        script::native::OuterWalk {
            identity: script::native::OuterIdentity::Manual { intent_seq },
            target: world_tile(destination),
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            avoid: Box::default(),
            cross: Box::default(),
            options: script::native::WalkOptions {
                allow_teleports: permission(find.allow_teleports),
                allow_wilderness: permission(find.allow_wilderness),
                allow_danger_zones: permission(decision.policy == RiskPolicy::Proceed),
                allow_prereq_dialogue: script::native::WalkBit::Inherit,
                allow_quest_start: script::native::WalkBit::Inherit,
            },
            allow_bank_fetch: find.allow_bank_fetch,
            prereq_allow: globals.manual_prereq_allow(),
        },
        handover_enabled,
    )
}

fn clear_manual_no_path(arms: &WalkArms, name: &str, generation: u64) {
    let Some(arm) = arms.lock().expect("arms mutex poisoned").get(name).cloned() else {
        return;
    };
    let mut arm = arm.lock().expect("arm mutex poisoned");
    if arm.route.is_some() || arm.route_generation != generation {
        return;
    }
    arm.traveller.clear();
    arm.bank_fetch = None;
    arm.admission = None;
    arm.assessment = None;
    arm.last_assessment = None;
    arm.basis = None;
    arm.refusal = None;
    arm.refusal_detail = None;
    arm.admission_pending = false;
    arm.manual_prereq = None;
}

impl Play {
    pub fn map_focus(&self, name: &str) -> Option<FocusToken> {
        self.slots
            .arms
            .get(name)
            .filter(|arm| !arm.stop.load(Ordering::Acquire))
            .map(|arm| FocusToken::capture(arm))
    }

    fn script_blocks_walk(&self, name: &str) -> bool {
        matches!(
            self.script_state(name),
            script::RunState::Starting
                | script::RunState::Running
                | script::RunState::Paused
                | script::RunState::Stopping
        )
    }

    fn slot_status(&self, name: &str) -> Option<crate::SlotStatus> {
        crate::play_status::lock_statuses(&self.statuses)
            .iter()
            .find(|s| s.username == name)
            .cloned()
    }

    /// One place for Walk eligibility and its reason codes. The panel renders
    /// them; it does not decide them.
    pub fn walk_eligibility(&self, name: &str) -> WalkSlotStatus {
        if self.map_focus(name).is_none() {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        }
        let Some(status) = self.slot_status(name) else {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        };
        if !status.connected && !status.ingame {
            return WalkSlotStatus::Excluded(WalkExclude::NotLoggedIn);
        }
        let Some((x, z, level)) = status.ready_tile() else {
            return WalkSlotStatus::Excluded(WalkExclude::NoPosition);
        };
        if self.script_blocks_walk(name) {
            return WalkSlotStatus::Excluded(WalkExclude::RunningScript);
        }
        WalkSlotStatus::Eligible(WalkSlotReady {
            origin: Tile { x, z, level },
        })
    }

    fn validate_map_command(
        &self,
        command: &MapCommand,
        current: &MapContext,
        kind: ActionKind,
    ) -> Result<String, ActionError> {
        command.check(current, kind)?;
        self.connection
            .require_bot_operation()
            .map_err(|_| ActionError::Unauthorized)?;
        let name = command
            .slot_name(self.slots.focused.as_deref())?
            .to_string();
        if self.map_focus(&name).is_none() {
            return Err(ActionError::NoFocus);
        }
        if kind == ActionKind::Walk && self.script_blocks_walk(&name) {
            return Err(ActionError::RunningScript);
        }
        let statuses = crate::play_status::lock_statuses(&self.statuses);
        if !statuses
            .iter()
            .any(|s| s.username == name && s.ready_tile().is_some())
        {
            return Err(ActionError::NoOrigin);
        }
        if let Some(world) = self.nav.world.as_ref() {
            if nav_planner::producer::identity(world)
                .map(|identity| identity.pack())
                .ok()
                != Some(current.nav)
            {
                return Err(ActionError::Stale);
            }
        }
        Ok(name)
    }
    /// A slot obligation freezes every ordinary mover, whichever caller owns it.
    pub fn walk_escape(&self, name: &str) -> Option<script::combat::guard::Escape> {
        self.nav
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(name)
            .and_then(|bot| bot.slot_escape())
    }

    pub fn map_walk(
        &self,
        command: MapCommand,
        current: &MapContext,
        snapshot: &GameSnapshot,
        facts: MapWalkFacts<'_>,
    ) -> Result<WalkActionOutcome, ActionError> {
        self.map_walk_with_snapshot(
            command,
            current,
            Some(snapshot),
            facts.state,
            facts.bank,
            facts.input,
            facts.arms,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Borrow the manual-arm owner registry without storing another registry or allocating a dispatch context."
    )]
    /// Dispatch from a validated status origin even before a frame is present.
    /// A missing snapshot cannot create prerequisite context for a gated route.
    pub fn map_walk_with_snapshot(
        &self,
        mut command: MapCommand,
        current: &MapContext,
        snapshot: Option<&GameSnapshot>,
        state: &WorldState,
        bank: &BankRows,
        input: RiskInput,
        arms: &WalkArms,
    ) -> Result<WalkActionOutcome, ActionError> {
        let name = self.validate_map_command(&command, current, ActionKind::Walk)?;
        let world_handle = self.nav.world.as_ref().ok_or(ActionError::NoNavigation)?;
        let world: &NavWorld = world_handle;
        let globals = self.walk_globals();
        let decision = command.resolve_manual_danger(globals, NET_AVAILABLE);
        let options = command.options();
        let destination = command.destination();
        let origin = command.origin();
        let manual = arms
            .lock()
            .expect("arms mutex poisoned")
            .entry(name.clone())
            .or_insert_with(|| {
                std::sync::Arc::new(crate::SharedMutex::new(crate::WalkArm::default()))
            })
            .clone();
        {
            let mut navs = self.nav.navs.lock().expect("navs mutex poisoned");
            let bot = navs.entry(name.clone()).or_default();
            bot.manual_arm = Some(std::sync::Arc::downgrade(&manual));
            if let Some(escape) = bot.slot_escape() {
                return Err(ActionError::RiskRefused {
                    refusal: script::native::WalkRefusal::EscapeInProgress,
                    detail: crate::admission::escape_reason(escape),
                });
            }
        }
        // Map walks and marked group walks both dispatch here; the manual
        // prerequisite state below keeps the observations.
        let observed = map_walk_route_state(world_handle, state, snapshot);
        let state: &WorldState = &observed;
        let start = self.script_start_handle();
        let manual_route =
            snapshot.and_then(|snapshot| start.manual_route_state(&name, snapshot, state));
        let route_state = manual_route
            .as_ref()
            .map_or(state, |(_, _, route_state)| route_state);
        let route_run = manual_route.as_ref().map(|(run, _, _)| *run);
        let route_catalog = manual_route
            .as_ref()
            .and_then(|(_, catalog, _)| catalog.as_deref());
        let route_generation = crate::walk_map::next_map_route_generation();
        let (outer, handover_enabled) =
            manual_outer_walk(destination, options, route_generation, globals, decision);
        let slot: std::sync::Arc<str> = std::sync::Arc::from(name.as_str());
        let manual_prereq = |route: &Route| {
            let (Some(run), Some(catalog)) = (route_run, route_catalog) else {
                return None;
            };
            let view = nav_planner::producer::route_view(world, route).ok()?;
            let gates = nav_planner::router::route_establishable_quest_gates(view, route_state)?;
            let content = crate::script_runtime::route_prereq_content(catalog, run, gates)?;
            Some(Box::new(crate::ManualWalkPrereqContext::new(
                outer.clone(),
                run,
                content,
                handover_enabled,
                start.clone(),
                std::sync::Arc::clone(&slot),
            )))
        };
        let admission = Admission::manual(decision, input, route_generation);
        let result = command.walk_on_with_manual(
            world,
            current,
            &name,
            WalkOnFacts {
                state: route_state,
                bank,
                admission,
                arms,
            },
            manual_prereq,
        );
        match result {
            Ok(route) => Ok(WalkActionOutcome::Walking(route)),
            Err(ActionError::NoPath) => {
                if handover_enabled
                    && (outer.prereq_allow.dialogue || outer.prereq_allow.quest_start)
                    && route_state
                        .establishable
                        .as_ref()
                        .is_some_and(|windows| !windows.is_empty())
                {
                    if let (Some(run), Some(catalog)) = (route_run, route_catalog) {
                        if let Some(gates) = nav_planner::router::find_actionable_quest_gates(
                            &world.collision,
                            &world.graph,
                            world_tile(origin),
                            &[world_tile(destination)],
                            options,
                            route_state,
                            &[],
                        ) {
                            let gate_count = gates.len();
                            if let Some(content) =
                                crate::script_runtime::route_prereq_content(catalog, run, gates)
                            {
                                if let Some((x, z, level)) =
                                    snapshot.and_then(|snapshot| snapshot.tile())
                                {
                                    let handover = script::native::WalkHandover {
                                        outer,
                                        entry: script::native::HandoverEntry::NeedsStep(
                                            Arc::clone(&content.gates),
                                        ),
                                        here: WorldTile { x, z, level },
                                    };
                                    api::host_log!(
                                        api::hostlog::Category::NavEvent,
                                        api::hostlog::Level::Info,
                                        slot = name.as_str(),
                                        "prereq handover owner=manual entry=NeedsStep run={:?} intent_seq={} gates={} target={:?}",
                                        run,
                                        route_generation,
                                        gate_count,
                                        destination,
                                    );
                                    if start.start_manual_walk_to(&name, handover, run).is_ok() {
                                        clear_manual_no_path(arms, &name, route_generation);
                                        return Ok(WalkActionOutcome::PrerequisiteStarted);
                                    }
                                }
                            }
                        }
                    }
                }
                Err(ActionError::NoPath)
            }
            Err(error) => Err(error),
        }
    }

    /// Consume a destination plan into one `map_walk` per requested slot.
    /// Ineligible slots are excluded with host reason codes; eligible slots
    /// each get their own command and origin.
    pub fn map_walk_group(
        &self,
        plan: MapWalkPlan,
        dest: &MapContext,
        slots: &[WalkSlotRequest<'_>],
        arms: &WalkArms,
    ) -> GroupWalkReport {
        let mut outcomes = Vec::with_capacity(slots.len());
        let legacy_zones_unavailable = self
            .nav
            .world
            .as_deref()
            .is_some_and(|world| world.graph.zones.is_none());
        let profile = self.server_profile();
        for req in slots {
            let status = self.walk_eligibility(req.name);
            let origin = crate::play_status::lock_statuses(&self.statuses)
                .iter()
                .find(|s| s.username == req.name)
                .and_then(|s| s.ready_tile())
                .map(|(x, z, level)| Tile { x, z, level });
            let result = WalkRequest {
                slot: Some(req.name),
                origin,
                destination: Some(plan.destination),
                options: plan.options,
                map_members: req.state.map_members,
                members: profile
                    .as_ref()
                    .map_or(&crate::WorldMembersFact::Unknown, |p| p.world_members()),
            }
            .run(|| {
                let ready = match status {
                    WalkSlotStatus::Eligible(ready) => ready,
                    WalkSlotStatus::Excluded(reason) => {
                        return Err(match reason {
                            WalkExclude::NotLoggedIn => ActionError::NoFocus,
                            WalkExclude::NoPosition => ActionError::NoOrigin,
                            WalkExclude::RunningScript => ActionError::RunningScript,
                        })
                    }
                };
                let command = plan.command(req.name, ready.origin);
                let current = MapContext {
                    focus: self.map_focus(req.name),
                    nav: dest.nav,
                    overlay: dest.overlay,
                    generation: dest.generation,
                };
                self.map_walk_with_snapshot(
                    command,
                    &current,
                    req.snapshot,
                    req.state,
                    req.bank,
                    req.risk_input,
                    arms,
                )
            });
            let kind = match (status, result) {
                (WalkSlotStatus::Excluded(reason), _) => WalkSlotOutcomeKind::Excluded(reason),
                (_, Ok(WalkActionOutcome::Walking(_))) => WalkSlotOutcomeKind::Walking,
                (_, Ok(WalkActionOutcome::PrerequisiteStarted)) => {
                    WalkSlotOutcomeKind::PrerequisiteStarted
                }
                (_, Err(error)) => WalkSlotOutcomeKind::Failed(error),
            };
            outcomes.push(WalkSlotOutcome {
                name: req.name.to_string(),
                kind,
            });
        }
        GroupWalkReport {
            outcomes,
            legacy_zones_unavailable,
        }
    }

    /// Same Local+loopback rule as [`crate::walk_map::debug_teleport_authorized`].
    pub fn map_teleport_authorized(&self) -> bool {
        crate::walk_map::debug_teleport_authorized(
            self.connection.profile_class(),
            self.connection.game_host(),
        )
    }
    pub fn map_teleport(
        &self,
        command: MapCommand,
        current: &MapContext,
    ) -> Result<(), ActionError> {
        let name = self.validate_map_command(&command, current, ActionKind::Teleport)?;
        debug_authorized(self.connection.profile_class(), self.connection.game_host())?;
        // Keep the existing CLIENT_CHEAT queue and its session lock. Recheck and
        // enqueue together, so disconnect cannot clear it then receive old work.
        let statuses = crate::play_status::lock_statuses(&self.statuses);
        if !statuses
            .iter()
            .any(|s| s.username == name && s.ready_tile().is_some())
        {
            return Err(ActionError::NoOrigin);
        }
        let mut queues = self.scripting.cheats.lock().expect("cheats mutex poisoned");
        let queue = queues.get_mut(&name).ok_or(ActionError::NoFocus)?;
        queue.push_back(teleport_command(command.destination)?);
        drop(queues);
        drop(statuses);
        self.wake(&name);
        Ok(())
    }
}
pub(super) fn debug_authorized(class: crate::ProfileClass, host: &str) -> Result<(), ActionError> {
    if crate::walk_map::debug_teleport_authorized(class, host) {
        Ok(())
    } else {
        Err(ActionError::Unauthorized)
    }
}
pub(super) fn teleport_command(t: Tile) -> Result<String, ActionError> {
    if !(0..4).contains(&t.level) || t.x < 0 || t.z < 0 {
        return Err(ActionError::InvalidCoordinates);
    }
    Ok(api::interact::tele_args(t.level, t.x, t.z))
}

/// The route state of a map or marked group walk. With a dispatched snapshot
/// it carries that snapshot's completed loc observations, attached under the
/// lease of the world the walk routes on (§5.4), so an observed open gate
/// admits its direct row. Without a snapshot, or on a pack with no state
/// variables, the slot state is used as given.
fn map_walk_route_state<'a>(
    world: &Arc<NavWorld>,
    state: &'a WorldState,
    snapshot: Option<&GameSnapshot>,
) -> Cow<'a, WorldState> {
    match snapshot {
        Some(snapshot) if world.graph.has_state_vars() => Cow::Owned(
            crate::script_runtime::snapshot_route_state(world, state.clone(), snapshot),
        ),
        _ => Cow::Borrowed(state),
    }
}

#[cfg(test)]
mod operate_receipt_tests {
    use super::*;
    use api::snapshot::LocLayer;
    use nav_planner::transport::{
        OperateAction, Probe, SlotContent, StateValue, StateVar, StateVarId,
    };
    use script::combat::risk::{PoisonTest, RouteAssessment, Verdict};

    #[test]
    fn manual_walk_receipt_names_the_operated_loc_without_counting_a_step() {
        let stand = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let lever = WorldTile { z: 3199, ..stand };
        let gate = WorldTile { x: 3201, ..stand };
        let dest = WorldTile { x: 3202, ..stand };
        let spec = Arc::new(StateVar {
            values: [SlotContent::Loc(42), SlotContent::Empty]
                .map(|content| StateValue {
                    probes: Box::new([Probe {
                        tile: gate,
                        layer: LocLayer::Wall,
                        content,
                    }]),
                })
                .into(),
        });
        let route = Route {
            legs: vec![
                Leg::Operate {
                    action: Box::new(OperateAction {
                        loc_id: 99,
                        option: 1,
                        at: lever,
                        layer: LocLayer::Ground,
                        stand,
                        ticks: 3,
                        var: StateVarId(0),
                        spec,
                        from: 0,
                        to: 1,
                        life: 20,
                    }),
                },
                Leg::Walk {
                    tiles: vec![stand, gate, dest],
                },
            ],
            dest,
            ticks: 4.0,
        };
        let assessment = Arc::new(RouteAssessment {
            verdict: Verdict::Survivable,
            plan: Default::default(),
            crossings: Box::default(),
            more: 0,
            supplies: Box::default(),
            hp_after: 10,
            volley: 0,
            bound: 0.0,
            fire: None,
            death_before_fire: None,
            poison: Default::default(),
            poison_test: PoisonTest::NotNeeded,
            input: RiskInput::default(),
            generation: 1,
            reason: Arc::from("no danger"),
        });
        let path = crate::walk_plan::RoutePath::legacy(Arc::new(route.clone()));
        assert_eq!(path.first_tile(), Some(stand));
        let outcome = Ok(WalkActionOutcome::Walking(WalkRoute {
            route,
            assessment,
            generation: 1,
        }));
        assert_eq!(
            WalkOutcome(&outcome).to_string(),
            "success legs=2 walk_steps=2 transports=[Operate:99@(3200,3199,0)] risk=Survivable reason=no danger",
        );
    }
}

// nav-planner's state-route fixtures come with host-play's test-support.
#[cfg(all(test, feature = "test-support"))]
mod snapshot_loc_state_tests {
    use super::*;
    use api::snapshot::LocLayer;
    use nav_planner::test_support::state_route::{closed_passage_world, observed_snapshot};
    use nav_planner::transport::{
        Condition, DoorDir, EdgeExtra, OperateAction, Probe, SlotContent, StateTerm, StateValue,
        StateVar, StateVarId, TransportEdge, TransportKind,
    };
    use std::collections::HashMap;

    const STAND: WorldTile = WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    const LEVER: WorldTile = WorldTile { x: 3201, ..STAND };
    const TAKEOFF: WorldTile = WorldTile { x: 3203, ..STAND };
    const LANDING: WorldTile = WorldTile { x: 3204, ..STAND };
    const CLOSED: i32 = 37;
    const OPEN: i32 = 38;

    /// The closed-passage world: an inward walk-through row that needs the
    /// gate open, and the lever sequence from the stand.
    fn gate_world() -> (Arc<NavWorld>, Arc<StateVar>) {
        let spec = Arc::new(StateVar {
            values: [CLOSED, OPEN]
                .map(|id| StateValue {
                    probes: Box::new([Probe {
                        tile: TAKEOFF,
                        layer: LocLayer::Wall,
                        content: SlotContent::Loc(id),
                    }]),
                })
                .into(),
        });
        let action = OperateAction {
            loc_id: 33,
            option: 1,
            at: LEVER,
            layer: LocLayer::WallDecoration,
            stand: STAND,
            ticks: 2,
            var: StateVarId(0),
            spec: Arc::clone(&spec),
            from: 0,
            to: 1,
            life: 500,
        };
        let inward = TransportEdge {
            kind: TransportKind::Door,
            at: TAKEOFF,
            to: LANDING,
            takeoff: Some(TAKEOFF),
            player_delta: None,
            loc_id: CLOSED,
            option: 1,
            ticks: 1,
            dir: Some(DoorDir::E),
            open_loc_id: None,
            skill_req: Vec::new(),
            item_req: Vec::new(),
            consumed_req: Vec::new(),
            item_returns: Vec::new(),
            quest_req: Vec::new(),
            varp_req: Vec::new(),
            worn_req: Vec::new(),
            worn_all_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            members_req: false,
            wildy_cap: None,
            quest_gates: None,
            extra: Some(Box::new(EdgeExtra {
                conditions: vec![Condition::State(StateTerm {
                    var: StateVarId(0),
                    want: 1,
                    spec: Arc::clone(&spec),
                })],
                walk_through: true,
                sequence: None,
            })),
        };
        let path = Box::new([STAND, LEVER, WorldTile { x: 3202, ..STAND }, TAKEOFF]);
        (closed_passage_world(action, inward, path), spec)
    }

    fn operates(route: &Route) -> bool {
        route
            .legs
            .iter()
            .any(|leg| matches!(leg, Leg::Operate { .. }))
    }

    /// A map or marked group walk dispatched with a snapshot that completes
    /// the Open observation routes through the gate's direct row. Dispatched
    /// without a snapshot the same slot facts read Unknown and go to the
    /// lever, as does a snapshot that completes the Closed observation.
    #[test]
    fn a_snapshot_backed_map_walk_uses_the_observed_open_gate() {
        let (world, spec) = gate_world();
        let snapshot = observed_snapshot(&spec, 1, STAND);
        let slot_state = WorldState::from_snapshot(&snapshot);
        let observed = map_walk_route_state(&world, &slot_state, Some(&snapshot));
        let admission = crate::admission::Admission::manual(
            crate::WalkGlobals::default().manual_decision(false),
            Default::default(),
            0,
        );
        let walk = |state: &WorldState| {
            let arms: WalkArms = Arc::new(crate::SharedMutex::new(HashMap::new()));
            crate::walk_arm::arm_walk_on(
                &world,
                Tile {
                    x: STAND.x,
                    z: STAND.z,
                    level: STAND.level,
                },
                Tile {
                    x: LANDING.x,
                    z: LANDING.z,
                    level: LANDING.level,
                },
                FindOptions::default(),
                state,
                &BankRows::default(),
                admission,
                &arms,
                Some("alice"),
            )
            .unwrap_or_else(|error| panic!("fixture walk routes: {error:?}"))
            .route
        };
        let direct = walk(&observed);
        assert!(
            !operates(&direct),
            "an observed open gate is crossed directly: {direct:?}"
        );
        assert!(
            operates(&walk(&map_walk_route_state(&world, &slot_state, None))),
            "without the observation the gate is Unknown and the walk pulls the lever"
        );
        let closed = observed_snapshot(&spec, 0, STAND);
        assert!(
            operates(&walk(&map_walk_route_state(
                &world,
                &slot_state,
                Some(&closed)
            ))),
            "an observed closed gate needs the lever"
        );
    }
}
