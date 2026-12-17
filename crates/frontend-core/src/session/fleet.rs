//! Fleet-view rows of the command seam: the filter text and order, the
//! marks, the saved Load order and MultiBox.

use crate::command::{DisplayCommand, FleetCommand, PreferencesCommand};
use api::identity::RequestId;

use super::commands::{no_model, Applied, Submitted};
use crate::command::{FleetOrder, OperatorCommand, Rejection, SkipReason};
use crate::selection::ProfileIdentity;
use crate::surface::SlotSurface;
use crate::OperatorSession;

/// One fleet-view row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FleetRow {
    Filter,
    Sort(FleetOrder),
    Mark(bool),
    MarkAll,
    ClearMarks,
    Reorder,
    MultiBox(bool),
    Card,
    MarkOp(crate::fleet::MarkOp),
    Plan(crate::fleet_plan::FleetAction),
    CancelPlan,
}

impl FleetRow {
    fn command(self) -> OperatorCommand {
        match self {
            Self::Filter => OperatorCommand::Fleet(FleetCommand::SetFleetFilter),
            Self::Sort(order) => OperatorCommand::Fleet(FleetCommand::SetFleetSort(order)),
            Self::Mark(on) => OperatorCommand::Fleet(FleetCommand::SetMark(on)),
            Self::MarkAll => OperatorCommand::Fleet(FleetCommand::MarkAll),
            Self::ClearMarks => OperatorCommand::Fleet(FleetCommand::ClearMarks),
            Self::Reorder => OperatorCommand::Fleet(FleetCommand::ReorderProfiles),
            Self::MultiBox(on) => OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetMultiBox(on),
            )),
            Self::Card => OperatorCommand::Fleet(FleetCommand::SetFleetCard),
            Self::MarkOp(op) => OperatorCommand::Fleet(FleetCommand::MarkFleet(op)),
            rest => rest.plan_command(),
        }
    }

    /// The command the plan-seam rows carry.
    fn plan_command(self) -> OperatorCommand {
        match self {
            Self::Plan(action) => OperatorCommand::Fleet(FleetCommand::PlanFleetAction(action)),
            Self::CancelPlan => OperatorCommand::Fleet(FleetCommand::CancelFleetPlan),
            _ => unreachable!("the other rows settle before the plan seam"),
        }
    }
}

impl<Io> OperatorSession<Io> {
    /// Stage the rows the next [`crate::command::FleetCommand::MarkAll`] marks (the
    /// rows the front end shows, or the eligible Walk-send rows).
    pub fn stage_mark_all(&mut self, identities: impl IntoIterator<Item = ProfileIdentity>) {
        let staged = self.commands.mark_all_staging();
        staged.clear();
        staged.extend(identities);
    }

    /// Stage the reorder the next [`crate::command::FleetCommand::ReorderProfiles`]
    /// applies to the saved Load order, from the list `surface` names.
    pub fn stage_reorder(
        &mut self,
        op: crate::profile_order::ReorderOp,
        surface: crate::profile_order::ReorderSurface,
    ) {
        self.commands.stage_reorder(op, surface);
    }

    /// The name of the profile `identity` names now: its vault row, or a
    /// loaded slot without one.
    fn profile_name_of(&self, identity: ProfileIdentity) -> Option<String> {
        if let Some(profile) = self
            .profiles()
            .find(|profile| ProfileIdentity::uid(profile.uid()) == identity)
        {
            return Some(profile.username().to_string());
        }
        self.members()
            .iter()
            .find(|name| self.profile_identity_or_synthetic(name) == identity)
            .cloned()
    }

    /// Apply the staged reorder to the saved Load order and write it.
    /// From the Fleet list it needs the lent fleet model showing Load
    /// order (Move marked to top reads its marks). From the Profiles list
    /// — which always shows the saved order — a move needs no fleet model
    /// and no view sort, and leaves the Fleet's sort untouched. Nothing
    /// moved: `Done` with no write and no audit line.
    fn reorder_profiles<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
    ) -> Applied {
        let Some((op, from)) = self.commands.take_reorder() else {
            return Applied::Rejected(Rejection::NotStaged, Some("reorder: nothing staged".into()));
        };
        let changed = match self.resolve_reorder(op, from, surface) {
            Ok(changed) => changed,
            Err(refused) => return refused,
        };
        if !changed {
            return Applied::Done;
        }
        self.order_saved = true;
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.order_reconciled_at = Some(self.profiles_generation);
        self.sort_members_by_order();
        self.write_profile_order(request)
    }

    /// Dispatch the staged reorder to its resolver; the refusal travels as
    /// `Err`, the saved-order change as `Ok`.
    fn resolve_reorder<S: SlotSurface<Io = Io>>(
        &mut self,
        op: crate::profile_order::ReorderOp,
        from: crate::profile_order::ReorderSurface,
        surface: &mut S,
    ) -> Result<bool, Applied> {
        match op {
            crate::profile_order::ReorderOp::Move { moving, to } => {
                self.move_profile(to, from, moving, surface)
            }
            crate::profile_order::ReorderOp::MarkedToTop => self.move_marked_to_top(from, surface),
        }
    }

    /// Resolve a staged Move to the saved order. `None` when the profile no
    /// longer exists; the refusal travels as `Err`.
    fn move_profile<S: SlotSurface<Io = Io>>(
        &mut self,
        to: crate::profile_order::Placement,
        from: crate::profile_order::ReorderSurface,
        moving: ProfileIdentity,
        surface: &mut S,
    ) -> Result<bool, Applied> {
        if from == crate::profile_order::ReorderSurface::Fleet {
            if let Some(refused) = self.fleet_reorder_refusal(surface) {
                return Err(refused);
            }
        }
        let (target, after) = match to {
            crate::profile_order::Placement::Before(target) => (target, false),
            crate::profile_order::Placement::After(target) => (target, true),
        };
        let (Some(moving), Some(target)) =
            (self.profile_name_of(moving), self.profile_name_of(target))
        else {
            return Err(Applied::Rejected(
                Rejection::UnknownProfile,
                Some("reorder: the profile no longer exists".into()),
            ));
        };
        Ok(self.profile_order.move_to(&moving, &target, after))
    }

    /// Move every marked profile to the top of the saved order. Only the
    /// Fleet list has marks; `None` when the fleet model is absent, the
    /// refusal travels as `Err`.
    fn move_marked_to_top<S: SlotSurface<Io = Io>>(
        &mut self,
        from: crate::profile_order::ReorderSurface,
        surface: &mut S,
    ) -> Result<bool, Applied> {
        if from != crate::profile_order::ReorderSurface::Fleet {
            return Err(Applied::Rejected(
                Rejection::NotApplicable,
                Some("reorder: the Profiles list has no marks to move".into()),
            ));
        }
        if let Some(refused) = self.fleet_reorder_refusal(surface) {
            return Err(refused);
        }
        let mut models = surface.models();
        let Some(fleet) = models.fleet.as_deref_mut() else {
            return Err(no_model("fleet order"));
        };
        let marks = fleet.marks();
        let marked: std::collections::HashSet<String> = self
            .profile_order
            .names()
            .iter()
            .filter(|name| marks.contains(self.profile_identity_or_synthetic(name)))
            .cloned()
            .collect();
        Ok(self.profile_order.move_to_top(|name| marked.contains(name)))
    }

    /// Why a Fleet-list reorder cannot run now, when it cannot: no lent
    /// fleet model, or the model shows a temporary Name/Status view sort
    /// instead of the saved Load order a drag would rewrite.
    fn fleet_reorder_refusal<S: SlotSurface<Io = Io>>(
        &mut self,
        surface: &mut S,
    ) -> Option<Applied> {
        let mut models = surface.models();
        let Some(fleet) = models.fleet.as_deref_mut() else {
            return Some(no_model("fleet order"));
        };
        if fleet.order() != FleetOrder::LoadOrder {
            return Some(Applied::Rejected(
                Rejection::NotApplicable,
                Some(format!(
                    "reorder: the fleet is sorted by {}; choose Load order to reorder",
                    fleet.order().label()
                )),
            ));
        }
        None
    }

    pub(super) fn fleet_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: FleetRow,
        request: RequestId,
        admitted: bool,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        if !admitted && command.subject() == crate::command::SubjectKind::Application {
            self.settle_app(request, command, Applied::NotAdmitted, submitted);
            return;
        }
        let applied = self.fleet_row_applied(row, request, surface, submitted);
        self.settle_app(request, command, applied, submitted);
    }

    /// The outcome `row` asks for. The mark row settles its own members and
    /// reports `Done` here (its members carry the real outcomes).
    fn fleet_row_applied<S: SlotSurface<Io = Io>>(
        &mut self,
        row: FleetRow,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) -> Applied {
        match row {
            FleetRow::Mark(on) => {
                self.settle_mark_row(request, on, surface, submitted);
                Applied::Done
            }
            FleetRow::Filter => self.fleet_model_row(surface, "fleet filter", |fleet| {
                fleet.commit_filter();
            }),
            FleetRow::Sort(order) => self.fleet_model_row(surface, "fleet order", |fleet| {
                fleet.set_order(order);
            }),
            FleetRow::MarkAll => {
                let staged = std::mem::take(self.commands.mark_all_staging());
                let applied = self.fleet_model_row(surface, "marks", |fleet| {
                    fleet.mark_all(staged.iter().copied());
                });
                *self.commands.mark_all_staging() = staged;
                applied
            }
            FleetRow::ClearMarks => self.fleet_model_row(surface, "marks", |fleet| {
                fleet.clear_marks();
            }),
            FleetRow::Reorder => self.reorder_profiles(request, surface),
            FleetRow::Card => self.commit_fleet_card(surface),
            FleetRow::MarkOp(op) => self.fleet_model_row(surface, "marks", |fleet| {
                fleet.apply_mark_op(op);
            }),
            FleetRow::Plan(_) | FleetRow::CancelPlan => self.plan_seam_row(row, surface),
            FleetRow::MultiBox(on) => self.multibox_row(on, surface),
        }
    }

    /// One fleet-model row: `what` names the model in the refusal, and
    /// `apply` runs on the lent model.
    fn fleet_model_row<S: SlotSurface<Io = Io>>(
        &mut self,
        surface: &mut S,
        what: &str,
        apply: impl FnOnce(&mut crate::FleetModel),
    ) -> Applied {
        match surface.models().fleet.as_deref_mut() {
            Some(fleet) => {
                apply(fleet);
                Applied::Done
            }
            None => no_model(what),
        }
    }

    /// The card row: `Done` when the lent model committed a card, refused
    /// when nothing was staged.
    fn commit_fleet_card<S: SlotSurface<Io = Io>>(&mut self, surface: &mut S) -> Applied {
        match surface.models().fleet.as_deref_mut() {
            Some(fleet) => match fleet.commit_card() {
                Some(_) => Applied::Done,
                None => Applied::Rejected(
                    Rejection::NotStaged,
                    Some("fleet card: nothing staged".into()),
                ),
            },
            None => no_model("fleet card"),
        }
    }

    /// The plan-seam rows: the next fleet action or its cancellation.
    fn plan_seam_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: FleetRow,
        surface: &mut S,
    ) -> Applied {
        match row {
            FleetRow::Plan(action) => self.plan_fleet_action(action, surface),
            FleetRow::CancelPlan => self.cancel_fleet_plan(surface),
            _ => unreachable!("only the plan-seam rows reach here"),
        }
    }

    /// MultiBox on adopts every running slot; off closes Profiles and its
    /// form, staging the Discard / Keep editing decision while its save
    /// settles.
    fn multibox_row<S: SlotSurface<Io = Io>>(&mut self, on: bool, surface: &mut S) -> Applied {
        if on {
            self.seed_running();
            Applied::Done
        } else {
            self.multibox_off(surface)
        }
    }

    /// Settle one mark row across the admitted names.
    fn settle_mark_row<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        on: bool,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = OperatorCommand::Fleet(FleetCommand::SetMark(on));
        let names = self.admitted_names(request);
        for name in &names {
            let identity = self.profile_identity_or_synthetic(name);
            let applied = match surface.models().fleet.as_deref_mut() {
                Some(fleet) => {
                    fleet.set_mark(identity, on);
                    Applied::Done
                }
                None => no_model("marks"),
            };
            self.settle_member(request, command, name, applied, submitted);
        }
        self.release_names(names);
    }

    /// MultiBox off closes Profiles and its form: while the lent form's
    /// save has not settled, the Discard / Keep editing decision is staged
    /// instead and MultiBox stays on.
    fn multibox_off<S: SlotSurface<Io = Io>>(&mut self, surface: &mut S) -> Applied {
        let mut models = surface.models();
        match models.editor.as_deref_mut() {
            Some(editor) if editor.saving(self) => {
                editor.stage_leave(self, crate::FormLeave::MultiBoxOff, "", "turn MultiBox off");
                Applied::Skipped(SkipReason::DecisionStaged)
            }
            _ => Applied::Done,
        }
    }
}
