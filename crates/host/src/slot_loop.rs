//! The per-login slot loop: pump, snapshot, auto-run echo, guardian state and
//! the render head a drawing slot attaches.

use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::set_run;
use api::snapshot::GameSnapshot;
use client::client::Client;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use vault::{ProfileSettings, RandomEventPolicy};

use crate::auto_run::{auto_run_ready, auto_run_tick};
use crate::lock_order::Mutex;
use crate::publish_snapshot;
use crate::random::{Guardian, RandomStatus};
use crate::render::RenderError;
use crate::render_head::Head;
use crate::script_policy::ScriptRunPolicy;
use crate::slot::{DrainResult, Pump};
use crate::slot_cadence::{FRAME_MS, WATCH_PARK_MS};
use crate::slot_debug::DebugSnap;
use crate::slot_io::SlotInput;

/// The slot's optional input drain and render head for one frame.
#[derive(Clone, Copy)]
pub(crate) struct FrameIo<'i, 'r> {
    pub(crate) input: Option<&'i SlotInput>,
    pub(crate) render: Option<&'r crate::render_head::SlotRender>,
}

/// Per-login post-drain state: snapshot, auto-run echo, the full-rate switch,
/// the random-event guardian, and the render head a drawing slot attaches.
/// The script run policy is supplied by the outer slot thread.
pub(crate) struct SlotLoop {
    pub(crate) pump: Pump,
    pub(crate) snapshot: GameSnapshot,
    pub(crate) run_on: bool,
    pub(crate) run_sends: u32,
    /// Host-owned run-scoped auto-run overlay and runtime fence.
    pub(crate) run_policy: ScriptRunPolicy,
    /// The slot's real `ProfileSettings` (wired once by `run_client` from
    /// the vault profile; the guardian's toggle reads it). `random_events`,
    /// `lamp_auto`, and `lamp_skill` are refreshed each frame from the
    /// live atomics below.
    pub(crate) settings: ProfileSettings,
    /// Live guardian toggle (shared with `SlotArm::random_events`): a
    /// panel/TUI flip reaches the running slot without a respawn.
    pub(crate) random_events: Arc<AtomicBool>,
    /// Live lamp auto-use toggle (shared with `SlotArm::lamp_auto`).
    pub(crate) lamp_auto: Arc<AtomicBool>,
    /// Live lamp skill choice (shared with `SlotArm::lamp_skill`).
    pub(crate) lamp_skill: Arc<Mutex<String>>,
    /// Live per-event policy map shared with the profile arm.
    pub(crate) random_event_policies: Arc<Mutex<BTreeMap<String, RandomEventPolicy>>>,
    /// Selected content for the bound client revision; missing content never
    /// substitutes a guessed hostile-NPC range.
    pub(crate) game_data: Option<Arc<api::game_data::SelectedGameData>>,
    /// Random-event guardian (act/hold; the trapped-kind hold and the
    /// `on_random` knock live here).
    pub(crate) guardian: Guardian,
    /// Slot sessions the guardian has served: the session of its episode keys.
    pub(crate) guardian_session: u32,
    /// Last status published by the guardian. The 289 idle-timer
    /// interruption consumes this before the next `mainloop` pass.
    pub(crate) guardian_status: RandomStatus,
    /// The slot's attached render head: its service lease and the backend
    /// that draws it, with the build request it was made for. `None` while
    /// draw is off or the attach was refused.
    pub(crate) head: Option<Head>,
    /// The last failed attach, logged once until a head attaches or draw
    /// turns off.
    pub(crate) attach_error: Option<RenderError>,
    /// `Instant` of the last paint: the watch-only 1 fps decision repaints
    /// when it is ≥1 s old, and a fast title keeps its flame deadline here.
    pub(crate) raster_last: Option<Instant>,
    pub(crate) raster_was_on: bool,
    /// Elapsed entity time, independent of packet and render cadence.
    pub(crate) entity_cycle_at: Option<Instant>,
    /// `client.draw` from the previous frame. The draw-off detach
    /// dematerializes the headed overlay meshes on the falling edge, so a
    /// parked draw-off slot does not re-walk the tile grid every frame.
    pub(crate) draw_was_on: bool,
    pub(crate) loop_ns: u64,
    pub(crate) raster_ns: u64,
    /// Wall time of the observe hook (`script_observe` + snapshot encode).
    pub(crate) observe_ns: u64,
    /// Per-observe thread CPU and allocation counters for the opt-in cost probe.
    #[cfg(feature = "observe-cost-profile")]
    pub(crate) observe_cost_cpu_ns: u64,
    #[cfg(feature = "observe-cost-profile")]
    pub(crate) observe_cost_cpu_samples: u64,
    #[cfg(feature = "observe-cost-profile")]
    pub(crate) observe_cost_frames: u64,
    #[cfg(feature = "observe-cost-profile")]
    pub(crate) observe_cost_allocations: u64,
    #[cfg(feature = "observe-cost-profile")]
    pub(crate) observe_cost_allocated_bytes: u64,
    /// Max single observe in the current `BOT_DEBUG` window.
    pub(crate) observe_max_ns: u64,
    pub(crate) paint_n: u64,
    pub(crate) skip_n: u64,
    /// Game-tick edges (`PLAYER_INFO` this drain). Counted internally;
    /// printed in the 50-frame summary, not per tick.
    pub(crate) tick_n: u64,
    /// Deadline of the 20 ms frame sleep, set only when the frame slept.
    pub(crate) next_wake: Option<Instant>,
    pub(crate) log_n: u32,
    /// Totals at the last `BOT_DEBUG` window line (deltas, not cumulatives).
    pub(crate) dbg: DebugSnap,
    pub(crate) dbg_at: Option<Instant>,
    #[cfg(feature = "performance-profile")]
    pub(crate) profile: Option<Arc<crate::performance_profile::SlotTiming>>,
    #[cfg(feature = "performance-profile")]
    pub(crate) profile_published_at: Instant,
}

/// The live toggles and policies a slot loop is wired with at construction.
pub(crate) struct SlotLoopWiring {
    pub(crate) settings: ProfileSettings,
    pub(crate) random_events: Arc<AtomicBool>,
    pub(crate) lamp_auto: Arc<AtomicBool>,
    pub(crate) lamp_skill: Arc<Mutex<String>>,
    pub(crate) run_policy: ScriptRunPolicy,
    pub(crate) random_event_policies: Arc<Mutex<BTreeMap<String, RandomEventPolicy>>>,
}

impl SlotLoop {
    /// A loop with default settings: host tests and a [`crate::TitleWait`],
    /// whose frames never reach the in-game guardian or auto-run.
    pub(crate) fn new() -> Self {
        Self::with_settings(SlotLoopWiring {
            settings: ProfileSettings::default(),
            random_events: Arc::new(AtomicBool::new(true)),
            lamp_auto: Arc::new(AtomicBool::new(true)),
            lamp_skill: Arc::new(Mutex::new("strength".to_string())),
            run_policy: ScriptRunPolicy::default(),
            random_event_policies: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    pub(crate) fn with_settings(wiring: SlotLoopWiring) -> Self {
        Self {
            pump: Pump::new(),
            snapshot: GameSnapshot::new(),
            run_on: false,
            run_sends: 0,
            run_policy: wiring.run_policy,
            settings: wiring.settings,
            random_events: wiring.random_events,
            lamp_auto: wiring.lamp_auto,
            lamp_skill: wiring.lamp_skill,
            guardian: Guardian::new(),
            guardian_session: 0,
            guardian_status: RandomStatus::default(),
            head: None,
            attach_error: None,
            random_event_policies: wiring.random_event_policies,
            game_data: None,
            raster_last: None,
            raster_was_on: false,
            entity_cycle_at: None,
            draw_was_on: false,
            loop_ns: 0,
            raster_ns: 0,
            observe_ns: 0,
            #[cfg(feature = "observe-cost-profile")]
            observe_cost_cpu_ns: 0,
            #[cfg(feature = "observe-cost-profile")]
            observe_cost_cpu_samples: 0,
            #[cfg(feature = "observe-cost-profile")]
            observe_cost_frames: 0,
            #[cfg(feature = "observe-cost-profile")]
            observe_cost_allocations: 0,
            #[cfg(feature = "observe-cost-profile")]
            observe_cost_allocated_bytes: 0,
            observe_max_ns: 0,
            paint_n: 0,
            skip_n: 0,
            tick_n: 0,
            next_wake: None,
            log_n: 0,
            dbg: DebugSnap::default(),
            dbg_at: None,
            #[cfg(feature = "performance-profile")]
            profile: None,
            #[cfg(feature = "performance-profile")]
            profile_published_at: Instant::now(),
        }
    }

    /// The instant the paint cadence is measured at: this tick's start.
    pub(crate) fn pacing_now(&self, tick_start: Instant) -> Instant {
        tick_start
    }

    /// Recover missed 20 ms cycles on every slot, including late focused
    /// and busy frames, before new packets replace routes or animations.
    /// Advance only entity and presentation state, including cutscene camera
    /// updates. Never replay I/O or input timers.
    pub(crate) fn recover_entity_cycles(&mut self, client: &mut Client, now: Instant) {
        if !client.ingame || client.error_loading || client.gens.session != self.pump.last().session
        {
            self.entity_cycle_at = None;
            return;
        }
        let Some(last) = self.entity_cycle_at else {
            self.entity_cycle_at = Some(now);
            return;
        };
        let due = now.saturating_duration_since(last).as_nanos() / FRAME_MS.as_nanos();
        // mainloop supplies the current cycle. One second is the longest
        // intentional park; longer scheduler stalls must stay bounded too.
        let missed = due
            .saturating_sub(1)
            .min(WATCH_PARK_MS.as_nanos() / FRAME_MS.as_nanos()) as u32;
        for _ in 0..missed {
            client.loop_cycle = client.loop_cycle.wrapping_add(1);
            client.move_players();
            client.move_npcs();
            client.timeout_chat();
            client.advance_hosted_animations(true);
            for cycle in &mut client.cam_shake_cycle {
                *cycle = cycle.wrapping_add(1);
            }
        }
        // Retain fractional periods and account for early control wakes.
        // Do not carry capped stall debt across newly received packets.
        self.entity_cycle_at = Some(if due > u128::from(missed + 1) {
            now
        } else {
            last + FRAME_MS * (missed + 1)
        });
    }

    #[cfg(feature = "performance-profile")]
    pub(crate) fn publish_profile(&mut self, username: &str) {
        if self.profile_published_at.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        #[cfg(feature = "observe-cost-profile")]
        let observe_cost = crate::performance_profile::ObserveCost {
            cpu_ns: self.observe_cost_cpu_ns,
            cpu_samples: self.observe_cost_cpu_samples,
            frames: self.observe_cost_frames,
            allocations: self.observe_cost_allocations,
            allocated_bytes: self.observe_cost_allocated_bytes,
        };
        #[cfg(not(feature = "observe-cost-profile"))]
        let observe_cost = crate::performance_profile::ObserveCost::default();
        if let Some(profile) = &self.profile {
            profile.publish(
                username,
                self.loop_ns,
                self.observe_ns,
                self.raster_ns,
                observe_cost,
            );
        }
        self.profile_published_at = Instant::now();
    }

    pub(crate) fn after_drain(&mut self, client: &mut Client) -> DrainResult {
        let result = self.pump.drain_client(client);
        if result.session_changed || (!client.ingame && self.snapshot.ingame()) {
            self.guardian_session = self.guardian_session.wrapping_add(1);
            self.guardian = Guardian::in_session(self.guardian_session);
            self.guardian_status = RandomStatus::default();
            self.run_on = false;
            self.run_policy.release_at_session_boundary();
        }
        self.snapshot
            .set_loc_projection_wanted(self.run_policy.loc_projection_wanted());
        publish_snapshot(&mut self.snapshot, client, result);
        result
    }

    pub(crate) fn apply_auto_run(&mut self, client: &mut Client) {
        // Live client field: UPDATE_RUNENERGY writes here. Snapshot energy
        // can stay 0 if a stat-family rebuild ran before the energy packet.
        let energy = client.runenergy;
        if let Some(echo) = run_echo(client) {
            self.run_on = echo;
        }
        if energy == 0 {
            // Cannot be running; wins over a stale run-on echo.
            self.run_on = false;
        }
        let policy = self.run_policy.resolved();
        let modal_free = crate::auto_run::modal_free(
            client.main_modal_id,
            client.chat_modal_id,
            client.side_modal_id,
        );
        let defer_auto_run = self.run_policy.should_defer_auto_run();
        if self.snapshot.local_player().is_some()
            && auto_run_ready(client.ingame, client.scene_state)
            && modal_free
            && auto_run_tick(energy, self.run_on, policy)
            && !defer_auto_run
            && set_run(client, true)
        {
            self.run_on = true;
            self.run_sends += 1;
            // The press's own record: the engine's run-on script begins
            // with `if_close` (`player_controls.rs2:34-35`), so a receipt
            // must show which roots were up when it went out.
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "auto-run press energy={energy} main={} chat={} side={} run_sends={}",
                client.main_modal_id,
                client.chat_modal_id,
                client.side_modal_id,
                self.run_sends
            );
        }
    }
}

/// Run on/off from the orb pair. 152 visible and 153 hidden → running;
/// the inverse → walking. Both the same (unpacked defaults) is unknown —
/// a packed jag starts with `hide = false` on every component.
fn run_echo(client: &Client) -> Option<bool> {
    let off = client.if_(152)?;
    let on = client.if_(153)?;
    if off.hide == on.hide {
        return None;
    }
    Some(!off.hide)
}
