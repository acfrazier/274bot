//! Permission composition and durable danger levels at host admissions.
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

use nav_planner::router::FindOptions;
use nav_planner::zones::ZoneExempt;
use script::native::{PrereqAllow, RiskPolicy, WalkBit, WalkOptions, WalkPermissions};

/// Runtime net activation is held until the integrated S2c gate passes.
pub const NET_AVAILABLE: bool = false;

/// Stored global danger-routing level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DangerLevel {
    Never,
    WhenSurvivable,
    #[default]
    Always,
}

impl DangerLevel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::WhenSurvivable => "When survivable",
            Self::Always => "Always",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Never => Self::WhenSurvivable,
            Self::WhenSurvivable => Self::Always,
            Self::Always => Self::Never,
        }
    }

    /// The single production danger decision for one walk.
    ///
    /// `Always` grants every zone without admission enforcement.
    /// `WhenSurvivable` grants zones only when the runtime net is available,
    /// while admission enforces `Avoid`. Until then, it is exactly `Never`.
    ///
    /// A script requests through its card setting, a walk option `Allow`, or a
    /// named crossing (`crossing_requested`: a Quester stage or step `cross`,
    /// or a compat `crossZones`). Requests grant zones, but admission still
    /// enforces the 1% death bound. A walk option `Forbid` does not narrow a
    /// grant from another source.
    pub fn decide(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
        crossing_requested: bool,
    ) -> DangerDecision {
        self.decide_with_net(script, walk, crossing_requested, NET_AVAILABLE)
    }

    /// Resolve the same decision for an explicit net state in offline comparisons.
    pub fn decide_with_net(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
        crossing_requested: bool,
        net_available: bool,
    ) -> DangerDecision {
        let requested = script.allow_danger_zones
            || walk.allow_danger_zones == WalkBit::Allow
            || crossing_requested;
        let overridden = self == Self::Always;
        let survivable = self == Self::WhenSurvivable && net_available;
        DangerDecision {
            permitted: overridden || requested || survivable,
            policy: if overridden {
                RiskPolicy::Proceed
            } else {
                RiskPolicy::Avoid
            },
            enforce: !overridden && (net_available || requested),
        }
    }
}

/// The outcome of [`WalkGlobals::danger_decision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DangerDecision {
    /// The router may cross any danger zone on this walk.
    pub permitted: bool,
    /// How admission judges the walk.
    pub policy: RiskPolicy,
    /// Whether the admission verdict has authority.
    pub enforce: bool,
}

impl DangerDecision {
    /// The zone grant the router uses: every zone when permitted, else none.
    pub const fn zones(self) -> ZoneExempt {
        if self.permitted {
            ZoneExempt::all()
        } else {
            ZoneExempt::NONE
        }
    }

    /// The decision a route refresh runs under: the retained admission's own
    /// decision, never one rebuilt from its zone grant. A walk with no
    /// retained admission is refreshed without danger permission (fail closed).
    pub(crate) fn for_refresh(admission: Option<&crate::admission::Admission>) -> Self {
        admission.map_or_else(
            || DangerLevel::Never.decide(Default::default(), Default::default(), false),
            |admission| admission.decision,
        )
    }
}

/// Durable global grants published by either frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WalkGlobals {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
    pub allow_danger_zones: bool,
    pub survivable_routing: bool,
    pub allow_prereq_dialogue: bool,
    pub allow_quest_start: bool,
}

impl Default for WalkGlobals {
    fn default() -> Self {
        let danger_level = DangerLevel::default();
        Self {
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_danger_zones: danger_level == DangerLevel::Always,
            survivable_routing: danger_level == DangerLevel::WhenSurvivable,
            allow_prereq_dialogue: true,
            allow_quest_start: true,
        }
    }
}

impl WalkGlobals {
    /// Return deny-all grants when the durable view is cold, unreadable, or malformed.
    pub const fn fail_closed() -> Self {
        Self {
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_danger_zones: false,
            survivable_routing: false,
            allow_prereq_dialogue: false,
            allow_quest_start: false,
        }
    }

    /// Read the worker-built cached globals without waiting for storage.
    ///
    /// A cold or refused preference store returns its typed error. Callers
    /// must use [`Self::fail_closed`] when they cannot obtain a ready view.
    pub fn read(
        preferences: &super::local_state::Preferences,
    ) -> Result<Self, super::local_state::PreferenceError> {
        preferences.walk_globals()
    }

    /// Project the stored danger booleans to the three-level setting.
    pub const fn danger_level(self) -> DangerLevel {
        if self.allow_danger_zones {
            DangerLevel::Always
        } else if self.survivable_routing {
            DangerLevel::WhenSurvivable
        } else {
            DangerLevel::Never
        }
    }

    /// Set the canonical boolean representation of a danger-routing level.
    pub fn set_danger_level(&mut self, level: DangerLevel) {
        (self.allow_danger_zones, self.survivable_routing) = match level {
            DangerLevel::Never => (false, false),
            DangerLevel::WhenSurvivable => (false, true),
            DangerLevel::Always => (true, false),
        };
    }

    /// A compat v1 (rs2b0t-compatible) script counts as the global danger
    /// override: it walks as if the user set `Always`. Nothing else changes.
    pub const fn for_script_family(self, compat_v1: bool) -> Self {
        if compat_v1 {
            Self {
                allow_danger_zones: true,
                ..self
            }
        } else {
            self
        }
    }

    /// The one danger decision for a walk, at the stored global level.
    pub fn danger_decision(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
        crossing_requested: bool,
    ) -> DangerDecision {
        self.danger_level().decide(script, walk, crossing_requested)
    }

    /// The danger decision of a manual WalkTo. It has no script; the operator's
    /// own one-walk choice ("Route through danger zones") is their override for
    /// that walk, like the global level.
    pub fn manual_decision(self, danger_this_walk: bool) -> DangerDecision {
        self.manual_decision_with_net(danger_this_walk, NET_AVAILABLE)
    }

    pub(crate) fn manual_decision_with_net(
        self,
        danger_this_walk: bool,
        net_available: bool,
    ) -> DangerDecision {
        let level = if danger_this_walk {
            DangerLevel::Always
        } else {
            self.danger_level()
        };
        level.decide_with_net(
            WalkPermissions::default(),
            WalkOptions::default(),
            false,
            net_available,
        )
    }

    /// Resolve additive global, script and request grants; only a
    /// request-level Forbid can narrow the resulting grant.
    pub(crate) const fn prereq_allow(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
    ) -> PrereqAllow {
        PrereqAllow {
            dialogue: walk
                .allow_prereq_dialogue
                .resolve(self.allow_prereq_dialogue, script.allow_prereq_dialogue),
            quest_start: walk
                .allow_quest_start
                .resolve(self.allow_quest_start, script.allow_quest_start),
        }
    }

    /// Manual WalkTo has no script grant or per-request override.
    pub(crate) const fn manual_prereq_allow(self) -> PrereqAllow {
        PrereqAllow {
            dialogue: self.allow_prereq_dialogue,
            quest_start: self.allow_quest_start,
        }
    }

    /// Manual WalkTo has no script grant. Its danger control is one admission only.
    pub fn manual_options(self, danger_this_walk: bool) -> FindOptions {
        self.manual_options_with_decision(self.manual_decision(danger_this_walk))
    }

    fn manual_options_with_decision(self, decision: DangerDecision) -> FindOptions {
        FindOptions {
            allow_teleports: self.allow_teleports,
            allow_wilderness: self.allow_wilderness,
            allow_bank_fetch: self.allow_bank_fetch,
            zones: decision.zones(),
            ..FindOptions::default()
        }
    }

    fn native_options_with_decision(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
        decision: DangerDecision,
    ) -> FindOptions {
        FindOptions {
            allow_teleports: walk
                .allow_teleports
                .resolve(self.allow_teleports, script.allow_teleports),
            allow_wilderness: walk
                .allow_wilderness
                .resolve(self.allow_wilderness, script.allow_wilderness),
            // Native supply preparation belongs to the card's Provisioner, not BankBudget.
            allow_bank_fetch: false,
            zones: decision.zones(),
            ..FindOptions::default()
        }
    }
}

/// Whether one danger decision both credits food and arms its danger-food
/// guard. Enforced routes count even when the runtime net is not yet active.
pub(crate) fn walk_arms_danger_food_guard(
    decision: DangerDecision,
    allow_food: bool,
    compat_v1: bool,
) -> bool {
    allow_food && !compat_v1 && (decision.permitted || decision.enforce)
}

/// The globals one slot's walks see. A compat v1 slot counts as the global
/// danger override ([`WalkGlobals::for_script_family`]).
pub(crate) fn globals_for(bot: Option<&super::NavBot>) -> WalkGlobals {
    let globals = match bot.and_then(|bot| bot.walk_globals_store.as_ref()) {
        Some(preferences) => preferences
            .walk_globals()
            .unwrap_or_else(|_| WalkGlobals::fail_closed()),
        None => bot
            .and_then(|bot| bot.walk_globals.as_ref())
            .map_or_else(WalkGlobals::default, |globals| {
                *globals.lock().expect("globals mutex poisoned")
            }),
    };
    globals.for_script_family(bot.is_some_and(|bot| bot.compat_v1))
}

/// Resolve native search options and the danger decision from the cached
/// durable view. Callback-scoped permissions override the per-bot mirror.
/// Otherwise, the mirror is the fallback. Load API Gather values come from the
/// slot lock. `crossing_requested` is true when the request names zones to
/// cross (a Quester stage or step `cross`, or a compat walk's `crossZones`).
pub(crate) fn native_admission(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    walk: WalkOptions,
    session_permissions: Option<script::native::WalkPermissions>,
    crossing_requested: bool,
) -> (FindOptions, DangerDecision) {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    // The slot-locked value describes this callback. The bot copy is updated
    // afterward, so it may belong to the preceding card revision.
    let script = session_permissions
        .or_else(|| bot.and_then(|bot| bot.native_permissions))
        .unwrap_or_default();
    resolve_native_admission(globals, script, walk, crossing_requested, NET_AVAILABLE)
}

/// Capture effective prerequisite consent for one native admission.
pub(crate) fn native_prereq_allow(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    walk: WalkOptions,
    session_permissions: Option<WalkPermissions>,
) -> PrereqAllow {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    let script = session_permissions
        .or_else(|| bot.and_then(|bot| bot.native_permissions))
        .unwrap_or_default();
    globals.prereq_allow(script, walk)
}

/// Capture effective prerequisite consent for a compiled or compatibility
/// request. `Some(false)` is the only request value that narrows permission.
pub(crate) fn compiled_prereq_allow(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    dialogue: Option<bool>,
    quest_start: Option<bool>,
) -> PrereqAllow {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    let script = bot
        .and_then(|bot| bot.native_permissions)
        .unwrap_or_default();
    let allow = |global, script, request| {
        (global || script || request == Some(true)) && request != Some(false)
    };
    PrereqAllow {
        dialogue: allow(
            globals.allow_prereq_dialogue,
            script.allow_prereq_dialogue,
            dialogue,
        ),
        quest_start: allow(
            globals.allow_quest_start,
            script.allow_quest_start,
            quest_start,
        ),
    }
}

fn resolve_native_admission(
    globals: WalkGlobals,
    script: WalkPermissions,
    walk: WalkOptions,
    crossing_requested: bool,
    net_available: bool,
) -> (FindOptions, DangerDecision) {
    let decision =
        globals
            .danger_level()
            .decide_with_net(script, walk, crossing_requested, net_available);
    (
        globals.native_options_with_decision(script, walk, decision),
        decision,
    )
}

/// One callback's borrowed danger authority. Construction only borrows inputs.
/// The first selection query resolves the same permissions as a native walk.
/// It answers as a walk with no named crossing; [`crossing`] answers as a walk
/// whose request names zones to cross (a Quester stage or step `cross`).
///
/// [`crossing`]: script::native::WalkDangerQuery::crossing
pub(crate) struct SelectionDangerQuery<'a> {
    plain: SelectionAccess<'a>,
    crossing: CrossingDangerQuery<'a>,
}

/// The crossing answer of one [`SelectionDangerQuery`].
struct CrossingDangerQuery<'a>(SelectionAccess<'a>);

/// The access decision for one value of `crossing_requested`, the argument
/// [`native_admission`] takes for a walk.
struct SelectionAccess<'a> {
    navs: &'a Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &'a str,
    world: &'a nav_planner::world::NavWorld,
    snapshot: Option<&'a api::snapshot::GameSnapshot>,
    session_permissions: Option<WalkPermissions>,
    crossing_requested: bool,
    resolved: OnceCell<SelectionDanger>,
}

enum SelectionDanger {
    Allowed,
    Filtered(nav_planner::zones::ZoneFilterOwned),
    Unavailable,
}

impl<'a> SelectionDangerQuery<'a> {
    pub(crate) fn new(
        navs: &'a Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
        name: &'a str,
        world: &'a nav_planner::world::NavWorld,
        snapshot: Option<&'a api::snapshot::GameSnapshot>,
        session_permissions: Option<WalkPermissions>,
    ) -> Self {
        let access = |crossing_requested| SelectionAccess {
            navs,
            name,
            world,
            snapshot,
            session_permissions,
            crossing_requested,
            resolved: OnceCell::new(),
        };
        Self {
            plain: access(false),
            crossing: CrossingDangerQuery(access(true)),
        }
    }
}

impl SelectionAccess<'_> {
    fn resolved(&self) -> &SelectionDanger {
        self.resolved.get_or_init(|| {
            let (options, _) = native_admission(
                self.navs,
                self.name,
                WalkOptions::default(),
                self.session_permissions,
                self.crossing_requested,
            );
            if options.zones.is_all() {
                return SelectionDanger::Allowed;
            }
            let Some(table) = self.world.graph.zones.as_ref() else {
                return SelectionDanger::Unavailable;
            };
            let combat = self
                .snapshot
                .and_then(|snapshot| snapshot.local_player())
                .map(|player| player.player.combat_level);
            match nav_planner::zones::ZoneFilterOwned::new(
                table.zones().len(),
                combat,
                &[],
                options.zones,
            ) {
                Ok(filter) => SelectionDanger::Filtered(filter),
                Err(_) => SelectionDanger::Unavailable,
            }
        })
    }
}

impl SelectionAccess<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        use script::native::WalkDanger;

        let filter = match self.resolved() {
            SelectionDanger::Allowed => return WalkDanger::Allowed,
            SelectionDanger::Unavailable => return WalkDanger::Unavailable,
            SelectionDanger::Filtered(filter) => filter,
        };
        let Some(table) = self.world.graph.zones.as_ref() else {
            return WalkDanger::Unavailable;
        };
        let Some(filter) = filter.view(table) else {
            return WalkDanger::Unavailable;
        };
        let mut denied = None;
        for tile in
            selection_access_tiles(self.world, self.snapshot, target, loc_id, radius, arrival)
        {
            match filter
                .blocking_at(&self.world.graph.wilderness, tile)
                .next()
            {
                None => return WalkDanger::Allowed,
                Some(index) => denied = denied.or(Some(index)),
            }
        }
        match denied {
            Some(index) => {
                let zone = &table.zones()[usize::from(index)];
                let label = match table.key(index) {
                    nav_planner::zones::ZoneKey::Group(group) => {
                        &table.groups()[usize::from(group)].label
                    }
                    nav_planner::zones::ZoneKey::Zone(_) => {
                        &table.kinds()[usize::from(zone.kind)].label
                    }
                };
                WalkDanger::Denied { zone: label }
            }
            // No legal access tile is a geometry failure, not evidence of danger.
            None => WalkDanger::Allowed,
        }
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        use script::native::{WalkGoals, WalkGoalsError};

        let filter = match self.resolved() {
            SelectionDanger::Allowed => return Ok(None),
            SelectionDanger::Unavailable => return Err(WalkGoalsError::Empty),
            SelectionDanger::Filtered(filter) => filter,
        };
        let Some(table) = self.world.graph.zones.as_ref() else {
            return Err(WalkGoalsError::Empty);
        };
        let Some(filter) = filter.view(table) else {
            return Err(WalkGoalsError::Empty);
        };
        let is_denied = |tile| {
            filter
                .blocking_at(&self.world.graph.wilderness, tile)
                .next()
                .is_some()
        };

        let mut safe_count = 0usize;
        let mut denied = false;
        if let Some(existing) = existing {
            for &tile in existing.as_slice() {
                if is_denied(tile) {
                    denied = true;
                } else {
                    safe_count += 1;
                }
            }
        } else {
            for tile in
                selection_access_tiles(self.world, self.snapshot, target, loc_id, radius, arrival)
            {
                if is_denied(tile) {
                    denied = true;
                } else {
                    safe_count += 1;
                }
            }
        }

        if !denied {
            return Ok(None);
        }
        if safe_count == 0 {
            return Err(WalkGoalsError::Empty);
        }
        if safe_count > WalkGoals::MAX {
            return Err(WalkGoalsError::TooMany {
                count: safe_count,
                limit: WalkGoals::MAX,
            });
        }

        let mut safe_goals = Vec::with_capacity(safe_count);
        if let Some(existing) = existing {
            for &tile in existing.as_slice() {
                if !is_denied(tile) {
                    safe_goals.push(tile);
                }
            }
            let mut safe_preferred = Vec::with_capacity(existing.preferred().len());
            for &tile in existing.preferred() {
                if !is_denied(tile) {
                    safe_preferred.push(tile);
                }
            }
            Ok(Some(WalkGoals::with_preferred(
                safe_goals,
                &safe_preferred,
            )?))
        } else {
            for tile in
                selection_access_tiles(self.world, self.snapshot, target, loc_id, radius, arrival)
            {
                if !is_denied(tile) {
                    safe_goals.push(tile);
                }
            }
            Ok(Some(WalkGoals::new(safe_goals)?))
        }
    }
}

impl script::native::WalkDangerQuery for SelectionDangerQuery<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        self.plain.check(target, loc_id, radius, arrival)
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        self.plain
            .safe_access_goals(target, loc_id, radius, arrival, existing)
    }

    fn crossing(&self) -> &dyn script::native::WalkDangerQuery {
        &self.crossing
    }
}

impl script::native::WalkDangerQuery for CrossingDangerQuery<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        self.0.check(target, loc_id, radius, arrival)
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        self.0
            .safe_access_goals(target, loc_id, radius, arrival, existing)
    }

    fn crossing(&self) -> &dyn script::native::WalkDangerQuery {
        self
    }
}

/// Scalar radius geometry shared by the route cursor and selection's lazy
/// access scan. Candidate storage and collision filtering stay with each caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RouteRadiusGeometry {
    target: api::WorldTile,
    radius: i32,
    side: usize,
    len: usize,
}

impl RouteRadiusGeometry {
    pub(crate) fn new(target: api::WorldTile, radius: i32) -> Option<Self> {
        let radius = radius.clamp(0, 104);
        let side = usize::try_from(radius)
            .ok()?
            .checked_mul(2)?
            .checked_add(1)?;
        Some(Self {
            target,
            radius,
            side,
            len: side.checked_mul(side)?,
        })
    }

    pub(crate) const fn radius(self) -> i32 {
        self.radius
    }

    pub(crate) const fn len(self) -> usize {
        self.len
    }

    pub(crate) fn candidate_at(self, index: usize) -> Option<api::WorldTile> {
        if index >= self.len {
            return None;
        }
        let dx = i32::try_from(index / self.side)
            .ok()?
            .checked_sub(self.radius)?;
        let dz = i32::try_from(index % self.side)
            .ok()?
            .checked_sub(self.radius)?;
        Some(api::WorldTile {
            x: self.target.x.checked_add(dx)?,
            z: self.target.z.checked_add(dz)?,
            level: self.target.level,
        })
    }
}

/// The scalar footprint predicate used by captured route goals and the
/// allocation-free selection scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LocAccessGeometry {
    target: api::WorldTile,
    approach: Option<api::query::loc_approach::LocApproach>,
    radius: u32,
}

impl LocAccessGeometry {
    fn from_loc(loc: &api::snapshot::LocView, target: api::WorldTile, radius: i32) -> Option<Self> {
        use api::query::loc_approach::{distance_from, LocApproach};

        distance_from(loc, target)?;
        Some(Self {
            target,
            approach: LocApproach::from_loc_def(
                loc.width,
                loc.length,
                loc.angle,
                loc.force_approach,
            ),
            radius: u32::try_from(radius.clamp(0, 104)).ok()?,
        })
    }

    pub(crate) fn candidate_at(self, tile: api::WorldTile, flags: i32) -> Option<api::WorldTile> {
        let approach = self.approach?;
        if flags & client::dash3d::CollisionFlag::SQ_BLOCKED != 0
            || !approach.can_operate(self.target, tile, flags)
        {
            return None;
        }
        let max_x = self
            .target
            .x
            .checked_add(i32::from(approach.width).checked_sub(1)?)?;
        let max_z = self
            .target
            .z
            .checked_add(i32::from(approach.length).checked_sub(1)?)?;
        let nearest_x = tile.x.clamp(self.target.x, max_x);
        let nearest_z = tile.z.clamp(self.target.z, max_z);
        (tile.x.abs_diff(nearest_x).max(tile.z.abs_diff(nearest_z)) <= self.radius).then_some(tile)
    }
}

/// A scene-clipped scalar enumeration window for the route's loc footprint.
/// It stores no collision flags; route capture and selection read them through
/// their own existing storage/borrowed-scene paths.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LocAccessWindow {
    base_x: i32,
    base_z: i32,
    level: i32,
    start_x: i32,
    start_z: i32,
    height: usize,
    len: usize,
}

impl LocAccessWindow {
    fn new(
        scene: &api::snapshot::SceneView,
        target: api::WorldTile,
        approach: Option<api::query::loc_approach::LocApproach>,
    ) -> Option<Self> {
        let (start_x, start_z, width, height) = if let Some(approach) = approach {
            let dst_x = target.x.checked_sub(scene.base_x)?;
            let dst_z = target.z.checked_sub(scene.base_z)?;
            let width = i32::from(approach.width);
            let height = i32::from(approach.length);
            let start_x = dst_x.checked_sub(1)?.max(0);
            let start_z = dst_z.checked_sub(1)?.max(0);
            let end_x = dst_x.checked_add(width)?.min(scene.width.checked_sub(1)?);
            let end_z = dst_z.checked_add(height)?.min(scene.height.checked_sub(1)?);
            if start_x > end_x || start_z > end_z {
                (start_x, start_z, 0, 0)
            } else {
                (
                    start_x,
                    start_z,
                    usize::try_from(end_x.checked_sub(start_x)?.checked_add(1)?).ok()?,
                    usize::try_from(end_z.checked_sub(start_z)?.checked_add(1)?).ok()?,
                )
            }
        } else {
            (0, 0, 0, 0)
        };
        Some(Self {
            base_x: scene.base_x,
            base_z: scene.base_z,
            level: scene.level,
            start_x,
            start_z,
            height,
            len: width.checked_mul(height)?,
        })
    }

    pub(crate) const fn len(self) -> usize {
        self.len
    }

    fn local_at(self, index: usize) -> Option<(i32, i32)> {
        if index >= self.len || self.height == 0 {
            return None;
        }
        Some((
            self.start_x
                .checked_add(i32::try_from(index / self.height).ok()?)?,
            self.start_z
                .checked_add(i32::try_from(index % self.height).ok()?)?,
        ))
    }

    pub(crate) fn tile_at(self, index: usize) -> Option<api::WorldTile> {
        let (lx, lz) = self.local_at(index)?;
        Some(api::WorldTile {
            x: self.base_x.checked_add(lx)?,
            z: self.base_z.checked_add(lz)?,
            level: self.level,
        })
    }

    pub(crate) fn collision_index(self, index: usize, scene_height: i32) -> Option<usize> {
        let (lx, lz) = self.local_at(index)?;
        usize::try_from(lx)
            .ok()?
            .checked_mul(usize::try_from(scene_height).ok()?)?
            .checked_add(usize::try_from(lz).ok()?)
    }
}

/// Resolve the exact live-loc geometry inputs used by the router, without
/// capturing flags or allocating a candidate vector.
pub(crate) fn route_loc_access_geometry(
    snapshot: &api::snapshot::GameSnapshot,
    target: api::WorldTile,
    loc_id: i32,
    radius: i32,
) -> Option<(
    LocAccessGeometry,
    LocAccessWindow,
    &api::snapshot::SceneView,
)> {
    let scene = snapshot.scene();
    if !api::query::SceneQuery::new(scene, None).contains(target) {
        return None;
    }
    let loc = snapshot
        .locs()
        .iter()
        .find(|loc| loc.tile == target && loc.id == loc_id)?;
    let geometry = LocAccessGeometry::from_loc(loc, target, radius)?;
    let window = LocAccessWindow::new(scene, target, geometry.approach)?;
    Some((geometry, window, scene))
}

/// Return the packed collision flags used by both route arrival admission and
/// the selector's scalar Reach predicate.
pub(crate) fn packed_arrival_flags(
    collision: &nav_planner::collision::WorldCollision,
    tile: api::WorldTile,
) -> Option<i32> {
    if !(0..=3).contains(&tile.level) {
        return None;
    }
    let x = i64::from(tile.x) - i64::from(collision.origin.x);
    let z = i64::from(tile.z) - i64::from(collision.origin.z);
    if x < 0
        || z < 0
        || usize::try_from(x).ok()? >= collision.width
        || usize::try_from(z).ok()? >= collision.height
    {
        return None;
    }
    i32::try_from(collision.walkable_word(tile.x, tile.z, tile.level)).ok()
}

/// The same scalar destination geometry and packed arrival rule used by the
/// route cursor, without capturing flags or constructing candidate vectors.
pub(crate) fn selection_access_tiles<'a>(
    world: &'a nav_planner::world::NavWorld,
    snapshot: Option<&'a api::snapshot::GameSnapshot>,
    target: api::WorldTile,
    loc_id: Option<i32>,
    radius: u16,
    arrival: nav_planner::contract::ArrivalKind,
) -> impl Iterator<Item = api::WorldTile> + 'a {
    use api::query::{is_arrived, CollisionArrivalProbe};

    let radius_geometry = RouteRadiusGeometry::new(target, i32::from(radius))
        .expect("a clamped access radius fits the route window");
    let exact = radius == 0;
    let live_geometry = if exact {
        None
    } else {
        loc_id.and_then(|loc_id| {
            snapshot.and_then(|snapshot| {
                route_loc_access_geometry(snapshot, target, loc_id, radius_geometry.radius())
            })
        })
    };
    let candidate_count = if exact {
        1
    } else {
        live_geometry.map_or(radius_geometry.len(), |(_, window, _)| window.len())
    };
    let collision = &world.collision;
    let probe = CollisionArrivalProbe::new(move |tile: api::WorldTile| {
        packed_arrival_flags(collision, tile)
    });
    (0..candidate_count).filter_map(move |index| {
        if exact {
            return Some(target);
        }
        if let Some((geometry, window, scene)) = live_geometry {
            let tile = window.tile_at(index)?;
            let flags = window
                .collision_index(index, scene.height)
                .and_then(|index| scene.collision_flags.get(index).copied())
                .unwrap_or(client::dash3d::CollisionFlag::SQ_BLOCKED);
            return geometry.candidate_at(tile, flags);
        }
        let tile = radius_geometry.candidate_at(index)?;
        if !world.collision.standable(tile) {
            return None;
        }
        // Explicit loc routes without a modeled in-scene footprint use the
        // router's standable-radius estimate, not plain-tile Reach filtering.
        (loc_id.is_some()
            || arrival == nav_planner::contract::ArrivalKind::Area
            || is_arrived(tile, target, i32::from(radius), || &probe))
        .then_some(tile)
    })
}

/// Compiled and compatibility callers on the existing bool wire (Sherlock's
/// clue machine, watchdog walks, compat Walk/WalkNear and route inspection).
/// Their danger request is a non-empty `opts.zones` (the wire's `true`) or a
/// named crossing (`crossing_requested`: a compat `crossZones`); the decision
/// is the same [`DangerLevel::decide`] as a native walk's, and the returned
/// zones are that decision's.
pub(crate) fn compiled_options(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    opts: FindOptions,
    crossing_requested: bool,
) -> (FindOptions, DangerDecision) {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    // A compat v1 card has no native permissions of its own: its teleport,
    // wilderness and bank authority stay as the call gave it, and its danger
    // permission is the global override (`globals_for`).
    let script = bot.and_then(|bot| bot.native_permissions.filter(|_| !bot.compat_v1));
    resolve_compiled_options(globals, script, opts, crossing_requested, NET_AVAILABLE)
}

fn resolve_compiled_options(
    globals: WalkGlobals,
    script: Option<WalkPermissions>,
    opts: FindOptions,
    crossing_requested: bool,
    net_available: bool,
) -> (FindOptions, DangerDecision) {
    let bit = |allow| {
        if allow {
            WalkBit::Allow
        } else {
            WalkBit::Inherit
        }
    };
    let walk = WalkOptions {
        allow_teleports: bit(opts.allow_teleports),
        allow_wilderness: bit(opts.allow_wilderness),
        allow_danger_zones: bit(opts.zones != ZoneExempt::NONE),
        allow_prereq_dialogue: WalkBit::Inherit,
        allow_quest_start: WalkBit::Inherit,
    };
    let decision = globals.danger_level().decide_with_net(
        script.unwrap_or_default(),
        walk,
        crossing_requested,
        net_available,
    );
    let Some(script) = script else {
        // Legacy bool calls keep teleport/wilderness/bank authority unchanged.
        return (
            FindOptions {
                zones: decision.zones(),
                ..opts
            },
            decision,
        );
    };
    let resolved = globals.native_options_with_decision(script, walk, decision);
    (
        FindOptions {
            zones: resolved.zones,
            allow_teleports: resolved.allow_teleports,
            allow_wilderness: resolved.allow_wilderness,
            allow_bank_fetch: false,
            ..opts
        },
        decision,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admission::{self, Admission, RiskInput, WalkAllow, WalkRefusal};
    use crate::walk_map::{ActionKind, FocusToken, MapContext, MapModel};
    use crate::walk_plan::RouteOutcome;
    use api::{condition::PoisonState, WorldTile};
    use nav_planner::{
        collision::WorldCollision,
        router::{find_first_with, find_with, RouteError},
        transport::TransportGraph,
        world::NavWorld,
        world_state::WorldState,
        zones::{Zone, ZoneClass, ZoneKind, ZoneTable},
    };
    use script::combat::risk::Verdict;

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    fn crossing_world() -> NavWorld {
        let mut graph = TransportGraph::default();
        graph.zones = Some(
            ZoneTable::from_parts(
                vec![Zone::npc(tile(12, 12), 6, ZoneClass::Always, u16::MAX, 0)],
                vec![ZoneKind::new("wolf", "Wolf", 95, 64, false, false)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                tile(0, 12),
                24,
                1,
                &graph.wilderness,
            )
            .unwrap(),
        );
        NavWorld::from_parts(
            WorldCollision {
                origin: tile(0, 12),
                width: 24,
                height: 1,
                walk: vec![0; 24],
                blocked: vec![0; 1],
                flags: None,
            },
            graph,
            Vec::new(),
        )
    }

    #[test]
    fn middle_activation_admits_like_a_requested_crossing_not_an_override() {
        if !api::test_support::game_data_available() {
            return;
        }
        let world = crossing_world();
        let (from, to) = (tile(2, 12), tile(21, 12));
        let from_tile = nav_planner::tile::Tile {
            x: from.x,
            z: from.z,
            level: from.level,
        };
        let to_tile = nav_planner::tile::Tile {
            x: to.x,
            z: to.z,
            level: to.level,
        };
        let context = MapContext {
            focus: Some(FocusToken::capture(&crate::SlotArm::new(1, false))),
            nav: nav_planner::producer::identity(&world).unwrap().pack(),
            overlay: None,
            generation: 1,
        };
        let mut map = MapModel::default();
        map.bind(context);
        let state = WorldState {
            combat_level: Some(36),
            map_members: true,
            ..WorldState::empty()
        };
        let mut input = RiskInput::default();
        input.pos = from;
        input.combat = Some(36);
        input.hp = 1;
        input.hp_max = 40;
        input.defence = 1;
        input.poison = PoisonState::Clear;
        input.set_map_members(true);
        input.set_missing_facts(false);
        input.set_unattributed(false);
        input.set_input_locked(false);
        input.set_overflow(false);

        let strict = find_with(
            &world.collision,
            &world.graph,
            from,
            to,
            FindOptions::default(),
            &state,
        )
        .unwrap_err();
        let crossing = find_with(
            &world.collision,
            &world.graph,
            from,
            to,
            FindOptions {
                zones: ZoneExempt::all(),
                ..FindOptions::default()
            },
            &state,
        )
        .unwrap();
        assert_eq!(strict, RouteError::NoPath);

        for (level, net, requested, grants_all, policy, enforce) in [
            (
                DangerLevel::Never,
                false,
                false,
                false,
                RiskPolicy::Avoid,
                false,
            ),
            (
                DangerLevel::Never,
                true,
                false,
                false,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::Never,
                false,
                true,
                true,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::Never,
                true,
                true,
                true,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::WhenSurvivable,
                false,
                false,
                false,
                RiskPolicy::Avoid,
                false,
            ),
            (
                DangerLevel::WhenSurvivable,
                true,
                false,
                true,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::WhenSurvivable,
                false,
                true,
                true,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::WhenSurvivable,
                true,
                true,
                true,
                RiskPolicy::Avoid,
                true,
            ),
            (
                DangerLevel::Always,
                false,
                false,
                true,
                RiskPolicy::Proceed,
                false,
            ),
            (
                DangerLevel::Always,
                true,
                false,
                true,
                RiskPolicy::Proceed,
                false,
            ),
            (
                DangerLevel::Always,
                false,
                true,
                true,
                RiskPolicy::Proceed,
                false,
            ),
            (
                DangerLevel::Always,
                true,
                true,
                true,
                RiskPolicy::Proceed,
                false,
            ),
        ] {
            let mut globals = WalkGlobals::default();
            globals.set_danger_level(level);
            let script = WalkPermissions::default();
            let walk = WalkOptions::default();
            let bank_walk = WalkOptions {
                allow_teleports: WalkBit::Forbid,
                allow_danger_zones: if requested {
                    WalkBit::Allow
                } else {
                    WalkBit::Inherit
                },
                ..walk
            };
            let compiled = FindOptions {
                zones: if requested {
                    ZoneExempt::all()
                } else {
                    ZoneExempt::NONE
                },
                ..FindOptions::default()
            };
            // The manual checkbox is the operator's override, not a script
            // request. Compare unrequested middle to the script request rows.
            let manual_override = requested;
            let manual_decision = globals.manual_decision_with_net(manual_override, net);
            let manual_opts = globals.manual_options_with_decision(manual_decision);
            assert_eq!(map.select_tile(&world, to_tile), Some(to_tile));
            let mut manual = map
                .confirm(ActionKind::Walk, &context, Some(from_tile), manual_opts)
                .unwrap()
                .with_danger_override(manual_override);
            assert_eq!(map.select_tile(&world, to_tile), Some(to_tile));
            let mut marked = map
                .confirm_walk_plan(&context, manual_opts)
                .unwrap()
                .with_danger_override(manual_override)
                .command("alice", from_tile);
            let manual_decision = manual.resolve_manual_danger(globals, net);
            let marked_decision = marked.resolve_manual_danger(globals, net);
            let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
                "alice".into(),
                crate::script_runtime::NavBot {
                    walk_globals: Some(Arc::new(std::sync::Mutex::new(globals))),
                    ..Default::default()
                },
            )])));
            let (native, native_decision) = if net {
                resolve_native_admission(globals, script, walk, requested, true)
            } else {
                native_admission(&navs, "alice", walk, Some(script), requested)
            };
            let (bank, bank_decision) = if net {
                resolve_native_admission(globals, script, bank_walk, false, true)
            } else {
                native_admission(&navs, "alice", bank_walk, Some(script), false)
            };
            let (compiled, compiled_decision) = if net {
                resolve_compiled_options(globals, None, compiled, false, true)
            } else {
                compiled_options(&navs, "alice", compiled, false)
            };
            if !net {
                assert_eq!(globals.manual_decision(manual_override), manual_decision);
                assert_eq!(globals.manual_options(manual_override), manual_opts);
            }
            for (path, options, decision) in [
                ("native", native, native_decision),
                ("manual", manual.options(), manual_decision),
                ("marked", marked.options(), marked_decision),
                ("bank First", bank, bank_decision),
                ("compiled", compiled, compiled_decision),
            ] {
                let manual_path = matches!(path, "manual" | "marked");
                let manual_override = manual_path && manual_override;
                let label = format!("{path}: {level:?}, net={net}, requested={requested}");
                let expected = DangerDecision {
                    permitted: grants_all || manual_override,
                    policy: if manual_override {
                        RiskPolicy::Proceed
                    } else {
                        policy
                    },
                    enforce: enforce && !manual_override,
                };
                assert_eq!(decision, expected, "{label}");
                assert_eq!(options.zones, expected.zones(), "{label}");
                let admission = if manual_path {
                    Admission::manual(decision, input, 1)
                } else {
                    Admission::from_decision(decision, WalkAllow::default(), input, 1, false)
                };
                let result = admission::route(
                    &world,
                    &admission,
                    options,
                    |opts| {
                        let routed = if path == "bank First" {
                            find_first_with(
                                &world.collision,
                                &world.graph,
                                from,
                                &[to],
                                opts,
                                &state,
                            )
                            .into_route()
                        } else {
                            find_with(&world.collision, &world.graph, from, to, opts, &state)
                        };
                        match routed {
                            Ok(route) => RouteOutcome::Routed(route),
                            Err(RouteError::NoPath) => RouteOutcome::NoPath,
                            Err(RouteError::BudgetExhausted) => panic!("{label}: search exhausted"),
                        }
                    },
                    || {
                        assert!(
                            !expected.permitted,
                            "{label}: a granted walk cannot need a witness"
                        );
                        Some(vec![nav_planner::zones::ZoneKey::Zone(0)])
                    },
                );
                assert_eq!(
                    DangerDecision::for_refresh(Some(&admission)),
                    decision,
                    "{label}"
                );
                if grants_all || manual_override {
                    let RouteOutcome::Routed(route) = result.outcome else {
                        panic!("{label}: no route");
                    };
                    let assessment = result.assessment.unwrap();
                    assert_eq!(route, crossing, "{label}");
                    assert!(!assessment.plan.crossings.is_empty(), "{label}");
                    assert_eq!(assessment.verdict, Verdict::Unsurvivable, "{label}");
                    assert_eq!(
                        result.refusal,
                        expected.enforce.then_some(WalkRefusal::Unsurvivable),
                        "{label}"
                    );
                } else {
                    assert!(matches!(result.outcome, RouteOutcome::NoPath), "{label}");
                    assert!(result.assessment.is_none(), "{label}");
                    assert!(
                        matches!(
                            result.refusal,
                            Some(WalkRefusal::NoRouteWithinBounds { .. })
                        ),
                        "{label}"
                    );
                }
            }
        }
    }
}
