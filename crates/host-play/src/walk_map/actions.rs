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
use crate::{DangerDecision, Play, SlotArm, WalkArms, WalkGlobals};
use script::combat::risk::RiskInput;
use script::native::RiskPolicy;

mod command;
mod error;
mod log;
mod model;
mod play;
mod supply;

pub use command::MapCommand;
use command::{clear_manual_no_path, manual_outer_walk};
pub use error::ActionError;
pub(crate) use log::{emit_walk_aborted, emit_walk_cancelled, emit_walk_terminal};
use log::{emit_walk_rejected, MembersSource, WalkOutcome, WalkTile};
pub use model::{Layers, MapModel, Selection};
pub(crate) use supply::{route_supply_shortfall_detail, RouteSupplyNeed};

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
                .map(|name| observed_origin(statuses.as_deref().map(Vec::as_slice), name))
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

/// The routing tile that the status row named `name` reports, if it has one.
fn observed_origin(rows: Option<&[crate::SlotStatus]>, name: &str) -> Option<Tile> {
    rows?
        .iter()
        .find(|s| s.username == name)
        .and_then(|s| s.ready_tile())
        .map(|(x, z, level)| Tile { x, z, level })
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
