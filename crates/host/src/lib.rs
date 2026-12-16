//! 274 bot host: one OS thread per client slot.
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

mod auto_run;
pub mod capacity;
#[cfg(feature = "draw-memory-case")]
pub mod draw_memory_case;
mod input_observation;
pub mod lock_order;
#[cfg(feature = "lockstep")]
pub mod lockstep;
pub use input_observation::InputLineageGuard;
pub mod login_queue;
#[cfg(feature = "performance-profile")]
pub mod performance_profile;
mod random;
pub mod render;
pub mod render_head;
mod script_policy;
mod slot;
mod slot_cadence;
mod slot_debug;
mod slot_frame;
mod slot_io;
mod slot_loop;
mod slot_phases;

use std::sync::Arc;

use api::snapshot::GameSnapshot;
use client_adapter::client_types::ClientConfig;
use client_adapter::config::{Cache, IfType, IfTypeMut};
use client_adapter::{Client, SnapshotExt};

pub use capacity::{
    bind_capacity, set_service_class, unbind_capacity, CapacityEval, CapacityMonitor,
    CapacityWarning, RenderPolicyLabel, ServiceClass,
};
#[cfg(feature = "test-support")]
pub use capacity::{force_off_cpu_measure, ServiceDelays};
pub use random::{
    detect, is_lamp_skill, ClaimRuntime, CooldownMap, DetectedRandom, EscapeIntent, Guardian,
    GuardianLiveContext, LiveTick, RandomClaim, RandomClaimSource, RandomKind, RandomStatus,
    SentEscape,
};
pub use render_head::SlotRender;
pub use script_policy::{ScriptRunPolicy, ScriptWait, ScriptWaitExpired, SCRIPT_WAIT_MARGIN_TICKS};
pub use slot::{dirty_families, should_emit_tick, DirtyFamilies, DrainResult, Pump};
pub use slot_frame::{ClientRun, EventPolicyWiring, TitleWait};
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

/// Host: spawns and owns per-client slot threads.
pub struct Host;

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
    client.set_render_world_wanted(false);
    client
}

/// The per-client mode flags a slot's client is built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientFlags {
    pub members: bool,
    pub lowmem: bool,
}

/// Construct a slot with all connection/resource inputs bound before the
/// client's OnDemand setup. The caller shares one profile across its slots.
pub fn prepare_client_with_profile(
    profile: Arc<client_adapter::ClientSessionProfile>,
    uid: i32,
    flags: ClientFlags,
    cache: Arc<Cache>,
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
) -> Result<Client, String> {
    let config = profile.client_config(flags.members, flags.lowmem);
    let mut client = Client::from_shared_with_profile(config, cache, ifaces, ifaces_mut, profile)?;
    client.login_uid = uid;
    client.set_render_world_wanted(false);
    Ok(client)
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
        snapshot.reset_session(client.api_session_start_gens());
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
        last: &mut api::ClientGens,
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
