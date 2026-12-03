//! The per-slot frame hook that feeds frames, audio and nav paint.

use super::*;

/// The panel's per-frame client work on every slot: draw gating, nav-debug
/// scene paint, audio, first-world seeding and the `--live` runner.
pub(super) struct PanelFrameHook {
    pub(super) focus: Arc<Mutex<crate::focus::Focus>>,
    pub(super) mainland: Arc<AtomicBool>,
    pub(super) mainland_sent: Arc<Mutex<HashSet<String>>>,
    pub(super) scatter: Arc<AtomicBool>,
    pub(super) live_runner: frontend_core::live::RunnerHandle,
    pub(super) audio: Arc<AudioGate<AudioOut>>,
    pub(super) nav_publish: Arc<Mutex<NavPublishCfg>>,
    pub(super) nav_paint_cache: Mutex<crate::nav_paint_cache::Cache>,
    pub(super) audio_fail: Mutex<Option<(String, Instant)>>,
    pub(super) scatter_template: Option<ProfileTemplate>,
    #[cfg(feature = "scenario-luau")]
    pub(super) slot_frames: Arc<Mutex<HashMap<String, Arc<FrameBuf>>>>,
    /// Per slot: the installed script-route paint and the frames credited.
    #[cfg(feature = "scenario-luau")]
    pub(super) script_paint: Mutex<crate::nav_paint_cache::ScriptPaintCredits>,
}

impl frontend_core::frames::FrameHook for PanelFrameHook {
    fn frame(
        &self,
        client: &mut dyn std::any::Any,
        name: &str,
        frame: &frontend_core::frames::FrameContext<'_>,
    ) {
        let c = client
            .downcast_mut::<Client>()
            .expect("panel slots run the client this panel links");
        let Self {
            focus,
            mainland,
            mainland_sent,
            scatter,
            audio,
            live_runner,
            nav_publish,
            nav_paint_cache,
            audio_fail,
            scatter_template,
            #[cfg(feature = "scenario-luau")]
            slot_frames,
            #[cfg(feature = "scenario-luau")]
            script_paint,
        } = self;
        if frame.walk_cancelled() {
            nav_paint_cache
                .lock()
                .expect("nav_paint_cache lock is never poisoned")
                .invalidate(name);
        }
        let session_boundary = frame.session_boundary();
        if session_boundary
            && focus
                .lock()
                .expect("focus lock is never poisoned")
                .focused
                .as_deref()
                == Some(name)
        {
            frame.mark_walk_clear();
        }
        if session_boundary {
            nav_paint_cache
                .lock()
                .expect("nav_paint_cache lock is never poisoned")
                .invalidate(name);
        }
        // Flat model: every slot is a full Client; draw gates the
        // slot's renderer per the wall policy (focused always,
        // members when only-render-selected is off).
        let (focused, draw) = {
            let f = focus.lock().expect("focus lock is never poisoned");
            (f.focused.clone(), draw_for_slot(&f, name))
        };
        c.set_draw(draw);
        // A File walk's nav paint counts only frames the renderer painted
        // after the script-route paint was installed: credit those first.
        #[cfg(feature = "scenario-luau")]
        let frame_generation = slot_frames
            .lock()
            .expect("slot_frames lock is never poisoned")
            .get(name)
            .map(|pixels| pixels.generation());
        #[cfg(feature = "scenario-luau")]
        if let Some((route, frames)) = frame_generation.and_then(|generation| {
            script_paint
                .lock()
                .expect("script_paint lock is never poisoned")
                .painted(name, generation)
        }) {
            frame.note_script_route_painted(route, frames);
        }
        // Nav-debug scene paint: only the focused drawing slot
        // publishes; a slot that stops drawing stores None so a
        // stale paint cannot linger. Flags demand is owned solely by
        // the focused slot so a non-drawing peer never loads or drops
        // the shared sidecar out from under the drawer.
        let (layers, settings_generation) = {
            let publish = nav_publish
                .lock()
                .expect("nav_publish lock is never poisoned");
            (Arc::clone(&publish.settings), publish.generation)
        };
        let is_focused = focused.as_deref() == Some(name);
        let drawing = is_focused && draw;
        let walk = frame.walk_route();
        match crate::picker::pack() {
            Some(world) => {
                let here = c.local_player.as_ref().map(|lp| WorldTile {
                    x: c.map_build_base_x + lp.route_x[0],
                    z: c.map_build_base_z + lp.route_z[0],
                    level: 0,
                });
                retire_client_trail(c, here);
                // Run orb (varp 173 / 274 overlay), not the run animation.
                let run_on = c.run_enabled();
                let active = drawing && c.nav_debug_drawable();
                let camera = drawing
                    && layers.camera_follow
                    && here.is_some()
                    && c.shell.key_held[1] != 1
                    && c.shell.key_held[2] != 1;
                let previous = nav_paint_cache
                    .lock()
                    .expect("nav_paint_cache lock is never poisoned")
                    .last_frame(name);
                let base_facts = crate::nav_paint_cache::Facts {
                    settings_generation,
                    active,
                    base_x: c.map_build_base_x,
                    base_z: c.map_build_base_z,
                    here,
                    route: 0,
                    click: None,
                    trail: crate::nav_paint_cache::trail_fingerprint(&c.try_move_path),
                    run_on,
                };
                let base_x = c.map_build_base_x;
                let base_z = c.map_build_base_z;
                let flags_owner = is_focused || focused.is_none();
                update_nav_debug_flags(flags_owner, active, &layers);
                let (facts, camera_yaw, candidate, script_drawn) =
                    live_runner.with_route_for(name, |driven, live_route, live_aim| {
                        frame.with_script_route(|script_route| {
                            let (route, click) = live_or_walk_paint(
                                driven,
                                (live_route, live_aim),
                                (walk.0.as_ref(), walk.1),
                                script_route,
                            );
                            let facts = crate::nav_paint_cache::Facts {
                                route: scene_route_fingerprint(route.as_ref()),
                                click,
                                ..base_facts
                            };
                            let changed = previous != Some(facts);
                            let route_path = route.as_ref().map(ScenePaintRoute::projection);
                            let camera_yaw = if camera {
                                camera_path_yaw(&world, route_path, here)
                            } else {
                                None
                            };
                            let candidate = if changed {
                                active.then(|| {
                                    try_build_nav_debug_paint(
                                        &world,
                                        NavPaintFacts {
                                            route: route_path,
                                            here,
                                            trail: &c.try_move_path,
                                            run_on,
                                            click,
                                        },
                                        &layers,
                                        SceneBounds { base_x, base_z },
                                    )
                                })
                            } else {
                                None
                            };
                            let script_drawn = matches!(route, Some(ScenePaintRoute::Script(_)))
                                && candidate.as_ref().is_some_and(|result| {
                                    result
                                        .as_ref()
                                        .is_ok_and(|(paint, _)| !paint.path.is_empty())
                                });
                            (facts, camera_yaw, candidate, script_drawn)
                        })
                    });
                // The route borrow and the process-wide navs lock end above.
                if camera {
                    apply_path_camera(c, camera_yaw);
                }
                let installed =
                    publish_nav_debug_paint(c, name, focus, nav_paint_cache, facts, candidate);
                #[cfg(feature = "scenario-luau")]
                if installed {
                    let route = frame_generation
                        .filter(|_| script_drawn)
                        .and_then(|_| frame.script_route_request());
                    script_paint
                        .lock()
                        .expect("script_paint lock is never poisoned")
                        .installed(name, route, frame_generation.unwrap_or_default());
                }
                #[cfg(not(feature = "scenario-luau"))]
                let _ = (installed, script_drawn);
            }
            None => {
                nav_paint_cache
                    .lock()
                    .expect("nav_paint_cache lock is never poisoned")
                    .invalidate(name);
                #[cfg(feature = "scenario-luau")]
                script_paint
                    .lock()
                    .expect("script_paint lock is never poisoned")
                    .forget(name);
                c.set_nav_debug_paint(None);
            }
        }
        // Sound follows the applied client mode, not the queued setting.
        // The open closure runs on this slot's client-owning thread.
        let change = audio.frame(name, focused.as_deref(), !c.config.lowmem, || {
            let now = Instant::now();
            if let Some((who, at)) = audio_fail
                .lock()
                .expect("audio_fail lock is never poisoned")
                .as_ref()
            {
                if who == name && now.duration_since(*at) < AUDIO_OPEN_RETRY {
                    return None;
                }
            }
            match AudioOut::try_open(c.midi.clone(), c.waves.clone(), c.fade.clone()) {
                Ok(out) => {
                    *audio_fail
                        .lock()
                        .expect("audio_fail lock is never poisoned") = None;
                    slot_log(
                        name,
                        Level::Info,
                        &format!("audio: speaker open ({} Hz)", out.sample_rate),
                    );
                    Some(out)
                }
                Err(e) => {
                    *audio_fail
                        .lock()
                        .expect("audio_fail lock is never poisoned") =
                        Some((name.to_string(), now));
                    slot_log(name, Level::Warn, &format!("audio: {e}"));
                    None
                }
            }
        });
        if change == AudioChange::Closed {
            slot_log(name, Level::Info, "audio: speaker closed");
        }
        if c.ingame
            && c.scene_state == 2
            && seed_on_first_world(c.last_login_reconnect)
            && mainland_sent
                .lock()
                .expect("mainland_sent lock is never poisoned")
                .insert(name.to_string())
        {
            if scatter.load(Ordering::Relaxed) {
                let t = scatter_template.as_ref().map_or_else(
                    || frontend_core::launch::default_scatter_tile_for(c.login_uid),
                    |template| template.scatter_tile_for(c.login_uid),
                );
                api::interact::seed_at(c, t.level, t.x, t.z);
                slot_log(
                    name,
                    Level::Info,
                    &format!("scatter seed {} {} {}", t.level, t.x, t.z),
                );
            } else if mainland.load(Ordering::Relaxed) {
                api::interact::mainland_hop(c);
                slot_log(name, Level::Info, "mainland hop queued");
            }
        }
    }
}
