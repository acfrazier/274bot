//! Cycle evidence windows and obligations.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Position {
    AfterPlayerInfo,
    BeforePlayerInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bound {
    pub(super) lo: i8,
    pub(super) hi: i8,
}

impl Bound {
    /// Label a first-seen packet relative to this poll's observed tick.
    pub(super) fn label(position: Position, edge: bool) -> Self {
        match (position, edge) {
            (Position::AfterPlayerInfo, true) => Self { lo: -1, hi: 0 },
            (Position::AfterPlayerInfo, false) => Self { lo: 0, hi: 0 },
            (Position::BeforePlayerInfo, true) => Self { lo: 0, hi: 1 },
            (Position::BeforePlayerInfo, false) => Self { lo: 1, hi: 1 },
        }
    }

    /// `fletch` combines chat (before) and inventory/statistics (after) observations.
    pub(super) fn label_fletch(edge: bool) -> Self {
        if edge {
            Self { lo: -1, hi: 1 }
        } else {
            Self { lo: 0, hi: 1 }
        }
    }

    pub(super) fn contains_tick(&self, target: u64, current: u64) -> bool {
        let offset = i128::from(target) - i128::from(current);
        offset >= i128::from(self.lo) && offset <= i128::from(self.hi)
    }

    pub(super) fn rebase(&mut self, delta: u64) -> bool {
        if delta > 127 {
            return false;
        }
        let delta = delta as i16;
        self.lo = (i16::from(self.lo) - delta).clamp(i16::from(i8::MIN), i16::from(i8::MAX)) as i8;
        self.hi = (i16::from(self.hi) - delta).clamp(i16::from(i8::MIN), i16::from(i8::MAX)) as i8;
        self.hi >= -EVIDENCE_RETENTION
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub(super) act_line: Option<Bound>,
    pub(super) success_line: Option<Bound>,
    pub(super) product: Option<Bound>,
    pub(super) fletch: Option<Bound>,
}

impl Evidence {
    pub(super) fn rebase(&mut self, delta: u64) {
        for bound in [
            &mut self.act_line,
            &mut self.success_line,
            &mut self.product,
            &mut self.fletch,
        ] {
            if let Some(value) = bound {
                if !value.rebase(delta) {
                    *bound = None;
                }
            }
        }
    }

    pub(super) fn observe(&mut self, signals: &CycleSignals<'_>, edge: bool) {
        if signals.act_line {
            self.act_line = Some(Bound::label(Position::BeforePlayerInfo, edge));
        }
        if signals.success_line {
            self.success_line = Some(Bound::label(Position::BeforePlayerInfo, edge));
        }
        if signals.product_rose {
            self.product = Some(Bound::label(Position::AfterPlayerInfo, edge));
        }
        if signals.fletch {
            self.fletch = Some(Bound::label_fletch(edge));
        }
    }

    pub(super) fn contains_act(&self, tick: u64, current: u64) -> bool {
        self.act_line
            .is_some_and(|bound| bound.contains_tick(tick, current))
    }

    pub(super) fn success(&self, tick: u64, current: u64) -> bool {
        self.success_line
            .is_some_and(|bound| bound.contains_tick(tick, current))
            || self
                .product
                .is_some_and(|bound| bound.contains_tick(tick, current))
    }

    pub(super) fn product_contains(&self, tick: u64, current: u64) -> bool {
        self.product
            .is_some_and(|bound| bound.contains_tick(tick, current))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObligationKind {
    Act,
    EndingClick,
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Obligation {
    pub(super) kind: ObligationKind,
    pub(super) not_before: i8,
    pub(super) deadline: i8,
    pub(super) request_id: Option<NonZeroU64>,
}

impl Obligation {
    pub(super) const fn due(kind: ObligationKind, not_before: i8, deadline: i8) -> Self {
        Self {
            kind,
            not_before,
            deadline,
            request_id: None,
        }
    }

    pub(super) fn rebase(&mut self) {
        self.not_before = self.not_before.saturating_sub(1);
        self.deadline = self.deadline.saturating_sub(1);
    }

    pub(super) fn asked(&self) -> bool {
        self.request_id.is_some()
    }

    pub(super) fn is_due_now(&self) -> bool {
        self.request_id.is_none() && self.not_before <= 0 && self.deadline >= 0
    }

    pub(super) fn expired(&self) -> bool {
        self.request_id.is_none() && self.deadline < 0
    }
}

