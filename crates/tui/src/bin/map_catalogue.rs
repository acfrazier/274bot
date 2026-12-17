//! Walk-map catalogue binding, map walk/teleport actions and WASD walking.

use super::*;
use frontend_core::command::MapCommand;

/// TUI retry cadence after a failed map-catalogue bind.
const MAP_CATALOGUE_RETRY: Duration = Duration::from_secs(1);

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
        if self.map_desk.map_demand().is_none() {
            self.map_desk
                .stage_open_demand(profile, WalkMapDemand::CatalogueOnly);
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
        if !self.map_catalogue_unavailable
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
        self.core.poll_map_demand(&mut self.map_desk);
        if self.map_catalogue_unavailable {
            self.probe_ready_catalogue(app);
            return;
        }
        let Some(profile) = self.bound().map(|profile| profile.share()) else {
            return;
        };
        let Some(status) = self.map_desk.map_demand().map(|handle| handle.status()) else {
            return;
        };
        self.catalogue_demand_status(app, profile, status);
    }

    fn probe_ready_catalogue(&mut self, app: &mut TuiApp) {
        let now = Instant::now();
        if !self
            .map_catalogue_probe
            .is_none_or(|at| now.duration_since(at) >= MAP_CATALOGUE_RETRY)
        {
            return;
        }
        let Some(profile) = self.bound().map(|profile| profile.share()) else {
            return;
        };
        let ready = self
            .map_desk
            .map_demand()
            .and_then(|handle| handle.ready_catalogue().ok())
            .or_else(|| peek_walk_catalogue(&profile));
        if let Some(ready) = ready {
            self.bind_ready_catalogue(app, ready);
        } else {
            self.map_catalogue_probe = Some(now);
        }
    }

    fn catalogue_demand_status(
        &mut self,
        app: &mut TuiApp,
        profile: frontend_core::launch::BoundProfile,
        status: frontend_core::walk_map::WalkMapJobStatus,
    ) {
        match status.state() {
            WalkMapJobState::Ready => {
                if let Some(ready) = self
                    .map_desk
                    .map_demand()
                    .and_then(|handle| handle.ready_catalogue().ok())
                {
                    self.bind_ready_catalogue(app, ready);
                }
            }
            WalkMapJobState::Queued => {
                app.map_catalogue_status = MapCatalogueStatus::ReadingCache;
                app.map_coverage = "coverage: queued".into();
                if let Some(ready) = peek_walk_catalogue(&profile) {
                    self.bind_ready_catalogue(app, ready);
                }
            }
            WalkMapJobState::Running => {
                self.running_catalogue_status(app, profile, status);
            }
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
        &mut self,
        app: &mut TuiApp,
        profile: frontend_core::launch::BoundProfile,
        status: frontend_core::walk_map::WalkMapJobStatus,
    ) {
        let Some(progress) = status.progress() else {
            return;
        };
        let (stage, catalogue_status) = match progress.stage() {
            WalkMapStage::ReadingCache => ("reading cache", MapCatalogueStatus::ReadingCache),
            WalkMapStage::DerivingPois => ("deriving POIs", MapCatalogueStatus::DerivingPois),
            WalkMapStage::BakingPlane => ("baking plane", MapCatalogueStatus::DerivingPois),
            WalkMapStage::BuildingZoomLevels => {
                ("building zoom levels", MapCatalogueStatus::DerivingPois)
            }
            WalkMapStage::Publishing => ("publishing", MapCatalogueStatus::DerivingPois),
        };
        app.map_catalogue_status = catalogue_status;
        app.map_coverage = format!(
            "coverage: {stage} ({}/{}) {}",
            progress.completed(),
            progress.total(),
            progress.message()
        );
        if let Some(ready) = peek_walk_catalogue(&profile) {
            self.bind_ready_catalogue(app, ready);
        }
    }

    fn bind_ready_catalogue(&mut self, app: &mut TuiApp, ready: Arc<WalkReadyCatalogue>) {
        let Some(world) = app.world.clone().or_else(|| self.core.nav_world()) else {
            return;
        };
        let Some(bound) = self.bound().map(|bound| bound.share()) else {
            return;
        };
        let data = bound.game_data().or_else(|| self.core.game_data());
        if bound.nav_pack_id().is_none()
            || self.catalogue_bound_current(app, &ready, &bound, data.is_none())
        {
            return;
        }
        let Some(failed_inputs) = self.catalogue_failed_inputs(&bound, &world, &ready) else {
            return;
        };
        self.bind_catalogue_result(app, bound, world, ready, failed_inputs);
    }

    fn catalogue_bound_current(
        &self,
        app: &TuiApp,
        ready: &frontend_core::walk_map::WalkReadyCatalogue,
        bound: &frontend_core::launch::BoundProfile,
        data_missing: bool,
    ) -> bool {
        let Some(nav) = bound.nav_pack_id() else {
            return false;
        };
        let identity = ready.identity();
        let same = app.map_catalogue.as_ref().is_some_and(|catalogue| {
            catalogue.identity() == identity && catalogue.nav_pack_id() == nav
        });
        !self.map_catalogue_unavailable && same && (self.map_catalogue_named || data_missing)
    }

    fn catalogue_failed_inputs(
        &mut self,
        bound: &frontend_core::launch::BoundProfile,
        world: &Arc<nav_planner::world::NavWorld>,
        ready: &frontend_core::walk_map::WalkReadyCatalogue,
    ) -> Option<frontend_core::walk_map::WalkCatalogueBuildInputs> {
        if !self.map_catalogue_unavailable {
            return Some(frontend_core::walk_map::WalkCatalogueBuildInputs::new(
                bound, world, ready,
            ));
        }
        let world_nav = nav_planner::producer::identity(world)
            .ok()
            .map(|identity| identity.pack());
        if self
            .map_catalogue_failed_inputs
            .as_ref()
            .is_some_and(|failed| failed.matches_binding(bound, world_nav, ready))
        {
            let now = Instant::now();
            if self
                .map_catalogue_probe
                .is_some_and(|at| now.duration_since(at) < MAP_CATALOGUE_RETRY)
            {
                return None;
            }
            self.map_catalogue_probe = Some(now);
            let inputs =
                frontend_core::walk_map::WalkCatalogueBuildInputs::new(bound, world, ready);
            if self.map_catalogue_failed_inputs.as_ref() == Some(&inputs) {
                return None;
            }
            return Some(inputs);
        }
        self.map_catalogue_probe = Some(Instant::now());
        Some(frontend_core::walk_map::WalkCatalogueBuildInputs::new(
            bound, world, ready,
        ))
    }

    fn bind_catalogue_result(
        &mut self,
        app: &mut TuiApp,
        bound: frontend_core::launch::BoundProfile,
        world: Arc<nav_planner::world::NavWorld>,
        ready: Arc<frontend_core::walk_map::WalkReadyCatalogue>,
        failed_inputs: frontend_core::walk_map::WalkCatalogueBuildInputs,
    ) {
        let data = self
            .bound()
            .and_then(|bound| bound.game_data())
            .or_else(|| self.core.game_data());
        if self.map_catalogue_unavailable {
            self.map_catalogue_unavailable = false;
            self.map_catalogue_failed_inputs = None;
        }
        let (mut catalogue, named) = match self.core.walk_catalogue_from_ready(&bound, world, ready)
        {
            Ok(result) => result,
            Err(error) => {
                self.mark_map_catalogue_unavailable(app, error, failed_inputs);
                return;
            }
        };
        self.map_catalogue_named = named;
        if !named {
            if let Some(data) = data {
                match catalogue.with_game_data(data) {
                    Ok(named_catalogue) => {
                        self.map_catalogue_named = true;
                        catalogue = named_catalogue;
                    }
                    Err(error) => {
                        self.mark_map_catalogue_unavailable(app, error, failed_inputs);
                        return;
                    }
                }
            }
        }
        self.map_catalogue_probe = None;
        self.map_catalogue_failed_inputs = None;
        self.map_catalogue_unavailable = false;
        app.bind_walk_catalogue(Arc::new(catalogue));
    }

    fn mark_map_catalogue_unavailable(
        &mut self,
        app: &mut TuiApp,
        error: impl std::fmt::Display,
        failed_inputs: frontend_core::walk_map::WalkCatalogueBuildInputs,
    ) {
        self.map_catalogue_probe = Some(Instant::now());
        if self.map_catalogue_unavailable
            && self.map_catalogue_failed_inputs.as_ref() == Some(&failed_inputs)
        {
            return;
        }
        api::host_log!(
            stderr;
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "WalkTo map catalogue: {error}"
        );
        self.map_catalogue_unavailable = true;
        self.map_catalogue_failed_inputs = Some(failed_inputs);
        self.map_catalogue_named = false;
        app.set_map_unavailable("coverage: map catalogue unavailable; terrain imagery unavailable");
    }

    pub(super) fn release_map_catalogue(&mut self) {
        if self.map_desk.needs_release() {
            if let Err(error) = self.submit(
                OperatorCommand::Map(MapCommand::ReleaseMapDemand),
                Targets::Application,
            ) {
                self.error = Some(error);
            }
        }
        self.map_catalogue_named = false;
        self.map_catalogue_unavailable = false;
        self.map_catalogue_failed_inputs = None;
        self.map_catalogue_probe = None;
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
