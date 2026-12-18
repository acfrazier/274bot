//! Walk-map catalogue binding, map walk/teleport actions and WASD walking.

use super::*;
use frontend_core::command::MapCommand;

fn member_completed(member: &frontend_core::command::MemberReport) -> bool {
    matches!(
        member.terminal(),
        Some(api::identity::Settlement::Completed(
            frontend_core::command::Completion::Done
        ))
    )
}

impl TuiSession {
    pub(super) fn map_context(
        &self,
        app: &TuiApp,
    ) -> Option<frontend_core::walk_map::WalkMapContext> {
        let name = app.focused_name()?;
        let nav = self.bound()?.nav_pack_id()?;
        Some(self.core.walk_map_context(
            Some(&name),
            nav,
            app.map_catalogue.as_ref().map(|catalogue| catalogue.key()),
            1,
        ))
    }

    pub(super) fn bind_map_context(&self, app: &mut TuiApp) {
        if !app.map_active {
            app.map_model.close();
            return;
        }
        if let Some(context) = self.map_context(app) {
            app.map_model.bind(context);
        } else {
            app.map_model.close();
            app.error = Some("map: focused slot or navigation identity unavailable".into());
        }
    }

    pub(super) fn open_map_catalogue(&mut self, app: &mut TuiApp) {
        let Some(profile) = self.bound().map(|profile| profile.share()) else {
            return;
        };
        if self
            .map_desk
            .stage_open(&profile, WalkMapDemand::CatalogueOnly)
        {
            if let Err(error) = self.submit(
                OperatorCommand::Map(MapCommand::OpenMapDemand),
                Targets::Application,
            ) {
                app.set_map_unavailable(format!(
                    "coverage: catalogue unavailable: {error}; terrain imagery unavailable"
                ));
                return;
            }
        }
        if !self.map_desk.unavailable()
            && (app.map_catalogue_status == MapCatalogueStatus::Unavailable
                || app.map_catalogue_status == MapCatalogueStatus::Inactive)
        {
            app.map_catalogue_status = MapCatalogueStatus::ReadingCache;
            app.map_coverage = "coverage: reading cache".into();
        }
        self.poll_map_demand(app);
    }

    pub(super) fn poll_map_demand(&mut self, app: &mut TuiApp) {
        if !app.map_active {
            return;
        }
        let Some(profile) = self.bound().map(|profile| profile.share()) else {
            return;
        };
        let ready = self
            .map_desk
            .poll(&mut self.core, &profile, app.map_catalogue.is_some());
        if !self.map_desk.unavailable() && app.map_catalogue.is_none() {
            self.catalogue_demand_status(app);
        }
        let Some(ready) = ready.filter(|_| profile.nav_pack_id().is_some()) else {
            return;
        };
        let Some(world) = app.world.clone().or_else(|| self.core.nav_world()) else {
            return;
        };
        if let Some(catalogue) = self.map_desk.bind_catalogue(
            &self.core,
            &profile,
            world,
            ready,
            app.map_catalogue.as_deref(),
        ) {
            app.bind_walk_catalogue(catalogue);
        } else if self.map_desk.unavailable()
            && app.map_catalogue_status != MapCatalogueStatus::Unavailable
        {
            app.set_map_unavailable(
                "coverage: map catalogue unavailable; terrain imagery unavailable",
            );
        }
    }

    fn catalogue_demand_status(&self, app: &mut TuiApp) {
        let Some(status) = self.map_desk.map_demand().map(|handle| handle.status()) else {
            return;
        };
        match status.state() {
            WalkMapJobState::Ready => {}
            WalkMapJobState::Queued => {
                app.map_catalogue_status = MapCatalogueStatus::ReadingCache;
                app.map_coverage = "coverage: queued".into();
            }
            WalkMapJobState::Running => Self::running_catalogue_status(app, status),
            WalkMapJobState::Failed => {
                let error = status.failure().unwrap_or("unknown map cache error");
                app.set_map_unavailable(format!(
                    "coverage: catalogue unavailable: {error}; terrain imagery unavailable"
                ));
            }
            WalkMapJobState::Paused | WalkMapJobState::Cancelled => {
                app.set_map_unavailable(
                    "coverage: catalogue unavailable: demand paused; terrain imagery unavailable",
                );
            }
        }
    }

    fn running_catalogue_status(
        app: &mut TuiApp,
        status: frontend_core::walk_map::WalkMapJobStatus,
    ) {
        let Some(progress) = status.progress() else {
            return;
        };
        let stage = walk_map_stage_label(progress.stage());
        app.map_catalogue_status = if progress.stage() == WalkMapStage::ReadingCache {
            MapCatalogueStatus::ReadingCache
        } else {
            MapCatalogueStatus::DerivingPois
        };
        app.map_coverage = format!(
            "coverage: {stage} ({}/{}) {}",
            progress.completed(),
            progress.total(),
            progress.message()
        );
    }

    pub(super) fn release_map_catalogue(&mut self) {
        if self.map_desk.prepare_release() {
            if let Err(error) = self.submit(
                OperatorCommand::Map(MapCommand::ReleaseMapDemand),
                Targets::Application,
            ) {
                self.error = Some(error);
            }
        }
    }

    /// Confirm the pending map Walk through the shared operator session.
    pub(super) fn arm_walk_on(&mut self, app: &mut TuiApp, dest: Tile) {
        let name = app.focused_name();
        if let (Some(name), Some(context)) = (name.as_deref(), self.map_context(app)) {
            if app.map_model.pending().is_none() {
                app.select_walk_destination(context, dest);
            }
            let origin = self.core.walk_slot_status(name).origin();
            let options = app.map_find_options();
            self.map_desk.stage_walk_to(
                &mut app.map_model,
                context,
                origin,
                options,
                app.map_route_through_zones,
            );
        }
        let targets = name.as_deref().map_or(Targets::Selected, Targets::Profile);
        let result = self.submit(OperatorCommand::Map(MapCommand::WalkTo), targets);
        app.clear_consumed_map_selection();
        match result {
            Ok(submitted) => {
                let failure = self.core.command_failure(submitted.request());
                let applied = self.request_applied(submitted.request());

                if let Some(error) = failure {
                    app.error = Some(error.to_string());
                } else if applied {
                    app.walk_dest = self.map_desk.walk_dest();
                    app.error = None;
                } else {
                    app.error = Some(
                        self.core
                            .not_applied_reason(submitted.request(), "WalkTo")
                            .unwrap_or_else(|| "map: WalkTo was not applied".into()),
                    );
                }
            }
            Err(error) => app.error = Some(error),
        }
    }

    pub(super) fn map_teleport(&mut self, app: &mut TuiApp, _dest: Tile) {
        let name = app.focused_name();
        if let (Some(name), Some(context)) = (name.as_deref(), self.map_context(app)) {
            let origin = self.core.walk_slot_status(name).origin();
            let options = app.map_find_options();
            self.map_desk
                .stage_teleport(&mut app.map_model, context, origin, options);
        }
        let targets = name.as_deref().map_or(Targets::Selected, Targets::Profile);
        let result = self.submit(OperatorCommand::Map(MapCommand::Teleport), targets);
        app.clear_consumed_map_selection();
        match result {
            Err(error) => app.error = Some(error),
            Ok(submitted) => {
                if let Some(error) = self.core.command_failure(submitted.request()) {
                    app.error = Some(error.to_string());
                } else if self.request_applied(submitted.request()) {
                    app.error = None;
                } else {
                    app.error = Some(
                        self.core
                            .not_applied_reason(submitted.request(), "Teleport")
                            .unwrap_or_else(|| "map: Teleport was not applied".into()),
                    );
                }
            }
        }
    }

    /// Whether any member of `request` completed it.
    fn request_applied(&self, request: api::identity::RequestId) -> bool {
        self.core
            .commands()
            .report(request)
            .is_some_and(|report| report.members().iter().any(member_completed))
    }

    /// Walk every marked bot through the shared operator-session operation.
    pub(super) fn map_walk_group(&mut self, app: &mut TuiApp) {
        if let Some(context) = self.map_context(app) {
            let options = app.map_find_options();
            self.map_desk.stage_group_walk(
                &mut app.map_model,
                context,
                options,
                app.map_route_through_zones,
            );
        }
        app.clear_consumed_map_selection();
        let result = self.submit_with(
            app,
            OperatorCommand::Map(MapCommand::GroupWalk),
            Targets::Marked,
        );
        match result {
            Err(error) => app.error = Some(error),
            Ok(mut submitted) => match submitted.take_bulk() {
                Some(report) => {
                    if report.done_count() > 0 {
                        app.walk_dest = self.map_desk.walk_dest();
                    }
                    app.error = Some(
                        report
                            .brief()
                            .publish(&frontend_core::LogTarget::walk(None)),
                    );
                }
                None => app.error = Some("map: GroupWalk produced no result".into()),
            },
        }
    }

    /// WASD one-tile walk: the client pathfinds this adjacent step.
    pub(super) fn wasd_walk(&mut self, app: &mut TuiApp, dest: Tile) {
        let Some(name) = app.focused_name() else {
            return;
        };
        self.submit_wire(
            app,
            &name,
            frontend_core::GameInputEvent::walk(dest.x, dest.z, dest.level),
        );
    }

    /// The client's ground click: a scene walk that settles at the nearest
    /// reachable tile.
    pub(super) fn view_walk(&mut self, app: &mut TuiApp, dest: Tile) {
        let Some(name) = app.focused_name() else {
            return;
        };
        self.submit_wire(
            app,
            &name,
            frontend_core::GameInputEvent::walk_nearest(dest.x, dest.z, dest.level),
        );
    }

    /// A menu slot of an entity: the slot's thread resolves it against its
    /// own snapshot, and a refusal comes back on the message line.
    pub(super) fn view_op(
        &mut self,
        app: &mut TuiApp,
        target: frontend_core::OpRef,
        operation: u8,
    ) {
        let Some(name) = app.focused_name() else {
            return;
        };
        self.submit_wire(
            app,
            &name,
            frontend_core::GameInputEvent::op(target, operation),
        );
    }
}
