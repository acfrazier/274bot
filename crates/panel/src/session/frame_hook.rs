//! The per-slot frame hook that feeds frames, audio and nav paint.

use super::*;

/// The panel's per-frame client work on every slot: draw gating, nav-debug
/// scene paint, audio, first-world seeding and the `--live` runner.
pub(super) struct PanelFrameHook {
    pub(super) focus: Arc<Mutex<crate::focus::Focus>>,
    pub(super) mainland: Arc<AtomicBool>,
    pub(super) mainland_sent: Arc<Mutex<HashSet<String>>>,
    pub(super) scatter: Arc<AtomicBool>,
    #[cfg(feature = "live-harness")]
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

/// One frame's nav-paint inputs for a single slot.
struct SlotNavPaintFrame<'a> {
    client: &'a mut Client,
    name: &'a str,
    frame: &'a frontend_core::frames::FrameContext<'a>,
    walk: (Option<Arc<Route>>, Option<WorldTile>, Option<u64>),
    focused: &'a Option<String>,
    draw: bool,
    layers: &'a NavSettings,
    settings_generation: u64,
    world: &'a Arc<NavWorld>,
    /// This slot's script-route paint generation, when the Luau scenario
    /// runtime credits painted frames.
    #[cfg(feature = "scenario-luau")]
    frame_generation: Option<u64>,
}

/// Facts the frame computes before route projection.
struct NavPaintPrep {
    camera: bool,
    active: bool,
    base_facts: crate::nav_paint_cache::Facts,
    previous: Option<crate::nav_paint_cache::Facts>,
    here: Option<WorldTile>,
    run_on: bool,
    base_x: i32,
    base_z: i32,
}

/// One frame's projected nav-paint outcome: facts, camera yaw, candidate
/// and whether the script route drew.
type NavPaintProjection = (
    crate::nav_paint_cache::Facts,
    Option<i32>,
    Option<Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>>,
    bool,
);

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
        if frame.walk_cancelled() {
            self.invalidate_slot_paint(name);
        }
        let session_boundary = frame.session_boundary();
        self.mark_boundary_walk_clear(frame, session_boundary, name);
        if session_boundary {
            self.invalidate_slot_paint(name);
        }
        let (focused, world_wanted, draw) = {
            let f = self.focus.lock().expect("focus lock is never poisoned");
            (
                f.focused.clone(),
                world_wanted_for_slot(&f, name),
                draw_for_slot(&f, name),
            )
        };
        c.set_render_world_wanted(world_wanted);
        c.set_draw(draw);
        let (layers, settings_generation) = self.nav_publish_config();
        let walk = frame.walk_route();
        #[cfg(feature = "scenario-luau")]
        let frame_generation = self.credit_script_frames(frame, name);
        match crate::picker::pack() {
            Some(world) => {
                let mut paint = SlotNavPaintFrame {
                    client: c,
                    name,
                    frame,
                    walk,
                    focused: &focused,
                    draw,
                    layers: &layers,
                    settings_generation,
                    world: &world,
                    #[cfg(feature = "scenario-luau")]
                    frame_generation,
                };
                self.paint_slot_nav_debug(&mut paint);
            }
            None => {
                self.invalidate_slot_paint(name);
                #[cfg(feature = "scenario-luau")]
                self.forget_slot_paint(name);
                c.set_nav_debug_paint(None);
            }
        }
        let change = self.audio_gate_frame(name, &focused, c);
        if change == AudioChange::Closed {
            slot_log(name, Level::Info, "audio: speaker closed");
        }
        self.seed_first_world_once(c, name);
    }
}

impl PanelFrameHook {
    fn seed_first_world_once(&self, c: &mut Client, name: &str) {
        if c.ingame()
            && c.scene_state() == 2
            && seed_on_first_world(c.last_login_reconnect())
            && self
                .mainland_sent
                .lock()
                .expect("mainland_sent lock is never poisoned")
                .insert(name.to_string())
        {
            self.seed_first_world(c, name);
        }
    }

    /// Drop this slot's cached paint; the world or route changed under it.
    fn invalidate_slot_paint(&self, name: &str) {
        self.nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .invalidate(name);
    }

    /// Mark the front end's walk destination cleared at a session boundary
    /// while this slot still owns focus.
    fn mark_boundary_walk_clear(
        &self,
        frame: &frontend_core::frames::FrameContext<'_>,
        session_boundary: bool,
        name: &str,
    ) {
        if session_boundary
            && self
                .focus
                .lock()
                .expect("focus lock is never poisoned")
                .focused
                .as_deref()
                == Some(name)
        {
            frame.mark_walk_clear();
        }
    }

    /// Drop this slot's script-route paint memory (world gone).
    #[cfg(feature = "scenario-luau")]
    fn forget_slot_paint(&self, name: &str) {
        self.script_paint
            .lock()
            .expect("script_paint lock is never poisoned")
            .forget(name);
    }

    /// Credit frames the renderer painted after the script-route paint was
    /// installed, and return this slot's current frame generation.
    #[cfg(feature = "scenario-luau")]
    fn credit_script_frames(
        &self,
        frame: &frontend_core::frames::FrameContext<'_>,
        name: &str,
    ) -> Option<u64> {
        let frame_generation = self
            .slot_frames
            .lock()
            .expect("slot_frames lock is never poisoned")
            .get(name)
            .map(|pixels| pixels.generation());
        if let Some((route, frames)) = frame_generation.and_then(|generation| {
            self.script_paint
                .lock()
                .expect("script_paint lock is never poisoned")
                .painted(name, generation)
        }) {
            frame.note_script_route_painted(route, frames);
        }
        frame_generation
    }

    /// Clone the published nav settings and their content generation.
    fn nav_publish_config(&self) -> (Arc<NavSettings>, u64) {
        let publish = self
            .nav_publish
            .lock()
            .expect("nav_publish lock is never poisoned");
        (Arc::clone(&publish.settings), publish.generation)
    }

    /// Run one frame of this slot's nav-debug scene paint: gate on draw and
    /// focus, project the route, build and publish the candidate.
    fn paint_slot_nav_debug(&self, paint: &mut SlotNavPaintFrame<'_>) {
        let here = client_here(paint.client);
        retire_client_trail(paint.client, here);
        let run_on = paint.client.run_enabled();
        let is_focused = paint.focused.as_deref() == Some(paint.name);
        let drawing = is_focused && paint.draw;
        let active = drawing && paint.client.nav_debug_drawable();
        let camera = drawing
            && paint.layers.camera_follow
            && here.is_some()
            && paint.client.input_shell().key_held[1] != 1
            && paint.client.input_shell().key_held[2] != 1;
        let previous = self
            .nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .last_frame(paint.name);
        let base_facts = crate::nav_paint_cache::Facts {
            settings_generation: paint.settings_generation,
            active,
            base_x: paint.client.map_build_base().0,
            base_z: paint.client.map_build_base().1,
            here,
            route: 0,
            click: None,
            trail: crate::nav_paint_cache::trail_fingerprint(paint.client.try_move_path()),
            run_on,
        };
        let prep = NavPaintPrep {
            camera,
            active,
            base_facts,
            previous,
            here,
            run_on,
            base_x: paint.client.map_build_base().0,
            base_z: paint.client.map_build_base().1,
        };
        let flags_owner = is_focused || paint.focused.is_none();
        update_nav_debug_flags(
            NavFlagDemand {
                flags_owner,
                drawing: active,
            },
            paint.layers,
        );
        let (facts, camera_yaw, candidate, script_drawn) = self.project_nav_paint(paint, prep);
        if camera {
            apply_path_camera(paint.client, camera_yaw);
        }
        let installed = publish_nav_debug_paint(
            paint.client,
            paint.name,
            &self.focus,
            &self.nav_paint_cache,
            facts,
            candidate,
        );
        #[cfg(feature = "scenario-luau")]
        if installed {
            let route = paint
                .frame_generation
                .filter(|_| script_drawn)
                .and_then(|_| paint.frame.script_route_request());
            self.script_paint
                .lock()
                .expect("script_paint lock is never poisoned")
                .installed(
                    paint.name,
                    route,
                    paint.frame_generation.unwrap_or_default(),
                );
        }
        #[cfg(not(feature = "scenario-luau"))]
        let _ = (installed, script_drawn);
    }

    /// Fingerprint `route`, reusing the cached leg hash for the slot's
    /// walk route while its arm generation is unchanged.
    fn scene_route_fingerprint(
        &self,
        paint: &SlotNavPaintFrame<'_>,
        route: Option<&ScenePaintRoute<'_>>,
    ) -> u64 {
        let Some(ScenePaintRoute::Legacy(route)) = route else {
            return scene_route_fingerprint(route);
        };
        let route: &Route = route;
        let Some(walk) = paint.walk.0.as_deref() else {
            return scene_route_fingerprint(Some(&ScenePaintRoute::Legacy(route)));
        };
        if !std::ptr::eq(route, walk) {
            return scene_route_fingerprint(Some(&ScenePaintRoute::Legacy(route)));
        }
        self.nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .route_fingerprint_cached(paint.name, paint.walk.2, Some(route))
    }

    /// Project this frame's nav-paint facts: route, camera yaw, candidate and
    /// whether the script route drew.
    fn project_nav_paint(
        &self,
        paint: &mut SlotNavPaintFrame<'_>,
        prep: NavPaintPrep,
    ) -> NavPaintProjection {
        #[cfg(feature = "live-harness")]
        return self
            .live_runner
            .with_route_for(paint.name, |driven, live_route, live_aim| {
                self.project_routes(paint, prep, driven, live_route, live_aim)
            });
        #[cfg(not(feature = "live-harness"))]
        self.project_routes(paint, prep, false, None, None)
    }

    /// Read the slot's script route under the live route borrow.
    fn project_routes(
        &self,
        paint: &mut SlotNavPaintFrame<'_>,
        prep: NavPaintPrep,
        driven: bool,
        live_route: Option<&Route>,
        live_aim: Option<WorldTile>,
    ) -> NavPaintProjection {
        paint.frame.with_script_route(|script_route| {
            self.project_route(paint, prep, driven, live_route, live_aim, script_route)
        })
    }

    /// Combine the driven, script and walk routes into this frame's paint
    /// facts, camera yaw and candidate.
    fn project_route(
        &self,
        paint: &mut SlotNavPaintFrame<'_>,
        prep: NavPaintPrep,
        driven: bool,
        live_route: Option<&Route>,
        live_aim: Option<WorldTile>,
        script_route: Option<RouteProjectionView<'_>>,
    ) -> NavPaintProjection {
        let (route, click) = live_or_walk_paint(
            driven,
            (live_route, live_aim),
            (paint.walk.0.as_deref(), paint.walk.1),
            script_route,
        );
        let facts = crate::nav_paint_cache::Facts {
            route: self.scene_route_fingerprint(paint, route.as_ref()),
            click,
            ..prep.base_facts
        };
        let changed = prep.previous != Some(facts);
        let route_path = route.as_ref().map(ScenePaintRoute::projection);
        let camera_yaw = if prep.camera {
            camera_path_yaw(paint.world, route_path, prep.here)
        } else {
            None
        };
        let candidate = if changed && prep.active {
            Some(try_build_nav_debug_paint(
                paint.world,
                NavPaintFacts {
                    route: route_path,
                    here: prep.here,
                    trail: paint.client.try_move_path(),
                    run_on: prep.run_on,
                    click,
                },
                paint.layers,
                SceneBounds {
                    base_x: prep.base_x,
                    base_z: prep.base_z,
                },
            ))
        } else {
            None
        };
        let script_drawn = script_route_drew(route.as_ref(), candidate.as_ref());
        (facts, camera_yaw, candidate, script_drawn)
    }

    /// Frame this slot's audio gate; the open closure runs on the slot thread.
    fn audio_gate_frame(
        &self,
        name: &str,
        focused: &Option<String>,
        c: &mut Client,
    ) -> AudioChange {
        self.audio
            .frame(name, focused.as_deref(), !c.config().lowmem, || {
                self.open_audio_out(name, c)
            })
    }

    /// Open this slot's speaker, honouring the audio-fail retry window.
    fn open_audio_out(&self, name: &str, c: &mut Client) -> Option<AudioOut> {
        let now = Instant::now();
        if let Some((who, at)) = self
            .audio_fail
            .lock()
            .expect("audio_fail lock is never poisoned")
            .as_ref()
        {
            if who == name && now.duration_since(*at) < AUDIO_OPEN_RETRY {
                return None;
            }
        }
        match c.open_audio_out() {
            Ok(out) => {
                *self
                    .audio_fail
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
                *self
                    .audio_fail
                    .lock()
                    .expect("audio_fail lock is never poisoned") = Some((name.to_string(), now));
                slot_log(name, Level::Warn, &format!("audio: {e}"));
                None
            }
        }
    }

    /// Scatter-seed or mainland-hop once on the slot's first world.
    fn seed_first_world(&self, c: &mut Client, name: &str) {
        if self.scatter.load(Ordering::Relaxed) {
            let t = self.scatter_template.as_ref().map_or_else(
                || frontend_core::launch::default_scatter_tile_for(c.login_uid()),
                |template| template.scatter_tile_for(c.login_uid()),
            );
            api::interact::seed_at(c, t.level, t.x, t.z);
            slot_log(
                name,
                Level::Info,
                &format!("scatter seed {} {} {}", t.level, t.x, t.z),
            );
        } else if self.mainland.load(Ordering::Relaxed) {
            api::interact::mainland_hop(c);
            slot_log(name, Level::Info, "mainland hop queued");
        }
    }
}

/// A script route counts as drawn only when the candidate paint actually
/// carries path tiles for it.
fn script_route_drew(
    route: Option<&ScenePaintRoute<'_>>,
    candidate: Option<&Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>>,
) -> bool {
    matches!(route, Some(ScenePaintRoute::Script(_))) && candidate.is_some_and(candidate_has_path)
}

fn candidate_has_path(result: &Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>) -> bool {
    result
        .as_ref()
        .is_ok_and(|(paint, _)| !paint.path.is_empty())
}
