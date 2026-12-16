//! Terminal results, reasons and hop views of a finished inspection.

use crate::script_runtime::route_inspect::{InspectHopView, InspectStored};
use api::obj_names::ObjNames;
use api::snapshot::WorldTile;
use client_adapter::config::Cache;
use nav_planner::transport::TransportKind;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) enum InspectReason {
    Static(&'static str),
    Owned(Arc<nav_planner::producer::OwnerResult<InspectStored>>),
}

impl InspectReason {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Static(reason) => reason,
            Self::Owned(result) => result.value().reason.as_str(),
        }
    }
}

impl std::ops::Deref for InspectReason {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl std::fmt::Display for InspectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq for InspectReason {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<&str> for InspectReason {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InspectHops {
    pub(in crate::script_runtime::route_inspect) owner:
        Option<Arc<nav_planner::producer::OwnerResult<InspectStored>>>,
}

impl InspectHops {
    pub(in crate::script_runtime::route_inspect) fn owner(
        result: Arc<nav_planner::producer::OwnerResult<InspectStored>>,
    ) -> Self {
        Self {
            owner: Some(result),
        }
    }

    pub(crate) fn iter(&self) -> InspectHopIter<'_> {
        let owner = self.owner.as_deref().map(|result| result.value());
        let route = owner.and_then(|owner| owner.route.as_ref()).map(|route| {
            nav_planner::producer::route_plan_cursor(route)
                .expect("published inspection plan retains its navigation lease")
        });
        InspectHopIter { route, owner }
    }
}

impl PartialEq for InspectHops {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

pub(crate) struct InspectHopIter<'a> {
    pub(in crate::script_runtime::route_inspect) route:
        Option<nav_planner::producer::RoutePlanCursor<'a>>,
    pub(in crate::script_runtime::route_inspect) owner: Option<&'a InspectStored>,
}

impl<'a> Iterator for InspectHopIter<'a> {
    type Item = InspectHopView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if let (Some(route), Some(owner)) = (self.route.as_mut(), self.owner) {
            while let Some(leg) = route.next_leg() {
                use nav_planner::producer::RoutePlanLeg;
                let (kind, loc_id, option, from, to, ticks) = match leg {
                    RoutePlanLeg::Walk(_) => continue,
                    RoutePlanLeg::Operate(step) => {
                        let action = step.action();
                        (
                            None,
                            action.loc_id,
                            i32::from(action.option),
                            action.at,
                            action.at,
                            action.ticks,
                        )
                    }
                    RoutePlanLeg::Transport(step) => (
                        Some(step.kind()),
                        step.loc_id(),
                        step.option(),
                        step.anchor(),
                        step.actual_to(),
                        step.ticks(),
                    ),
                };
                let (loc_name, action) = match kind {
                    Some(kind) => hop_texts(
                        kind,
                        loc_id,
                        option,
                        owner.cache.as_deref(),
                        owner.obj_names.as_deref(),
                    ),
                    None => loc_texts(loc_id, option, owner.cache.as_deref()),
                };
                return Some(InspectHopView {
                    kind: kind.map_or("operate", kind_name),
                    loc_id,
                    loc_name,
                    action,
                    option,
                    from_x: from.x,
                    from_z: from.z,
                    from_level: from.level,
                    to_x: to.x,
                    to_z: to.z,
                    to_level: to.level,
                    ticks,
                });
            }
            self.route = None;
            self.owner = None;
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InspectTerminal {
    pub seq: u64,
    pub generation: u64,
    pub request_id: u64,
    pub ok: bool,
    pub reason: InspectReason,
    pub bank_planned: bool,
    pub ticks: f64,
    pub hops: InspectHops,
    pub terminal: Option<WorldTile>,
}

impl InspectTerminal {
    pub(in crate::script_runtime::route_inspect) fn refusal(
        request_id: u64,
        generation: u64,
        reason: &'static str,
    ) -> Self {
        Self {
            seq: 0,
            generation,
            request_id,
            ok: false,
            reason: InspectReason::Static(reason),
            bank_planned: false,
            ticks: 0.0,
            hops: InspectHops::default(),
            terminal: None,
        }
    }

    pub(in crate::script_runtime::route_inspect) fn owned(
        request_id: u64,
        generation: u64,
        result: Arc<nav_planner::producer::OwnerResult<InspectStored>>,
    ) -> Self {
        let value = result.value();
        Self {
            seq: 0,
            generation,
            request_id,
            ok: value.ok,
            reason: InspectReason::Owned(Arc::clone(&result)),
            bank_planned: value.bank_planned,
            ticks: value.ticks,
            terminal: value.route.as_ref().map(|route| route.destination()),
            hops: InspectHops::owner(result),
        }
    }
}

pub(in crate::script_runtime::route_inspect) fn hop_texts<'a>(
    kind: TransportKind,
    loc_id: i32,
    option: i32,
    cache: Option<&'a Cache>,
    obj_names: Option<&'a ObjNames>,
) -> (&'a str, &'a str) {
    match kind {
        TransportKind::Boat | TransportKind::Npc | TransportKind::Glider => cache
            .and_then(|cache| cache.npcs.get(loc_id as usize))
            .map(|npc| (npc.name.as_str(), op_at_ref(&npc.op, option)))
            .unwrap_or(("", "")),
        TransportKind::Door
        | TransportKind::Ladder
        | TransportKind::Stairs
        | TransportKind::AgilityShortcut
        | TransportKind::SpiritTree
        | TransportKind::EssenceExit => loc_texts(loc_id, option, cache),
        TransportKind::Teleport if loc_id > 0 => (
            obj_names.and_then(|names| names.name(loc_id)).unwrap_or(""),
            cache
                .and_then(|cache| cache.objs.get(loc_id as usize))
                .map(|object| op_at_ref(&object.op, option))
                .unwrap_or(""),
        ),
        TransportKind::Teleport => ("", ""),
    }
}

pub(in crate::script_runtime::route_inspect) fn loc_texts(
    loc_id: i32,
    option: i32,
    cache: Option<&Cache>,
) -> (&str, &str) {
    cache
        .and_then(|cache| cache.locs.get(loc_id as usize))
        .map(|loc| (loc.name.as_str(), op_at_ref(&loc.op, option)))
        .unwrap_or(("", ""))
}

pub(in crate::script_runtime::route_inspect) fn op_at_ref(
    ops: &[Option<String>],
    option: i32,
) -> &str {
    if option <= 0 {
        return "";
    }
    ops.get((option as usize).saturating_sub(1))
        .and_then(Option::as_deref)
        .unwrap_or("")
}

pub(in crate::script_runtime::route_inspect) fn kind_name(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Door => "door",
        TransportKind::Ladder => "ladder",
        TransportKind::Stairs => "stairs",
        TransportKind::Boat => "boat",
        TransportKind::Teleport => "teleport",
        TransportKind::AgilityShortcut => "agilityshortcut",
        TransportKind::Glider => "glider",
        TransportKind::SpiritTree => "spirittree",
        TransportKind::Npc => "npc",
        TransportKind::EssenceExit => "essenceexit",
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(in crate::script_runtime) fn terminal_to_input<'a>(
    term: &'a InspectTerminal,
    hops: &'a [script::native::snapshot_source::InspectHopInput<'a>],
) -> script::native::snapshot_source::RouteInspectTerminalInput<'a> {
    script::native::snapshot_source::RouteInspectTerminalInput {
        seq: term.seq,
        generation: term.generation,
        request_id: term.request_id,
        ok: term.ok,
        reason: Some(term.reason.as_str()),
        bank_planned: term.bank_planned,
        ticks: term.ticks,
        terminal: term
            .terminal
            .map(|tile| script::native::snapshot_source::TileInput {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            }),
        hops,
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(in crate::script_runtime) fn hop_inputs(
    hops: &InspectHops,
) -> Vec<script::native::snapshot_source::InspectHopInput<'_>> {
    hops.iter()
        .map(|hop| script::native::snapshot_source::InspectHopInput {
            kind: hop.kind,
            loc_id: hop.loc_id,
            loc_name: hop.loc_name,
            action: hop.action,
            option: hop.option,
            from_x: hop.from_x,
            from_z: hop.from_z,
            from_level: hop.from_level,
            to_x: hop.to_x,
            to_z: hop.to_z,
            to_level: hop.to_level,
            ticks: hop.ticks,
        })
        .collect()
}
