//! The per-frame pump of the TUI session.

use super::*;

impl TuiSession {
    /// Copy the focused slot's views into the app and poll the runner.
    pub(super) fn pump(&mut self, app: &mut TuiApp) {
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
        // A startup refusal shows its path and cause on the message line
        // until it clears; the settings popup keeps the preferences refusal
        // in full while it stands (the line cuts it).
        self.core.project_startup_error(&mut app.error);
        if app.preferences_refused.as_deref() != self.core.preference_error() {
            app.preferences_refused = self.core.preference_error().map(str::to_owned);
        }
        self.project_walk_globals(app);
        self.project_manual_walk_pause(app);
        self.project_pvp_start_fights(app);
        self.project_quester_paths(app);
        // The benchmark's focus follows its run: select the member it
        // moved to.
        #[cfg(feature = "memory-profile")]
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
        #[cfg(feature = "memory-profile")]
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

        // Start/Stop return before the isolate is up or reaped. A slot that
        // is offline or queued for login has no observe of its own, so the
        // core resolves every slot (and advances removals), then the TUI
        // commits the Starts that settled.
        self.core.poll();
        self.pump_tutorial(app);
        self.refresh_session_log_status(app);
        app.settings_state.preferences_pending = self.core.preferences_pending();
        self.poll_scripts(app);
        #[cfg(feature = "js")]
        self.project_profile_import(app);

        // The strip is the fleet: a removed member leaves it at once (its
        // worker may still be logging out). Both copies reuse the app's
        // buffers, so a steady pump allocates nothing here.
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
        let restart_generation = self.scripts.restart_generation();
        if restart_generation != app.restart_badge_generation || names_changed || ids_changed {
            app.restart_badges.clear();
            for (name, identity) in app.names.iter().zip(app.profile_ids.iter().copied()) {
                if self.scripts.has_restart_badge(name) {
                    app.restart_badges.insert(identity);
                }
            }
            app.restart_badge_generation = restart_generation;
        }
        app.focused = self
            .core
            .selected()
            .and_then(|selected| app.names.iter().position(|n| n == selected));
        self.copy_projection(app);
        // The status pane follows the focused slot. The settings popup has
        // a separate value below because it stays bound across focus changes.
        app.memory = app
            .focused_name()
            .and_then(|name| self.core.memory_status(&name));
        // A Browse pick is the pending selection of the profile whose
        // heading it replaced.
        if std::mem::take(&mut app.browse_changed) {
            let focused = self.last_focused.clone();
            let selection = app.script_sel.as_ref().map(ScriptChoice::duplicate);
            if let (Some(name), Some(selection)) = (focused, selection) {
                self.scripts.stage_browse_pick(selection);
                if let Err(error) =
                    self.submit_with(app, OperatorCommand::PickBrowseCard, Targets::Application)
                {
                    app.error = Some(error);
                } else if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::SelectScriptCard,
                    Targets::Profile(&name),
                ) {
                    app.error = Some(error);
                }
            }
        }
        // The script heading follows the focused profile: reload when the
        // focus changes (a fresh focus must not carry its script draft).
        // The settings popup stays bound to the profile it was opened for:
        // a focus change never closes it or rewrites its buffers.
        let focused = app.focused_name();
        if self.last_focused.as_deref() != focused.as_deref() {
            self.last_focused.clone_from(&focused);
            if self.map_catalogue_unavailable {
                self.release_map_catalogue();
                if app.map_active {
                    app.map_catalogue_status = MapCatalogueStatus::ReadingCache;
                    app.map_coverage = "coverage: reading cache".into();
                }
            }
            let heading = focused
                .as_deref()
                .and_then(|n| self.scripts.heading(&self.core, n));
            #[cfg(feature = "js")]
            if heading.as_ref().is_some_and(|sel| {
                sel.loaded_card()
                    .is_some_and(|(source, _)| source == CardSource::Catalog)
            }) {
                self.fill_rs2b0t_cards_once(app);
            }
            app.script_sel = heading;
            if !app.settings_state.open {
                app.settings = focused
                    .as_deref()
                    .and_then(|n| self.core.profile(n))
                    .map(|p| p.settings_draft())
                    .unwrap_or_default();
            }
        }
        let profile_to_bind = if app.settings_state.open && app.settings_profile.is_none() {
            focused.as_deref().map(str::to_owned)
        } else {
            None
        };
        if let Some(name) = profile_to_bind {
            // Freshly opened: bind the focused profile and load its row;
            // later focus changes keep this binding and its buffers.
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

        let mut write_failed = false;
        for failure in self.core.take_write_failures() {
            app.error = Some(failure.to_string());
            write_failed = true;
        }
        if write_failed && app.params_state.open {
            // A failed write rolled the profile back: show what is saved.
            self.refresh_params_bag(app);
        }
        self.refresh_background_notice(app, Instant::now());
        // The script pane's Browse picker lists library cards with registry fields.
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
            .map(|(row, card)| card_selection(row).unwrap_or_else(|| card.selection()))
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
        }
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
        // The map paints `Play`'s packed collision, not the live loc
        // snapshot. Copy the session world each pump (an `Arc` clone)
        // so a loaded pack is not stuck behind the empty-state title.
        app.world = self.core.nav_world();
        // This is the UI loop, not a client's snapshot/tick thread. The first
        // explicit reach-layer request decodes the already verified sidecar.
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

        if let Some(name) = &focused {
            // The paint-as-chat toggle is operator state: rebuild the
            // pane data without losing it across pumps.
            let show_game_chat = app.chat_data.show_game_chat;
            // Borrow the focused slot's snapshot under the lock and copy
            // the small views the panes need (GameSnapshot is not Clone).
            let read = self.core.with_slot_snapshot(name, |s| {
                app.chat_data = chat_data_from(s);
                app.chat_data.show_game_chat = show_game_chat;
                app.inv_items = s
                    .inventory()
                    .iter()
                    .map(|i| (i.def.name.clone().unwrap_or_else(|| "?".into()), i.count))
                    .collect();
                app.stats_rows = s
                    .stats()
                    .iter()
                    .filter(|st| st.used)
                    .map(|st| (st.name.clone(), st.effective))
                    .collect();
                let here = app.here;
                app.locs_near = s
                    .locs()
                    .iter()
                    .filter_map(|l| {
                        let name = l.name.as_deref()?.to_string();
                        let d = here
                            .map(|h| (l.tile.x - h.x).abs().max((l.tile.z - h.z).abs()))
                            .unwrap_or(l.distance);
                        Some((d, name))
                    })
                    .collect();
                app.locs_near.sort_by_key(|(d, _)| *d);
                app.locs_near.truncate(3);
                if app.radar_visible() {
                    app.radar.copy_actors(
                        s.npcs(),
                        s.players(),
                        s.local_player(),
                        Some(i32::from(app.map.plane)),
                    );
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
            });
            if read.is_none() {
                // A slot with no published snapshot must not show the
                // previous focused slot's chat / inventory.
                app.chat_data = ChatData::default();
                app.chat_data.show_game_chat = show_game_chat;
                app.inv_items.clear();
                app.stats_rows.clear();
                app.locs_near.clear();
                app.map_observed.clear();
                app.radar.clear_actors();
            }
            // The script's paint frame rides the status row (copied from
            // the isolate each observe); the chat pane shows it in place
            // of the game chat while it is non-empty.
            app.chat_data.script_paint = self.core.script_paint(name);
            // Stop drops the isolate (and its paint with it); reset the
            // operator's game-chat toggle when no paint is showing so a
            // fresh Start shows the new paint by default instead of
            // hiding it until `p` again.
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
        } else {
            app.script_queued = false;
            if app.map_active {
                app.map_observed.clear();
            }
            app.radar.clear_actors();
        }
        if app.settings_dirty {
            self.persist_settings(app);
            app.settings_dirty = false;
        }
        // A closed popup lets go of its profile only once its last edit
        // persisted there; a persist still in flight then never shows in a
        // later popup.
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
        // `Saved <name>.` or the failure shows only on the popup the persist
        // came from (a failed write rolled it back to saved state). The New
        // profile overlay settles its own form while open — the two forms
        // are never open at once.
        if matches!(app.modal, Some(Modal::NewProfile(_))) || self.new_profile_pending.is_some() {
            self.settle_new_profile(app);
        } else {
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
        if app.map_bake_dirty {
            self.persist_map_bake(app);
            app.map_bake_dirty = false;
        }
    }
}
