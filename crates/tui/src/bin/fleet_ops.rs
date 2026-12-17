//! Fleet actions: marks, ordering, sorting, filtering and world picks.

use super::*;
use frontend_core::command::FleetCommand;

impl TuiSession {
    /// A fleet action: core freezes the plan (targets, card, skips), runs it
    /// at once when no confirmation is needed, else shows the confirm
    /// overlay; a refusal shows its reason on the message line.
    pub(super) fn plan_fleet_action(
        &mut self,
        app: &mut TuiApp,
        action: frontend_core::FleetAction,
        target: Option<&str>,
    ) {
        if let Some(name) = target {
            self.core.stage_plan_target(name);
        }
        #[cfg(feature = "js")]
        if action.freezes_catalog_root() {
            match self.start_catalog_root() {
                Ok(root) => self.scripts.stage_start_catalog_root(root),
                Err(error) => {
                    app.error = Some(error);
                    return;
                }
            }
        }
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::PlanFleetAction(action)),
            Targets::Application,
        ) {
            app.error = Some(error);
            return;
        }
        self.apply_script_notice(app);
        let Some(plan) = self.core.fleet_plan() else {
            app.error = Some(format!("{}: no plan was made", action.verb()));
            return;
        };
        if plan.needs_confirm() {
            let prompt = plan.prompt().to_owned();
            app.confirm(ConfirmKind::FleetPlan { action, prompt });
        } else {
            self.run_fleet_plan(app, action);
        }
    }

    /// Open the world picker over the bound server's public worlds as the
    /// core cached them when the play started (nothing fetched here).
    /// `profile` moves one bot, `None` the marked rows; a one-world server
    /// says so on the message line.
    pub(super) fn pick_world(&mut self, app: &mut TuiApp, profile: Option<String>) {
        let Some(worlds) = self
            .core
            .switch_world_choices()
            .filter(|worlds| worlds.len() > 0)
        else {
            app.error = Some("Switch world: this server has one world".into());
            return;
        };
        let current = profile
            .as_deref()
            .and_then(|name| fleet_row_world(app, name));
        app.open_modal(Modal::WorldPicker(crate::world_picker::WorldPicker::open(
            profile, current, worlds,
        )));
    }
}

fn fleet_row_world(app: &TuiApp, name: &str) -> Option<u16> {
    app.fleet_model
        .rows()
        .iter()
        .find(|row| row.name() == name)
        .and_then(|row| row.world())
}

impl TuiSession {
    /// Run the waiting fleet plan (`Targets::Plan`): its frozen targets and
    /// card decide everything, later marks do not join. An Assign re-reads
    /// the focused bot's heading in the Script pane; with no plan waiting
    /// the confirmed `action` is refused at the command boundary.
    pub(super) fn run_fleet_plan(&mut self, app: &mut TuiApp, action: frontend_core::FleetAction) {
        let Some(plan) = self.core.fleet_plan() else {
            self.refuse_command(
                app,
                OperatorCommand::Fleet(FleetCommand::PlanFleetAction(action)),
                &[],
                None,
                "fleet: no plan is waiting",
            );
            return;
        };
        let command = plan.command();
        let selects =
            plan.action() == frontend_core::FleetAction::Login && self.core.selected().is_none();
        let assigns = plan.action().assigns();
        match self.submit_raw_with(app, command, Targets::Plan) {
            Ok(_) => {
                if selects && self.core.selected().is_some() {
                    self.cancel_startup_focus();
                }
                self.shown_result = None;
                self.project_fleet_result(app);
                if assigns {
                    app.script_sel = app
                        .focused_name()
                        .and_then(|name| self.scripts.heading(&self.core, &name));
                }
            }
            Err(error) => app.error = Some(error),
        }
        #[cfg(feature = "js")]
        {
            app.reload_confirm = self.scripts.reload_awaiting_confirm();
        }
        self.apply_script_notice(app);
    }

    /// Drop the waiting fleet plan without running it (`CancelFleetPlan`).
    pub(super) fn cancel_fleet_plan(&mut self, app: &mut TuiApp) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::CancelFleetPlan),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }
}

impl TuiSession {
    /// Mark or unmark `name`'s fleet row (`SetMark`).
    pub(super) fn set_mark(&mut self, app: &mut TuiApp, name: &str, on: bool) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::SetMark(on)),
            Targets::Profile(name),
        ) {
            app.error = Some(error);
        }
    }

    /// Mark these members' fleet rows (`MarkAll`).
    pub(super) fn mark_all(
        &mut self,
        app: &mut TuiApp,
        identities: Vec<frontend_core::ProfileIdentity>,
    ) {
        self.core.stage_mark_all(identities);
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::MarkAll),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }

    /// Clear every row mark (`ClearMarks`).
    pub(super) fn clear_marks(&mut self, app: &mut TuiApp) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::ClearMarks),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }

    /// Mark, unmark or invert the shown rows, or mark the shown rows in a
    /// status (`MarkFleet`). Core decides which rows; hidden marks stay.
    pub(super) fn mark_fleet(&mut self, app: &mut TuiApp, op: frontend_core::MarkOp) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::MarkFleet(op)),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }

    /// Make `card` the card the fleet actions use (`SetFleetCard`). The
    /// core changes nothing else: no Browse pick, form, assignment or run.
    pub(super) fn pick_fleet_card(&mut self, app: &mut TuiApp, card: frontend_core::FleetCard) {
        app.fleet_model.stage_card(card);
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::SetFleetCard),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        app.fleet_model.sync_card_label(&self.scripts, &self.core);
    }

    /// Show the latest fleet result on the message line, once: the text is
    /// copied only when core changed it (a settling action rewrites it in
    /// place as its members finish).
    pub(super) fn project_fleet_result(&mut self, app: &mut TuiApp) {
        let Some(result) = self.core.fleet_result() else {
            return;
        };
        let (request, text) = (result.request(), result.text());
        if text.is_empty()
            || self
                .shown_result
                .as_ref()
                .is_some_and(|(shown, shown_text)| *shown == request && shown_text == text)
        {
            return;
        }
        match &mut self.shown_result {
            Some((shown, shown_text)) => {
                *shown = request;
                shown_text.clear();
                shown_text.push_str(text);
            }
            None => self.shown_result = Some((request, text.to_owned())),
        }
        app.error = Some(text.to_owned());
    }

    /// Reorder the one saved Load order (`ReorderProfiles`) from the Fleet
    /// list: stage the op, then submit it with the fleet model lent. The
    /// core refuses it unless the model shows Load order. The cursor
    /// follows its profile by identity.
    pub(super) fn reorder_profiles(&mut self, app: &mut TuiApp, op: frontend_core::ReorderOp) {
        self.core
            .stage_reorder(op, frontend_core::ReorderSurface::Fleet);
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::ReorderProfiles),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        app.fleet_model.refresh(&self.core);
        app.table.sync(&app.fleet_model);
    }

    /// Show `order` (`SetFleetSort`). The shown rows follow it and the
    /// cursor stays on its profile.
    pub(super) fn set_fleet_sort(&mut self, app: &mut TuiApp, order: frontend_core::FleetOrder) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::SetFleetSort(order)),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        app.table.sync(&app.fleet_model);
    }

    /// Edit the fleet filter text and commit it (`SetFleetFilter`); the
    /// shown rows follow the text.
    pub(super) fn set_fleet_filter(&mut self, app: &mut TuiApp, edit: crate::fleet::FilterEdit) {
        let staged = app.fleet_model.staged_filter_mut();
        match edit {
            crate::fleet::FilterEdit::Push(c) => staged.push(c),
            crate::fleet::FilterEdit::Pop => {
                staged.pop();
            }
            crate::fleet::FilterEdit::Clear => staged.clear(),
        }
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Fleet(FleetCommand::SetFleetFilter),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        app.table.sync(&app.fleet_model);
    }
}
