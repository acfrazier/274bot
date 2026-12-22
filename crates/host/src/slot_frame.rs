//! The per-slot frame loop: `Host::spawn_slot` / `run_client` /
//! `run_client_with_event_policies`, the run-loop passes, one 20 ms frame
//! (`client_frame_observed`) and the logged-out [`TitleWait`] frame.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use api::game_data::SelectedGameData;
use api::host_log;
use api::hostlog::{Category, Level};
use client_adapter::client_types::ClientConfig;
use client_adapter::config::{Cache, IfType, IfTypeMut};
use client_adapter::Client;
use vault::{Profile, ProfileSettings, RandomEventPolicy};

use crate::capacity;
use crate::lock_order::Mutex;
use crate::random::{DetectedRandom, RandomClaim, RandomClaimSource, RandomStatus};
use crate::render_head::{self, Head, SlotRender};
use crate::script_policy::ScriptRunPolicy;
use crate::slot_cadence;
use crate::slot_io::{SlotInput, SlotPark};
use crate::slot_loop::{FrameIo, SlotLoop, SlotLoopWiring};
use crate::slot_phases as phases;
use crate::Host;

#[cfg(windows)]
struct FrameTimer;

#[cfg(windows)]
impl FrameTimer {
    fn request() -> Option<Self> {
        // SAFETY: The API takes a millisecond period and no pointers. Only a
        // successful request needs a matching release.
        if unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) } == 0 {
            Some(Self)
        } else {
            None
        }
    }
}

#[cfg(windows)]
impl Drop for FrameTimer {
    fn drop(&mut self) {
        // SAFETY: Each guard owns one successful request for this same period.
        unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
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
        debug_assert!(!client.ingame(), "a login wait runs on the title");
        let input = self.input.as_deref();
        let interval = if slot_cadence::frame_cadence(client, input) {
            slot_cadence::FRAME_MS
        } else if client.draw_enabled() {
            slot_cadence::WATCH_PARK_MS
        } else {
            slot_cadence::IDLE_PARK_MS
        };
        let started = Instant::now();
        let now = self.slot.pacing_now(started);
        if let Some(since) = self.last_frame.map(|last| now.duration_since(last)) {
            let remaining = interval.saturating_sub(since);
            if !remaining.is_zero() {
                return remaining;
            }
        }
        self.last_frame = Some(now);
        let mut run_sends = 0;
        Host::client_frame_observed(
            client,
            &mut self.slot,
            username,
            FrameIo {
                input,
                render: self.render.as_ref(),
            },
            RunCtl {
                run_sends: &mut run_sends,
                knock: None,
            },
            &mut |c, _, _, _, _, _| {
                per_frame(c);
                false
            },
        );
        let _ = client.take_title_login_request();
        interval.saturating_sub(started.elapsed())
    }
}

fn slot_observe_no_work(
    _client: &mut Client,
    _username: &str,
    _run_sends: u32,
    _status: &RandomStatus,
    _run_policy: &mut ScriptRunPolicy,
    _frame: (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
) -> bool {
    false
}

fn slot_probe_never(_client: &mut Client) -> bool {
    false
}

fn slot_knock_host(_random: &DetectedRandom) -> RandomClaim {
    RandomClaim::Host
}

fn spawn_slot_thread(
    config: ClientConfig,
    profile: Profile,
    cache: Arc<Cache>,
    ifaces_template: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut_template: Arc<Vec<Option<Arc<IfTypeMut>>>>,
) {
    api::hostlog::bind_slot(&profile.username);
    let mut client = crate::prepare_client(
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
    Host::run_client(
        &mut client,
        ClientRun {
            username: profile.username,
            settings,
            random_events: Arc::new(AtomicBool::new(true)),
            lamp_auto: Arc::new(AtomicBool::new(lamp_auto)),
            lamp_skill: Arc::new(Mutex::new(lamp_skill)),
            input: None,
            render: None,
            ctl: None,
            run_policy: ScriptRunPolicy::default(),
            observe: slot_observe_no_work,
            probe: slot_probe_never,
            knock: slot_knock_host,
        },
    );
}

/// The per-frame collaborators the run-loop passes borrow, bundled per
/// iteration so each pass takes one context instead of nine arguments.
struct FrameCtx<'a, F, K> {
    client: &'a mut Client,
    slot: &'a mut SlotLoop,
    username: &'a str,
    input: Option<&'a SlotInput>,
    render: Option<&'a SlotRender>,
    ctl: Option<&'a SlotPark>,
    observe: &'a mut F,
    knock: &'a mut K,
    run_sends: &'a mut u32,
    busy: &'a mut bool,
    socket_stalled: &'a mut bool,
    slept: &'a mut Duration,
}

impl<'a, F, K> FrameCtx<'a, F, K>
where
    F: FnMut(
        &mut Client,
        &str,
        u32,
        &RandomStatus,
        &mut ScriptRunPolicy,
        (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
    ) -> bool,
    K: RandomClaimSource,
{
    /// Run one frame tick, returning the observer's busy flag.
    fn tick(&mut self) -> (bool, RandomStatus) {
        let knock: &mut dyn RandomClaimSource = self.knock;
        Host::client_tick(
            self.client,
            self.slot,
            self.username,
            FrameIo {
                input: self.input,
                render: self.render,
            },
            RunCtl {
                run_sends: self.run_sends,
                knock: Some(knock),
            },
            self.observe,
        )
    }
}

/// One frame-cadence pass: drain the control wake, run one tick, then sleep
/// the leftover of the 20 ms period. Returns the new busy flag.
fn frame_pass<F, K>(ctx: &mut FrameCtx<'_, F, K>) -> bool
where
    F: FnMut(
        &mut Client,
        &str,
        u32,
        &RandomStatus,
        &mut ScriptRunPolicy,
        (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
    ) -> bool,
    K: RandomClaimSource,
{
    if let Some(ctl) = ctx.ctl {
        ctl.drain();
    }
    *ctx.socket_stalled = false;
    let start = Instant::now();
    let overshoot = slot_cadence::wake_overshoot(ctx.slot.next_wake.take(), start);
    let (new_busy, _) = ctx.tick();
    let end = Instant::now();
    capacity::record_service(capacity::Service {
        at: start,
        end,
        slept: std::mem::take(ctx.slept),
        overshoot,
        ticks: ctx.client.api_gens().player_info,
    });
    if let Some(rest) = slot_cadence::FRAME_MS.checked_sub(end - start) {
        thread::sleep(rest);
        *ctx.slept += rest;
        ctx.slot.next_wake = Some(start + slot_cadence::FRAME_MS);
    }
    new_busy
}

/// One frame of a slot paced by a lockstep engine: no 20 ms sleep and no idle park, since the
/// world only moves when the pacer steps it. `false` leaves the frame to the normal cadence:
/// no engine, or a client that is not in game.
#[cfg(feature = "lockstep")]
fn lockstep_pass<F, K>(ctx: &mut FrameCtx<'_, F, K>) -> bool
where
    F: FnMut(
        &mut Client,
        &str,
        u32,
        &RandomStatus,
        &mut ScriptRunPolicy,
        (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
    ) -> bool,
    K: RandomClaimSource,
{
    let Some(mut pacer) = ctx.slot.lockstep.take() else {
        return false;
    };
    let drives = crate::lockstep::Pacer::drives(ctx.client);
    if drives {
        if let Some(ctl) = ctx.ctl {
            ctl.drain();
        }
        *ctx.socket_stalled = false;
        let (busy, _) = ctx.tick();
        *ctx.busy = busy;
        pacer.after_frame(
            ctx.client,
            !busy && !slot_cadence::frame_cadence(ctx.client, ctx.input),
        );
    } else {
        pacer.release();
    }
    ctx.slot.lockstep = Some(pacer);
    drives
}

/// One idle pass: park until a packet, a control kick, or the bound, then
/// run one tick and re-evaluate. A watch-only sidecar wakes on the 1 s
/// repaint bound; everything else on the game-tick bound.
fn idle_pass<F, K>(ctx: &mut FrameCtx<'_, F, K>)
where
    F: FnMut(
        &mut Client,
        &str,
        u32,
        &RandomStatus,
        &mut ScriptRunPolicy,
        (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
    ) -> bool,
    K: RandomClaimSource,
{
    let before = slot_cadence::stream_bytes(ctx.client);
    let timeout = if *ctx.socket_stalled {
        slot_cadence::STALL_PARK_MS
    } else if slot_cadence::watch_only(ctx.client, ctx.input) {
        slot_cadence::WATCH_PARK_MS
    } else {
        slot_cadence::IDLE_PARK_MS
    };
    let parked = Instant::now();
    let slept_over = slot_cadence::wake_overshoot(ctx.slot.next_wake.take(), parked);
    let reason = slot_cadence::park(ctx.client, ctx.ctl, !*ctx.socket_stalled, timeout);
    let now = Instant::now();
    *ctx.slept += now.saturating_duration_since(parked).min(timeout);
    let overshoot = slept_over + slot_cadence::wake_overshoot(Some(parked + timeout), now);
    let (new_busy, _) = ctx.tick();
    capacity::record_service(capacity::Service {
        at: now,
        end: Instant::now(),
        slept: std::mem::take(ctx.slept),
        overshoot,
        ticks: ctx.client.api_gens().player_info,
    });
    *ctx.busy = new_busy;
    if slot_cadence::stream_bytes(ctx.client) != before {
        *ctx.socket_stalled = false;
    } else if reason == slot_cadence::ParkWake::Socket {
        *ctx.socket_stalled = true;
    }
}

/// The bundle `run_client` threads to the frozen
/// `run_client_with_event_policies`: every collaborator but the client.
pub struct ClientRun<F, P, K> {
    /// Slot log label (the profile username).
    pub username: String,
    /// The slot's vault profile settings.
    pub settings: ProfileSettings,
    /// Live guardian toggle.
    pub random_events: Arc<AtomicBool>,
    /// Live lamp auto-use toggle.
    pub lamp_auto: Arc<AtomicBool>,
    /// Live lamp skill choice.
    pub lamp_skill: Arc<Mutex<String>>,
    /// Optional captured input.
    pub input: Option<Arc<SlotInput>>,
    /// Optional render head source.
    pub render: Option<SlotRender>,
    /// Optional control wake.
    pub ctl: Option<Arc<SlotPark>>,
    /// Host-owned script run-policy overlay.
    pub run_policy: ScriptRunPolicy,
    /// The observe hook.
    pub observe: F,
    /// The stop probe.
    pub probe: P,
    /// The script's rising-edge `on_random` arm.
    pub knock: K,
}

/// The live random-event policy map and the selected game data a slot's run
/// loop shares beyond its [`ClientRun`].
pub struct EventPolicyWiring {
    /// The shared live random-event policy map.
    pub random_event_policies: Arc<Mutex<BTreeMap<String, RandomEventPolicy>>>,
    /// Selected game data from the bound connection profile, if any.
    pub game_data: Option<Arc<SelectedGameData>>,
}

impl Host {
    /// Spawn one slot thread. Builds a `Client` from the shared cache/iface
    /// template (see [`crate::prepare_client`]), then drives `mainloop` via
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
            spawn_slot_thread(config, profile, cache, ifaces_template, ifaces_mut_template)
        })
    }

    /// Drive one client's `mainloop` at the slot cadence until the probe
    /// returns true. See [`Host::run_client_with_event_policies`]; this
    /// convenience derives the live policy map from `settings` and attaches no
    /// selected game data.
    pub fn run_client<F, P, K>(client: &mut Client, run: ClientRun<F, P, K>) -> ScriptRunPolicy
    where
        F: FnMut(
            &mut Client,
            &str,
            u32,
            &RandomStatus,
            &mut ScriptRunPolicy,
            (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
        ) -> bool,
        P: FnMut(&mut Client) -> bool,
        K: RandomClaimSource,
    {
        let wiring = EventPolicyWiring {
            random_event_policies: Arc::new(Mutex::new(run.settings.random_event_policies.clone())),
            game_data: None,
        };
        Self::run_client_with_event_policies(client, run, wiring)
    }

    /// Like [`Host::run_client`], with a shared live policy map and selected
    /// game data from host-play's bound connection profile.
    pub fn run_client_with_event_policies<F, P, K>(
        client: &mut Client,
        run: ClientRun<F, P, K>,
        wiring: EventPolicyWiring,
    ) -> ScriptRunPolicy
    where
        F: FnMut(
            &mut Client,
            &str,
            u32,
            &RandomStatus,
            &mut ScriptRunPolicy,
            (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
        ) -> bool,
        P: FnMut(&mut Client) -> bool,
        K: RandomClaimSource,
    {
        let ClientRun {
            username,
            input,
            render,
            ctl,
            mut observe,
            mut probe,
            mut knock,
            ..
        } = run;
        let username = username.as_str();
        let mut slot = Box::new(SlotLoop::with_settings(SlotLoopWiring {
            settings: run.settings,
            random_events: run.random_events,
            lamp_auto: run.lamp_auto,
            lamp_skill: run.lamp_skill,
            run_policy: run.run_policy,
            random_event_policies: wiring.random_event_policies,
        }));
        slot.game_data = wiring.game_data;
        if let Some(input) = &input {
            input.bind_outbound_observer(client);
        }
        #[cfg(feature = "performance-profile")]
        {
            slot.profile = Some(crate::performance_profile::register(username));
        }
        let mut run_sends = 0u32;
        let mut busy = true;
        let mut socket_stalled = false;
        let mut slept = Duration::ZERO;
        #[cfg(windows)]
        let _frame_timer = FrameTimer::request();
        capacity::begin_services(client.api_gens().player_info);
        loop {
            if probe(client) {
                if let Some(input) = &input {
                    input.cancel_native_keys(client.input_shell_mut());
                }
                capacity::end_services();
                return slot.run_policy;
            }
            let mut ctx = FrameCtx {
                client,
                slot: &mut slot,
                username,
                input: input.as_deref(),
                render: render.as_ref(),
                ctl: ctl.as_deref(),
                observe: &mut observe,
                knock: &mut knock,
                run_sends: &mut run_sends,
                busy: &mut busy,
                socket_stalled: &mut socket_stalled,
                slept: &mut slept,
            };
            #[cfg(feature = "lockstep")]
            if lockstep_pass(&mut ctx) {
                continue;
            }
            if slot_cadence::frame_cadence(ctx.client, ctx.input) || *ctx.busy {
                let new_busy = frame_pass(&mut ctx);
                *ctx.busy = new_busy;
                continue;
            }
            idle_pass(&mut ctx);
        }
    }

    /// Apply packets and refresh the guardian before observing this frame.
    /// Observation still precedes paint, so draw/focus changes affect this
    /// frame. Returns the observer's busy flag and the fresh guardian status.
    pub(crate) fn client_tick<F>(
        client: &mut Client,
        slot: &mut SlotLoop,
        username: &str,
        io: FrameIo<'_, '_>,
        ctl: RunCtl<'_>,
        observe: &mut F,
    ) -> (bool, RandomStatus)
    where
        F: FnMut(
            &mut Client,
            &str,
            u32,
            &RandomStatus,
            &mut ScriptRunPolicy,
            (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
        ) -> bool,
    {
        let _profile_tick = client_adapter::profiling::CLIENT_TICK.start();
        Self::client_frame_observed(client, slot, username, io, ctl, observe)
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
    /// sends. Returns the observer's busy flag and the [`RandomStatus`] the
    /// guardian published this frame. `knock` is the script's rising-edge
    /// `on_random` arm; `None` (no scripts on the slot) keeps the claim Host.
    fn client_frame_observed<F>(
        client: &mut Client,
        slot: &mut SlotLoop,
        username: &str,
        io: FrameIo<'_, '_>,
        mut ctl: RunCtl<'_>,
        observe: &mut F,
    ) -> (bool, RandomStatus)
    where
        F: FnMut(
            &mut Client,
            &str,
            u32,
            &RandomStatus,
            &mut ScriptRunPolicy,
            (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
        ) -> bool,
    {
        let FrameIo { input, render } = io;
        let _render_budget_scope = slot_budget_scope_for(client, slot);
        client.set_external_reconnect_owner(true);
        client.set_hosted_title_label(Some(username));
        phases::frame_input(client, input);
        let was_ingame = client.ingame();
        slot.settings.random_events = slot.random_events.load(Ordering::Relaxed);
        let t_loop = Instant::now();
        phases::run_mainloop(client, slot, t_loop, input);
        let title_dirty = was_ingame && !client.ingame();
        reset_title_raster(slot, title_dirty);
        slot.loop_ns = slot
            .loop_ns
            .wrapping_add(t_loop.elapsed().as_nanos() as u64);
        let (result, snapshot_was_ingame) = slot.after_drain(client);
        phases::sync_guardian_settings(slot);
        let status = phases::guardian_tick(client, slot, ctl.knock.take());
        slot.guardian_status = status.clone();
        slot.tick_n = slot.tick_n.wrapping_add(result.packet_delta);
        let want_cpu = slot_cadence::slot_want_cpu(input);
        phases::nav_debug_drawable(client, slot, want_cpu);
        let (busy, nav_paint_removed) = observe_phase(
            client,
            slot,
            username,
            ctl.run_sends,
            observe,
            phases::ObservedDrain {
                status: &status,
                drain: result,
                snapshot_was_ingame,
            },
        );
        slot.apply_auto_run(client);
        let busy = busy || client.has_unflushed_outbound();
        let frame = run_paint(PaintDecision {
            client,
            slot,
            username,
            render,
            input,
            want_cpu,
            title_dirty,
            nav_paint_removed,
            t_loop,
        });
        slot.log_n = slot.log_n.wrapping_add(1);
        #[cfg(feature = "performance-profile")]
        slot.publish_profile(username);
        phases::frame_debug_summary(slot, username, t_loop);
        publish_frame(slot, client, frame);
        *ctl.run_sends = slot.run_sends;
        (busy, status)
    }
}

/// The run-control bundle for one frame: the running auto-run send count and
/// the script's rising-edge `on_random` arm.
pub(crate) struct RunCtl<'a> {
    run_sends: &'a mut u32,
    knock: Option<&'a mut dyn RandomClaimSource>,
}

/// Clear the raster cache on a title transition (leaving the game) so the
/// next in-game frame repaints rather than reusing the title raster.
fn reset_title_raster(slot: &mut SlotLoop, title_dirty: bool) {
    if title_dirty {
        slot.raster_last = None;
        slot.raster_was_on = false;
    }
}

/// Acquire the render budget scope for this frame: only when the slot is
/// drawing or a head is attached. The scope is RAII and drops at frame end.
fn slot_budget_scope_for(
    client: &Client,
    slot: &SlotLoop,
) -> Option<client_adapter::render::budget::RenderBudgetScope> {
    if client.draw_enabled() || slot.head.is_some() {
        render_head::slot_budget_scope(slot.head.as_ref())
    } else {
        None
    }
}

/// The nav-debug and observe-hook phase: publish nav-draw demand, run the
/// observer once, release a removed GPU nav overlay, and fold the observe
/// timing into the slot's counters. Returns the busy flag and whether this
/// frame removed a nav-debug paint.
fn observe_phase<F>(
    client: &mut Client,
    slot: &mut SlotLoop,
    username: &str,
    run_sends: &mut u32,
    observe: &mut F,
    observed: phases::ObservedDrain<'_>,
) -> (bool, bool)
where
    F: FnMut(
        &mut Client,
        &str,
        u32,
        &RandomStatus,
        &mut ScriptRunPolicy,
        (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool),
    ) -> bool,
{
    let t_obs = Instant::now();
    let had_nav_debug_paint = client.nav_debug_paint().is_some();
    let busy = phases::observe_frame(client, slot, username, run_sends, observe, observed);

    let nav_paint_removed = had_nav_debug_paint && client.nav_debug_paint().is_none();
    phases::release_nav_overlay(slot, nav_paint_removed);
    let observe_ns = t_obs.elapsed().as_nanos() as u64;
    slot.observe_ns = slot.observe_ns.wrapping_add(observe_ns);
    if observe_ns > slot.observe_max_ns {
        slot.observe_max_ns = observe_ns;
    }
    phases::log_observe_hitch(slot, username, observe_ns);
    (busy, nav_paint_removed)
}

/// The paint phase's inputs, bundled so the frame orchestrator passes one
/// struct instead of nine positional arguments.
struct PaintDecision<'a> {
    client: &'a mut Client,
    slot: &'a mut SlotLoop,
    username: &'a str,
    render: Option<&'a SlotRender>,
    input: Option<&'a SlotInput>,
    want_cpu: bool,
    title_dirty: bool,
    nav_paint_removed: bool,
    t_loop: Instant,
}

/// Retire a stale head, decide the cadence gate, and paint the frame directly
/// when due. Returns the frame output (or `None`).
fn run_paint(mut dec: PaintDecision<'_>) -> Option<client_adapter::render::backend::FrameOutput> {
    let zap = dec.client.ingame() && dec.client.scene_state() != 2;
    let full_rate = dec.input.map(|i| i.full_rate()).unwrap_or(false);
    let title_fast = dec.input.map(|i| i.enabled()).unwrap_or(false) || full_rate;
    let nav_overlay_refresh = retire_head(&mut dec);
    let paced_at = dec.slot.pacing_now(dec.t_loop);
    let cadence = phases::cadence_paint(
        dec.client,
        dec.slot,
        paced_at,
        phases::CadenceFlags {
            zap,
            full_rate,
            title_fast,
            title_dirty: dec.title_dirty,
        },
    );
    phases::paint_frame(
        dec.client,
        dec.slot,
        phases::PaintArgs {
            username: dec.username,
            render: dec.render,
            want_cpu: dec.want_cpu,
            paint: nav_overlay_refresh || cadence,
        },
    )
}

/// Retire a stale head on a draw-off or backend flip, re-arm the sim flags,
/// and return whether the nav overlay owes a refresh paint this tick.
///
/// Draw off detaches: an unheaded slot must not keep headed data
/// (GPU textures, chrome) around. Cadence skips (1 fps watch, draw
/// still on) keep the head. A head that no longer matches the slot
/// also detaches: GPU↔CPU switches and next-login memory changes
/// reattach a new head generation on the same Client. Compare the
/// head's build request, not its fallback kind, so a failed GPU init
/// never rebuilds every frame. A changed request repaints this tick
/// rather than waiting for the next 1 fps watch bound.
fn retire_head(dec: &mut PaintDecision<'_>) -> bool {
    let backend_flip = dec.client.draw_enabled()
        && dec.slot.head.as_ref().is_some_and(|head| {
            head.prefer_cpu() != dec.want_cpu || head.lowmem() != dec.client.config().lowmem
        });
    let nav_refresh_owed = dec.nav_paint_removed && dec.client.draw_enabled() && !backend_flip;
    let nav_overlay_refresh = slot_cadence::nav_overlay_refresh_due(
        nav_refresh_owed,
        dec.slot.head.as_ref().map(Head::backend_kind),
    );
    phases::detach_head_phase(dec.client, dec.slot, dec.render, backend_flip);
    dec.slot.draw_was_on = dec.client.draw_enabled();
    nav_overlay_refresh
}

/// Publish the whole `FrameOutput` into the head's mailbox (accepted only
/// from its attached head): the panel takes the `FrameOutput::Texture` (GPU
/// backend) or packs the `PixMap` (CPU backend) at its consume site.
fn publish_frame(
    slot: &SlotLoop,
    _client: &Client,
    frame: Option<client_adapter::render::backend::FrameOutput>,
) {
    if let (Some(frame), Some(head)) = (frame, slot.head.as_ref()) {
        #[cfg(feature = "journal-paint-proof")]
        head.publish_journal_paint(
            frame,
            crate::slot_io::JournalPaintStamp {
                modal_root: _client.main_modal_id(),
                journal_paint_hidden: _client.journal_paint_hidden(),
            },
        );
        #[cfg(not(feature = "journal-paint-proof"))]
        head.publish(frame);
    }
}
