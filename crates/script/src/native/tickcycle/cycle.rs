//! Tick cycle state: carried phases and the cycle's own queries.

use super::*;

/// The `Phase::Native` fields carried through one `drive_native` step.
#[derive(Clone, Copy)]
pub(super) struct NativeCarry {
    pub(super) roll_due: Option<u64>,
    pub(super) fallback: Option<Obligation>,
    pub(super) pending: Option<Obligation>,
}

/// The `Phase::Armed` fields carried through one `drive_armed` step.
#[derive(Clone, Copy)]
pub(super) struct ArmedCarry {
    pub(super) armed: u64,
    pub(super) roll_due: u64,
    pub(super) act: ActState,
    pub(super) late: bool,
    pub(super) null_edge: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActState {
    Done,
    Owed(Obligation),
    Assumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Native {
        roll_due: Option<u64>,
        fallback: Option<Obligation>,
        pending: Option<Obligation>,
    },
    Idle {
        since: u64,
        fallback: Option<Obligation>,
        pending: Option<Obligation>,
    },
    Sent {
        sent: u64,
        blind: bool,
        null_edge: bool,
    },
    Armed {
        armed: u64,
        roll_due: u64,
        act: ActState,
        late: bool,
        null_edge: bool,
    },
}

/// A single timing cycle. The consumer parks this value between target machines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TickCycle {
    pub(super) spec: CycleSpec,
    pub(super) phase: Phase,
    pub(super) last_tick: u64,
    pub(super) last_emit_tick: u64,
    pub(super) cycle_started_tick: Option<u64>,
    pub(super) anim_serial: u32,
    pub(super) chat_cursor: i32,
    pub(super) evidence: Evidence,
    pub(super) pending_batch_id: Option<NonZeroU64>,
}

impl TickCycle {
    /// The current animation is a baseline, not a fresh event.
    pub(crate) const fn new(
        spec: CycleSpec,
        tick: u64,
        anim_serial: u32,
        chat_cursor: i32,
    ) -> Self {
        Self {
            spec,
            phase: Phase::Native {
                roll_due: None,
                fallback: None,
                pending: None,
            },
            last_tick: tick,
            last_emit_tick: tick,
            cycle_started_tick: None,
            anim_serial,
            chat_cursor,
            evidence: Evidence {
                act_line: None,
                success_line: None,
                product: None,
                fletch: None,
            },
            pending_batch_id: None,
        }
    }

    /// The method and tool facts this cycle was built from. A parked cycle serves only a target whose own
    /// facts are identical: two methods of one resource can differ in delayed yield.
    pub(crate) const fn spec(&self) -> CycleSpec {
        self.spec
    }

    /// Advance the consumer's chat cursor after it has read all newer chat rows.
    pub(crate) const fn set_chat_cursor(&mut self, cursor: i32) {
        self.chat_cursor = cursor;
    }

    pub(crate) const fn chat_cursor(&self) -> i32 {
        self.chat_cursor
    }

    pub(crate) fn fresh_animation_at(&self, tick: u64, serial: u32) -> bool {
        tick == self.last_tick.saturating_add(1) && serial != self.anim_serial
    }

    pub(crate) fn allows_native_begin(&self) -> bool {
        matches!(
            self.phase,
            Phase::Native {
                fallback: None,
                pending: None,
                ..
            }
        ) && self.pending_batch_id.is_none()
    }

    /// A new native click starts a new cadence; retain the policy, not the parked baseline.
    pub(crate) fn begin_native(&mut self, tick: u64, anim_serial: u32, chat_cursor: i32) {
        debug_assert!(self.allows_native_begin());
        *self = Self::new(self.spec, tick, anim_serial, chat_cursor);
    }

    pub(crate) fn allows_stray_tend(&self) -> bool {
        matches!(self.phase, Phase::Native { .. } | Phase::Idle { .. })
    }

    pub(crate) fn batch_request_id(&self) -> Option<u64> {
        self.pending_batch_id.map(NonZeroU64::get)
    }

    pub(crate) fn checked_request_id(&self) -> Option<u64> {
        match self.phase {
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } => obligation.request_id.map(NonZeroU64::get),
            Phase::Native {
                fallback, pending, ..
            }
            | Phase::Idle {
                fallback, pending, ..
            } => match pending.and_then(|obligation| obligation.request_id) {
                Some(request_id) => Some(request_id.get()),
                None => fallback
                    .and_then(|obligation| obligation.request_id)
                    .map(NonZeroU64::get),
            },
            _ => None,
        }
    }

    pub(crate) fn click_kind(&self) -> Option<&'static str> {
        let kind = match self.phase {
            Phase::Armed {
                act: ActState::Owed(obligation),
                ..
            } => obligation.kind,
            Phase::Native {
                fallback, pending, ..
            }
            | Phase::Idle {
                fallback, pending, ..
            } => pending.or(fallback)?.kind,
            _ => return None,
        };
        Some(match kind {
            ObligationKind::Act => "Act",
            ObligationKind::EndingClick => "EndingClick",
            ObligationKind::Fallback => "Fallback",
        })
    }

    pub(crate) fn has_unresolved_requests(&self) -> bool {
        self.pending_batch_id.is_some() || self.checked_request_id().is_some()
    }

}
