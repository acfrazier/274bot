//! Scene location lookup for bank booths and objects.

use super::access::lower_eq;
use super::*;
use crate::interact::InteractReq;
use crate::reach_rules::Target;

#[derive(Clone, Debug)]
pub(super) struct AccessLoc {
    pub(super) id: i32,
    pub(super) tile: WorldTile,
    pub(super) actions: Vec<String>,
}

impl AccessLoc {
    pub(super) fn from_row(row: &LocView) -> Self {
        Self {
            id: row.id,
            tile: row.tile,
            actions: row
                .actions
                .iter()
                .filter_map(|action| action.as_deref())
                .filter(|action| !action.is_empty() && *action != "hidden")
                .map(str::to_owned)
                .collect(),
        }
    }

    pub(super) fn interact(&self, action: &str) -> InteractReq {
        InteractReq::Loc {
            x: self.tile.x,
            z: self.tile.z,
            level: self.tile.level,
            action: action.to_owned(),
            id: Some(self.id),
        }
    }
}

pub(super) fn loc_name_matches(got: &str, wanted: &str) -> bool {
    lower_eq(got.trim(), wanted.trim())
}

/// A location row whose name matches `name` ignoring case and surrounding space.
pub(super) fn named(row: &LocView, name: &str) -> bool {
    row.name
        .as_deref()
        .is_some_and(|got| loc_name_matches(got, name))
}

/// A row whose name equals `name` ignoring ASCII case.
pub(super) fn named_ci(row: &LocView, name: &str) -> bool {
    row.name
        .as_deref()
        .is_some_and(|got| got.eq_ignore_ascii_case(name))
}

/// An action that a player can click: non-empty and not `hidden`.
pub(super) fn usable_action(action: &Option<String>) -> bool {
    action
        .as_deref()
        .is_some_and(|action| !action.is_empty() && action != "hidden")
}

/// An action that equals `wanted` ignoring case, and is clickable.
pub(super) fn action_is(action: &Option<String>, wanted: &str) -> bool {
    action
        .as_deref()
        .is_some_and(|action| !action.is_empty() && action != "hidden" && lower_eq(action, wanted))
}

/// An action that equals `wanted` ignoring ASCII case.
pub(super) fn action_ci(action: &Option<String>, wanted: &str) -> bool {
    action
        .as_deref()
        .is_some_and(|action| action.eq_ignore_ascii_case(wanted))
}

pub(super) fn offers_usable(row: &LocView) -> bool {
    row.actions.iter().any(usable_action)
}

pub(super) fn offers_action(row: &LocView, wanted: &str) -> bool {
    row.actions.iter().any(|action| action_is(action, wanted))
}

pub(super) fn offers_ci(row: &LocView, wanted: &str) -> bool {
    row.actions.iter().any(|action| action_ci(action, wanted))
}

pub(super) fn loc_with_action(cx: &ActionContext<'_>, name: &str, op: &str) -> Option<AccessLoc> {
    let rows = cx.snapshot().locs()?.value;
    let wanted = op.to_lowercase();
    rows.iter()
        .filter(|row| named(row, name) && offers_action(row, &wanted))
        .min_by_key(|row| row.distance)
        .map(AccessLoc::from_row)
}

pub(super) fn usable_loc(cx: &ActionContext<'_>, name: &str, adjacent: bool) -> Option<AccessLoc> {
    let snapshot = cx.snapshot();
    snapshot
        .locs()?
        .value
        .iter()
        .filter(|row| {
            named(row, name)
                && offers_usable(row)
                && (!adjacent || Target::loc(row).operable(snapshot))
        })
        .min_by_key(|row| row.distance)
        .map(AccessLoc::from_row)
}

/// The posted row of a located booth or object, when it is still there.
pub(super) fn live_loc<'a>(cx: &'a ActionContext<'_>, loc: &AccessLoc) -> Option<&'a LocView> {
    cx.snapshot()
        .locs()?
        .value
        .iter()
        .find(|row| row.id == loc.id && row.tile == loc.tile)
}

fn is_use_or_bank(action: &str) -> bool {
    action
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("use"))
        || action
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bank"))
}

fn first_use_or_bank(actions: &[String]) -> Option<&String> {
    actions.iter().find(|action| is_use_or_bank(action))
}

pub(super) fn pick_action(actions: &[String], wanted: &str) -> Option<String> {
    actions
        .iter()
        .find(|action| action.eq_ignore_ascii_case(wanted))
        .or_else(|| first_use_or_bank(actions))
        .or_else(|| actions.first())
        .cloned()
}
