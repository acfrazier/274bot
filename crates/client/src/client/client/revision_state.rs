//! Typed per-revision runtime state owned by [`Client`].
//!
//! Replaces the old `OutboundState` (with panicking `.legacy()` / `.r377()`
//! accessors) and the sprawling revision-specific fields that previously sat
//! directly on `Client` (`cyclelogic7_legacy`, `zone_replay_marks`,
//! `r289_packet_reset`, `map_build_region_377`, `last_login_377`).
//!
//! `R274` and `R289` keep their small state inline; `R377` boxes its larger
//! telemetry and rebuild state so non-377 clients pay zero extra memory.

use super::super::outbound_289::Outbound289;
use super::super::outbound_377::Outbound377;
use super::super::packet_377::rebuild_377::Rebuild377;
use super::super::packet_377::LastLogin377;
use super::{ClientRevision, ZoneReplayMarks};

/// Legacy (274/289) session-scoped state kept inline on `Client`.
#[derive(Default)]
pub(crate) struct LegacyState {
    pub(crate) outbound: Outbound289,
    pub(crate) cyclelogic7: i32,
}

/// Revision-289 session-scoped state (legacy telemetry + R289 replay/reset).
#[derive(Default)]
pub(crate) struct R289State {
    pub(crate) legacy: LegacyState,
    pub(crate) zone_replay_marks: ZoneReplayMarks,
    /// Bridge for unconverted R289 handlers that call `logout()` internally.
    pub(crate) packet_reset: bool,
}

/// Revision-377 session-scoped state, boxed to preserve legacy `Client` size.
#[derive(Default)]
pub(crate) struct R377State {
    pub(crate) outbound: Outbound377,
    pub(crate) map_build_region: Option<Rebuild377>,
    pub(crate) last_login: Option<LastLogin377>,
}

/// Mutually exclusive per-revision runtime state on [`Client`].
pub(crate) enum RevisionState {
    R274(LegacyState),
    R289(R289State),
    R377(Box<R377State>),
}

impl RevisionState {
    pub(crate) fn new(revision: ClientRevision) -> Self {
        match revision {
            ClientRevision::R274 => Self::R274(LegacyState::default()),
            ClientRevision::R289 => Self::R289(R289State::default()),
            ClientRevision::R377 => Self::R377(Box::default()),
        }
    }

    pub(crate) fn revision(&self) -> ClientRevision {
        match self {
            Self::R274(_) => ClientRevision::R274,
            Self::R289(_) => ClientRevision::R289,
            Self::R377(_) => ClientRevision::R377,
        }
    }

    /// Switch to `target` if the revision changed, preserving shared legacy
    /// telemetry across `R274` ↔ `R289` transitions and resetting revision-only
    /// state (such as R289 replay marks or R377 boxed state).
    pub(crate) fn ensure_revision(&mut self, target: ClientRevision) {
        if self.revision() == target {
            return;
        }
        let previous = std::mem::replace(self, Self::new(target));
        match (previous, target) {
            (Self::R274(legacy), ClientRevision::R289) => {
                *self = Self::R289(R289State {
                    legacy,
                    ..R289State::default()
                });
            }
            (Self::R289(r289), ClientRevision::R274) => {
                *self = Self::R274(r289.legacy);
            }
            _ => {}
        }
    }

    pub(crate) fn legacy_mut(&mut self) -> Option<&mut LegacyState> {
        match self {
            Self::R274(state) => Some(state),
            Self::R289(state) => Some(&mut state.legacy),
            Self::R377(_) => None,
        }
    }

    pub(crate) fn legacy_outbound_mut(&mut self) -> Option<&mut Outbound289> {
        self.legacy_mut().map(|state| &mut state.outbound)
    }

    pub(crate) fn r289(&self) -> Option<&R289State> {
        match self {
            Self::R289(state) => Some(state),
            Self::R274(_) | Self::R377(_) => None,
        }
    }

    pub(crate) fn r289_mut(&mut self) -> Option<&mut R289State> {
        match self {
            Self::R289(state) => Some(state),
            Self::R274(_) | Self::R377(_) => None,
        }
    }

    pub(crate) fn r377(&self) -> Option<&R377State> {
        match self {
            Self::R377(state) => Some(state),
            Self::R274(_) | Self::R289(_) => None,
        }
    }

    pub(crate) fn r377_mut(&mut self) -> Option<&mut R377State> {
        match self {
            Self::R377(state) => Some(state),
            Self::R274(_) | Self::R289(_) => None,
        }
    }

    pub(crate) fn r377_outbound(&self) -> Option<&Outbound377> {
        self.r377().map(|state| &state.outbound)
    }

    pub(crate) fn r377_outbound_mut(&mut self) -> Option<&mut Outbound377> {
        self.r377_mut().map(|state| &mut state.outbound)
    }

    /// Clear transient session state on logout/transport teardown.
    pub(crate) fn on_logout_transport(&mut self) {
        if let Some(r289) = self.r289_mut() {
            r289.packet_reset = true;
            r289.zone_replay_marks.clear();
        }
    }

    /// Clear interface-phase revision state on logout.
    pub(crate) fn on_logout_interfaces(&mut self) {
        if let Some(r377) = self.r377_mut() {
            r377.last_login = None;
        }
    }

    /// Clear scene-phase revision state on logout.
    pub(crate) fn on_logout_scene(&mut self) {
        if let Some(r377) = self.r377_mut() {
            r377.map_build_region = None;
        }
    }

    /// Clear cold-login transient revision state.
    pub(crate) fn on_cold_login_reset(&mut self) {
        if let Some(r377) = self.r377_mut() {
            r377.last_login = None;
        }
    }
}
