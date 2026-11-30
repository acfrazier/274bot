//! Permission composition and durable danger levels at host admissions.
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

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
        let requested = script.allow_danger_zones
            || walk.allow_danger_zones == WalkBit::Allow
            || crossing_requested;
        let overridden = self == Self::Always;
        let survivable = self == Self::WhenSurvivable && NET_AVAILABLE;
        DangerDecision {
            permitted: overridden || requested || survivable,
            policy: if overridden {
                RiskPolicy::Proceed
            } else {
                RiskPolicy::Avoid
            },
            enforce: !overridden && (NET_AVAILABLE || requested),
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
        let level = if danger_this_walk {
            DangerLevel::Always
        } else {
            self.danger_level()
        };
        level.decide(WalkPermissions::default(), WalkOptions::default(), false)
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
        FindOptions {
            allow_teleports: self.allow_teleports,
            allow_wilderness: self.allow_wilderness,
            allow_bank_fetch: self.allow_bank_fetch,
            zones: self.manual_decision(danger_this_walk).zones(),
            ..FindOptions::default()
        }
    }

    #[cfg(test)]
    fn native_options(self, script: WalkPermissions, walk: WalkOptions) -> FindOptions {
        let decision = self.danger_decision(script, walk, false);
        self.native_options_with_decision(script, walk, decision)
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
            .map_or_else(WalkGlobals::default, |globals| *globals.lock().unwrap()),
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
    let all = navs.lock().unwrap();
    let bot = all.get(name);
    let globals = globals_for(bot);
    // The slot-locked value describes this callback. The bot copy is updated
    // afterward, so it may belong to the preceding card revision.
    let script = session_permissions
        .or_else(|| bot.and_then(|bot| bot.native_permissions))
        .unwrap_or_default();
    resolve_native_admission(globals, script, walk, crossing_requested)
}

/// Capture effective prerequisite consent for one native admission.
pub(crate) fn native_prereq_allow(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    walk: WalkOptions,
    session_permissions: Option<WalkPermissions>,
) -> PrereqAllow {
    let all = navs.lock().unwrap();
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
    let all = navs.lock().unwrap();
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
) -> (FindOptions, DangerDecision) {
    let decision = globals.danger_decision(script, walk, crossing_requested);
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
    let all = navs.lock().unwrap();
    let bot = all.get(name);
    let globals = globals_for(bot);
    // A compat v1 card has no native permissions of its own: its teleport,
    // wilderness and bank authority stay as the call gave it, and its danger
    // permission is the global override (`globals_for`).
    let script = bot.and_then(|bot| bot.native_permissions.filter(|_| !bot.compat_v1));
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
    let decision = globals.danger_decision(script.unwrap_or_default(), walk, crossing_requested);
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

    fn empty_world() -> nav_planner::world::NavWorld {
        let origin = api::WorldTile {
            x: 0,
            z: 0,
            level: 0,
        };
        let (walk, blocked) = nav_planner::collision::pack_walk(&[0; 4]);
        nav_planner::world::NavWorld::from_parts(
            nav_planner::collision::WorldCollision {
                origin,
                width: 1,
                height: 1,
                walk,
                blocked,
                flags: None,
            },
            nav_planner::transport::TransportGraph::default(),
            Vec::new(),
        )
    }

    #[test]
    fn selection_query_construction_does_not_acquire_nav_mutex() {
        let _state_lease = crate::test_process::state();
        use std::sync::mpsc;
        use std::time::Duration;

        let world = empty_world();
        let navs = Arc::new(crate::SharedMutex::new(HashMap::<
            String,
            super::super::NavBot,
        >::new()));
        let guard = navs.lock().unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(0);
        let (constructed_tx, constructed_rx) = mpsc::sync_channel(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                started_tx.send(()).unwrap();
                let _query = SelectionDangerQuery::new(&navs, "alice", &world, None, None);
                constructed_tx.send(()).unwrap();
            });
            started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("query constructor worker started");
            let constructed = constructed_rx.recv_timeout(Duration::from_secs(2));
            drop(guard);
            assert!(
                constructed.is_ok(),
                "construction must not inspect nav state before selection"
            );
        });
    }

    #[test]
    fn native_admission_prefers_callback_permissions_and_keeps_mirror_fallback() {
        let _state_lease = crate::test_process::state();
        let previous = WalkPermissions {
            allow_danger_zones: true,
            ..Default::default()
        };
        let mut globals = WalkGlobals::default();
        globals.set_danger_level(DangerLevel::Never);
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            super::super::NavBot {
                walk_globals: Some(Arc::new(Mutex::new(globals))),
                native_permissions: Some(previous),
                ..Default::default()
            },
        )])));
        let (current_options, current) = native_admission(
            &navs,
            "alice",
            WalkOptions::default(),
            Some(WalkPermissions::default()),
            false,
        );
        assert_eq!(current.policy, RiskPolicy::Avoid);
        assert!(!current_options.zones.is_all());

        let (fallback_options, fallback) =
            native_admission(&navs, "alice", WalkOptions::default(), None, false);
        // The previous card request: permitted, judged by the enforced bound.
        assert_eq!(fallback.policy, RiskPolicy::Avoid);
        assert!(fallback.enforce);
        assert!(fallback_options.zones.is_all());
    }

    #[test]
    fn native_permission_truth_table_and_manual_fetch_isolation() {
        let _state_lease = crate::test_process::state();
        for (global, script, inherited) in [
            (false, false, false),
            (false, true, true),
            (true, false, true),
            (true, true, true),
        ] {
            let globals = WalkGlobals {
                allow_teleports: global,
                allow_wilderness: global,
                allow_bank_fetch: true,
                allow_danger_zones: global,
                survivable_routing: false,
                allow_prereq_dialogue: global,
                allow_quest_start: !global,
            };
            let script = WalkPermissions {
                allow_teleports: script,
                allow_wilderness: script,
                allow_danger_zones: script,
                allow_prereq_dialogue: script,
                allow_quest_start: script,
            };
            let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
                "alice".to_owned(),
                super::super::NavBot {
                    walk_globals: Some(Arc::new(Mutex::new(globals))),
                    native_permissions: Some(script),
                    ..Default::default()
                },
            )])));
            for (bit, expected) in [
                (WalkBit::Inherit, inherited),
                (WalkBit::Allow, true),
                (WalkBit::Forbid, false),
            ] {
                let opts = globals.native_options(
                    script,
                    WalkOptions {
                        allow_teleports: bit,
                        allow_wilderness: bit,
                        allow_danger_zones: bit,
                        allow_prereq_dialogue: WalkBit::Inherit,
                        allow_quest_start: WalkBit::Inherit,
                    },
                );
                assert_eq!(opts.allow_teleports, expected);
                assert_eq!(opts.allow_wilderness, expected);
                // Forbid narrows teleports and Wilderness, never danger zones.
                let danger = if bit == WalkBit::Forbid {
                    inherited
                } else {
                    expected
                };
                assert_eq!(opts.zones.is_all(), danger);
                assert!(!opts.allow_bank_fetch);
            }
            for (request, expected) in [
                (WalkBit::Inherit, inherited),
                (WalkBit::Allow, true),
                (WalkBit::Forbid, false),
            ] {
                let allowed = globals.prereq_allow(
                    script,
                    WalkOptions {
                        allow_prereq_dialogue: request,
                        allow_quest_start: request,
                        ..WalkOptions::default()
                    },
                );
                assert_eq!(allowed.dialogue, expected);
                assert_eq!(
                    allowed.quest_start,
                    (request == WalkBit::Allow || !global || script.allow_quest_start)
                        && request != WalkBit::Forbid
                );
                let explicit = match request {
                    WalkBit::Inherit => None,
                    WalkBit::Allow => Some(true),
                    WalkBit::Forbid => Some(false),
                };
                assert_eq!(
                    compiled_prereq_allow(&navs, "alice", explicit, explicit),
                    allowed,
                );
                assert_eq!(
                    native_prereq_allow(
                        &navs,
                        "alice",
                        WalkOptions {
                            allow_prereq_dialogue: request,
                            allow_quest_start: request,
                            ..Default::default()
                        },
                        None,
                    ),
                    allowed,
                );
            }
            assert_eq!(
                globals.manual_prereq_allow(),
                PrereqAllow {
                    dialogue: global,
                    quest_start: !global,
                }
            );
            assert!(globals.manual_options(false).allow_bank_fetch);
            assert_eq!(globals.manual_options(false).zones.is_all(), global);
            assert!(globals.manual_options(true).zones.is_all());
            assert_eq!(globals.manual_options(false).zones.is_all(), global);
        }
    }

    /// The scratch-rooted process service's shared preferences.
    fn preferences(scratch: &script::IsolatedEnv) -> super::super::local_state::Preferences {
        super::super::local_state::LocalStateService::open_process(
            super::super::local_state::StateRoot::new(scratch.home.join(".274bot")),
        )
        .preferences()
    }

    struct HeldGate {
        release: Option<std::sync::mpsc::Sender<()>>,
        released: bool,
    }

    impl HeldGate {
        fn release(&mut self) {
            if let Some(release) = self.release.take() {
                self.released = true;
                let _ = release.send(());
            }
        }
    }

    impl Drop for HeldGate {
        fn drop(&mut self) {
            self.release();
        }
    }

    fn preferences_with_held_hydration(
        scratch: &script::IsolatedEnv,
    ) -> (
        Arc<super::super::local_state::LocalStateService>,
        super::super::local_state::Preferences,
        HeldGate,
    ) {
        use std::sync::mpsc;
        use std::time::Duration;

        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let first = std::sync::atomic::AtomicBool::new(true);
        // T5.3 S4: the writer is held inside a real SQL statement of the
        // first preferences hydration, not before the job is dispatched.
        let sql_stall: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let _ = entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
            }
        });
        let service =
            super::super::local_state::LocalStateService::open_process_with_sql_stall_for_test(
                super::super::local_state::StateRoot::new(scratch.home.join(".274bot")),
                sql_stall,
            );
        let held = HeldGate {
            release: Some(release_tx),
            released: false,
        };
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the writer is held inside a SQL statement of the first hydration");
        let preferences = service.preferences();
        (service, preferences, held)
    }

    fn completes_before_release<T: Send + 'static>(
        held: &mut HeldGate,
        operation: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        use std::sync::mpsc;
        use std::time::Duration;

        let (finished_tx, finished_rx) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let _ = finished_tx.send(operation());
        });
        // This is only a deadlock guard.
        // The passing oracle is completion before release.
        let result = match finished_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(result) => result,
            Err(error) => {
                held.release();
                let _ = worker.join();
                panic!("walk permission path waited for the held gate: {error}");
            }
        };
        assert!(
            !held.released,
            "the walk permission path must finish before the held gate releases"
        );
        worker.join().expect("walk permission path worker panicked");
        result
    }

    fn measured_walk_call<T>(path: &str, operation: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let result = operation();
        eprintln!(
            "walk-cache path={path} elapsed_ns={}",
            started.elapsed().as_nanos()
        );
        result
    }

    fn another_bot_acquires_navs_before_release(
        held: &mut HeldGate,
        navs: &Arc<crate::SharedMutex<HashMap<String, super::super::NavBot>>>,
    ) {
        use std::sync::mpsc;
        use std::time::Duration;

        let navs = Arc::clone(navs);
        let (acquired_tx, acquired_rx) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            navs.lock()
                .unwrap()
                .insert("bob".into(), super::super::NavBot::default());
            let _ = acquired_tx.send(());
        });
        match acquired_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(()) => {
                assert!(
                    !held.released,
                    "another bot must acquire navs before the held gate releases"
                );
                worker.join().expect("navs acquisition worker panicked");
            }
            Err(error) => {
                held.release();
                let _ = worker.join();
                panic!("another bot could not acquire navs while the gate was held: {error}");
            }
        }
    }
    #[test]
    fn compiled_options_finishes_before_stale_readback_behind_held_write() {
        let _state_lease = crate::test_process::state();
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        use std::time::Duration;

        let scratch = script::IsolatedEnv::enter("compiled-options-stale-write");
        let root = super::super::local_state::StateRoot::new(scratch.home.join(".274bot"));
        std::fs::create_dir_all(root.path()).expect("create the test preference directory");
        let stored_walk = serde_json::json!({
            "allow_teleports": true,
            "allow_wilderness": true,
            "allow_bank_fetch": true,
            "allow_danger_zones": true,
            "allow_prereq_dialogue": false,
            "allow_quest_start": true,
        });
        let bytes = serde_json::to_vec(&serde_json::json!({
            "nav": stored_walk.clone(),
        }))
        .expect("encode known walk preferences");
        vault::write_private_file(&root.preferences_file(), &bytes)
            .expect("write known non-default walk preferences");
        let service = super::super::local_state::LocalStateService::open_process(root);
        let preferences = service.preferences();
        preferences
            .reload()
            .expect("hydrate the known walk preferences");
        let expected_globals = WalkGlobals {
            allow_teleports: true,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_danger_zones: true,
            survivable_routing: false,
            allow_prereq_dialogue: false,
            allow_quest_start: true,
        };
        assert_eq!(
            preferences
                .walk_globals()
                .expect("read hydrated walk globals"),
            expected_globals
        );

        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let first = AtomicBool::new(true);
        service.set_write_stall_for_test(Arc::new(move || {
            if first.swap(false, Ordering::SeqCst) {
                let _ = entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
            }
        }));
        let super::super::local_state::Update::Queued(mut write) = preferences
            .begin_set("held_write_marker", true.into())
            .expect("accept the writer-stall patch")
        else {
            panic!("the changed marker must queue a real preference write");
        };
        let mut held = HeldGate {
            release: Some(release_tx),
            released: false,
        };
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the preference writer reached the held file-write gate");

        let (readback_queued_before, completed_before) =
            service.preference_readback_state_for_test();
        assert!(
            !readback_queued_before,
            "the preference lease has no pre-existing readback demand"
        );
        service.expire_preference_cache_for_test();
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            super::super::NavBot {
                walk_globals_store: Some(preferences.clone()),
                native_permissions: Some(WalkPermissions::default()),
                ..Default::default()
            },
        )])));
        let compiled_navs = Arc::clone(&navs);
        let compiled = completes_before_release(&mut held, move || {
            measured_walk_call("compiled_options-stale-write", || {
                compiled_options(&compiled_navs, "alice", FindOptions::default(), false).0
            })
        });
        assert!(compiled.allow_teleports);
        assert!(compiled.allow_wilderness);
        assert!(!compiled.allow_bank_fetch);
        assert!(compiled.zones.is_all());
        let (readback_queued_after, completed_during_write) =
            service.preference_readback_state_for_test();
        assert!(
            readback_queued_after,
            "the stale cached lease must queue a readback behind the held write"
        );
        assert_eq!(
            completed_during_write, completed_before,
            "the writer stall must prevent the queued readback from completing"
        );
        another_bot_acquires_navs_before_release(&mut held, &navs);

        held.release();
        assert_eq!(
            write.wait(Duration::from_secs(5)),
            Some(Ok(())),
            "the held write settles after release"
        );
        assert!(
            service
                .wait_preference_readbacks_for_test(completed_before + 1, Duration::from_secs(5),),
            "the stale readback completes after the writer is released"
        );
        let document = preferences
            .document()
            .expect("the completed readback leaves a coherent cached document");
        assert_eq!(document["held_write_marker"], true);
        assert_eq!(document["nav"], stored_walk);
        assert_eq!(
            preferences
                .walk_globals()
                .expect("read refreshed walk globals"),
            expected_globals
        );
        let (_, completed_after) = service.preference_readback_state_for_test();
        assert!(
            completed_after > completed_before,
            "a real preference readback completed after writer release"
        );
    }

    #[test]
    fn walk_globals_read_finishes_before_cold_hydration_release() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("walk-globals-read-cold");
        let (_service, preferences, mut held) = preferences_with_held_hydration(&scratch);
        assert!(completes_before_release(&mut held, move || {
            measured_walk_call("WalkGlobals::read", || WalkGlobals::read(&preferences))
        })
        .is_err());
        held.release();
    }

    #[test]
    fn play_walk_globals_finishes_before_cold_hydration_release() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("play-walk-globals-cold");
        let (_service, preferences, mut held) = preferences_with_held_hydration(&scratch);
        let options = super::super::PlayOptions {
            host: "127.0.0.1".into(),
            transport: client::Transport::Tcp,
            port: 43594,
            cache_dir: concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../target/walk-map-empty-cache"
            )
            .into(),
            lowmem: true,
            mainland: false,
        };
        assert_eq!(
            completes_before_release(&mut held, move || {
                let mut play = super::super::Play::new(&options);
                play.set_walk_globals_store(preferences);
                measured_walk_call("Play::walk_globals", || play.walk_globals())
            }),
            WalkGlobals::fail_closed()
        );
        held.release();
    }

    #[test]
    fn native_admission_finishes_before_cold_hydration_release() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("native-admission-cold");
        let (_service, preferences, mut held) = preferences_with_held_hydration(&scratch);
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            super::super::NavBot {
                walk_globals_store: Some(preferences),
                native_permissions: Some(WalkPermissions::default()),
                ..Default::default()
            },
        )])));
        let native_navs = Arc::clone(&navs);
        let (native, decision) = completes_before_release(&mut held, move || {
            measured_walk_call("native_admission", || {
                native_admission(&native_navs, "alice", WalkOptions::default(), None, false)
            })
        });
        assert_eq!(decision.policy, RiskPolicy::Avoid);
        assert!(!native.allow_teleports);
        assert!(!native.allow_wilderness);
        assert!(!native.allow_bank_fetch);
        assert!(!native.zones.is_all());
        another_bot_acquires_navs_before_release(&mut held, &navs);
        held.release();
    }

    #[test]
    fn compiled_options_finishes_before_cold_hydration_release() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("compiled-options-cold");
        let (_service, preferences, mut held) = preferences_with_held_hydration(&scratch);
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            super::super::NavBot {
                walk_globals_store: Some(preferences),
                native_permissions: Some(WalkPermissions::default()),
                ..Default::default()
            },
        )])));
        let compiled_navs = Arc::clone(&navs);
        let compiled = completes_before_release(&mut held, move || {
            measured_walk_call("compiled_options", || {
                compiled_options(&compiled_navs, "alice", FindOptions::default(), false).0
            })
        });
        assert!(!compiled.allow_teleports);
        assert!(!compiled.allow_wilderness);
        assert!(!compiled.allow_bank_fetch);
        assert!(!compiled.zones.is_all());
        another_bot_acquires_navs_before_release(&mut held, &navs);
        held.release();
    }

    /// The four cold tests above hold the first hydration. The same paths
    /// must also finish before the release while a warm service's writer is
    /// held inside a real SQL statement of a refresh that follows another
    /// process's commit (plan §3.2, §9.5): no service or `navs` mutex is held
    /// through SQL, so each path answers with the grants the cache held and
    /// another bot takes `navs`. After the release the refresh adopts the
    /// other process's grants.
    #[test]
    fn walk_paths_finish_before_a_held_warm_refresh_release() {
        let _state_lease = crate::test_process::state();
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        use std::time::Duration;

        let scratch = script::IsolatedEnv::enter("walk-paths-warm-refresh");
        let root = super::super::local_state::StateRoot::new(scratch.home.join(".274bot"));
        std::fs::create_dir_all(root.path()).expect("create the test preference directory");
        let nav = |teleports: bool| {
            serde_json::json!({
                "allow_teleports": teleports,
                "allow_wilderness": true,
                "allow_bank_fetch": true,
                "allow_danger_zones": true,
                "allow_prereq_dialogue": false,
                "allow_quest_start": true,
            })
        };
        vault::write_private_file(
            &root.preferences_file(),
            &serde_json::to_vec(&serde_json::json!({ "nav": nav(true) }))
                .expect("encode known walk preferences"),
        )
        .expect("write known non-default walk preferences");
        let granted = WalkGlobals {
            allow_teleports: true,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_danger_zones: true,
            survivable_routing: false,
            allow_prereq_dialogue: false,
            allow_quest_start: true,
        };

        // The first hydration passes the unarmed stall; the refresh below
        // arms it.
        let armed = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let stall: Arc<dyn Fn() + Send + Sync> = {
            let armed = Arc::clone(&armed);
            Arc::new(move || {
                if armed.swap(false, Ordering::SeqCst) {
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                }
            })
        };
        let service =
            super::super::local_state::LocalStateService::open_process_with_sql_stall_for_test(
                root.clone(),
                stall,
            );
        let preferences = service.preferences();
        preferences
            .reload()
            .expect("hydrate the known walk preferences");
        assert_eq!(preferences.walk_globals().expect("hydrated"), granted);

        // Another process of the root changes the grants; this service has
        // a version to adopt at its next refresh.
        let peer = super::super::local_state::LocalStateService::open_process(root);
        set_nav_patiently(&peer.preferences(), nav(false));
        drop(peer);
        armed.store(true, Ordering::SeqCst);
        service.expire_preference_cache_for_test();
        // A stale read asks for the refresh and returns what the cache holds.
        assert_eq!(preferences.walk_globals().expect("cached"), granted);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the writer is held inside a SQL statement of the refresh");
        let mut held = HeldGate {
            release: Some(release_tx),
            released: false,
        };

        let read = preferences.clone();
        assert_eq!(
            completes_before_release(&mut held, move || {
                measured_walk_call("WalkGlobals::read-warm", || WalkGlobals::read(&read))
            })
            .expect("the cached grants"),
            granted
        );
        let options = super::super::PlayOptions {
            host: "127.0.0.1".into(),
            transport: client::Transport::Tcp,
            port: 43594,
            cache_dir: concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../target/walk-map-empty-cache"
            )
            .into(),
            lowmem: true,
            mainland: false,
        };
        let store = preferences.clone();
        assert_eq!(
            completes_before_release(&mut held, move || {
                let mut play = super::super::Play::new(&options);
                play.set_walk_globals_store(store);
                measured_walk_call("Play::walk_globals-warm", || play.walk_globals())
            }),
            granted
        );
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            super::super::NavBot {
                walk_globals_store: Some(preferences.clone()),
                native_permissions: Some(WalkPermissions::default()),
                ..Default::default()
            },
        )])));
        let native_navs = Arc::clone(&navs);
        let (native, _) = completes_before_release(&mut held, move || {
            measured_walk_call("native_admission-warm", || {
                native_admission(&native_navs, "alice", WalkOptions::default(), None, false)
            })
        });
        let compiled_navs = Arc::clone(&navs);
        let (compiled, _) = completes_before_release(&mut held, move || {
            measured_walk_call("compiled_options-warm", || {
                compiled_options(&compiled_navs, "alice", FindOptions::default(), false)
            })
        });
        for options in [native, compiled] {
            assert!(options.allow_teleports, "the cached grant, not fail-closed");
            assert!(options.allow_wilderness);
            assert!(!options.allow_bank_fetch, "native walks never fetch");
            assert!(options.zones.is_all());
        }
        another_bot_acquires_navs_before_release(&mut held, &navs);

        held.release();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while preferences.walk_globals().expect("cached").allow_teleports {
            assert!(
                std::time::Instant::now() < deadline,
                "the held refresh never adopted the other process's grants"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Retry the globals write while it is one of the two bounded waits:
    /// the write stays queued past the frontend's durability wait, or the
    /// read finds the store still hydrating (typed `NotReady`). Under
    /// machine load both settle later. The update re-reads and re-applies
    /// its merge on a conflict, so a retry after a late-landing write
    /// converges instead of duplicating it.
    fn set_nav_patiently(
        preferences: &super::super::local_state::Preferences,
        value: serde_json::Value,
    ) {
        let start = std::time::Instant::now();
        loop {
            match preferences.set("nav", value.clone()) {
                Ok(()) => return,
                Err(error)
                    if super::super::local_state::transient_wait(&error)
                        && start.elapsed() < std::time::Duration::from_secs(60) =>
                {
                    std::thread::yield_now();
                }
                Err(error) => panic!("globals write failed: {error}"),
            }
        }
    }

    #[test]
    fn durable_globals_update_cached_native_and_manual_admissions() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("walk-globals-reread");
        let preferences = preferences(&scratch);
        let bot = super::super::NavBot {
            walk_globals_store: Some(preferences.clone()),
            native_permissions: Some(WalkPermissions::default()),
            ..Default::default()
        };
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "alice".into(),
            bot,
        )])));
        for enabled in [true, false, true] {
            set_nav_patiently(
                &preferences,
                serde_json::json!({
                    "allow_teleports": enabled,
                    "allow_wilderness": enabled,
                    "allow_bank_fetch": enabled,
                    "allow_danger_zones": enabled,
                }),
            );
            let (native, decision) =
                native_admission(&navs, "alice", WalkOptions::default(), None, false);
            assert_eq!(
                decision.policy,
                if enabled {
                    RiskPolicy::Proceed
                } else {
                    RiskPolicy::Avoid
                }
            );
            let (compiled, compiled_decision) =
                compiled_options(&navs, "alice", FindOptions::default(), false);
            assert_eq!(compiled_decision, decision);
            let manual = WalkGlobals::read(&preferences)
                .unwrap()
                .manual_options(false);
            for options in [native, compiled, manual] {
                assert_eq!(options.allow_teleports, enabled);
                assert_eq!(options.allow_wilderness, enabled);
                assert_eq!(options.zones.is_all(), enabled);
            }
            assert!(!native.allow_bank_fetch && !compiled.allow_bank_fetch);
            assert_eq!(manual.allow_bank_fetch, enabled);
        }
    }

    #[test]
    fn isolate_booleans_do_not_inherit_native_globals() {
        let _state_lease = crate::test_process::state();
        let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
            "isolate".into(),
            super::super::NavBot {
                walk_globals: Some(Arc::new(Mutex::new(WalkGlobals {
                    allow_teleports: true,
                    allow_wilderness: true,
                    allow_bank_fetch: true,
                    allow_danger_zones: true,
                    survivable_routing: false,
                    allow_prereq_dialogue: true,
                    allow_quest_start: true,
                }))),
                ..Default::default()
            },
        )])));
        for allow_bank_fetch in [false, true] {
            let explicit = FindOptions {
                allow_bank_fetch,
                ..Default::default()
            };
            let (compiled, _) = compiled_options(&navs, "isolate", explicit, false);
            assert_eq!(compiled.allow_teleports, explicit.allow_teleports);
            assert_eq!(compiled.allow_wilderness, explicit.allow_wilderness);
            assert_eq!(compiled.allow_bank_fetch, explicit.allow_bank_fetch);
            assert!(
                compiled.zones.is_all(),
                "S2b applies shared risk settings independently of frozen v1 H booleans"
            );
        }
    }
    #[test]
    fn walk_globals_round_trip_default_absent_old_file_and_saved_middle() {
        let _state_lease = crate::test_process::state();
        let scratch = script::IsolatedEnv::enter("walk-globals-round-trip");
        let preferences = preferences(&scratch);
        preferences.reload().unwrap();

        let defaults = WalkGlobals::default();
        assert!(!defaults.allow_teleports);
        assert!(!defaults.allow_wilderness);
        assert!(!defaults.allow_bank_fetch);
        assert!(defaults.allow_danger_zones);
        assert!(!defaults.survivable_routing);
        assert!(defaults.allow_prereq_dialogue);
        assert!(defaults.allow_quest_start);
        assert_eq!(defaults.danger_level(), DangerLevel::Always);
        assert_eq!(DangerLevel::default(), DangerLevel::Always);
        assert_eq!(
            serde_json::from_value::<WalkGlobals>(serde_json::to_value(defaults).unwrap()).unwrap(),
            defaults
        );
        assert_eq!(WalkGlobals::read(&preferences).unwrap(), defaults);

        // A file an older build wrote, imported by the first open of a root.
        let legacy = |case: &str, bytes: &[u8]| {
            let root =
                super::super::local_state::StateRoot::new(scratch.home.join(case).join(".274bot"));
            vault::create_private_dir(root.path()).unwrap();
            vault::write_private_file(&root.preferences_file(), bytes).unwrap();
            super::super::local_state::LocalStateService::open_process(root).preferences()
        };
        // A file with no danger key inherits the Always default without adding a key.
        let missing = legacy("missing-danger", br#"{"nav":{}}"#);
        missing.reload().unwrap();
        assert_eq!(WalkGlobals::read(&missing).unwrap(), defaults);
        assert!(missing.document().unwrap()["nav"]
            .get("allow_danger_zones")
            .is_none());

        // A saved Never remains Never, including in an older preferences file.
        let older = legacy("older", br#"{"nav":{"allow_danger_zones":false}}"#);
        older.reload().unwrap();
        let saved_never = WalkGlobals::read(&older).unwrap();
        assert!(!saved_never.allow_danger_zones);
        assert_eq!(saved_never.danger_level(), DangerLevel::Never);
        assert_eq!(
            older.document().unwrap()["nav"]["allow_danger_zones"],
            false
        );

        // The saved middle level stays intact and the import does not change it.
        let middle = br#"{"nav":{"allow_danger_zones":false,"survivable_routing":true}}"#;
        let middle_prefs = legacy("middle", middle);
        let middle_doc = middle_prefs.reload().unwrap();
        let saved_middle = WalkGlobals::read(&middle_prefs).unwrap();
        assert!(!saved_middle.allow_danger_zones);
        assert!(saved_middle.survivable_routing);
        assert_eq!(saved_middle.danger_level(), DangerLevel::WhenSurvivable);
        assert_eq!(
            serde_json::Value::Object((*middle_doc).clone()),
            serde_json::from_slice::<serde_json::Value>(middle).unwrap()
        );

        // Always wins when both stored booleans are true.
        let both_prefs = legacy(
            "both",
            br#"{"nav":{"allow_danger_zones":true,"survivable_routing":true}}"#,
        );
        both_prefs.reload().unwrap();
        let both = WalkGlobals::read(&both_prefs).unwrap();
        assert!(both.allow_danger_zones && both.survivable_routing);
        assert_eq!(both.danger_level(), DangerLevel::Always);

        // The older Always pair still reads as Always.
        let always_prefs = legacy(
            "always",
            br#"{"nav":{"allow_danger_zones":true,"survivable_routing":false}}"#,
        );
        always_prefs.reload().unwrap();
        assert_eq!(
            WalkGlobals::read(&always_prefs).unwrap().danger_level(),
            DangerLevel::Always
        );

        // A `nav` that is not a typed walk view fails closed.
        let malformed = legacy("malformed", br#"{"nav":{"allow_teleports":"yes"}}"#);
        malformed.reload().unwrap();
        assert!(WalkGlobals::read(&malformed).is_err());
        assert_eq!(
            WalkGlobals::fail_closed(),
            WalkGlobals {
                allow_teleports: false,
                allow_wilderness: false,
                allow_bank_fetch: false,
                allow_danger_zones: false,
                survivable_routing: false,
                allow_prereq_dialogue: false,
                allow_quest_start: false,
            }
        );
    }

    /// The expected decision, written out independently of `decide`.
    fn expected_decision(level: DangerLevel, requested: bool) -> (bool, RiskPolicy, bool) {
        let overridden = level == DangerLevel::Always;
        let survivable = level == DangerLevel::WhenSurvivable && NET_AVAILABLE;
        let policy = if overridden {
            RiskPolicy::Proceed
        } else {
            RiskPolicy::Avoid
        };
        (
            overridden || requested || survivable,
            policy,
            !overridden && (NET_AVAILABLE || requested),
        )
    }

    #[test]
    fn danger_level_round_trips_through_its_stored_booleans() {
        for (level, label, expected_bits) in [
            (DangerLevel::Never, "Never", (false, false)),
            (
                DangerLevel::WhenSurvivable,
                "When survivable",
                (false, true),
            ),
            (DangerLevel::Always, "Always", (true, false)),
        ] {
            let mut globals = WalkGlobals::fail_closed();
            globals.set_danger_level(level);
            assert_eq!(globals.danger_level(), level);
            assert_eq!(
                (globals.allow_danger_zones, globals.survivable_routing),
                expected_bits
            );
            assert_eq!(
                globals,
                serde_json::from_value(serde_json::to_value(globals).unwrap()).unwrap()
            );
            assert_eq!(level.label(), label);
            assert_eq!(level.next().next().next(), level);
            assert_ne!(level.next(), level);
        }
    }

    #[test]
    fn complete_danger_precedence_table_is_tested_independently_of_net_activation() {
        let _state_lease = crate::test_process::state();
        for level in [
            DangerLevel::Never,
            DangerLevel::WhenSurvivable,
            DangerLevel::Always,
        ] {
            let mut globals = WalkGlobals::fail_closed();
            globals.set_danger_level(level);
            for script_grant in [false, true] {
                let script = WalkPermissions {
                    allow_danger_zones: script_grant,
                    ..WalkPermissions::default()
                };
                for walk_bit in [WalkBit::Inherit, WalkBit::Allow, WalkBit::Forbid] {
                    let walk = WalkOptions {
                        allow_danger_zones: walk_bit,
                        ..WalkOptions::default()
                    };
                    for crossing in [false, true] {
                        let decision = level.decide(script, walk, crossing);
                        let requested = script_grant || walk_bit == WalkBit::Allow || crossing;
                        let (permitted, policy, enforce) = expected_decision(level, requested);
                        let context = format!(
                            "level={level:?}, script={script_grant}, walk={walk_bit:?}, crossing={crossing}"
                        );
                        assert_eq!(decision.policy, policy, "{context}");
                        assert_eq!(decision.permitted, permitted, "{context}");
                        assert_eq!(decision.enforce, enforce, "{context}");
                        assert_eq!(decision.zones().is_all(), permitted, "{context}");
                        assert_eq!(
                            globals.danger_decision(script, walk, crossing),
                            decision,
                            "{context}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn held_middle_decision_matches_never_for_every_request_combination() {
        const { assert!(!NET_AVAILABLE) };
        for script_grant in [false, true] {
            let script = WalkPermissions {
                allow_danger_zones: script_grant,
                ..WalkPermissions::default()
            };
            for walk_bit in [WalkBit::Inherit, WalkBit::Allow, WalkBit::Forbid] {
                let walk = WalkOptions {
                    allow_danger_zones: walk_bit,
                    ..WalkOptions::default()
                };
                for crossing in [false, true] {
                    let never = DangerLevel::Never.decide(script, walk, crossing);
                    let middle = DangerLevel::WhenSurvivable.decide(script, walk, crossing);
                    assert_eq!(
                        middle, never,
                        "script={script_grant}, walk={walk_bit:?}, crossing={crossing}"
                    );
                }
            }
        }
    }

    #[test]
    fn global_override_permits_every_walk_with_no_request_and_proceeds() {
        // The same decision serves a Quester walk, a native script walk and a
        // compat walk: none of them needs a request when the override is on.
        // The override proceeds: the survival bound is informational.
        let mut globals = WalkGlobals::fail_closed();
        globals.set_danger_level(DangerLevel::Always);
        for script in [
            WalkPermissions::default(),
            WalkPermissions {
                allow_danger_zones: true,
                ..Default::default()
            },
        ] {
            for bit in [WalkBit::Inherit, WalkBit::Allow, WalkBit::Forbid] {
                let walk = WalkOptions {
                    allow_danger_zones: bit,
                    ..WalkOptions::default()
                };
                for crossing in [false, true] {
                    let decision = globals.danger_decision(script, walk, crossing);
                    assert!(decision.permitted, "script={script:?}, walk={bit:?}");
                    assert_eq!(decision.policy, RiskPolicy::Proceed);
                    assert!(!decision.enforce, "the override is informational");
                }
                let (options, decision) = resolve_native_admission(globals, script, walk, false);
                assert!(options.zones.is_all());
                assert_eq!(decision.policy, RiskPolicy::Proceed);
                assert!(!decision.enforce);
                assert!(walk_arms_danger_food_guard(decision, true, false));
            }
        }
    }

    #[test]
    fn route_food_credit_and_guard_share_the_enforced_decision() {
        let proceed = DangerDecision {
            permitted: true,
            policy: RiskPolicy::Proceed,
            enforce: false,
        };
        assert!(walk_arms_danger_food_guard(proceed, true, false));
        assert!(!walk_arms_danger_food_guard(proceed, false, false));
        assert!(!walk_arms_danger_food_guard(proceed, true, true));

        // A future NET_AVAILABLE-only route is enforced before it is granted.
        let future_enforced = DangerDecision {
            permitted: false,
            policy: RiskPolicy::Avoid,
            enforce: true,
        };
        assert!(walk_arms_danger_food_guard(future_enforced, true, false));

        let unrequested = DangerDecision {
            permitted: false,
            policy: RiskPolicy::Avoid,
            enforce: false,
        };
        assert!(!walk_arms_danger_food_guard(unrequested, true, false));
    }

    #[test]
    fn a_script_request_permits_the_walk_and_enforces_the_bound_when_the_override_is_off() {
        let mut globals = WalkGlobals::fail_closed();
        globals.set_danger_level(DangerLevel::Never);
        // A named crossing (Quester stage or step `cross`, compat `crossZones`).
        let crossing =
            globals.danger_decision(WalkPermissions::default(), WalkOptions::default(), true);
        assert!(crossing.permitted);
        // The request does not proceed: admission enforces the 1% bound.
        assert_eq!(crossing.policy, RiskPolicy::Avoid);
        assert!(crossing.enforce);
        let (options, native) = resolve_native_admission(
            globals,
            WalkPermissions::default(),
            WalkOptions::default(),
            true,
        );
        assert!(options.zones.is_all());
        assert_eq!(native, crossing);
        assert!(walk_arms_danger_food_guard(native, true, false));
        // A native script's card setting and its walk option.
        let card = WalkPermissions {
            allow_danger_zones: true,
            ..Default::default()
        };
        let by_card = globals.danger_decision(card, WalkOptions::default(), false);
        let option = WalkOptions {
            allow_danger_zones: WalkBit::Allow,
            ..Default::default()
        };
        let by_option = globals.danger_decision(WalkPermissions::default(), option, false);
        for decision in [by_card, by_option] {
            assert!(decision.permitted);
            assert_eq!(decision.policy, RiskPolicy::Avoid);
            assert!(decision.enforce);
        }
    }

    #[test]
    fn no_override_and_no_request_refuses_danger_zones() {
        let mut globals = WalkGlobals::fail_closed();
        globals.set_danger_level(DangerLevel::Never);
        for bit in [WalkBit::Inherit, WalkBit::Forbid] {
            let walk = WalkOptions {
                allow_danger_zones: bit,
                ..WalkOptions::default()
            };
            let decision = globals.danger_decision(WalkPermissions::default(), walk, false);
            assert!(!decision.permitted, "walk={bit:?}");
            assert_eq!(decision.policy, RiskPolicy::Avoid);
            let (options, decision) =
                resolve_native_admission(globals, WalkPermissions::default(), walk, false);
            assert!(options.zones == ZoneExempt::NONE);
            assert!(!walk_arms_danger_food_guard(decision, true, false));
        }
    }

    /// Compat v1 (rs2b0t scripts) counts as the global override: it is
    /// permitted and proceeds with the override off, with no request, and it
    /// gets no food guard. Its frozen behavior does not change.
    #[test]
    fn compat_v1_counts_as_the_global_override() {
        for level in [
            DangerLevel::Never,
            DangerLevel::WhenSurvivable,
            DangerLevel::Always,
        ] {
            let mut globals = WalkGlobals::fail_closed();
            globals.set_danger_level(level);
            let seen = globals.for_script_family(true);
            assert_eq!(seen.danger_level(), DangerLevel::Always);
            let decision =
                seen.danger_decision(WalkPermissions::default(), WalkOptions::default(), false);
            assert!(decision.permitted, "level={level:?}");
            assert_eq!(decision.policy, RiskPolicy::Proceed);
            assert!(!decision.enforce);
            // A script that is not compat v1 sees the stored level.
            assert_eq!(globals.for_script_family(false), globals);
        }
        // No food guard for a compat v1 walk, even with every zone granted.
        assert!(!walk_arms_danger_food_guard(
            DangerDecision {
                permitted: true,
                policy: RiskPolicy::Proceed,
                enforce: false,
            },
            true,
            true
        ));
    }

    /// The compat (compiled, bool-wire) path reads the same decision: the
    /// global override permits its walks, a compat v1 slot counts as the
    /// override, and any other compat slot is refused without it. Its own
    /// request (the wire's danger bit, or `crossZones`) is permitted and
    /// enforced, exactly as [`DangerLevel::decide`] says.
    #[test]
    fn compat_walks_consume_the_one_danger_decision() {
        for level in [
            DangerLevel::Never,
            DangerLevel::WhenSurvivable,
            DangerLevel::Always,
        ] {
            for compat_v1 in [false, true] {
                let mut globals = WalkGlobals::fail_closed();
                globals.set_danger_level(level);
                for card in [None, Some(WalkPermissions::default())] {
                    let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
                        "alice".into(),
                        super::super::NavBot {
                            native_permissions: card,
                            compat_v1,
                            walk_globals: Some(Arc::new(Mutex::new(globals))),
                            ..Default::default()
                        },
                    )])));
                    let effective = if compat_v1 {
                        DangerLevel::Always
                    } else {
                        level
                    };
                    for wire in [false, true] {
                        for crossing in [false, true] {
                            let opts = FindOptions {
                                zones: if wire {
                                    ZoneExempt::all()
                                } else {
                                    ZoneExempt::NONE
                                },
                                ..FindOptions::default()
                            };
                            let (resolved, decision) =
                                compiled_options(&navs, "alice", opts, crossing);
                            let walk = WalkOptions {
                                allow_danger_zones: if wire {
                                    WalkBit::Allow
                                } else {
                                    WalkBit::Inherit
                                },
                                ..WalkOptions::default()
                            };
                            let context = format!(
                                "level={level:?}, compat_v1={compat_v1}, card={card:?}, wire={wire}, crossing={crossing}"
                            );
                            assert_eq!(
                                decision,
                                effective.decide(WalkPermissions::default(), walk, crossing),
                                "{context}"
                            );
                            assert_eq!(resolved.zones, decision.zones(), "{context}");
                            let (permitted, policy, enforce) =
                                expected_decision(effective, wire || crossing);
                            assert_eq!(
                                (decision.permitted, decision.policy, decision.enforce),
                                (permitted, policy, enforce),
                                "{context}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Manual WalkTo: the global level or the operator's one-walk control is
    /// the override (the operator's own choice); otherwise no permission.
    #[test]
    fn manual_walks_consume_the_one_danger_decision() {
        for level in [
            DangerLevel::Never,
            DangerLevel::WhenSurvivable,
            DangerLevel::Always,
        ] {
            let mut globals = WalkGlobals::fail_closed();
            globals.set_danger_level(level);
            for this_walk in [false, true] {
                let decision = globals.manual_decision(this_walk);
                let effective = if this_walk {
                    DangerLevel::Always
                } else {
                    level
                };
                assert_eq!(
                    decision,
                    effective.decide(WalkPermissions::default(), WalkOptions::default(), false),
                    "level={level:?}, this_walk={this_walk}"
                );
                assert_eq!(globals.manual_options(this_walk).zones, decision.zones());
            }
        }
    }
}

#[cfg(test)]
mod held_gate_tests {
    use super::*;

    #[test]
    fn requests_enforce_and_no_request_does_not_while_the_net_is_held() {
        const { assert!(!NET_AVAILABLE) };
        let allow = WalkOptions {
            allow_danger_zones: WalkBit::Allow,
            ..Default::default()
        };
        let forbid = WalkOptions {
            allow_danger_zones: WalkBit::Forbid,
            ..Default::default()
        };
        let card = WalkPermissions {
            allow_danger_zones: true,
            ..Default::default()
        };
        let none = WalkPermissions::default();
        let enforce = |globals: WalkGlobals, script, walk, crossing| {
            globals.danger_decision(script, walk, crossing).enforce
        };
        let mut globals = WalkGlobals::default();
        globals.set_danger_level(DangerLevel::Never);
        assert!(!enforce(globals, none, WalkOptions::default(), false));
        // A request (a walk option, a card setting or a named crossing)
        // enforces the bound while the net is held.
        assert!(enforce(globals, none, allow, false));
        assert!(enforce(globals, card, WalkOptions::default(), false));
        assert!(enforce(globals, none, WalkOptions::default(), true));
        // A Forbid has no danger effect.
        assert!(!enforce(globals, none, forbid, false));
        // The global override is informational: it never enforces.
        let mut globals = WalkGlobals::default();
        globals.set_danger_level(DangerLevel::Always);
        assert!(!enforce(globals, none, WalkOptions::default(), false));
        assert!(!enforce(globals, card, allow, false));
        assert!(!enforce(globals, none, WalkOptions::default(), true));
    }
}
