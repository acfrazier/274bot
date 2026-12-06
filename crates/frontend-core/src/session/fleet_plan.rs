//! Fleet plans on the command seam: `PlanFleetAction` freezes a fleet
//! action ([`crate::fleet_plan`]), `CancelFleetPlan` drops it, a command
//! with [`super::commands::Targets::Plan`] runs it, and the one result
//! view follows that command's record until it settles.

use super::commands::Applied;
use crate::bulk::{BulkOutcome, BulkRow};
use crate::command::Rejection;
use crate::fleet_plan::{FleetAction, FleetPlan, FleetResult};
use crate::scripts::{ScriptChoice, Scripts};
use crate::selection::{MarkedSelection, ProfileIdentity};
use crate::surface::SlotSurface;
use crate::OperatorSession;

mod classify;
mod planning;
mod prompt;
mod result;

impl<Io> OperatorSession<Io> {
    /// The fleet plan waiting for Confirm or Cancel.
    pub fn fleet_plan(&self) -> Option<&FleetPlan> {
        self.commands.fleet_plan.as_ref()
    }

    /// The latest fleet action's result.
    pub fn fleet_result(&self) -> Option<&FleetResult> {
        self.commands.fleet_result.as_ref()
    }

    /// Stage the card the next [`crate::OperatorCommand::PlanFleetAction`]
    /// uses instead of the fleet card: an entry such as the Scripts
    /// window's copy shortcut, which copies the focused bot's own card.
    pub fn stage_plan_card(&mut self, card: ScriptChoice) {
        self.commands.plan_card = Some(card);
    }

    /// Stage the one profile the next
    /// [`crate::OperatorCommand::PlanFleetAction`] acts on instead of the
    /// marks or the shown rows: a world bubble's bot, the TUI's cursor row.
    pub fn stage_plan_target(&mut self, name: &str) {
        self.commands.plan_target = Some(self.profile_identity_or_synthetic(name));
    }

    /// A copy of the running plan's frozen mark set, if a planned command
    /// is being dispatched.
    pub(in crate::session) fn planned_marks(&self) -> Option<MarkedSelection> {
        self.commands.planned.as_ref().map(|plan| {
            let mut marks = MarkedSelection::default();
            marks.mark_all(plan.marks.iter());
            marks
        })
    }

    /// The running plan's card (`Some(None)`: each bot's own assignment),
    /// if a planned command is being dispatched.
    pub(in crate::session) fn planned_card(&self) -> Option<Option<ScriptChoice>> {
        self.commands
            .planned
            .as_ref()
            .map(|plan| plan.card.as_ref().map(ScriptChoice::duplicate))
    }

    /// Whether `name` has a profile save or rename still being written
    /// (a form save of it, or its first durable row).
    pub(crate) fn profile_write_pending(&self, name: &str) -> bool {
        self.profile_saving(name)
            || self
                .saves_in_flight()
                .iter()
                .any(|save| save.destination() == name || save.source() == Some(name))
    }

    /// `CancelFleetPlan`: drop the waiting plan; a settings copy releases
    /// its start hold. Writes nothing.
    pub(in crate::session) fn cancel_fleet_plan<S: SlotSurface<Io = Io>>(
        &mut self,
        surface: &mut S,
    ) -> Applied {
        let Some(plan) = self.commands.fleet_plan.take() else {
            return Applied::Rejected(
                Rejection::NotStaged,
                Some("fleet: no plan is waiting".into()),
            );
        };
        if plan.action == FleetAction::CopySettings {
            if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                scripts.cancel_settings_sync();
            }
        }
        Applied::Done
    }

    /// Take the waiting plan to run as `command`: `Err` when none waits or
    /// it runs another command (the plan then stays).
    pub(in crate::session) fn take_plan_for(
        &mut self,
        command: crate::command::OperatorCommand,
    ) -> Result<FleetPlan, super::commands::SubmitError> {
        match self.commands.fleet_plan.take() {
            Some(plan) if plan.command() == command => Ok(plan),
            Some(plan) => {
                self.commands.fleet_plan = Some(plan);
                Err(super::commands::SubmitError::WrongTargets(command))
            }
            None => Err(super::commands::SubmitError::NoTarget(command)),
        }
    }
}

/// Exclude any target whose current Quester declaration differs from the
/// exact disclosure the operator confirmed.
impl<Io> OperatorSession<Io> {
    pub(in crate::session) fn validate_quester_start_zones<S: SlotSurface<Io = Io>>(
        &self,
        plan: &mut FleetPlan,
        surface: &mut S,
    ) {
        let Some(planned_revision) = plan.quester_registry_revision else {
            return;
        };
        let (registry, revision) = script::quester::registry::snapshot_with_revision();
        let models = surface.models();
        let stale = if let Some(scripts) = models.scripts.as_deref() {
            stale_disclosures(self, plan, scripts, &registry, revision, planned_revision)
        } else {
            plan.quester_start_zones
                .iter()
                .filter(|disclosure| disclosure.zones.is_some())
                .map(|disclosure| disclosure.profile)
                .collect()
        };
        if stale.is_empty() {
            return;
        }
        exclude_stale_targets(plan, &stale);
    }
}

/// The disclosed targets whose Quester declaration moved since the
/// operator confirmed them.
fn stale_disclosures<Io>(
    core: &OperatorSession<Io>,
    plan: &FleetPlan,
    scripts: &Scripts,
    registry: &script::quester::registry::PathRegistry,
    revision: u64,
    planned_revision: u64,
) -> Vec<ProfileIdentity> {
    let mut stale = Vec::new();
    for disclosure in &plan.quester_start_zones {
        let profile = core.name_for_identity(disclosure.profile);
        let current =
            scripts.quester_start_zones_for_card(core, &profile, plan.card.as_ref(), registry);
        let current_has_quester = current.as_ref().map_or(true, Option::is_some);
        let changed = !current
            .as_ref()
            .is_ok_and(|zones| zones == &disclosure.zones)
            || (revision != planned_revision
                && (disclosure.zones.is_some() || current_has_quester));
        if changed {
            stale.push(disclosure.profile);
        }
    }
    stale
}

/// Drop every target whose Quester declaration moved, and re-freeze the
/// plan's marks over the targets that remain.
fn exclude_stale_targets(plan: &mut FleetPlan, stale: &[ProfileIdentity]) {
    let mut targets = Vec::with_capacity(plan.targets.len());
    for (identity, name) in std::mem::take(&mut plan.targets) {
        if stale.contains(&identity) {
            plan.skipped.push(BulkRow::new(
                name.as_str(),
                BulkOutcome::skipped("Quester danger-zone disclosure changed after confirmation"),
            ));
            plan.interrupted.retain(|running| running != &name);
        } else {
            targets.push((identity, name));
        }
    }
    plan.targets = targets;
    plan.marks = MarkedSelection::default();
    plan.marks
        .mark_all(plan.targets.iter().map(|(identity, _)| *identity));
}
