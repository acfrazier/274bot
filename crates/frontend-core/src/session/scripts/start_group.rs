//! A group Start over a run's admitted members: the Quester guard a
//! confirmed plan stands behind and the member outcomes it files.

use super::bulk::broadcast_script_result;
use super::rows::{start_group_member, RowScope};
use super::*;

/// What a group Start's target admits: the members it may start, or why
/// none of them may.
enum Admitted {
    /// These members are admitted.
    Members(Vec<String>),
    /// The fleet shows no marks, so a marked Start cannot name anyone.
    Unmarked,
    /// The target admits no member at all.
    Unreachable,
}

/// Start the group over `names` and file one outcome per member.
pub(super) fn dispatch_start_group<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    request: RequestId,
    scope: RowScope<'_>,
) -> Vec<(String, Applied)> {
    if scope.planned_card.is_none()
        && quester_bulk_start_blocked(core, scripts, scope.targets, scope.names)
    {
        return broadcast_script_result(
            scope.names,
            Applied::Rejected(
                Rejection::NotApplicable,
                Some(
                    "Quester bulk Start requires a confirmed fleet plan showing each bot's danger zones"
                        .into(),
                ),
            ),
        );
    }
    let root = scripts.take_staged_start_catalog_root();
    let names = scope.names;
    match group_admission(core, scripts, scope, root.as_deref()) {
        Admitted::Members(accepted) => names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    start_group_member(core, scripts, request, name, accepted.contains(name)),
                )
            })
            .collect(),
        Admitted::Unmarked => refuse_group(names, Rejection::NoModel),
        Admitted::Unreachable => refuse_group(names, Rejection::NotApplicable),
    }
}

/// Whether a group Start without a confirmed plan is refused because some
/// bot's Quester danger zones are not known.
fn quester_bulk_start_blocked<Io>(
    core: &OperatorSession<Io>,
    scripts: &Scripts,
    targets: Targets<'_>,
    names: &[String],
) -> bool {
    let card = match targets {
        Targets::Everyone => None,
        Targets::Marked => scripts.browse_selection(),
        _ => None,
    };
    let (registry, _) = script::quester::registry::snapshot_with_revision();
    names
        .iter()
        .any(|name| quester_zones_unknown(core, scripts, name, card, &registry))
}

/// Whether one bot's Quester danger zones are unknown without a plan.
fn quester_zones_unknown<Io>(
    core: &OperatorSession<Io>,
    scripts: &Scripts,
    name: &str,
    card: Option<&ScriptChoice>,
    registry: &script::quester::registry::PathRegistry,
) -> bool {
    scripts
        .quester_start_zones_for_card(core, name, card, registry)
        .map_or(true, |zones| zones.is_some())
}

/// The members the group Start's target admits, or why none are.
fn group_admission<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Scripts,
    scope: RowScope<'_>,
    catalog_root: Option<&std::path::Path>,
) -> Admitted {
    match scope.targets {
        Targets::Everyone => Admitted::Members(scripts.start_all(core, catalog_root)),
        Targets::Marked => {
            let Some(marks) = scope.marks else {
                return Admitted::Unmarked;
            };
            let selection = match scope.planned_card {
                Some(card) => card,
                None => scripts.browse_selection().map(ScriptChoice::duplicate),
            };
            Admitted::Members(crate::selection::start_marked(
                marks,
                core,
                scripts,
                selection.as_ref(),
                catalog_root,
            ))
        }
        Targets::Application
        | Targets::Profile(_)
        | Targets::Profiles(_)
        | Targets::Selected
        | Targets::Plan => Admitted::Unreachable,
    }
}

/// File every member of a group Start as refused for the same reason.
fn refuse_group(names: &[String], reason: Rejection) -> Vec<(String, Applied)> {
    names
        .iter()
        .map(|name| (name.clone(), Applied::Rejected(reason, None)))
        .collect()
}
