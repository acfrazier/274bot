//! The guarded abort hold: keeps the food and prayer guards up while a live attacker stays near,
//! and reports whether the threat cleared or the supplies ran out.
use super::super::reach;
use super::*;
use crate::combat::{GuardOp, GuardRefusal, WalkGuard};
use crate::interact::InteractReq;
use crate::native::{ActionContext, NativeMachine, WalkAllow};
use std::task::Poll;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AbortHoldOutcome {
    ThreatFree,
    SuppliesExhausted,
}
pub(super) struct AbortHoldArgs {
    pub(super) tables: Arc<CombatTables>,
    pub(super) allow_prayer: bool,
}

pub(super) struct AbortHold {
    tables: Arc<CombatTables>,
    pub(super) guard: Option<WalkGuard>,
    protect_unavailable: bool,
    last_threat_tick: Option<u64>,
    threat_free_ticks: u8,
    terminal_outcome: Option<AbortHoldOutcome>,
    owned_prayers: RaisedPrayers,
    cleanup: [i32; 2],
    cleanup_len: u8,
    cleanup_index: u8,
    cleanup_pending: Option<(u64, u64)>,
    cleanup_retries: u8,
}

impl NativeMachine for AbortHold {
    type Args = AbortHoldArgs;
    type Output = AbortHoldOutcome;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let snapshot = cx.snapshot();
        let here = snapshot
            .here()
            .map(|row| row.value)
            .unwrap_or(api::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            });
        let mut request = reach::walk_request(here, 0, None, cx.evidence());
        request.protect = args.allow_prayer;
        request.allow = WalkAllow {
            prayer: args.allow_prayer,
            food: true,
        };
        let (guard, protect_unavailable) = if args.allow_prayer {
            match WalkGuard::begin_with(&request, &snapshot, Arc::clone(&args.tables)) {
                Ok(guard) => (guard, false),
                Err(
                    GuardRefusal::PrayerTooLow
                    | GuardRefusal::PrayerDisallowed
                    | GuardRefusal::Snapshot,
                ) => (
                    WalkGuard::begin_food_only_with(&request, &snapshot, Arc::clone(&args.tables))
                        .map_err(|_| ActionError::Blocked(Arc::clone(&ABORT_HOLD_UNAVAILABLE)))?,
                    true,
                ),
                Err(_) => {
                    return Err(ActionError::Blocked(Arc::clone(&ABORT_HOLD_UNAVAILABLE)));
                }
            }
        } else {
            (
                WalkGuard::begin_food_only_with(&request, &snapshot, Arc::clone(&args.tables))
                    .map_err(|_| ActionError::Blocked(Arc::clone(&ABORT_HOLD_UNAVAILABLE)))?,
                true,
            )
        };
        Ok(Self {
            tables: args.tables,
            guard: Some(guard),
            protect_unavailable,
            last_threat_tick: None,
            threat_free_ticks: 0,
            terminal_outcome: None,
            owned_prayers: RaisedPrayers::empty(),
            cleanup: [0; 2],
            cleanup_len: 0,
            cleanup_index: 0,
            cleanup_pending: None,
            cleanup_retries: 0,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if self.terminal_outcome.is_some() {
            return self.poll_cleanup(cx);
        }

        let snapshot = cx.snapshot();
        let live_attacker = has_live_attacker(&snapshot, &self.tables);
        self.observe_threat_free(cx.evidence().tick, live_attacker);
        if let Some(guard) = self.guard.as_mut() {
            if let Some(op) = guard.tick(&snapshot, cx.condition(), cx.cure_poison()) {
                if matches!(&op, GuardOp::Unprotectable { .. }) {
                    self.protect_unavailable = true;
                }
                if let Some(request) = guard_interaction(&op) {
                    match cx.emit(request) {
                        Ok(_) => guard.admitted(&op, &snapshot),
                        Err(
                            ActionError::BudgetExhausted | ActionError::Busy | ActionError::Held,
                        ) => {
                            return Poll::Pending;
                        }
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
            }
        }

        if self.threat_free_ticks >= 3 {
            self.begin_end(AbortHoldOutcome::ThreatFree);
            return Poll::Pending;
        }
        // The single exhausted escape runs from a live attacker. Without one
        // the threat-free horizon above ends the hold instead.
        if live_attacker == Some(true)
            && self.protect_unavailable
            && self
                .guard
                .as_ref()
                .and_then(|guard| guard.has_food(&snapshot))
                == Some(false)
        {
            self.begin_end(AbortHoldOutcome::SuppliesExhausted);
            return Poll::Pending;
        }
        Poll::Pending
    }

    fn cancel(&mut self) {
        if let Some(guard) = self.guard.take() {
            self.owned_prayers.merge(guard.prayer_cleanup());
        }
    }

    fn prayer_cleanup(&self) -> RaisedPrayers {
        let mut owned = self.owned_prayers;
        if let Some(guard) = self.guard.as_ref() {
            owned.merge(guard.prayer_cleanup());
        }
        owned
    }
}

impl AbortHold {
    fn observe_threat_free(&mut self, tick: u64, live_attacker: Option<bool>) {
        if self.last_threat_tick == Some(tick) {
            if live_attacker != Some(false) {
                self.threat_free_ticks = 0;
            }
            return;
        }
        let consecutive = self
            .last_threat_tick
            .is_some_and(|last| last.checked_add(1) == Some(tick));
        self.last_threat_tick = Some(tick);
        self.threat_free_ticks = if live_attacker == Some(false) {
            if consecutive {
                self.threat_free_ticks.saturating_add(1)
            } else {
                1
            }
        } else {
            0
        };
    }

    fn begin_end(&mut self, outcome: AbortHoldOutcome) {
        self.terminal_outcome = Some(outcome);
        let Some(guard) = self.guard.take() else {
            return;
        };
        self.owned_prayers.merge(guard.prayer_cleanup());
        let (op, fallback) = guard.end();
        if let GuardOp::IfButton { component } = op {
            self.push_cleanup(component);
        }
        if let Some(component) = fallback {
            self.push_cleanup(component);
        }
    }

    fn push_cleanup(&mut self, component: i32) {
        if component > 0 && usize::from(self.cleanup_len) < self.cleanup.len() {
            self.cleanup[usize::from(self.cleanup_len)] = component;
            self.cleanup_len += 1;
        }
    }

    fn poll_cleanup(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<AbortHoldOutcome, ActionError>> {
        if let Some((request_id, sent_tick)) = self.cleanup_pending {
            if let Some(receipt) = cx.interaction_receipt(request_id) {
                self.cleanup_pending = None;
                if receipt.accepted || self.cleanup_retries >= 1 {
                    self.cleanup_index += 1;
                    self.cleanup_retries = 0;
                } else {
                    self.cleanup_retries += 1;
                }
            } else if cx.evidence().tick.saturating_sub(sent_tick) >= 2 {
                self.cleanup_pending = None;
                if self.cleanup_retries >= 1 {
                    self.cleanup_index += 1;
                    self.cleanup_retries = 0;
                } else {
                    self.cleanup_retries += 1;
                }
            } else {
                return Poll::Pending;
            }
        }

        if self.cleanup_index < self.cleanup_len {
            let component = self.cleanup[usize::from(self.cleanup_index)];
            match cx.emit(InteractReq::IfButton {
                component_id: component,
            }) {
                Ok(request_id) => {
                    self.cleanup_pending = Some((request_id, cx.evidence().tick));
                    return Poll::Pending;
                }
                Err(ActionError::BudgetExhausted | ActionError::Busy | ActionError::Held) => {
                    return Poll::Pending;
                }
                Err(error) => return Poll::Ready(Err(error)),
            }
        }

        self.terminal_outcome.map_or_else(
            || {
                Poll::Ready(Err(ActionError::Blocked(Arc::clone(
                    &ABORT_HOLD_UNAVAILABLE,
                ))))
            },
            |outcome| Poll::Ready(Ok(outcome)),
        )
    }
}

fn guard_interaction(op: &GuardOp) -> Option<InteractReq> {
    match op {
        GuardOp::IfButton { component } => Some(InteractReq::IfButton {
            component_id: *component,
        }),
        GuardOp::Drink { name, .. } => Some(InteractReq::Held {
            name: name.to_string(),
            action: "Drink".to_owned(),
            slot: None,
            target_item_id: None,
        }),
        GuardOp::Eat { name } => Some(InteractReq::Held {
            name: name.to_string(),
            action: "Eat".to_owned(),
            slot: None,
            target_item_id: None,
        }),
        GuardOp::Locked { .. } | GuardOp::Unprotectable { .. } => None,
    }
}
