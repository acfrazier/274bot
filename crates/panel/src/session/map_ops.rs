//! Walk map binding, picker selection and picker walk/teleport confirmation.

use super::*;
use frontend_core::command::{MapCommand, NavigationCommand, PreferencesCommand};

impl Session {
    pub fn sync_walk_map(&mut self, world: Option<Arc<NavWorld>>) {
        let Some(profile) = self.server_profile().map(BoundProfile::share) else {
            return;
        };
        if self.map_desk.map_demand().is_none() {
            self.map_desk
                .stage_open_demand(profile.share(), WalkMapDemand::Images);
            self.submit(
                OperatorCommand::Map(MapCommand::OpenMapDemand),
                Targets::Application,
            );
        }
        self.core.poll_map_demand(&mut self.map_desk);
        let demand = self.map_desk.map_demand().map(|handle| {
            (
                handle.demand(),
                handle.is_ready(),
                handle.ready_images().ok().flatten(),
                handle.ready_catalogue().ok(),
            )
        });
        let Some((kind, ready, images, catalogue)) = demand else {
            return;
        };
        if ready {
            if self.map_images.is_none() {
                if let Some(images) = images {
                    self.map_images = Some(images);
                } else {
                    self.map_desk.note_ready_without_terrain(kind);
                }
            }
            if let Some(catalogue) = catalogue {
                self.bind_ready_catalogue(world.clone(), catalogue);
            }
        } else if self.map_catalogue.is_none() || !self.map_catalogue_named {
            let now = Instant::now();
            if let Some(Some(ready)) =
                probe_published_catalogue(&mut self.map_catalogue_probe, now, || {
                    frontend_core::walk_map::peek_walk_catalogue(&profile)
                })
            {
                self.bind_ready_catalogue(world.clone(), ready);
            }
        }
        self.refresh_observed_map_services(world);
    }

    /// Bake now (optionally remembering "always") through the command seam.
    pub fn accept_map_bake(&mut self, remember: bool) {
        if remember {
            self.set_map_bake_choice(MapBakeChoice::Always);
        }
        let Some(profile) = self.server_profile().map(BoundProfile::share) else {
            return;
        };
        self.map_desk.stage_bake_now(profile);
        if let Some(submitted) = self.submit(
            OperatorCommand::Map(MapCommand::BakeMapNow),
            Targets::Application,
        ) {
            if let Some(error) = self.core.command_failure(submitted.request()) {
                self.error = Some(error.to_string());
            }
        }
    }

    /// Not now: retain the catalogue-only demand through the command seam.
    pub fn decline_map_bake(&mut self) {
        self.submit(
            OperatorCommand::Map(MapCommand::DeclineMapBake),
            Targets::Application,
        );
    }

    /// Remembered bake choice, durable-only: the bake gate reads the saved value, and a failed
    /// write shows it again with the failure beside the control ([`Self::map_bake_shown`]).
    pub fn set_map_bake_choice(&mut self, choice: MapBakeChoice) {
        self.setting_drafts.map_bake = Some(choice);
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::SetMapBakeChoice(choice),
            )),
            Targets::Application,
        );
        self.settle_setting_drafts();
    }

    /// Bake choice a control shows: the pending operator choice, else the saved one.
    pub fn map_bake_shown(&self) -> MapBakeChoice {
        self.setting_drafts
            .map_bake
            .unwrap_or_else(|| self.map_desk.bake_gate().choice())
    }

    pub fn release_walk_map(&mut self) {
        if self.map_desk.needs_release() {
            self.submit(
                OperatorCommand::Map(MapCommand::ReleaseMapDemand),
                Targets::Application,
            );
        }
        self.map_catalogue_probe = None;
        self.map_images = None;
        self.map_catalogue = None;
        self.observed_map_services.clear();
        self.map_catalogue_named = false;
        self.map_catalogue_unavailable = false;
        self.map_catalogue_failed_inputs = None;
        self.map_model.close();
    }

    pub fn map_bind_status(&self) -> Option<String> {
        if self.map_catalogue_unavailable {
            return Some(String::from("map catalogue unavailable"));
        }
        let status = self.map_desk.map_demand()?.status();
        match status.state() {
            WalkMapJobState::Ready => None,
            WalkMapJobState::Queued => Some(String::from("map queued")),
            WalkMapJobState::Running => self.map_running_line(&status),
            WalkMapJobState::Paused => Some(String::from("map bake paused")),
            WalkMapJobState::Cancelled => Some(String::from("map bake cancelled")),
            WalkMapJobState::Failed => Some(format!(
                "map bake failed: {}",
                status.failure().unwrap_or("unknown error")
            )),
        }
    }

    /// The Running job's line: its message when one is set, else the
    /// stage and the completed/total fraction.
    fn map_running_line(
        &self,
        status: &frontend_core::walk_map::WalkMapJobStatus,
    ) -> Option<String> {
        match status.progress() {
            Some(progress) if !progress.message().is_empty() => Some(progress.message().to_owned()),
            Some(progress) => {
                let stage = match progress.stage() {
                    WalkMapStage::ReadingCache => "reading cache",
                    WalkMapStage::DerivingPois => "deriving POIs",
                    WalkMapStage::BakingPlane => "baking terrain",
                    WalkMapStage::BuildingZoomLevels => "building zoom",
                    WalkMapStage::Publishing => "publishing",
                };
                Some(format!(
                    "{stage} · {}/{}",
                    progress.completed(),
                    progress.total()
                ))
            }
            None => Some(String::from("map running")),
        }
    }

    pub(crate) fn mark_map_catalogue_unavailable(
        &mut self,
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
        self.map_catalogue = None;
        self.map_catalogue_named = false;
        self.map_model.close();
    }

    pub(crate) fn bind_ready_catalogue(
        &mut self,
        world: Option<Arc<NavWorld>>,
        ready: Arc<frontend_core::walk_map::WalkReadyCatalogue>,
    ) {
        let profile = self.server_profile().map(BoundProfile::share);
        let Some(world) = world
            .or_else(|| self.core.nav_world())
            .or_else(|| profile.as_ref().and_then(BoundProfile::world))
            .or_else(crate::picker::pack)
        else {
            return;
        };
        let Some(profile) = profile else {
            return;
        };
        let identity = ready.identity();
        let nav = nav_planner::producer::identity(world.as_ref())
            .ok()
            .map(|identity| identity.pack());
        let data = profile.game_data().or_else(|| self.core.game_data());
        let same = self.map_catalogue.as_ref().is_some_and(|catalogue| {
            catalogue.identity() == identity
                && Some(catalogue.nav_pack_id()) == nav
                && catalogue.client_status() == WalkSourceStatus::Available
        });
        if !self.map_catalogue_unavailable && same && (self.map_catalogue_named || data.is_none()) {
            return;
        }
        let Some(failed_inputs) = self.catalogue_build_inputs(&profile, &world, &ready, nav) else {
            return;
        };
        if self.map_catalogue_unavailable {
            self.map_catalogue_unavailable = false;
            self.map_catalogue_failed_inputs = None;
        }
        self.finish_catalogue_binding(&profile, world, ready, failed_inputs, data);
    }

    /// The build inputs of the next probe after a failed bind, or `None`
    /// when the probe throttle says to wait for the failure to change.
    fn catalogue_build_inputs(
        &mut self,
        profile: &BoundProfile,
        world: &Arc<NavWorld>,
        ready: &Arc<frontend_core::walk_map::WalkReadyCatalogue>,
        nav: Option<nav_planner::contract::PackId>,
    ) -> Option<frontend_core::walk_map::WalkCatalogueBuildInputs> {
        if !self.map_catalogue_unavailable {
            return Some(frontend_core::walk_map::WalkCatalogueBuildInputs::new(
                profile, world, ready,
            ));
        }
        if self
            .map_catalogue_failed_inputs
            .as_ref()
            .is_some_and(|failed| failed.matches_binding(profile, nav, ready))
        {
            let now = Instant::now();
            if self
                .map_catalogue_probe
                .is_some_and(|at| now.duration_since(at) < MAP_CATALOGUE_PROBE)
            {
                return None;
            }
            self.map_catalogue_probe = Some(now);
            let inputs =
                frontend_core::walk_map::WalkCatalogueBuildInputs::new(profile, world, ready);
            if self.map_catalogue_failed_inputs.as_ref() == Some(&inputs) {
                return None;
            }
            Some(inputs)
        } else {
            self.map_catalogue_probe = Some(Instant::now());
            Some(frontend_core::walk_map::WalkCatalogueBuildInputs::new(
                profile, world, ready,
            ))
        }
    }

    /// Build the catalogue from the ready inputs (with game data when the
    /// profile is not named), store it, or mark the catalogue unavailable.
    fn finish_catalogue_binding(
        &mut self,
        profile: &BoundProfile,
        world: Arc<NavWorld>,
        ready: Arc<frontend_core::walk_map::WalkReadyCatalogue>,
        failed_inputs: frontend_core::walk_map::WalkCatalogueBuildInputs,
        data: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        let (catalogue, profile_named) =
            match self.core.walk_catalogue_from_ready(profile, world, ready) {
                Ok(result) => result,
                Err(error) => {
                    self.mark_map_catalogue_unavailable(error, failed_inputs);
                    return;
                }
            };
        let has_data = data.is_some();
        let catalogue = match data {
            Some(data) if !profile_named => match catalogue.with_game_data(data) {
                Ok(named) => named,
                Err(error) => {
                    self.mark_map_catalogue_unavailable(error, failed_inputs);
                    return;
                }
            },
            _ => catalogue,
        };
        self.map_catalogue_probe = None;
        self.map_catalogue_failed_inputs = None;
        self.map_catalogue_unavailable = false;
        self.map_catalogue_named = profile_named || has_data;
        self.map_catalogue = Some(Arc::new(catalogue));
    }

    fn refresh_observed_map_services(&mut self, world: Option<Arc<NavWorld>>) {
        self.observed_map_services.clear();
        let Some(world) = world.or_else(crate::picker::pack) else {
            return;
        };
        let Some(name) = self.focused_name() else {
            return;
        };
        let context = self.picker_context(world.as_ref());
        self.observed_map_services = self.core.observed_walk_services(&name, context);
    }

    pub fn map_nav_pack_id(&self) -> Option<nav_planner::contract::PackId> {
        crate::picker::pack()
            .or_else(|| self.core.nav_world())
            .as_deref()
            .and_then(|world| nav_planner::producer::identity(world).ok())
            .map(|identity| identity.pack())
            .or_else(|| self.server_profile().and_then(BoundProfile::nav_pack_id))
            .or_else(|| self.catalogue_nav_pack())
    }

    /// The bound catalogue's pack, when a catalogue is bound.
    fn catalogue_nav_pack(&self) -> Option<nav_planner::contract::PackId> {
        self.map_catalogue
            .as_ref()
            .map(|catalogue| catalogue.nav_pack_id())
    }

    /// Bind commands to the supplied world and current profile generation.
    pub fn picker_context(&self, world: &NavWorld) -> frontend_core::walk_map::WalkMapContext {
        let name = self.focused_name();
        let nav = nav_planner::producer::identity(world)
            .expect("a mapped navigation world must have a pack identity")
            .pack();
        let overlay = self.map_catalogue.as_ref().map(|catalogue| catalogue.key());
        self.core
            .walk_map_context(name.as_deref(), nav, overlay, self.launcher.generation())
    }

    pub fn select_picker_tile(&mut self, world: &NavWorld, requested: Tile) -> Option<Tile> {
        let context = self.picker_context(world);
        self.map_model.bind(context);
        self.map_model.select_tile(world, requested)
    }

    pub fn select_picker_coordinates(
        &mut self,
        world: &NavWorld,
        input: &str,
    ) -> Result<Option<Tile>, frontend_core::walk_map::WalkActionError> {
        let requested = frontend_core::walk_map::WalkMap::parse_coordinates(input)?;
        let target = self.select_picker_tile(world, requested);
        self.map_model
            .set_center([f64::from(requested.x) + 0.5, f64::from(requested.z) + 0.5]);
        Ok(target)
    }

    pub fn select_picker_poi(&mut self, index: usize) -> bool {
        let Some(catalogue) = self.map_catalogue.as_ref() else {
            return false;
        };
        let context = self.picker_context(catalogue.world().as_ref());
        self.map_model.bind(context);
        match self.map_model.select_poi(catalogue, index) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error.to_string());
                false
            }
        }
    }

    pub fn picker_action_available(
        &self,
        world: &NavWorld,
        kind: frontend_core::walk_map::WalkActionKind,
    ) -> Result<Tile, frontend_core::walk_map::WalkActionError> {
        self.core.walk_availability(
            &self.map_model,
            kind,
            self.picker_context(world),
            self.focused_name().as_deref(),
        )
    }

    fn walk_find_options(&mut self) -> FindOptions {
        self.refresh_walk_permissions();
        self.walk_permissions
            .manual_options(self.route_through_zones)
    }

    /// Consume the pending map selection through the typed WalkTo row.
    pub fn confirm_picker_walk(&mut self, world: &NavWorld) -> bool {
        let context = self.picker_context(world);
        let name = self.focused_name();
        let options = self.walk_find_options();
        let origin = name
            .as_deref()
            .and_then(|name| self.core.walk_slot_status(name).origin());
        self.map_desk.stage_walk_to(
            &mut self.map_model,
            context,
            origin,
            options,
            self.route_through_zones,
        );
        let targets = name
            .as_deref()
            .map_or(Targets::Application, Targets::Profile);
        let Some(submitted) = self.submit(OperatorCommand::Map(MapCommand::WalkTo), targets) else {
            return false;
        };
        if let Some(error) = self.core.command_failure(submitted.request()) {
            self.error = Some(error.to_string());
            return false;
        }
        let applied = self
            .core
            .commands()
            .report(submitted.request())
            .is_some_and(Self::report_applied);
        if applied {
            self.route_gen = self.route_gen.wrapping_add(1);
            self.clear_message();
        } else {
            self.error = Some(
                self.core
                    .not_applied_reason(submitted.request(), "WalkTo")
                    .unwrap_or_else(|| String::from("map: WalkTo was not applied")),
            );
        }
        applied
    }

    /// Whether a command report carries a member that completed with Done.
    fn report_applied(report: &frontend_core::command::CommandReport) -> bool {
        report.members().iter().any(|member| {
            matches!(
                member.terminal(),
                Some(api::identity::Settlement::Completed(
                    frontend_core::command::Completion::Done
                ))
            )
        })
    }

    /// Walk every marked bot to the confirmed destination (typed GroupWalk row); each routes
    /// from its own state.
    pub fn confirm_picker_group_walk(&mut self, world: &NavWorld) -> bool {
        let context = self.picker_context(world);
        let options = self.walk_find_options();
        self.map_desk.stage_group_walk(
            &mut self.map_model,
            context,
            options,
            self.route_through_zones,
        );
        let Some(mut submitted) =
            self.submit(OperatorCommand::Map(MapCommand::GroupWalk), Targets::Marked)
        else {
            return false;
        };
        let Some(report) = submitted.take_bulk() else {
            self.error = Some(String::from("map: GroupWalk produced no result"));
            return false;
        };
        let walking = report.done_count();
        if walking > 0 {
            self.route_gen = self.route_gen.wrapping_add(1);
        }
        self.error = Some(
            report
                .brief()
                .publish(&frontend_core::LogTarget::walk(None)),
        );
        walking > 0
    }

    pub fn confirm_picker_teleport(&mut self, world: &NavWorld) -> bool {
        let context = self.picker_context(world);
        let name = self.focused_name();
        let origin = name
            .as_deref()
            .and_then(|name| self.core.walk_slot_status(name).origin());
        self.map_desk
            .stage_teleport(&mut self.map_model, context, origin, FindOptions::default());
        let targets = name.as_deref().map_or(Targets::Selected, Targets::Profile);
        let Some(submitted) = self.submit(OperatorCommand::Map(MapCommand::Teleport), targets)
        else {
            return false;
        };
        if let Some(error) = self.core.command_failure(submitted.request()) {
            self.error = Some(error.to_string());
            return false;
        }
        let applied = self
            .core
            .commands()
            .report(submitted.request())
            .is_some_and(Self::report_applied);
        if applied {
            self.clear_message();
        } else {
            self.error = Some(
                self.core
                    .not_applied_reason(submitted.request(), "Teleport")
                    .unwrap_or_else(|| String::from("map: Teleport was not applied")),
            );
        }
        applied
    }

    /// The focused slot's observed tile `(x, z, level)`; disconnected slots and sentinel values
    /// have no routing origin.
    pub fn focused_tile(&self) -> Option<(i32, i32, i32)> {
        let name = self.focused_name()?;
        self.statuses.get(&name).and_then(|s| s.ready_tile())
    }

    /// The named slot's login-queue place from the shared fleet row, else `None` (a grant,
    /// missing row, or invalid place clears the card).
    pub fn queue_for(&self, name: &str) -> Option<frontend_core::QueuePlace> {
        self.core.fleet_view().row(name).and_then(|row| row.queue())
    }

    /// Whether Log out acts on the focused slot (the shared projection, as Fleet and the TUI use);
    /// `None` without a focus.
    pub fn focused_logout_eligibility(&self) -> Option<frontend_core::LogoutEligibility> {
        let name = self.focused_name()?;
        Some(
            self.core
                .fleet_view()
                .row(&name)
                .map_or(frontend_core::LogoutEligibility::NotLoggedIn, |row| {
                    row.logout_eligibility()
                }),
        )
    }

    /// Whether the focused slot has a scene/player observation safe for game actions.
    pub fn focused_ingame(&self) -> bool {
        let Some(name) = self.focused_name() else {
            return false;
        };
        self.statuses.get(&name).is_some_and(|s| s.ingame())
    }

    /// Generated facts for the bound profile, when the cache identity matches.
    pub fn selected_game_data(&self) -> Option<std::sync::Arc<api::game_data::SelectedGameData>> {
        let profile = self.server_profile()?;
        profile.game_data()
    }
}
