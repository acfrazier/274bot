//! The per-frame pump of the TUI session.

use super::*;

impl TuiSession {
    /// Copy the focused slot's views into the app and poll the runner.
    pub(super) fn pump(&mut self, app: &mut TuiApp) {
        self.pump_startup(app);
        #[cfg(feature = "memory-profile")]
        self.pump_memory_profile(app);
        self.pump_core(app);
        let list_changed = self.sync_fleet_members(app);
        self.sync_restart_badges(app, list_changed);
        self.project_focus(app);
        self.stage_browse_pick(app);
        let focused = app.focused_name();
        self.sync_focus_heading(app, focused.as_deref());
        self.bind_settings_profile(app, focused.as_deref());
        self.pump_write_and_cards(app);
        self.pump_param_schema(app);
        self.pump_quester_zones(app);
        self.pump_params_state(app);
        self.pump_map(app);
        self.pump_focused_slot(app, focused.as_deref());
        self.pump_settings_and_settles(app);
        if app.map_bake_dirty {
            self.persist_map_bake(app);
            app.map_bake_dirty = false;
        }
        self.persist_look(app);
    }

    fn pump_startup(&mut self, app: &mut TuiApp) {
        self.expire_error(app, Instant::now());
        self.clear_resolved_error(app);
        self.prune_startup_targets();
        self.poll_preferences(app);
        let startup_pending = self.startup_default_pending || !self.startup_profiles.is_empty();
        if startup_pending && self.core.prepare_startup() {
            self.names = self.core.profile_names();
            if self.startup_default_pending {
                self.queue_default_startup();
            }
            self.apply_startup_requests();
        }
        self.core.project_startup_error(&mut app.error);
        if app.preferences_refused.as_deref() != self.core.preference_error() {
            app.preferences_refused = self.core.preference_error().map(str::to_owned);
        }
        self.project_walk_globals(app);
        self.project_manual_walk_pause(app);
        self.project_pvp_start_fights(app);
        self.project_quester_paths(app);
    }

    #[cfg(feature = "memory-profile")]
    fn pump_memory_profile(&mut self, app: &mut TuiApp) {
        if let Some(index) = self.memory.as_ref().map(|run| run.focus_index()) {
            app.focused = Some(index);
            let moved = self
                .memory
                .as_ref()
                .map(|run| run.names()[index].as_str())
                .filter(|name| self.core.selected() != Some(*name))
                .map(str::to_owned);
            if let Some(name) = moved {
                self.focus(&name);
            }
        }
        if let Some(run) = self.memory.as_mut() {
            match run.poll(&self.core) {
                Ok(true) => {
                    restore_terminal();
                    eprintln!("PASS: memory tui observation complete");
                    exit_after_work_shutdown(0);
                }
                Ok(false) => {}
                Err(error) => {
                    restore_terminal();
                    api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "FAIL: memory tui: {error}");
                    exit_after_work_shutdown(1);
                }
            }
        }
    }

    fn pump_core(&mut self, app: &mut TuiApp) {
        self.core.poll();
        self.pump_tutorial(app);
        self.refresh_session_log_status(app);
        app.settings_state.preferences_pending = self.core.preferences_pending();
        self.poll_scripts(app);
        #[cfg(feature = "js")]
        self.project_profile_import(app);
    }

    fn sync_fleet_members(&mut self, app: &mut TuiApp) -> bool {
        let members = self.core.members();
        let names_changed = app.names.as_slice() != members;
        if names_changed {
            app.names.truncate(members.len());
            let kept = app.names.len();
            app.names.clone_from_slice(&members[..kept]);
            app.names.extend_from_slice(&members[kept..]);
        }
        let ids_changed = app.profile_ids.len() != members.len()
            || members.iter().enumerate().any(|(index, name)| {
                let identity = self.core.profile_identity_or_synthetic(name);
                app.profile_ids.get(index).copied() != Some(identity)
            });
        if ids_changed {
            app.profile_ids.clear();
            app.profile_ids.extend(
                members
                    .iter()
                    .map(|name| self.core.profile_identity_or_synthetic(name)),
            );
        }
        names_changed || ids_changed
    }

    fn sync_restart_badges(&mut self, app: &mut TuiApp, list_changed: bool) {
        let restart_generation = self.scripts.restart_generation();
        if restart_generation != app.restart_badge_generation || list_changed {
            app.restart_badges.clear();
            for (name, identity) in app.names.iter().zip(app.profile_ids.iter().copied()) {
                if self.scripts.has_restart_badge(name) {
                    app.restart_badges.insert(identity);
                }
            }
            app.restart_badge_generation = restart_generation;
        }
    }

    fn project_focus(&mut self, app: &mut TuiApp) {
        let selected = self.core.selected();
        app.focused = match selected {
            Some(name) => app.names.iter().position(|n| n == name),
            None => None,
        };
        self.copy_projection(app);
        app.memory = app
            .focused_name()
            .and_then(|name| self.core.memory_status(&name));
    }

    fn stage_browse_pick(&mut self, app: &mut TuiApp) {
        if !std::mem::take(&mut app.browse_changed) {
            return;
        }
        let focused = self.last_focused.clone();
        let selection = app.script_sel.as_ref().map(ScriptChoice::duplicate);
        let (Some(name), Some(selection)) = (focused, selection) else {
            return;
        };
        self.scripts.stage_browse_pick(selection);
        if let Err(error) =
            self.submit_with(app, OperatorCommand::PickBrowseCard, Targets::Application)
        {
            app.error = Some(error);
            return;
        }
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::SelectScriptCard,
            Targets::Profile(&name),
        ) {
            app.error = Some(error);
        }
    }

    fn sync_focus_heading(&mut self, app: &mut TuiApp, focused: Option<&str>) {
        if self.last_focused.as_deref() == focused {
            return;
        }
        self.last_focused = focused.map(str::to_owned);
        if self.map_catalogue_unavailable {
            self.release_map_catalogue();
            if app.map_active {
                app.map_catalogue_status = MapCatalogueStatus::ReadingCache;
                app.map_coverage = "coverage: reading cache".into();
            }
        }
        let heading = focused.and_then(|n| self.scripts.heading(&self.core, n));
        #[cfg(feature = "js")]
        if heading_is_catalog(heading.as_ref()) {
            self.fill_rs2b0t_cards_once(app);
        }
        app.script_sel = heading;
        if !app.settings_state.open {
            app.settings = focused
                .and_then(|n| self.core.profile(n))
                .map(|p| p.settings_draft())
                .unwrap_or_default();
        }
    }

    fn bind_settings_profile(&mut self, app: &mut TuiApp, focused: Option<&str>) {
        let profile_to_bind = if app.settings_state.open && app.settings_profile.is_none() {
            focused.map(str::to_owned)
        } else {
            None
        };
        if let Some(name) = profile_to_bind {
            app.settings = self
                .core
                .profile(&name)
                .map(|p| p.settings_draft())
                .unwrap_or_default();
            app.settings_title = format!("{} — {name}", crate::settings::TITLE);
            app.settings_profile = Some(name.clone());
            app.settings_dirty = false;
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::OpenProfileForm,
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
        }
        app.settings_memory = app
            .settings_profile
            .as_deref()
            .and_then(|name| self.core.memory_status(name));
    }

    fn pump_write_and_cards(&mut self, app: &mut TuiApp) {
        let mut write_failed = false;
        for failure in self.core.take_write_failures() {
            app.error = Some(failure.to_string());
            write_failed = true;
        }
        if write_failed && app.params_state.open {
            self.refresh_params_bag(app);
        }
        self.refresh_background_notice(app, Instant::now());
        app.script_cards = self
            .scripts
            .browse_cards_marked()
            .map(|(card, shared_name)| {
                let mut row = BrowseCard::from_core(card, shared_name);
                row.filter_match = card.matches_filter(&app.browse_filter);
                row
            })
            .collect();
        app.script_card_choices = app
            .script_cards
            .iter()
            .zip(self.scripts.browse_cards())
            .map(|(row, card)| card_choice(row, card))
            .collect();
        #[cfg(feature = "js")]
        self.refresh_failure_rows(app);
        let present = categories_present(&app.script_cards);
        let order = resolve_category_order(&self.script_category_order, &present);
        if order != self.script_category_order {
            self.script_category_order = order;
        }
        app.script_category_order = self.script_category_order.clone();
        #[cfg(feature = "js")]
        {
            app.catalog_import_deferred = self.scripts.catalog_import_deferred().unwrap_or(false);
            app.open_browse_after_import();
        }
    }

    fn pump_param_schema(&mut self, app: &mut TuiApp) {
        app.params_unavailable = None;
        match app.script_sel.as_ref() {
            Some(sel) => {
                if let Some(id) = sel.compiled_id() {
                    match self.scripts.compiled_schema(
                        &self.core,
                        app.focused_name().as_deref(),
                        id,
                    ) {
                        frontend_core::scripts::SchemaView::Ready { fields, .. } => {
                            app.params_schema.copy_from(fields);
                        }
                        frontend_core::scripts::SchemaView::Unavailable(reason) => {
                            app.params_schema.clear();
                            app.params_unavailable = Some(reason);
                        }
                    }
                } else if let Some(card) = self.scripts.browse_card(sel) {
                    app.params_schema.copy_from(card.schema());
                } else {
                    app.params_schema.clear();
                    app.params_unavailable = Some("script parameters unavailable");
                }
            }
            None => app.params_schema.clear(),
        }
    }

    fn pump_quester_zones(&mut self, app: &mut TuiApp) {
        let zone_view_changed = match app.script_sel.as_ref().and_then(ScriptChoice::compiled_id) {
            Some(frontend_core::scripts::CompiledCardId::QUESTER) => {
                let profile = self.core.selected();
                self.scripts
                    .refresh_quester_start_zones(&self.core, profile)
            }
            _ => self.scripts.clear_quester_start_zones(),
        };
        app.set_quester_start_zone_view(self.scripts.shared_quester_start_zone_view());
        if zone_view_changed {
            app.quester_start_zone_scroll = 0;
        }
    }

    fn pump_params_state(&mut self, app: &mut TuiApp) {
        if app.params_state.open && app.params_schema.as_ref().is_empty() {
            app.params_state.open = false;
        }
        self.refresh_params_errors(app);
        #[cfg(feature = "js")]
        {
            app.rs2b0t_catalog_open = self.rs2b0t_catalog_open;
            app.script_load_last_dir = self.script_load_last_dir.clone();
            if !app.rs2b0t_catalog_open {
                app.rs2b0t_catalog_dir = self.rs2b0t_catalog_dir.clone();
            } else {
                self.rs2b0t_catalog_dir.clone_from(&app.rs2b0t_catalog_dir);
            }
        }
    }

    fn pump_map(&mut self, app: &mut TuiApp) {
        app.world = self.core.nav_world();
        app.map_reach = if app.map_active && app.map.layers.reach {
            self.bound().and_then(|profile| {
                let world = app.world.as_ref()?;
                let bound = profile.world()?;
                if !Arc::ptr_eq(world, &bound) {
                    return None;
                }
                profile.walk_reach_source()?.get()
            })
        } else {
            None
        };
        app.refresh();
        self.bind_map_context(app);
        if app.map_active {
            self.poll_map_demand(app);
            app.refresh_walk_send(|name| self.core.walk_slot_status(name));
        }
    }

    fn pump_focused_slot(&mut self, app: &mut TuiApp, focused: Option<&str>) {
        self.core
            .set_scene_demand(focused.filter(|_| app.scene_wanted()));
        let Some(name) = focused else {
            clear_unfocused(app);
            return;
        };
        let show_game_chat = app.chat_data.show_game_chat;
        let read = self
            .core
            .with_slot_snapshot(name, |s| self.project_slot_view(app, s, show_game_chat));
        if read.is_none() {
            clear_slot_projection(app, show_game_chat);
        }
        self.project_slot_extras(app, name);
    }

    fn project_slot_view(
        &self,
        app: &mut TuiApp,
        s: &api::snapshot::GameSnapshot,
        show_game_chat: bool,
    ) {
        app.chat_data = chat_data_from(s);
        app.chat_data.show_game_chat = show_game_chat;
        app.inv_items = inventory_rows(s);
        app.inv_objs = inventory_objs(s);
        app.stats_rows = stat_rows(s);
        let here = app.here;
        app.locs_near = near_locations(s, here);
        if app.scene_wanted() {
            app.scene.absorb(s, Instant::now());
        } else {
            app.scene.release();
        }
        if app.map_radar_visible() {
            app.radar.copy_actors(
                s.npcs(),
                s.players(),
                s.local_player(),
                Some(i32::from(app.map.plane)),
            );
        }
        if app.minimap_visible() {
            let level = app.here.map_or(i32::from(app.map.plane), |here| here.level);
            app.minimap_radar
                .copy_actors(s.npcs(), s.players(), s.local_player(), Some(level));
        }
        if app.map_active {
            if let Some(context) = self.map_context(app) {
                match frontend_core::walk_map::observed_walk_services(s, context) {
                    Ok(records) => app.map_observed = records,
                    Err(_) => app.map_observed.clear(),
                }
            } else {
                app.map_observed.clear();
            }
        }
    }

    fn project_slot_extras(&mut self, app: &mut TuiApp, name: &str) {
        app.chat_data.script_paint = self.core.script_paint(name);
        if app.chat_data.script_paint.is_none() {
            app.chat_data.show_game_chat = false;
        }
        app.route = self.core.manual_walk_route(name);
        let walk_cleared = self.core.take_walk_clear();
        if std::mem::take(&mut self.walk_reset) || walk_cleared {
            app.walk_dest = None;
        }
        if self.core.has_play() {
            app.script_state = self.core.script_state(name);
        }
        app.script_queued = self.scripts.start_waiting(name);
        if let Some(refusal) = self.core.take_wire_refusals(name).pop() {
            app.error = Some(refusal);
        }
        app.sync_interaction();
    }

    fn pump_settings_and_settles(&mut self, app: &mut TuiApp) {
        if app.settings_dirty {
            self.persist_settings(app);
            app.settings_dirty = false;
        }
        if !app.settings_state.open && app.settings_profile.take().is_some() {
            app.settings_memory = None;
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::CloseProfileForm(frontend_core::command::FormClose::Form),
                Targets::Application,
            ) {
                app.error = Some(error);
            }
        }
        if matches!(app.modal, Some(Modal::NewProfile(_))) || self.new_profile_pending.is_some() {
            self.settle_new_profile(app);
            return;
        }
        for settled in app.settings_save.settle(&mut self.core) {
            let Some(failed) = settled.as_failed() else {
                continue;
            };
            if !failed.same_form() {
                continue;
            }
            if let Some(saved) = app
                .settings_profile
                .as_deref()
                .and_then(|name| self.core.profile(name))
            {
                app.settings = saved.settings_draft();
            }
        }
    }
}

#[cfg(feature = "js")]
fn heading_is_catalog(heading: Option<&ScriptChoice>) -> bool {
    let Some(sel) = heading else {
        return false;
    };
    sel.loaded_card()
        .is_some_and(|(source, _)| source == CardSource::Catalog)
}

fn card_choice(row: &BrowseCard, card: frontend_core::scripts::BrowseCard<'_>) -> ScriptChoice {
    card_selection(row).unwrap_or_else(|| card.selection())
}

fn inventory_rows(snapshot: &api::snapshot::GameSnapshot) -> Vec<(String, i32)> {
    snapshot
        .inventory()
        .iter()
        .map(|item| {
            let name = item.def.name.as_deref().unwrap_or("?");
            (name.to_string(), item.count)
        })
        .collect()
}

fn inventory_objs(snapshot: &api::snapshot::GameSnapshot) -> Vec<(i32, i32)> {
    snapshot
        .inventory()
        .iter()
        .map(|item| (item.def.id, item.count))
        .collect()
}

fn stat_rows(snapshot: &api::snapshot::GameSnapshot) -> Vec<(String, i32)> {
    snapshot
        .stats()
        .iter()
        .filter(|stat| stat.used)
        .map(|stat| (stat.name.clone(), stat.effective))
        .collect()
}

fn near_distance(loc: &api::snapshot::LocView, here: Option<api::WorldTile>) -> i32 {
    match here {
        Some(h) => (loc.tile.x - h.x).abs().max((loc.tile.z - h.z).abs()),
        None => loc.distance,
    }
}

fn near_locations(
    snapshot: &api::snapshot::GameSnapshot,
    here: Option<api::WorldTile>,
) -> Vec<(i32, String)> {
    let mut rows: Vec<(i32, String)> = snapshot
        .locs()
        .iter()
        .filter_map(|loc| {
            let name = loc.name.as_deref()?.to_string();
            Some((near_distance(loc, here), name))
        })
        .collect();
    rows.sort_by_key(|(distance, _)| *distance);
    rows.truncate(3);
    rows
}

fn clear_slot_projection(app: &mut TuiApp, show_game_chat: bool) {
    app.chat_data = ChatData::default();
    app.chat_data.show_game_chat = show_game_chat;
    app.inv_items.clear();
    app.inv_objs.clear();
    app.stats_rows.clear();
    app.locs_near.clear();
    app.map_observed.clear();
    app.radar.clear_actors();
    app.minimap_radar.clear_actors();
    app.scene.release();
}

fn clear_unfocused(app: &mut TuiApp) {
    app.script_queued = false;
    if app.map_active {
        app.map_observed.clear();
    }
    app.radar.clear_actors();
    app.minimap_radar.clear_actors();
    app.scene.release();
}
