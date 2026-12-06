//! The per-frame phases [`crate::Host`] runs inside one 20 ms tick: input,
//! mainloop, guardian, observe, head lifecycle and paint. Each phase is a
//! focused helper the frame orchestrator calls in order.

use std::sync::atomic::Ordering;
#[cfg(feature = "observe-cost-profile")]
use std::time::Duration;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use client::client::Client;
use client::render::backend::{BackendKind, FrameOutput};

#[cfg(feature = "observe-cost-profile")]
use crate::capacity;
use crate::random::{GuardianLiveContext, LiveTick, RandomClaimSource, RandomStatus};
use crate::render;
use crate::render_head::{self, Head, HeadBuild, SlotRender};
use crate::script_policy::ScriptRunPolicy;
use crate::slot_cadence;
use crate::slot_debug::{
    debug_hitch_us, debug_observe_hitch_us, debug_window_delta, DebugSnap, DEBUG_SUMMARY_EVERY,
};
use crate::slot_io::SlotInput;
use crate::slot_loop::SlotLoop;

/// Drain optional input into the shell and latch the click.
pub(crate) fn frame_input(client: &mut Client, input: Option<&SlotInput>) {
    if let Some(inp) = input {
        if !client.ingame {
            inp.cancel_native_keys(&mut client.shell);
        }
        let owner = inp.consume_native_frame(&mut client.shell);
        inp.classify_manual_move_intent(client, owner);
    } else {
        client.shell.latch_click();
    }
}

/// Wake the attached head, recover entity cycles, run one `mainloop` pass and
/// advance hosted animations.
pub(crate) fn run_mainloop(
    client: &mut Client,
    slot: &mut SlotLoop,
    t_loop: Instant,
    input: Option<&SlotInput>,
) {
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
}

/// Refresh the guardian's cloned settings from the live atomics.
pub(crate) fn sync_guardian_settings(slot: &mut SlotLoop) {
    slot.settings.random_events = slot.random_events.load(Ordering::Relaxed);
    slot.settings.lamp_auto = slot.lamp_auto.load(Ordering::Relaxed);
    if let Ok(skill) = slot.lamp_skill.lock() {
        slot.settings.lamp_skill.clone_from(&skill);
    }
}

/// One guardian pass with the live policy map and selected content; returns
/// the status this frame's observe consumes.
pub(crate) fn guardian_tick(
    client: &mut Client,
    slot: &mut SlotLoop,
    knock: Option<&mut dyn RandomClaimSource>,
) -> RandomStatus {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let policies = slot
        .random_event_policies
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = GuardianLiveContext {
        event_policies: &policies,
        game_data: slot.game_data.as_deref(),
    };
    slot.guardian.tick_with_live_policies(LiveTick {
        driver: client,
        snap: &slot.snapshot,
        settings: &slot.settings,
        context: &context,
        now_ms,
        knock,
    })
}

/// Publish actual render demand before the frontend observe hook. A
/// GPU-requested head may have fallen back to CpuPix3D, so the head's backend
/// kind — not the request — controls nav materialization.
pub(crate) fn nav_debug_drawable(client: &mut Client, slot: &SlotLoop, want_cpu: bool) {
    client.set_nav_debug_drawable(
        !want_cpu
            && slot
                .head
                .as_ref()
                .is_some_and(|head| head.backend_kind() == BackendKind::Gpu),
    );
}

/// One measured observe window: the CPU-time delta around the hook call.
#[cfg(feature = "observe-cost-profile")]
struct ObserveCostWindow {
    busy: bool,
    cpu_ns: Option<u64>,
}

/// The CPU-time delta in nanos between two `thread_cpu_time` samples.
#[cfg(feature = "observe-cost-profile")]
fn cpu_delta_nanos(start: Duration, end: Duration) -> u64 {
    u64::try_from(end.saturating_sub(start).as_nanos()).unwrap_or(u64::MAX)
}

/// Run the observe hook once under the allocation/CPU probe.
#[cfg(feature = "observe-cost-profile")]
fn observe_measured<F>(
    client: &mut Client,
    slot: &mut SlotLoop,
    username: &str,
    run_sends: &mut u32,
    observe: &mut F,
    status: &RandomStatus,
) -> ObserveCostWindow
where
    F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
{
    let mut window = ObserveCostWindow {
        busy: false,
        cpu_ns: None,
    };
    let allocations = allocation_counter::measure(|| {
        let cpu_start = capacity::thread_cpu_time();
        window.busy = observe(client, username, *run_sends, status, &mut slot.run_policy);
        window.cpu_ns = match (cpu_start, capacity::thread_cpu_time()) {
            (Some(start), Some(end)) => Some(cpu_delta_nanos(start, end)),
            _ => None,
        };
    });
    slot.observe_cost_frames = slot.observe_cost_frames.wrapping_add(1);
    slot.observe_cost_allocations = slot
        .observe_cost_allocations
        .wrapping_add(allocations.count_total);
    slot.observe_cost_allocated_bytes = slot
        .observe_cost_allocated_bytes
        .wrapping_add(allocations.bytes_total);
    if let Some(cpu_ns) = window.cpu_ns {
        slot.observe_cost_cpu_ns = slot.observe_cost_cpu_ns.wrapping_add(cpu_ns);
        slot.observe_cost_cpu_samples = slot.observe_cost_cpu_samples.wrapping_add(1);
    }
    window
}

/// Run the observe hook (with the opt-in cost probe) and return the busy flag.
pub(crate) fn observe_frame<F>(
    client: &mut Client,
    slot: &mut SlotLoop,
    username: &str,
    run_sends: &mut u32,
    observe: &mut F,
    status: &RandomStatus,
) -> bool
where
    F: FnMut(&mut Client, &str, u32, &RandomStatus, &mut ScriptRunPolicy) -> bool,
{
    #[cfg(feature = "render-test-hooks")]
    let _budget_scope = slot.head.as_ref().and_then(Head::budget_scope);
    #[cfg(feature = "observe-cost-profile")]
    let busy = {
        let window = if crate::performance_profile::observe_cost_profile_enabled() {
            observe_measured(client, slot, username, run_sends, observe, status)
        } else {
            ObserveCostWindow {
                busy: observe(client, username, *run_sends, status, &mut slot.run_policy),
                cpu_ns: None,
            }
        };
        window.busy
    };
    #[cfg(not(feature = "observe-cost-profile"))]
    let busy = observe(client, username, *run_sends, status, &mut slot.run_policy);
    busy
}

/// What the paint decision resolved to: the cadence gate and the scene grant.
#[derive(Clone, Copy)]
pub(crate) struct PaintDemand {
    /// The ordinary cadence paint (nav overlay refresh or raster cadence).
    pub(crate) ordinary: bool,
    /// A scene-eligible head holds a present grant for this tick.
    pub(crate) grant: bool,
}

/// The paint phase's inputs, bundled so the frame orchestrator passes one
/// struct instead of seven positional arguments.
#[derive(Clone, Copy)]
pub(crate) struct PaintArgs<'a> {
    /// Slot log label.
    pub(crate) username: &'a str,
    /// The slot's render head source.
    pub(crate) render: Option<&'a SlotRender>,
    /// Optional captured input.
    pub(crate) input: Option<&'a SlotInput>,
    /// The CpuPix3D build request for a freshly attached head.
    pub(crate) want_cpu: bool,
    /// Whether a scene-eligible head may present this tick.
    pub(crate) can_scene: bool,
    /// The cadence gate and the scene grant.
    pub(crate) demand: PaintDemand,
    /// The frame's pacing instant.
    pub(crate) paced_at: Instant,
}

/// Attach a render head on the first paint tick when the slot has none, then
/// paint the frame and return its output (or `None` when no head attached).
pub(crate) fn paint_frame(
    client: &mut Client,
    slot: &mut SlotLoop,
    args: PaintArgs<'_>,
) -> Option<FrameOutput> {
    let PaintArgs {
        username,
        render,
        input,
        want_cpu,
        can_scene,
        demand,
        paced_at,
    } = args;
    let paint = demand.ordinary || demand.grant;
    if !paint {
        slot.skip_n = slot.skip_n.wrapping_add(1);
        return None;
    }
    let t_r = Instant::now();
    if slot.head.is_none() {
        if let Some(render) = render {
            attach_head(client, slot, username, render, want_cpu);
        }
    }
    let mut frame = None;
    if let Some(head) = slot.head.as_mut() {
        head.reconcile_scene_eligibility(
            render::SceneEligibility {
                can_scene,
                focused: input.is_some_and(SlotInput::render_focused),
            },
            paced_at,
        );
        if demand.ordinary && can_scene {
            if let Err(error) = head.note_due(paced_at) {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    "render due opportunity: {error}"
                );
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
    frame
}

/// Attach the slot's render head, logging a refusal once until it attaches.
fn attach_head(
    client: &mut Client,
    slot: &mut SlotLoop,
    username: &str,
    render: &SlotRender,
    want_cpu: bool,
) {
    match Head::attach(
        render,
        HeadBuild {
            prefer_cpu: want_cpu,
            lowmem: client.config.lowmem,
        },
    ) {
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
                crate::render::RenderError::Refused(refusal) => Some(refusal),
                _ => None,
            });
        }
    }
}

/// The `BOT_DEBUG=1` frame-hitch line and the 50-frame window summary.
pub(crate) fn frame_debug_summary(slot: &mut SlotLoop, username: &str, t_loop: Instant) {
    if !crate::debug_enabled() {
        return;
    }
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

/// Release the GPU nav debug overlay when its paint was removed this frame.
pub(crate) fn release_nav_overlay(slot: &mut SlotLoop, nav_paint_removed: bool) {
    if !nav_paint_removed {
        return;
    }
    if let Some(head) = slot.head.as_mut() {
        if head.backend_kind() == BackendKind::Gpu {
            head.release_nav_debug_overlay();
        }
    }
}

/// The `BOT_DEBUG=1` observe-hitch line.
pub(crate) fn log_observe_hitch(slot: &SlotLoop, username: &str, observe_ns: u64) {
    if !crate::debug_enabled() {
        return;
    }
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

/// Retire the head on a draw-off or backend flip, dropping any GPU texture
/// before the backend, clearing the refusal, and re-arming sim flags.
pub(crate) fn detach_head_phase(
    client: &mut Client,
    slot: &mut SlotLoop,
    render: Option<&SlotRender>,
    backend_flip: bool,
) {
    if client.draw && !backend_flip {
        return;
    }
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
    let edge = if !client.draw && slot.draw_was_on {
        Some(slot_cadence::HeadDropEdge::DrawOff)
    } else if backend_flip {
        Some(slot_cadence::HeadDropEdge::BackendFlip)
    } else {
        None
    };
    slot_cadence::rearm_after_head_drop(client, edge);
}

/// The cadence paint gate's per-frame flags.
#[derive(Clone, Copy)]
pub(crate) struct CadenceFlags {
    pub(crate) zap: bool,
    pub(crate) full_rate: bool,
    pub(crate) title_fast: bool,
    pub(crate) title_dirty: bool,
}

/// The cadence paint gate: in-game capture, fast title, or watch-only.
pub(crate) fn cadence_paint(
    client: &Client,
    slot: &mut SlotLoop,
    paced_at: Instant,
    flags: CadenceFlags,
) -> bool {
    if client.ingame {
        return slot_cadence::raster_this_tick(
            client.draw,
            paced_at,
            &mut slot.raster_last,
            &mut slot.raster_was_on,
            if flags.zap || flags.full_rate {
                slot_cadence::RasterEdge::Capture
            } else {
                slot_cadence::RasterEdge::InGame
            },
        );
    }
    if flags.title_fast {
        let edge = if flags.title_dirty {
            slot_cadence::RasterEdge::Title
        } else {
            slot_cadence::RasterEdge::InGame
        };
        return slot_cadence::title_raster_this_tick(
            client.draw,
            paced_at,
            &mut slot.raster_last,
            &mut slot.raster_was_on,
            edge,
        );
    }
    // Passing dirtiness through the draw gate is essential: on a
    // draw-off logout edge it must not construct a renderer.
    slot_cadence::raster_this_tick(
        client.draw,
        paced_at,
        &mut slot.raster_last,
        &mut slot.raster_was_on,
        if flags.title_dirty {
            slot_cadence::RasterEdge::Capture
        } else {
            slot_cadence::RasterEdge::Idle
        },
    )
}
