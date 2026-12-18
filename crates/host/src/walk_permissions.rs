//! Permission composition and durable danger levels at host admissions.
use std::collections::HashMap;
use std::sync::Arc;

use nav_planner::router::FindOptions;
use nav_planner::zones::{ZoneExempt, ZoneKey};
use script::native::{BitGrants, PrereqAllow, RiskPolicy, WalkBit, WalkOptions, WalkPermissions};

mod geometry;

pub(crate) use geometry::{
    packed_arrival_flags, route_loc_access_geometry, selection_access_tiles, LocAccessGeometry,
    LocAccessWindow, RouteRadiusGeometry,
};

mod selection;

pub(crate) use selection::SelectionDangerQuery;

/// Stored global danger-routing level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DangerLevel {
    Never,
    #[default]
    Always,
}

impl DangerLevel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Always => "Always",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Never => Self::Always,
            Self::Always => Self::Never,
        }
    }

    /// The single production danger decision for one walk.
    ///
    /// `Always` grants every zone without admission enforcement. `Never`
    /// leaves zones filtered unless the script or request asks to cross. A
    /// blanket request (the script's card setting or a walk option `Allow`)
    /// grants every zone and enforces the 1% death bound. A named crossing
    /// (`cross`: a Quester stage or step `cross`, or a compat `crossZones`) is
    /// the author's own call for those zones only: alone it grants just them,
    /// without the pre-flight bound; under a blanket request a route that
    /// enters no other zone skips the bound (`admission::permits_view`).
    /// Either way the walk crosses under the walk guard's live eating and prayer.
    ///
    /// A walk option `Forbid` does not narrow a grant from another source.
    pub fn decide(
        self,
        script: WalkPermissions,
        walk: WalkOptions,
        cross: ZoneExempt,
    ) -> DangerDecision {
        let blanket = script.allow_danger_zones || walk.allow_danger_zones == WalkBit::Allow;
        let overridden = self == Self::Always;
        DangerDecision {
            permitted: overridden || blanket,
            cross,
            policy: if overridden {
                RiskPolicy::Proceed
            } else {
                RiskPolicy::Avoid
            },
            enforce: !overridden && blanket,
        }
    }
}

/// The outcome of [`WalkGlobals::danger_decision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DangerDecision {
    /// The router may cross any danger zone on this walk.
    pub permitted: bool,
    /// The zones the request names to cross.
    pub cross: ZoneExempt,
    /// How admission judges the walk.
    pub policy: RiskPolicy,
    /// Whether the admission verdict has authority.
    pub enforce: bool,
}

impl DangerDecision {
    /// The zone grant the router uses: every zone when permitted, else the
    /// named crossings (none when the request names none).
    pub const fn zones(self) -> ZoneExempt {
        if self.permitted {
            ZoneExempt::all()
        } else {
            self.cross
        }
    }

    /// The decision a route refresh runs under: the retained admission's own
    /// decision, never one rebuilt from its zone grant. A walk with no
    /// retained admission is refreshed without danger permission (fail closed).
    pub(crate) fn for_refresh(admission: Option<&crate::admission::Admission>) -> Self {
        admission.map_or_else(
            || DangerLevel::Never.decide(Default::default(), Default::default(), ZoneExempt::NONE),
            |admission| admission.decision,
        )
    }

    /// Whether every zone the route enters is one the request named to cross:
    /// the author's own call, so a blanket walk's bound does not hold it back.
    /// Any other zone it enters keeps the bound in force.
    pub(crate) fn enters_only_named(
        self,
        plan: &script::combat::risk::RoutePlan,
        world: &nav_planner::world::NavWorld,
        zones: nav_planner::contract::ZoneTableView<'_>,
    ) -> bool {
        let Some(table) = world.graph.zones.as_ref() else {
            return false;
        };
        self.cross != ZoneExempt::NONE
            && plan
                .intervals
                .iter()
                .filter(|row| !row.escaping())
                .all(|row| matches!(row.key(zones), Ok(key) if names_key(self.cross, key, table)))
    }
}

/// Whether `cross` names every zone of `key`: the zone itself, or each member
/// of the group.
fn names_key(cross: ZoneExempt, key: ZoneKey, table: &nav_planner::zones::ZoneTable) -> bool {
    let group = match key {
        ZoneKey::Zone(index) => return cross.contains_zone(index, table),
        ZoneKey::Group(group) => table.groups().get(usize::from(group)),
    };
    let Some(group) = group else {
        return false;
    };
    !group.members.is_empty()
        && group
            .members
            .iter()
            .all(|&member| cross.contains_zone(member, table))
}

/// Durable global grants published by either frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WalkGlobals {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
    pub allow_danger_zones: bool,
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

    /// Project the stored danger boolean to the two-level setting.
    pub const fn danger_level(self) -> DangerLevel {
        if self.allow_danger_zones {
            DangerLevel::Always
        } else {
            DangerLevel::Never
        }
    }

    /// Set the canonical boolean representation of a danger-routing level.
    pub fn set_danger_level(&mut self, level: DangerLevel) {
        self.allow_danger_zones = level == DangerLevel::Always;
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
        cross: ZoneExempt,
    ) -> DangerDecision {
        self.danger_level().decide(script, walk, cross)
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
        level.decide(
            WalkPermissions::default(),
            WalkOptions::default(),
            ZoneExempt::NONE,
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
            dialogue: walk.allow_prereq_dialogue.resolve(BitGrants {
                global: self.allow_prereq_dialogue,
                script: script.allow_prereq_dialogue,
            }),
            quest_start: walk.allow_quest_start.resolve(BitGrants {
                global: self.allow_quest_start,
                script: script.allow_quest_start,
            }),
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
            allow_teleports: walk.allow_teleports.resolve(BitGrants {
                global: self.allow_teleports,
                script: script.allow_teleports,
            }),
            allow_wilderness: walk.allow_wilderness.resolve(BitGrants {
                global: self.allow_wilderness,
                script: script.allow_wilderness,
            }),
            allow_bank_fetch: walk.allow_bank_fetch.resolve(BitGrants {
                global: self.allow_bank_fetch,
                script: script.allow_bank_fetch,
            }),
            zones: decision.zones(),
            ..FindOptions::default()
        }
    }
}

/// The food a walk may spend: its food grant, and whether its slot runs compat v1.
#[derive(Clone, Copy)]
pub(crate) struct FoodGate {
    pub(crate) allow_food: bool,
    pub(crate) compat_v1: bool,
}

/// Whether danger upkeep may spend food. Observing does not depend on this
/// permission and never broadens it.
pub(crate) fn walk_may_eat(decision: DangerDecision, gate: FoodGate) -> bool {
    gate.allow_food && !gate.compat_v1 && decision.zones() != ZoneExempt::NONE
}

/// The catalog zones a request's `cross` names, as one grant. Empty, or a name
/// the pack cannot resolve (`check_crossings` refuses that walk), grants none.
pub(crate) fn named_crossings(
    world: Option<&nav_planner::world::NavWorld>,
    cross: &[impl AsRef<str>],
) -> ZoneExempt {
    let Some(table) = world.and_then(|world| world.graph.zones.as_ref()) else {
        return ZoneExempt::NONE;
    };
    cross
        .iter()
        .try_fold(ZoneExempt::NONE, |grant, name| {
            let named = ZoneExempt::named(&[table.resolve(name.as_ref())?]).ok()?;
            grant.union(named).ok()
        })
        .unwrap_or(ZoneExempt::NONE)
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
/// slot lock. `cross` is the zones the request names to cross (a Quester
/// stage or step `cross`, or a compat walk's `crossZones`; [`named_crossings`]).
pub(crate) fn native_admission(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    walk: WalkOptions,
    session_permissions: Option<script::native::WalkPermissions>,
    cross: ZoneExempt,
) -> (FindOptions, DangerDecision) {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    let script = effective_permissions(session_permissions, bot);
    resolve_native_admission(globals, script, walk, cross)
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
    let script = effective_permissions(session_permissions, bot);
    globals.prereq_allow(script, walk)
}

/// The walk permissions one callback sees: its own value, else the bot's
/// mirror, else the default.
fn effective_permissions(
    session: Option<WalkPermissions>,
    bot: Option<&super::NavBot>,
) -> WalkPermissions {
    session.or_else(|| bot_permissions(bot)).unwrap_or_default()
}

fn bot_permissions(bot: Option<&super::NavBot>) -> Option<WalkPermissions> {
    bot.and_then(|bot| bot.native_permissions)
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
    cross: ZoneExempt,
) -> (FindOptions, DangerDecision) {
    let decision = globals.danger_level().decide(script, walk, cross);
    (
        globals.native_options_with_decision(script, walk, decision),
        decision,
    )
}

/// Compiled and compatibility callers on the existing bool wire (Sherlock's
/// clue machine, watchdog walks, compat Walk/WalkNear and route inspection).
/// Their danger request is a non-empty `opts.zones` (the wire's `true`) or a
/// named crossing (`cross`: a compat `crossZones`); the decision is the same
/// [`DangerLevel::decide`] as a native walk's, and the returned zones are that
/// decision's.
pub(crate) fn compiled_options(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    opts: FindOptions,
    cross: ZoneExempt,
) -> (FindOptions, DangerDecision) {
    let all = navs.lock().expect("navs mutex poisoned");
    let bot = all.get(name);
    let globals = globals_for(bot);
    let script = match bot {
        Some(bot) if !bot.compat_v1 => bot.native_permissions,
        _ => None,
    };
    resolve_compiled_options(globals, script, opts, cross)
}

fn resolve_compiled_options(
    globals: WalkGlobals,
    script: Option<WalkPermissions>,
    opts: FindOptions,
    cross: ZoneExempt,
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
        allow_bank_fetch: bit(opts.allow_bank_fetch),
        allow_danger_zones: bit(opts.zones != ZoneExempt::NONE),
        allow_prereq_dialogue: WalkBit::Inherit,
        allow_quest_start: WalkBit::Inherit,
        bypass_quest: None,
    };
    let decision = globals
        .danger_level()
        .decide(script.unwrap_or_default(), walk, cross);
    let Some(script) = script else {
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
            allow_bank_fetch: resolved.allow_bank_fetch,
            ..opts
        },
        decision,
    )
}

#[cfg(test)]
#[path = "walk_permissions_tests.rs"]
mod tests;
