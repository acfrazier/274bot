//! 274 bot host: one OS thread per client slot.

mod auto_run;
pub mod capacity;
#[cfg(feature = "draw-memory-case")]
pub mod draw_memory_case;
mod input_observation;
pub mod lock_order;
pub use input_observation::InputLineageGuard;
pub mod login_queue;
#[cfg(feature = "performance-profile")]
pub mod performance_profile;
mod random;
pub mod render;
pub mod render_head;
mod slot;
mod slot_io;

use crate::lock_order::Mutex;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use api::game_data::SelectedGameData;
use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::set_run;
use api::run_policy::RunPolicyOverride;
use api::snapshot::GameSnapshot;
use auto_run::{auto_run_ready, auto_run_tick, resolve_run_policy, RunPolicy};
use client::client::{Client, ClientConfig};
use client::config::{Cache, IfType, IfTypeMut};
use client::render::backend::{BackendKind, FrameOutput};
use render::RenderError;
use render_head::Head;
use vault::{Profile, ProfileSettings};

pub use capacity::{
    bind_capacity, set_service_class, unbind_capacity, CapacityEval, CapacityMonitor,
    CapacityWarning, RenderPolicyLabel, ServiceClass,
};
#[cfg(feature = "test-support")]
pub use capacity::{force_off_cpu_measure, ServiceDelays};
pub use random::{
    detect, is_lamp_skill, ClaimRuntime, CooldownMap, DetectedRandom, EscapeIntent, Guardian,
    GuardianLiveContext, RandomClaim, RandomClaimSource, RandomKind, RandomStatus, SentEscape,
};
pub use render_head::SlotRender;
pub use slot::{dirty_families, should_emit_tick, DirtyFamilies, DrainResult, Pump};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use slot_io::SlotWakeSnapshot;
pub use slot_io::{
    map_image_to_applet, wake_channel, FrameBuf, FrameStamp, InputEv, KeyOwner, ManualMoveIntent,
    MouseOwner, PresentedFrame, SlotInput, SlotPark, SlotWake,
};
#[cfg(feature = "journal-paint-proof")]
pub use slot_io::{JournalPaintStamp, JournalProofFrame};

/// Enable host debug logging (host-play maps `--debug` to this).
pub fn set_debug(enabled: bool) {
    api::hostlog::set_debug(enabled);
}

/// Host debug logging is on when `BOT_DEBUG=1` or [`set_debug`] ran.
pub fn debug_enabled() -> bool {
    api::hostlog::debug_enabled()
}

/// The 274 client's frame time: one `mainloop` pass every 20 ms.
const FRAME_MS: Duration = Duration::from_millis(20);
/// Java 289's steady-state title flame frame time.
const TITLE_FLAME_FRAME_TIME: Duration = Duration::from_millis(37);

/// `BOT_DEBUG=1` summaries: every N `client_frame`s, **not** per game tick.
const DEBUG_SUMMARY_EVERY: u32 = 50;
/// One `client_frame` over this (µs) is a hitch vs the 20 ms cadence.
/// Logged as `[host] hitch` only — default `BOT_DEBUG=1` stays a window summary.
const HITCH_US: u64 = 50_000;
/// Observe sits in front of present. One missed ~60 fps frame is enough
/// to feel, and the 50 ms `client_frame` hitch never sees it.
const OBSERVE_HITCH_US: u64 = 16_000;

#[derive(Clone, Copy, Default)]
struct DebugSnap {
    loop_ns: u64,
    raster_ns: u64,
    observe_ns: u64,
    paint_n: u64,
    skip_n: u64,
    tick_n: u64,
}

/// Deltas since the last summary, in µs / counts.
fn debug_window_delta(prev: DebugSnap, now: DebugSnap) -> (u64, u64, u64, u64, u64, u64) {
    (
        now.loop_ns.wrapping_sub(prev.loop_ns) / 1000,
        now.raster_ns.wrapping_sub(prev.raster_ns) / 1000,
        now.observe_ns.wrapping_sub(prev.observe_ns) / 1000,
        now.paint_n.wrapping_sub(prev.paint_n),
        now.skip_n.wrapping_sub(prev.skip_n),
        now.tick_n.wrapping_sub(prev.tick_n),
    )
}

fn debug_hitch_us(frame_us: u64) -> Option<u64> {
    (frame_us >= HITCH_US).then_some(frame_us)
}

fn debug_observe_hitch_us(observe_us: u64) -> Option<u64> {
    (observe_us >= OBSERVE_HITCH_US).then_some(observe_us)
}

/// Park bound for an idle slot: the 274 server's game-tick cadence
/// (`PLAYER_INFO` every ~600 ms), so a missed/absent packet never leaves a
/// parked slot asleep past one tick.
const IDLE_PARK_MS: Duration = Duration::from_millis(600);

/// Park bound while the client socket is stalled (a wake consumed no bytes:
/// EOF, or a packet still mid-flight). Shorter than the tick bound so the
/// wall-clock game-loop watchdog still notices a dead server promptly, but
/// long enough that a permanently-readable socket cannot busy-spin the slot.
const STALL_PARK_MS: Duration = Duration::from_millis(200);

/// Park bound for a watch-only 1 fps sidecar: the 1 s wall-clock repaint
/// cadence. The slot wakes once a second to drain the socket and decide
/// the paint; a packet arriving mid-park still wakes the poll immediately,
/// so nothing is ever dropped.
const WATCH_PARK_MS: Duration = Duration::from_secs(1);

/// Host: spawns and owns per-client slot threads.
pub struct Host;

/// Margin, in observed game ticks, between a script wait's own deadline and
/// the host's terminal release of that hold
/// ([`ScriptRunPolicy::observe_script_wait`]).
///
/// The script ends its hold itself: when it observes the page its own
/// interaction opened, when its own bound ends the wait with a logged
/// failure, or when it is dropped. The host releases a hold that is still
/// live after its deadline plus this margin: its owner did not run its own
/// deadline check (a hung or frozen owner). That release is a logged failure,
/// never the normal release.
///
/// Derivation from the frame order. On each frame the owner's poll
/// (`host-play/src/script_observe.rs:827`, with the frame's tick) runs
/// before the sample of its wait (`script_observe.rs:1325`), and the sample
/// runs before the press decision (`lib.rs:739` before `lib.rs:758`). So an
/// owner with a tick deadline `d` has ended its wait before the sample of
/// tick `d`: 0 ticks. For an active-clock bound, the script reports as its
/// deadline the first tick whose sample saw the owner's own active clock
/// reach the bound; until then the bound is not due, also while a pause has
/// stopped that clock. The owner's poll on that frame read its clock earlier
/// (`script/src/slot/compiled.rs:391` before `script_observe.rs:1141`), so it
/// can first see the bound on its next poll, at the next tick, before that
/// tick's sample: 1 tick. The margin is the larger of the two. Counts are
/// observed game ticks, not wall time.
pub const SCRIPT_WAIT_MARGIN_TICKS: u64 = 1;

/// The script's own wait for the result of its own interaction, as sampled on
/// one host frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptWait {
    /// Changes with each new wait (a new lease, a new send, a re-arm).
    pub key: u64,
    /// The observed game tick (the script's tick clock) by which the owner
    /// ends this wait itself. A renewed wait reports its new deadline.
    pub deadline_tick: u64,
}

/// One hold that the host ended at its deadline plus
/// [`SCRIPT_WAIT_MARGIN_TICKS`]; the host logs it as a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptWaitExpired {
    pub key: u64,
    pub deadline_tick: u64,
    pub tick: u64,
}

/// Host-owned script auto-run overlay. Host-play identifies the active script
/// run and applies only generation-matched FlatBuffer updates through this
/// sink; script Stop/replacement clears the value, while relogs preserve it.
///
/// The script also holds the host press while it waits for the result of its
/// own interaction ([`Self::observe_script_wait`]). The hold follows the
/// script's own state, not packets: no packet order can end it before the
/// script has seen its page or ended its wait. The only other release is the
/// terminal one: a hold still live after its own deadline plus
/// [`SCRIPT_WAIT_MARGIN_TICKS`], counted on the script's observed-tick clock.
#[derive(Debug, Default)]
pub struct ScriptRunPolicy {
    runtime_generation: Option<u64>,
    policy_override: Option<RunPolicyOverride>,
    loc_projection_wanted: bool,
    /// The script's current wait, if any.
    script_wait: Option<ScriptWaitHold>,
}

/// Where one hold stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldPhase {
    /// The press is held.
    Held,
    /// A session boundary ended the hold. Only a new key holds again.
    EndedAtBoundary,
    /// The terminal release ended the hold at the deadline sampled last. A
    /// renewal of the same key that moves the deadline later holds again.
    EndedAtDeadline,
}

#[derive(Debug, Clone, Copy)]
struct ScriptWaitHold {
    key: u64,
    /// The deadline of the latest sample of this key, to tell a renewal from
    /// a repeat. A deadline above `u32::MAX` observed ticks (about 81 years
    /// of game time) saturates there, so a renewal between two such deadlines
    /// is not seen. The 4 bytes keep [`ScriptRunPolicy`] within its per-slot
    /// size budget.
    deadline_tick: u32,
    phase: HoldPhase,
}

impl ScriptWaitHold {
    fn deadline_of(wait: ScriptWait) -> u32 {
        u32::try_from(wait.deadline_tick).unwrap_or(u32::MAX)
    }
}

impl ScriptRunPolicy {
    /// Synchronize the script runtime observed on this host frame. `None` is
    /// Stop/Idle/Error. Every identity transition clears the old overlay.
    pub fn sync_runtime(&mut self, runtime_generation: Option<u64>) {
        if self.runtime_generation != runtime_generation {
            self.runtime_generation = runtime_generation;
            self.policy_override = None;
            self.loc_projection_wanted = false;
            self.script_wait = None;
        }
    }

    /// Apply one decoded isolate update only to the runtime that produced it.
    pub fn apply_override(&mut self, runtime_generation: u64, policy: Option<RunPolicyOverride>) {
        if self.runtime_generation == Some(runtime_generation) {
            self.policy_override = policy;
        }
    }
    /// Set whether the active script run requested projection locs.
    pub fn set_loc_projection_wanted(&mut self, wanted: bool) {
        self.loc_projection_wanted = wanted;
    }

    /// Read the script's own wait once per frame, after the script tick and
    /// before the press decision. `tick` is the frame's observed game tick on
    /// the script's clock. `None` ends the hold at once. A new key starts a
    /// new hold. The deadline is the owner's latest, read on every frame, so a
    /// renewed wait moves it. A renewal that moves the deadline later after
    /// the terminal release is a wait of its own and holds again (the
    /// dialogue renews its acknowledgement wait as its end gap); a repeat of
    /// the same deadline does not, and a session boundary is never undone.
    /// A hold still live at `deadline_tick + SCRIPT_WAIT_MARGIN_TICKS` ends
    /// here, is logged as a failure and is returned.
    pub fn observe_script_wait(
        &mut self,
        wait: Option<ScriptWait>,
        tick: u64,
    ) -> Option<ScriptWaitExpired> {
        let before = self.script_wait.map(|hold| hold.key);
        self.script_wait = match (wait, self.script_wait) {
            (None, _) => None,
            (Some(wait), Some(mut hold)) if hold.key == wait.key => {
                let deadline = ScriptWaitHold::deadline_of(wait);
                if hold.phase == HoldPhase::EndedAtDeadline && deadline > hold.deadline_tick {
                    hold.phase = HoldPhase::Held;
                    host_log!(
                        Category::InteractTrace,
                        Level::Debug,
                        "auto-run hold key={} renewed deadline_tick={} was={} tick={tick}",
                        hold.key,
                        wait.deadline_tick,
                        hold.deadline_tick
                    );
                }
                hold.deadline_tick = deadline;
                Some(hold)
            }
            (Some(wait), _) => Some(ScriptWaitHold {
                key: wait.key,
                deadline_tick: ScriptWaitHold::deadline_of(wait),
                phase: HoldPhase::Held,
            }),
        };
        let after = self.script_wait.map(|hold| hold.key);
        if before != after {
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "auto-run hold key={after:?} was={before:?} deadline_tick={:?} tick={tick}",
                wait.map(|wait| wait.deadline_tick)
            );
        }
        let (Some(wait), Some(hold)) = (wait, self.script_wait.as_mut()) else {
            return None;
        };
        if hold.phase != HoldPhase::Held
            || tick < wait.deadline_tick.saturating_add(SCRIPT_WAIT_MARGIN_TICKS)
        {
            return None;
        }
        hold.phase = HoldPhase::EndedAtDeadline;
        host_log!(
            Category::InteractTrace,
            Level::Warn,
            "auto-run hold ended after its deadline key={} deadline_tick={} tick={tick}: the script did not end its wait",
            hold.key,
            wait.deadline_tick
        );
        Some(ScriptWaitExpired {
            key: hold.key,
            deadline_tick: wait.deadline_tick,
            tick,
        })
    }

    /// True while the host must not press run: the script waits for the
    /// result of its own interaction. The modal check holds the press
    /// separately while a modal is open.
    pub fn should_defer_auto_run(&self) -> bool {
        self.script_wait
            .is_some_and(|hold| hold.phase == HoldPhase::Held)
    }

    /// A session boundary ends the current hold: no page of the old session
    /// can arrive. A wait that outlives the boundary holds again only with a
    /// new key, also when it renews its deadline.
    fn release_at_session_boundary(&mut self) {
        if let Some(hold) = self.script_wait.as_mut() {
            hold.phase = HoldPhase::EndedAtBoundary;
        }
    }

    fn resolved(&self) -> RunPolicy {
        resolve_run_policy(self.policy_override, RunPolicy::default())
    }
    /// Whether the active script run requested the loc projection.
    pub fn loc_projection_wanted(&self) -> bool {
        self.loc_projection_wanted
    }
}

/// Build a slot `Client` from a process-wide cache and the shared iface
/// decode `Arc` (no second unpack / CRC probe). `error_loading` is false
/// after a successful `from_shared`.
pub fn prepare_client(
    config: ClientConfig,
    uid: i32,
    cache: Arc<Cache>,
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
) -> Client {
    let mut client = Client::from_shared(config, cache, ifaces, ifaces_mut);
    client.login_uid = uid;
    client
}

/// Construct a slot with all connection/resource inputs bound before the
/// client's OnDemand setup. The caller shares one profile across its slots.
pub fn prepare_client_with_profile(
    profile: Arc<client::session::ClientSessionProfile>,
    uid: i32,
    members: bool,
    lowmem: bool,
    cache: Arc<Cache>,
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
) -> Result<Client, String> {
    let config = profile.client_config(members, lowmem);
    let mut client = Client::from_shared_with_profile(config, cache, ifaces, ifaces_mut, profile)?;
    client.login_uid = uid;
    Ok(client)
}

impl Host {
    /// Spawn one slot thread. Builds a `Client` from the shared cache/iface
    /// template (see [`prepare_client`]), then drives `mainloop` via
    /// [`Host::run_client`] at 20 ms. Login + `maininit` live in host-play
    /// so the FIFO sits in front of the handshake.
    pub fn spawn_slot(
        config: ClientConfig,
        profile: Profile,
        cache: Arc<Cache>,
        ifaces_template: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut_template: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            api::hostlog::bind_slot(&profile.username);
            let mut client = prepare_client(
                config,
                profile.uid,
                cache,
                ifaces_template,
                ifaces_mut_template,
            );

            host_log!(Category::Lifecycle, Level::Info, "thread up");

            let settings = profile.settings;
            let lamp_auto = settings.lamp_auto;
            let lamp_skill = settings.lamp_skill.clone();
            Self::run_client(
                &mut client,
                &profile.username,
                settings,
                Arc::new(AtomicBool::new(true)),
                Arc::new(AtomicBool::new(lamp_auto)),
                Arc::new(Mutex::new(lamp_skill)),
                None,
                None,
                None,
                ScriptRunPolicy::default(),
                |_, _, _, _, _| false,
                |_| false,
                |_: &DetectedRandom| RandomClaim::Host,
            );
        })
    }

    /// Drive one client's `mainloop` at the slot cadence until `probe`
    /// returns true (checked before every tick, so the slot thread can stop
    /// a rail ✕ or return to its control loop within one frame). Each
    /// tick [`Host::client_tick`] drains input, latches the click, applies
    /// packets in `mainloop`, then runs `observe` before rendering. The panel
    /// can latch draw/focus for this frame while scripts see fresh packets.
    /// Rendering uses the slot's render head (attached to the process render
    /// service through `render`) only while `client.draw` is on. Dirty snapshot families
    /// rebuild from [`DrainResult::dirty`] (not `Pump::dirty()` after
    /// drain); think (auto-run) reads energy from the live client field.
    /// The third observe arg is the count of accepted auto-run
    /// `set_run(true)` sends (from the previous tick); the fourth is the
    /// [`RandomStatus`] this frame's guardian published — the observe
    /// copies it onto the slot status row and gates script tick / follow on
    /// its hold. Observe's return is whether the slot has script/cheat/nav
    /// work, which keeps a busy slot on the frame loop. `settings` is the
    /// slot's vault profile settings (the guardian's toggle); `knock` is the
    /// script's rising-edge `on_random` arm (`Host` when the slot has no
    /// scripts).
    ///
    /// The scheduler is event-driven: captured input, a loading scene (TV
    /// static), or full-rate TV keeps the fixed 20 ms [`FRAME_MS`] mainloop.
    /// Captured/full-rate title raster is bounded by the 37 ms flame deadline
    /// or the in-game → title edge. A visible uncaptured title uses the
    /// same 1 s watch park as a ready in-game sidecar; its flame simulation
    /// catches up from wall time on the next paint. Everything else parks on
    /// `poll(2)` over the client socket's readability, the `ctl` control wake
    /// (focus/draw/stop/spawn), and the game-tick timeout ([`IDLE_PARK_MS`]),
    /// waking once per park to drain the socket and re-evaluate. Packets are
    /// never dropped: a readable socket wakes the park, and `mainloop` is the
    /// first thing that drains it. A wake that consumed no bytes (EOF, partial
    /// packet) skips the socket on the next park so it cannot busy-spin.
    ///
    /// The host owns the script run-policy overlay; `observe` synchronizes the
    /// active runtime and applies decoded FlatBuffer updates through its final
    /// [`ScriptRunPolicy`] argument. The caller passes the returned state into
    /// the next login loop so a live script run preserves its policy on relog.
    #[allow(clippy::too_many_arguments)]
    pub fn run_client<F, P, K>(
        client: &mut Client,
        username: &str,
        settings: ProfileSettings,
        random_events: Arc<AtomicBool>,
        lamp_auto: Arc<AtomicBool>,
        lamp_skill: Arc<Mutex<String>>,
        input: Option<Arc<SlotInput>>,
        render: Option<SlotRender>,
        ctl: Option<Arc<SlotPark>>,
        run_policy: ScriptRunPolicy,
        observe: F,
        probe: P,
        knock: K,
    ) -> ScriptRunPolicy
    where
        F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
        P: FnMut(&mut Client) -> bool,
        K: RandomClaimSource,
    {
        let random_event_policies = Arc::new(Mutex::new(settings.random_event_policies.clone()));
        Self::run_client_with_event_policies(
            client,
            username,
            settings,
            random_events,
            lamp_auto,
            lamp_skill,
            random_event_policies,
            None,
            input,
            render,
            ctl,
            run_policy,
            observe,
            probe,
            knock,
        )
    }

    /// Like [`Host::run_client`], with a shared live policy map and selected
    /// game data from host-play's bound connection profile.
    #[allow(clippy::too_many_arguments)]
    pub fn run_client_with_event_policies<F, P, K>(
        client: &mut Client,
        username: &str,
        settings: ProfileSettings,
        random_events: Arc<AtomicBool>,
        lamp_auto: Arc<AtomicBool>,
        lamp_skill: Arc<Mutex<String>>,
        random_event_policies: Arc<Mutex<BTreeMap<String, vault::RandomEventPolicy>>>,
        game_data: Option<Arc<SelectedGameData>>,
        input: Option<Arc<SlotInput>>,
        render: Option<SlotRender>,
        ctl: Option<Arc<SlotPark>>,
        run_policy: ScriptRunPolicy,
        mut observe: F,
        mut probe: P,
        mut knock: K,
    ) -> ScriptRunPolicy
    where
        F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
        P: FnMut(&mut Client) -> bool,
        K: RandomClaimSource,
    {
        let mut slot = SlotLoop::with_settings(
            settings,
            random_events,
            lamp_auto,
            lamp_skill,
            run_policy,
            random_event_policies,
        );
        slot.game_data = game_data;
        if let Some(input) = &input {
            input.bind_outbound_observer(client);
        }
        #[cfg(feature = "performance-profile")]
        {
            slot.profile = Some(performance_profile::register(username));
        }
        let mut run_sends = 0u32;
        // Prime busy so the first pass runs one tick: the cadence decision
        // must see the observe hook's draw/capture/busy mirror, which only
        // exists after a tick has run.
        let mut busy = true;
        // A socket wake that consumed no bytes leaves the socket readable,
        // so re-polling it would busy-spin; skip the socket until a tick
        // consumes bytes again.
        let mut socket_stalled = false;
        // The loop's own timed waits since the previous service, each up to
        // its deadline: not time the host kept the bot waiting.
        let mut slept = Duration::ZERO;
        capacity::begin_services(client.gens.player_info);
        loop {
            if probe(client) {
                if let Some(input) = &input {
                    input.cancel_native_keys(&mut client.shell);
                }
                capacity::end_services();
                return slot.run_policy;
            }
            if frame_cadence(client, input.as_deref()) || busy {
                // Full-rate workers still consume control wakes. Keep the
                // fixed frame cadence rather than turning kicks into ticks.
                if let Some(ctl) = ctl.as_deref() {
                    ctl.drain();
                }
                socket_stalled = false;
                let start = std::time::Instant::now();
                let overshoot = wake_overshoot(slot.next_wake.take(), start);
                let (new_busy, _) = Self::client_tick(
                    client,
                    &mut slot,
                    username,
                    input.as_deref(),
                    render.as_ref(),
                    &mut run_sends,
                    &mut observe,
                    Some(&mut knock as &mut dyn RandomClaimSource),
                );
                let end = Instant::now();
                capacity::record_service(capacity::Service {
                    at: start,
                    end,
                    slept: std::mem::take(&mut slept),
                    overshoot,
                    ticks: client.gens.player_info,
                });
                busy = new_busy;
                // Java GameShell sleeps the leftover of 20 ms *after* the work.
                // A fixed sleep *before* the tick made the period 20 ms + Pix3D
                // (slow picture, extra idle). If the tick overruns, skip sleep:
                // with no timed wake there is no overshoot to measure, so the
                // slot's own slow work never reads as host lateness.
                if let Some(rest) = FRAME_MS.checked_sub(end - start) {
                    thread::sleep(rest);
                    slept += rest;
                    slot.next_wake = Some(start + FRAME_MS);
                }
                continue;
            }
            // Idle: park until a packet, a control kick, or the bound, then
            // run one tick (drain the socket / apply the panel's
            // `set_draw`) and re-evaluate. A watch-only sidecar wakes on
            // the 1 s repaint bound; everything else on the game-tick bound.
            let before = stream_bytes(client);
            let timeout = if socket_stalled {
                STALL_PARK_MS
            } else if watch_only(client, input.as_deref()) {
                WATCH_PARK_MS
            } else {
                IDLE_PARK_MS
            };
            let parked = Instant::now();
            let slept_over = wake_overshoot(slot.next_wake.take(), parked);
            let reason = park(client, ctl.as_deref(), !socket_stalled, timeout);
            let now = Instant::now();
            slept += now.saturating_duration_since(parked).min(timeout);
            let overshoot = slept_over + wake_overshoot(Some(parked + timeout), now);
            let (new_busy, _) = Self::client_tick(
                client,
                &mut slot,
                username,
                input.as_deref(),
                render.as_ref(),
                &mut run_sends,
                &mut observe,
                Some(&mut knock as &mut dyn RandomClaimSource),
            );
            capacity::record_service(capacity::Service {
                at: now,
                end: Instant::now(),
                slept: std::mem::take(&mut slept),
                overshoot,
                ticks: client.gens.player_info,
            });
            busy = new_busy;
            if stream_bytes(client) != before {
                socket_stalled = false;
            } else if reason == ParkWake::Socket {
                socket_stalled = true;
            }
        }
    }

    /// Apply packets and refresh the guardian before observing this frame.
    /// Observation still precedes paint, so draw/focus changes affect this
    /// frame. Returns the observer's busy flag and the fresh guardian status.
    #[allow(private_interfaces)]
    #[allow(clippy::too_many_arguments)]
    pub fn client_tick<F>(
        client: &mut Client,
        slot: &mut SlotLoop,
        username: &str,
        input: Option<&SlotInput>,
        render: Option<&SlotRender>,
        run_sends: &mut u32,
        observe: &mut F,
        knock: Option<&mut dyn RandomClaimSource>,
    ) -> (bool, RandomStatus)
    where
        F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
    {
        let _profile_tick = client::profiling::CLIENT_TICK.start();
        Self::client_frame_observed(
            client, slot, username, input, render, run_sends, knock, observe,
        )
    }

    /// One 20 ms frame: drain optional input into the shell, latch the
    /// click, run one `mainloop` pass, drain gens, refresh the guardian,
    /// then render the frame (the slot's render head — `client.draw` gates
    /// paint; a drawing slot attaches a head to the process render service
    /// through `render` and publishes each `FrameOutput` into that slot's
    /// mailbox, mirroring `Client::run`). A GPU↔CPU switch or a memory-mode
    /// change at the next login retires the head and attaches a new
    /// generation on the next paint — the slot's `Client` is retained. The
    /// panel takes the mailbox: `FrameBuf::take` hands the whole
    /// `FrameOutput` off (the `Texture` binds / reads back at the panel, the
    /// `PixMap` packs via [`FrameBuf::snapshot`]). `run_sends` is
    /// overwritten with the slot's running count of accepted auto-run
    /// sends. Returns the [`RandomStatus`] the guardian published this
    /// frame. `knock` is
    /// the script's rising-edge `on_random` arm; `None` (no scripts on
    /// the slot) keeps the claim Host.
    /// `SlotLoop` stays module-private (tests live in this module); the
    /// pub surface exists so `run_client` and the tests share the frame.
    #[allow(private_interfaces)]
    pub fn client_frame(
        client: &mut Client,
        slot: &mut SlotLoop,
        username: &str,
        input: Option<&SlotInput>,
        render: Option<&SlotRender>,
        run_sends: &mut u32,
        knock: Option<&mut dyn RandomClaimSource>,
    ) -> RandomStatus {
        Self::client_frame_observed(
            client,
            slot,
            username,
            input,
            render,
            run_sends,
            knock,
            &mut |_, _, _, _, _| false,
        )
        .1
    }

    #[allow(clippy::too_many_arguments)]
    fn client_frame_observed<F>(
        client: &mut Client,
        slot: &mut SlotLoop,
        username: &str,
        input: Option<&SlotInput>,
        render: Option<&SlotRender>,
        run_sends: &mut u32,
        knock: Option<&mut dyn RandomClaimSource>,
        observe: &mut F,
    ) -> (bool, RandomStatus)
    where
        F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
    {
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let _render_budget_scope = if client.draw || slot.head.is_some() {
            render_head::slot_budget_scope(slot.head.as_ref())
        } else {
            None
        };
        client.set_external_reconnect_owner(true);
        client.set_hosted_title_label(Some(username));
        if let Some(inp) = input {
            if !client.ingame {
                inp.cancel_native_keys(&mut client.shell);
            }
            let owner = inp.consume_native_frame(&mut client.shell);
            inp.classify_manual_move_intent(client, owner);
        } else {
            client.shell.latch_click();
        }
        let was_ingame = client.ingame;
        let random_events = slot.random_events.load(Ordering::Relaxed);
        slot.settings.random_events = random_events;
        let t_loop = std::time::Instant::now();
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if let Some(head) = slot.head.as_mut() {
            head.slot_woke(t_loop);
        }
        slot.recover_entity_cycles(client, slot.pacing_now(t_loop));
        client.mainloop();
        if !client.ingame {
            if let Some(input) = input {
                input.cancel_native_keys(&mut client.shell);
            }
        }
        client.advance_hosted_animations(false);
        #[cfg(feature = "render-test-hooks")]
        if let Some(head) = slot.head.as_ref() {
            head.observe_client_cycle(client);
        }
        // The hosted title's `mainloop` changes nothing it draws, so the only
        // title paint owed ahead of its cadence is the in-game → title edge:
        // it replaces the last game frame now and starts a fresh title
        // cadence without storing another per-slot scheduler field.
        let title_dirty = was_ingame && !client.ingame;
        if title_dirty {
            slot.raster_last = None;
            slot.raster_was_on = false;
        }
        slot.loop_ns = slot
            .loop_ns
            .wrapping_add(t_loop.elapsed().as_nanos() as u64);
        let result = slot.after_drain(client);
        // Random-event guardian (spec pump placement): the snapshot is
        // fresh after the drain. Sync the live toggle from the shared
        // atomic (panel/TUI may flip it mid-session) onto the cloned
        // `ProfileSettings` the guardian reads; the returned
        // `RandomStatus` is passed to this frame's observe.
        slot.settings.random_events = slot.random_events.load(Ordering::Relaxed);
        slot.settings.lamp_auto = slot.lamp_auto.load(Ordering::Relaxed);
        if let Ok(skill) = slot.lamp_skill.lock() {
            slot.settings.lamp_skill = skill.clone();
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let status = {
            let policies = slot
                .random_event_policies
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let context = random::GuardianLiveContext {
                event_policies: &policies,
                game_data: slot.game_data.as_deref(),
            };
            slot.guardian.tick_with_live_policies(
                client,
                &slot.snapshot,
                &slot.settings,
                &context,
                now_ms,
                knock,
            )
        };
        slot.guardian_status = status.clone();
        slot.tick_n = slot.tick_n.wrapping_add(result.packet_delta);
        // Publish actual render demand before the frontend observe hook.
        // A GPU-requested head may have fallen back to CpuPix3D, so the
        // head's backend kind — not the request — controls nav
        // materialization.
        let want_cpu = slot_want_cpu(input);
        client.set_nav_debug_drawable(
            !want_cpu
                && slot
                    .head
                    .as_ref()
                    .is_some_and(|head| head.backend_kind() == BackendKind::Gpu),
        );
        let had_nav_debug_paint = client.nav_debug_paint().is_some();
        let t_obs = Instant::now();
        let busy = {
            #[cfg(feature = "render-test-hooks")]
            let _budget_scope = slot.head.as_ref().and_then(Head::budget_scope);
            #[cfg(feature = "observe-cost-profile")]
            let busy = if performance_profile::observe_cost_profile_enabled() {
                let mut busy = false;
                let mut cpu_ns = None;
                let allocations = allocation_counter::measure(|| {
                    let cpu_start = capacity::thread_cpu_time();
                    busy = observe(client, username, *run_sends, &status, &mut slot.run_policy);
                    cpu_ns = cpu_start.and_then(|start| {
                        capacity::thread_cpu_time().map(|end| {
                            u64::try_from(end.saturating_sub(start).as_nanos()).unwrap_or(u64::MAX)
                        })
                    });
                });
                slot.observe_cost_frames = slot.observe_cost_frames.wrapping_add(1);
                slot.observe_cost_allocations = slot
                    .observe_cost_allocations
                    .wrapping_add(allocations.count_total);
                slot.observe_cost_allocated_bytes = slot
                    .observe_cost_allocated_bytes
                    .wrapping_add(allocations.bytes_total);
                if let Some(cpu_ns) = cpu_ns {
                    slot.observe_cost_cpu_ns = slot.observe_cost_cpu_ns.wrapping_add(cpu_ns);
                    slot.observe_cost_cpu_samples = slot.observe_cost_cpu_samples.wrapping_add(1);
                }
                busy
            } else {
                observe(client, username, *run_sends, &status, &mut slot.run_policy)
            };
            #[cfg(not(feature = "observe-cost-profile"))]
            let busy = observe(client, username, *run_sends, &status, &mut slot.run_policy);
            busy
        };
        let nav_paint_removed = had_nav_debug_paint && client.nav_debug_paint().is_none();
        if nav_paint_removed {
            if let Some(head) = slot.head.as_mut() {
                if head.backend_kind() == BackendKind::Gpu {
                    head.release_nav_debug_overlay();
                }
            }
        }
        let observe_ns = t_obs.elapsed().as_nanos() as u64;
        slot.observe_ns = slot.observe_ns.wrapping_add(observe_ns);
        if observe_ns > slot.observe_max_ns {
            slot.observe_max_ns = observe_ns;
        }
        if debug_enabled() {
            if let Some(us) = debug_observe_hitch_us(observe_ns / 1000) {
                host_log!(
                    Category::FrameStats,
                    Level::Debug,
                    slot = username,
                    "hitch: observe_us={us} paints={} skips={} ticks={}",
                    slot.paint_n,
                    slot.skip_n,
                    slot.tick_n
                );
            }
        }
        slot.apply_auto_run(client);
        // Observe and guardian actions enqueue after mainloop's socket send.
        // Keep frame cadence until those bytes drain; an otherwise idle slot
        // must not park for a server tick with a client command pending.
        let busy = busy || (client.stream.is_some() && client.out.pos > 0);
        // Channel-tune / first rebuild: TV static must re-roll every 20 ms,
        // not the 1 fps watch cadence (otherwise the zap is one snow frame
        // a second and looks like a frozen splash). A captured or full-rate
        // title follows its 37 ms flame deadline plus visible-state dirtiness.
        // An uncaptured title uses the same wall-clock 1 fps watch policy as a
        // ready in-game view; TitleFlames catches up from elapsed wall time at
        // the next paint instead of making the slot spin for animation alone.
        let zap = client.ingame && client.scene_state != 2;
        let full_rate = input.map(|i| i.full_rate()).unwrap_or(false);
        let title_fast = input.map(|i| i.enabled()).unwrap_or(false) || full_rate;
        // The per-slot CpuPix3D latch and BOT_CPU environment were sampled
        // before observe so the frontend sees current nav-draw demand.
        // A drawing slot lazily attaches its render head on the first paint
        // tick; a headless (draw off) slot attaches none and never enters a
        // draw.
        // Draw off detaches: an unheaded slot must not keep headed data
        // (GPU textures, chrome) around. Cadence skips (1 fps watch, draw
        // still on) keep the head. A head that no longer matches the slot
        // also detaches: GPU↔CPU switches and next-login memory changes
        // reattach a new head generation on the same Client. Compare the
        // head's build request, not its fallback kind, so a failed GPU init
        // never rebuilds every frame. A changed request repaints this tick
        // rather than waiting for the next 1 fps watch bound.
        let backend_flip = client.draw
            && slot.head.as_ref().is_some_and(|head| {
                head.prefer_cpu() != want_cpu || head.lowmem() != client.config.lowmem
            });
        let nav_overlay_refresh = nav_overlay_refresh_due(
            nav_paint_removed,
            client.draw,
            backend_flip,
            slot.head.as_ref().map(Head::backend_kind),
        );
        if !client.draw || backend_flip {
            // Retire the head, then drop any GPU `FrameOutput::Texture`
            // *before* the backend: the handle's view aliases
            // `GpuBackend.frame_texture`. 49 heads detaching at once
            // (only-render-selected) would otherwise leave mailboxes / ImGui
            // bound to destroyed textures.
            render_head::detach(slot.head.take(), render.map(|render| &**render.output()));
            if !client.draw {
                slot.attach_error = None;
                if let Some(render) = render {
                    render.output().set_refusal(None);
                }
            }
            if backend_flip {
                slot.raster_last = None;
                slot.raster_was_on = false;
            }
            // A draw-off detach must not leave headed data on the sim:
            // drop the overlay meshes a headed build/attach wrote (keep
            // the compact tile stamps) and re-arm the attach materialize,
            // so the next head's first paint restores them without a
            // rebuild (rule 6 of the head design). Fires on the falling
            // edge only. A GPU↔CPU / mem flip drops the head while `draw`
            // stays on: overlay meshes on the sim survive, loc models do
            // not — re-arm share-light and dirty the minimap pixmap latch.
            rearm_after_head_drop(client, !client.draw && slot.draw_was_on, backend_flip);
        }
        slot.draw_was_on = client.draw;
        let paced_at = slot.pacing_now(t_loop);
        #[cfg(feature = "render-test-hooks")]
        let paced_at = render.map_or(paced_at, |render| render.render_now(paced_at));
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let can_scene = client.draw && client.ingame && client.scene_state == 2;
        #[cfg(feature = "render-test-hooks")]
        let can_scene = can_scene && !render.is_some_and(SlotRender::loading_paint);
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if let Some(head) = slot.head.as_mut() {
            head.reconcile_scene_eligibility(
                can_scene,
                input.is_some_and(SlotInput::render_focused),
                paced_at,
            );
        }
        let cadence_paint = if client.ingame {
            raster_this_tick(
                client.draw,
                zap || full_rate,
                paced_at,
                &mut slot.raster_last,
                &mut slot.raster_was_on,
            )
        } else if title_fast {
            title_raster_this_tick(
                client.draw,
                title_dirty,
                paced_at,
                &mut slot.raster_last,
                &mut slot.raster_was_on,
            )
        } else {
            // Passing dirtiness through the draw gate is essential: on a
            // draw-off logout edge it must not construct a renderer.
            raster_this_tick(
                client.draw,
                title_dirty,
                paced_at,
                &mut slot.raster_last,
                &mut slot.raster_was_on,
            )
        };
        let paint = nav_overlay_refresh || cadence_paint;
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let ordinary_paint = paint;
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let paint = paint
            || (can_scene
                && slot
                    .head
                    .as_ref()
                    .is_some_and(|head| head.has_grant(paced_at)));
        let mut frame: Option<FrameOutput> = None;
        if paint {
            let t_r = std::time::Instant::now();
            if slot.head.is_none() {
                if let Some(render) = render {
                    match Head::attach(render, want_cpu, client.config.lowmem) {
                        Ok(head) => {
                            // A new head owns a blank 512×512 minimap. Dirty
                            // the Client latch (a backend/next-login mode
                            // change keeps draw on, so `set_draw` does not)
                            // or `check_minimap` will skip.
                            client.minimap_level = -1;
                            slot.head = Some(head);
                            slot.attach_error = None;
                        }
                        // Refused (the head cap is full): no picture this
                        // paint, shown in the slot's own cell; the next paint
                        // asks again.
                        Err(error) => {
                            if slot.attach_error != Some(error) {
                                host_log!(
                                    Category::Lifecycle,
                                    Level::Warn,
                                    slot = username,
                                    "render head not attached: {error}"
                                );
                                slot.attach_error = Some(error);
                            }
                            render.output().set_refusal(match error {
                                RenderError::Refused(refusal) => Some(refusal),
                                _ => None,
                            });
                        }
                    }
                }
            }
            if let Some(head) = slot.head.as_mut() {
                #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
                {
                    head.reconcile_scene_eligibility(
                        can_scene,
                        input.is_some_and(SlotInput::render_focused),
                        paced_at,
                    );
                    if ordinary_paint && can_scene {
                        if let Err(error) = head.note_due(paced_at) {
                            host_log!(
                                Category::Lifecycle,
                                Level::Warn,
                                "render due opportunity: {error}"
                            );
                        }
                    }
                }
                // `mainredraw` is the fidelity seam: it runs the
                // `check_minimap` render half (loading splash + minimap
                // image) and `follow_camera` before dispatching game/title
                // draw.
                frame = Some(head.paint(client));
                slot.raster_ns = slot.raster_ns.wrapping_add(t_r.elapsed().as_nanos() as u64);
                slot.paint_n = slot.paint_n.wrapping_add(1);
            } else {
                slot.skip_n = slot.skip_n.wrapping_add(1);
            }
        } else {
            slot.skip_n = slot.skip_n.wrapping_add(1);
        }
        slot.log_n = slot.log_n.wrapping_add(1);
        #[cfg(feature = "performance-profile")]
        slot.publish_profile(username);
        if debug_enabled() {
            let frame_us = t_loop.elapsed().as_micros() as u64;
            if let Some(us) = debug_hitch_us(frame_us) {
                host_log!(
                    Category::FrameStats,
                    Level::Debug,
                    slot = username,
                    "hitch: frame_us={us} paints={} skips={} ticks={}",
                    slot.paint_n,
                    slot.skip_n,
                    slot.tick_n
                );
            }
            if slot.log_n.is_multiple_of(DEBUG_SUMMARY_EVERY) {
                let now = DebugSnap {
                    loop_ns: slot.loop_ns,
                    raster_ns: slot.raster_ns,
                    observe_ns: slot.observe_ns,
                    paint_n: slot.paint_n,
                    skip_n: slot.skip_n,
                    tick_n: slot.tick_n,
                };
                let (d_loop, d_raster, d_observe, d_paint, d_skip, d_tick) =
                    debug_window_delta(slot.dbg, now);
                let window_ms = slot.dbg_at.map(|t| t.elapsed().as_millis()).unwrap_or(0);
                let max_observe_us = slot.observe_max_ns / 1000;
                host_log!(
                    Category::FrameStats,
                    Level::Debug,
                    slot = username,
                    "d_loop_us={d_loop} d_raster_us={d_raster} d_observe_us={d_observe} max_observe_us={max_observe_us} d_paints={d_paint} d_skips={d_skip} d_ticks={d_tick} window_ms={window_ms}"
                );
                slot.dbg = now;
                slot.dbg_at = Some(Instant::now());
                slot.observe_max_ns = 0;
            }
        }
        // The whole `FrameOutput` lands in the head's mailbox, not just the
        // packed pixels: the panel takes the `FrameOutput::Texture` (GPU
        // backend) or packs the `PixMap` (CPU backend) at its consume
        // site, and `FrameBuf::snapshot` keeps the CPU packing path for
        // the tests. The mailbox accepts it only from its attached head.
        if let (Some(frame), Some(head)) = (frame, slot.head.as_ref()) {
            #[cfg(feature = "journal-paint-proof")]
            head.publish_journal_paint(
                frame,
                JournalPaintStamp {
                    modal_root: client.main_modal_id,
                    journal_paint_hidden: client.journal_paint_hidden(),
                },
            );
            #[cfg(not(feature = "journal-paint-proof"))]
            head.publish(frame);
        }
        *run_sends = slot.run_sends;
        (busy, status)
    }
}

/// Title frames for a logged-out slot whose owner waits outside
/// [`Host::run_client`]: the login FIFO, a retry backoff (the 60 s code-5
/// cooldown included) or a transfer countdown. Each frame is the pump's own
/// frame without the observe hook, on the pump's title cadence: a captured
/// or full-rate title every 20 ms (flames paint on their 37 ms deadline), a
/// visible watch-only title once a second, and a draw-off title once per
/// [`IDLE_PARK_MS`] so a draw toggle still lands, with no renderer. User
/// input is applied as it arrives, and a Log In made while the owner already
/// waits to log in is dropped: it asks for nothing new. The owner builds one
/// when a wait starts and drops it before the pump, with its own render
/// head, takes over.
pub struct TitleWait {
    slot: SlotLoop,
    input: Option<Arc<SlotInput>>,
    render: Option<SlotRender>,
    last_frame: Option<Instant>,
}

impl TitleWait {
    pub fn new(input: Option<Arc<SlotInput>>, render: Option<SlotRender>) -> Self {
        Self {
            slot: SlotLoop::new(),
            input,
            render,
            last_frame: None,
        }
    }

    /// Run the logged-out title frame that is due, if any. `per_frame` runs
    /// after `mainloop`, where the pump runs its per-frame hook (the panel
    /// mirrors draw and focus there). Returns how long the owner may block
    /// before the next frame is due.
    pub fn frame(
        &mut self,
        client: &mut Client,
        username: &str,
        mut per_frame: impl FnMut(&mut Client),
    ) -> Duration {
        debug_assert!(!client.ingame, "a login wait runs on the title");
        let input = self.input.as_deref();
        let interval = if frame_cadence(client, input) {
            FRAME_MS
        } else if client.draw {
            WATCH_PARK_MS
        } else {
            IDLE_PARK_MS
        };
        let started = Instant::now();
        let now = self.slot.pacing_now(started);
        if let Some(since) = self.last_frame.map(|last| now.duration_since(last)) {
            if since < interval {
                return interval - since;
            }
        }
        self.last_frame = Some(now);
        let mut run_sends = 0;
        Host::client_frame_observed(
            client,
            &mut self.slot,
            username,
            input,
            self.render.as_ref(),
            &mut run_sends,
            None,
            &mut |c, _, _, _, _| {
                per_frame(c);
                false
            },
        );
        let _ = client.take_title_login_request();
        interval.saturating_sub(started.elapsed())
    }
}

/// Frame-loop cadence: a slot that captures input, is still loading (TV
/// static re-rolls every 20 ms), or runs full-rate (the panel's sidecar-50
/// pref, or the TV full-rate latch) keeps the fixed 20 ms loop — that loop
fn slot_want_cpu(input: Option<&SlotInput>) -> bool {
    let from_slot = input.map(|i| i.prefer_cpu()).unwrap_or(false);
    let from_env = std::env::var("BOT_CPU").map(|v| v == "1").unwrap_or(false);
    from_slot || from_env
}

/// Whether this slot's 20 ms loop is the **input** cadence (`SlotInput`
/// but not capture/full-rate is **watch-only 1 fps**: the picture only
/// refreshes once a second, so the slot parks on the 1 s wall-clock bound
/// instead of holding the 20 ms sim loop for a 1 fps sidecar. `busy`
/// (script/cheat/nav work from the observe hook) also keeps a slot on the
/// frame loop.
fn frame_cadence(client: &Client, input: Option<&SlotInput>) -> bool {
    input.map(|i| i.enabled()).unwrap_or(false)
        || input.is_some_and(SlotInput::key_input_active)
        || (client.draw
            && (input.map(|i| i.full_rate()).unwrap_or(false)
                || (client.ingame && client.scene_state != 2)))
}

/// A watch-only 1 fps sidecar: the renderer is on but nothing needs the
/// 20 ms loop (no capture, no full-rate, not still loading) — it parks on
/// the 1 s wall-clock repaint bound.
fn watch_only(client: &Client, input: Option<&SlotInput>) -> bool {
    client.draw && !frame_cadence(client, input)
}

/// Payload bytes the client's stream has consumed; 0 when no stream.
fn stream_bytes(client: &Client) -> u64 {
    client.stream.as_ref().map(|s| s.bytes_in()).unwrap_or(0)
}

/// Re-arm sim flags after dropping a `Renderer`.
///
/// Draw-off: dematerialize overlay meshes (stamps stay) and re-arm
/// overlay + share-light. Backend flip (`draw` stays on): overlay meshes
/// stay on the sim, but loc models died with the head — re-arm share-light
/// and dirty `minimap_level` so the new pixmap is composed.
fn rearm_after_head_drop(client: &mut Client, draw_off_edge: bool, backend_flip: bool) {
    if draw_off_edge {
        client.world.dematerialize_overlay();
    } else if backend_flip {
        client.world.share_light_pending = true;
        client.minimap_level = -1;
    }
}

/// How far past a timed wait's deadline the thread resumed (zero when
/// there was no timed wait). The capacity measure where the OS has neither
/// a run-queue nor a thread CPU clock.
fn wake_overshoot(deadline: Option<Instant>, now: Instant) -> Duration {
    deadline.map_or(Duration::ZERO, |deadline| {
        now.saturating_duration_since(deadline)
    })
}

/// Why a park returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ParkWake {
    /// The client socket became readable (data, EOF, or a socket error).
    Socket,
    /// A control kick landed (focus/draw/stop/spawn).
    Control,
    /// The park timeout (game-tick bound, or the stall bound) elapsed.
    Timeout,
}

/// Readiness includes WS leftovers and TLS/tungstenite buffers, not just
/// kernel bytes. `available` is nonblocking; an error wakes the ordinary
/// client transport-loss path. A stalled partial packet remains suppressed.
fn buffered_socket_ready(client: &mut Client, poll_socket: bool) -> bool {
    poll_socket
        && client
            .stream
            .as_mut()
            .is_some_and(|stream| stream.available().map_or(true, |bytes| bytes != 0))
}

/// Block until the client socket is readable, a control wake lands, or
/// `timeout` elapses. The socket is polled only when `poll_socket` — a
/// previous no-consumption wake (EOF or a packet still mid-flight) leaves
/// the socket permanently readable, so re-polling it would busy-spin.
/// No socket and no control channel falls back to sleeping the timeout.
///
/// Unix production body is stack `[pollfd; 2]` + inline `libc::poll` (no
/// heap). Windows counterpart uses fixed `[WSAPOLLFD; 2]` + `WSAPoll`.
#[cfg(unix)]
#[allow(unsafe_code)]
fn park(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
    timeout: Duration,
) -> ParkWake {
    if buffered_socket_ready(client, poll_socket) {
        if let Some(ctl) = ctl {
            ctl.drain();
        }
        return ParkWake::Socket;
    }
    let mut fds = [libc::pollfd {
        fd: -1,
        events: 0,
        revents: 0,
    }; 2];
    let mut n = 0usize;
    if let Some(ctl) = ctl {
        fds[n] = libc::pollfd {
            fd: ctl.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        n += 1;
    }
    let socket = if poll_socket {
        client.stream.as_ref().map(|stream| {
            fds[n] = libc::pollfd {
                fd: stream.fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let idx = n;
            n += 1;
            idx
        })
    } else {
        None
    };
    if n == 0 {
        thread::sleep(timeout);
        return ParkWake::Timeout;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let rc = unsafe { libc::poll(fds.as_mut_ptr(), n as libc::nfds_t, ms) };
    if rc > 0 {
        let fired = |i: usize| {
            fds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
        };
        let control_fired = ctl.is_some() && fired(0);
        if control_fired {
            // Consume the kick bytes: an undrained control fd stays
            // readable and would re-fire every park (busy loop).
            ctl.unwrap().drain();
        }
        if let Some(i) = socket {
            if fired(i) {
                return ParkWake::Socket;
            }
        }
        if control_fired {
            return ParkWake::Control;
        }
    }
    ParkWake::Timeout
}

/// Windows park: fixed-size stack `WSAPoll` arrays (max 2 handles), same
/// control-drain / socket-priority / timeout semantics as the Unix body.
#[cfg(windows)]
#[allow(unsafe_code)]
fn park(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
    timeout: Duration,
) -> ParkWake {
    if buffered_socket_ready(client, poll_socket) {
        if let Some(ctl) = ctl {
            ctl.drain();
        }
        return ParkWake::Socket;
    }
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLIN, POLLNVAL, SOCKET, WSAPOLLFD,
    };
    let mut fds = [WSAPOLLFD {
        fd: SOCKET::MAX,
        events: 0,
        revents: 0,
    }; 2];
    let mut n = 0usize;
    if let Some(ctl) = ctl {
        fds[n] = WSAPOLLFD {
            fd: ctl.raw_socket() as SOCKET,
            events: POLLIN,
            revents: 0,
        };
        n += 1;
    }
    let socket = if poll_socket {
        client.stream.as_ref().map(|stream| {
            fds[n] = WSAPOLLFD {
                fd: stream.raw_socket() as SOCKET,
                events: POLLIN,
                revents: 0,
            };
            let idx = n;
            n += 1;
            idx
        })
    } else {
        None
    };
    if n == 0 {
        thread::sleep(timeout);
        return ParkWake::Timeout;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), n as u32, ms) };
    if rc > 0 {
        let fired = |i: usize| fds[i].revents & (POLLIN | POLLHUP | POLLERR | POLLNVAL) != 0;
        let control_fired = ctl.is_some() && fired(0);
        if control_fired {
            // Consume the kick bytes: an undrained control handle stays
            // readable and would re-fire every park (busy loop).
            ctl.unwrap().drain();
        }
        if let Some(i) = socket {
            if fired(i) {
                return ParkWake::Socket;
            }
        }
        if control_fired {
            return ParkWake::Control;
        }
    }
    ParkWake::Timeout
}

#[cfg(test)]
fn stream_wait_handle(stream: &client::io::ClientStream) -> slot_io::WaitHandle {
    #[cfg(unix)]
    {
        stream.fd()
    }
    #[cfg(windows)]
    {
        stream.raw_socket()
    }
}

/// Fast logged-out paint cadence for a captured/full-rate title. The first
/// visible title paints immediately; thereafter a paint is due only when the
/// flame clock reaches 37 ms or on the in-game → title edge (`dirty`). An
/// edge paint does not postpone the next flame deadline.
fn title_raster_this_tick(
    draw: bool,
    dirty: bool,
    now: Instant,
    last_flame: &mut Option<Instant>,
    was_on: &mut bool,
) -> bool {
    if !draw {
        *was_on = false;
        return false;
    }
    let rising = !*was_on;
    *was_on = true;
    let flame_due =
        rising || last_flame.is_none_or(|last| now.duration_since(last) >= TITLE_FLAME_FRAME_TIME);
    if flame_due {
        *last_flame = Some(now);
    }
    flame_due || dirty
}

/// Watch-only repaint bound: the rail/sidecar picture refreshes once a
/// wall-clock second. Elapsed time, not a tick count — the slot is parked
/// on [`WATCH_PARK_MS`], so ticks (one per wake) are not a clock.
const WATCH_PAINT_MS: Duration = Duration::from_secs(1);

/// rs2b0t rail: watch-only paints on a 1 s **wall-clock** cadence — the
/// slot is parked, so ticks are not a clock; elapsed time since the last
/// paint decides, not a tick count. The first tick after draw rises paints
/// immediately so checking the box is not a cold hitch. Capture (input /
/// TV static / full-rate) paints every tick. Draw off never paints.
fn raster_this_tick(
    draw: bool,
    capture: bool,
    now: Instant,
    last_paint: &mut Option<Instant>,
    was_on: &mut bool,
) -> bool {
    if !draw {
        *was_on = false;
        return false;
    }
    if capture {
        *last_paint = Some(now);
        *was_on = true;
        return true;
    }
    let rising = !*was_on;
    *was_on = true;
    let due = match *last_paint {
        Some(last) => rising || now.duration_since(last) >= WATCH_PAINT_MS,
        None => true, // first watch paint: nothing painted yet
    };
    if due {
        *last_paint = Some(now);
    }
    due
}

/// A GPU nav overlay is retained outside the ordinary scene. Clearing its
/// input needs one normal head paint so the clean scene replaces the old
/// composite; CPU rendering keeps its existing cadence.
fn nav_overlay_refresh_due(
    nav_paint_removed: bool,
    draw: bool,
    backend_flip: bool,
    backend_kind: Option<BackendKind>,
) -> bool {
    nav_paint_removed && draw && !backend_flip && backend_kind == Some(BackendKind::Gpu)
}

/// Per-login post-drain state: snapshot, auto-run echo, the full-rate switch,
/// the random-event guardian, and the render head a drawing slot attaches.
/// The script run policy is supplied by the outer slot thread.
struct SlotLoop {
    pump: Pump,
    snapshot: GameSnapshot,
    run_on: bool,
    run_sends: u32,
    /// Host-owned run-scoped auto-run overlay and runtime fence.
    run_policy: ScriptRunPolicy,
    /// The slot's real `ProfileSettings` (wired once by `run_client` from
    /// the vault profile; the guardian's toggle reads it). `random_events`,
    /// `lamp_auto`, and `lamp_skill` are refreshed each frame from the
    /// live atomics below.
    settings: ProfileSettings,
    /// Live guardian toggle (shared with `SlotArm::random_events`): a
    /// panel/TUI flip reaches the running slot without a respawn.
    random_events: Arc<AtomicBool>,
    /// Live lamp auto-use toggle (shared with `SlotArm::lamp_auto`).
    lamp_auto: Arc<AtomicBool>,
    /// Live lamp skill choice (shared with `SlotArm::lamp_skill`).
    lamp_skill: Arc<Mutex<String>>,
    /// Live per-event policy map shared with the profile arm.
    random_event_policies: Arc<Mutex<BTreeMap<String, vault::RandomEventPolicy>>>,
    /// Selected content for the bound client revision; missing content never
    /// substitutes a guessed hostile-NPC range.
    game_data: Option<Arc<SelectedGameData>>,
    /// Random-event guardian (act/hold; the trapped-kind hold and the
    /// `on_random` knock live here).
    guardian: Guardian,
    /// Slot sessions the guardian has served: the session of its episode keys.
    guardian_session: u32,
    /// Last status published by the guardian. The 289 idle-timer
    /// interruption consumes this before the next `mainloop` pass.
    guardian_status: RandomStatus,
    /// The slot's attached render head: its service lease and the backend
    /// that draws it, with the build request it was made for. `None` while
    /// draw is off or the attach was refused.
    head: Option<Head>,
    /// The last failed attach, logged once until a head attaches or draw
    /// turns off.
    attach_error: Option<RenderError>,
    /// `Instant` of the last paint: the watch-only 1 fps decision repaints
    /// when it is ≥1 s old, and a fast title keeps its flame deadline here.
    raster_last: Option<Instant>,
    raster_was_on: bool,
    /// Elapsed entity time, independent of packet and render cadence.
    entity_cycle_at: Option<Instant>,
    /// Tests pin the host clock so paint and entity cycles are deterministic.
    #[cfg(test)]
    pacing_now: Option<Instant>,
    /// `client.draw` from the previous frame. The draw-off detach
    /// dematerializes the headed overlay meshes on the falling edge, so a
    /// parked draw-off slot does not re-walk the tile grid every frame.
    draw_was_on: bool,
    loop_ns: u64,
    raster_ns: u64,
    /// Wall time of the observe hook (`script_observe` + snapshot encode).
    observe_ns: u64,
    /// Per-observe thread CPU and allocation counters for the opt-in cost probe.
    #[cfg(feature = "observe-cost-profile")]
    observe_cost_cpu_ns: u64,
    #[cfg(feature = "observe-cost-profile")]
    observe_cost_cpu_samples: u64,
    #[cfg(feature = "observe-cost-profile")]
    observe_cost_frames: u64,
    #[cfg(feature = "observe-cost-profile")]
    observe_cost_allocations: u64,
    #[cfg(feature = "observe-cost-profile")]
    observe_cost_allocated_bytes: u64,
    /// Max single observe in the current `BOT_DEBUG` window.
    observe_max_ns: u64,
    paint_n: u64,
    skip_n: u64,
    /// Game-tick edges (`PLAYER_INFO` this drain). Counted internally;
    /// printed in the 50-frame summary, not per tick.
    tick_n: u64,
    /// Deadline of the 20 ms frame sleep, set only when the frame slept.
    next_wake: Option<Instant>,
    log_n: u32,
    /// Totals at the last `BOT_DEBUG` window line (deltas, not cumulatives).
    dbg: DebugSnap,
    dbg_at: Option<Instant>,
    #[cfg(feature = "performance-profile")]
    profile: Option<Arc<performance_profile::SlotTiming>>,
    #[cfg(feature = "performance-profile")]
    profile_published_at: Instant,
}

impl SlotLoop {
    /// A loop with default settings: host tests and a [`TitleWait`], whose
    /// frames never reach the in-game guardian or auto-run.
    fn new() -> Self {
        Self::with_settings(
            ProfileSettings::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(Mutex::new("strength".to_string())),
            ScriptRunPolicy::default(),
            Arc::new(Mutex::new(BTreeMap::new())),
        )
    }

    fn with_settings(
        settings: ProfileSettings,
        random_events: Arc<AtomicBool>,
        lamp_auto: Arc<AtomicBool>,
        lamp_skill: Arc<Mutex<String>>,
        run_policy: ScriptRunPolicy,
        random_event_policies: Arc<Mutex<BTreeMap<String, vault::RandomEventPolicy>>>,
    ) -> Self {
        Self {
            pump: Pump::new(),
            snapshot: GameSnapshot::new(),
            run_on: false,
            run_sends: 0,
            run_policy,
            settings,
            random_events,
            lamp_auto,
            lamp_skill,
            guardian: Guardian::new(),
            guardian_session: 0,
            guardian_status: RandomStatus::default(),
            head: None,
            attach_error: None,
            random_event_policies,
            game_data: None,
            raster_last: None,
            raster_was_on: false,
            entity_cycle_at: None,
            #[cfg(test)]
            pacing_now: None,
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

    /// The instant the paint cadence is measured at: this tick's start (a
    /// test may pin it instead).
    fn pacing_now(&self, tick_start: Instant) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.pacing_now {
            return now;
        }
        tick_start
    }

    /// Recover missed 20 ms cycles on every slot, including late focused
    /// and busy frames, before new packets replace routes or animations.
    /// Advance only entity and presentation state, including cutscene camera
    /// updates. Never replay I/O or input timers.
    fn recover_entity_cycles(&mut self, client: &mut Client, now: Instant) {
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
    fn publish_profile(&mut self, username: &str) {
        if self.profile_published_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        #[cfg(feature = "observe-cost-profile")]
        let observe_cost = performance_profile::ObserveCost {
            cpu_ns: self.observe_cost_cpu_ns,
            cpu_samples: self.observe_cost_cpu_samples,
            frames: self.observe_cost_frames,
            allocations: self.observe_cost_allocations,
            allocated_bytes: self.observe_cost_allocated_bytes,
        };
        #[cfg(not(feature = "observe-cost-profile"))]
        let observe_cost = performance_profile::ObserveCost::default();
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

    fn after_drain(&mut self, client: &mut Client) -> DrainResult {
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

    fn apply_auto_run(&mut self, client: &mut Client) {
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
        let modal_free = auto_run::modal_free(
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

/// Publish one client drain into a host snapshot. Logout and every successful
/// login/reconnect establish a new empty session view at the current generation
/// watermark; ordinary drains rebuild only dirty families and advance the host
/// tick only from the client's actual PLAYER_INFO observation.
///
/// This is the shared production seam for slot loops and narrow harnesses:
/// callers own the [`Pump`] and pass its exact [`DrainResult`].
pub fn publish_snapshot(snapshot: &mut GameSnapshot, client: &Client, result: DrainResult) {
    if !client.ingame {
        snapshot.reset_session(result.gens);
        return;
    }
    if result.session_changed {
        // A reconnect drain may include old-session packets before its grant.
        snapshot.reset_session(client.session_start_gens());
    }
    snapshot.rebuild_from_drain_at(
        client,
        result.packet_delta,
        result.received_at,
        if result.session_changed {
            None
        } else {
            capacity::last_service_delay()
        },
    );
}

/// Result of publishing a frontend-owned snapshot from the client's real
/// generation/session watermarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrontendPublication {
    /// Logout or a successful login/reconnect replaced the observed session.
    pub session_boundary: bool,
    /// The snapshot was reset or at least one packet family moved.
    pub changed: bool,
}

impl Host {
    /// Publish a snapshot owned outside the slot loop while preserving the
    /// production [`Pump`] and [`publish_snapshot`] semantics. Frontends call
    /// this from the post-drain frame hook; `last` is its incremental pump
    /// cursor (separate from snapshot gens because PLAYER_INFO is a tick edge),
    /// so no second world copy or pointer/socket identity heuristic is needed.
    pub fn publish_frontend_snapshot(
        last: &mut client::client::ClientGens,
        snapshot: &mut GameSnapshot,
        client: &Client,
    ) -> FrontendPublication {
        let mut pump = Pump::from_gens(*last);
        let result = pump.drain_client(client);
        *last = pump.last();
        let session_boundary = result.session_changed || !client.ingame;
        let changed = session_boundary || result.dirty.any();
        publish_snapshot(snapshot, client, result);
        FrontendPublication {
            session_boundary,
            changed,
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

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
