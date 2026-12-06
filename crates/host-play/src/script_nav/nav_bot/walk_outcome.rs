use super::*;

impl NavBot {
    /// A plain increment from 1. It never wraps in practice: see the 63-bit
    /// lifetime note at `script::native::ledger::ObservedWalkOutcome`.
    fn bump_walk_outcome_seq(&mut self) {
        self.manual_walk_cancelled_detail = false;
        self.walk_outcome_seq += 1;
    }

    /// End the native walk this bot follows: its still-live owner gets `end`
    /// on the next observation; a revoked owner is owed nothing.
    pub(crate) fn end_native_walk(&mut self, end: script::native::WalkEnd) {
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_dialogue_prefer = None;
        if let Some(owner) = self.native_walk.take() {
            self.native_walk_failure = None;
            self.walk_outcome_detail = None;
            if owner.live() {
                self.native_end_risk = Some(Box::new(NativeEndRisk {
                    assessment: self.assessment.clone(),
                    refusal: self
                        .risk_refusal
                        .as_deref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, refusal)| refusal.clone()),
                    blocked: self
                        .native_walk_blocked
                        .as_ref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, keys)| Arc::clone(keys)),
                }));
                self.native_end = Some((owner, end));
            }
            self.native_walk_blocked = None;
        }
    }

    /// A native walk the host refused to arm: nothing was routed for it.
    pub(crate) fn refuse_native_with_detail(
        &mut self,
        owner: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        if owner.live() {
            let request_id = owner.request_id().get();
            self.native_end_risk = None;
            self.native_end = Some((owner, script::native::WalkEnd::Refused));
            if self
                .native_end
                .as_ref()
                .is_some_and(|(owner, _)| owner.request_id().get() == request_id)
            {
                self.walk_outcome_request_id = request_id;
                self.walk_outcome_detail = detail;
            }
        }
    }

    /// The terminal a follow failure owes a native walk beyond `Failed`: a host
    /// send refusal is `Refused`, an unworkable leg is `Blocked`, and an
    /// unproven crossing names the gates to acquire or blocks honestly.
    pub(crate) fn note_native_follow_failure(&mut self, outcome: &nav_executor::TravelOutcome) {
        if self.walk_request_id == 0
            || self.route_request_id != self.walk_request_id
            || self.walk_outcome_request_id != self.walk_request_id
            || self.walk_outcome_generation != self.route_generation
        {
            return;
        }
        let end = native_follow_end(self, outcome);
        self.native_walk_failure = end.map(|end| (self.walk_request_id, end));
        if self
            .native_walk
            .as_ref()
            .is_some_and(|owner| owner.live() && owner.request_id().get() == self.walk_request_id)
        {
            self.walk_outcome_detail = native_follow_detail(outcome);
        }
    }

    /// Older armed-route results may publish only after the current wait
    /// refusal has been copied into a snapshot, or when they *are* that wait.
    pub(in crate::script_runtime) fn armed_outcome_may_publish(&self, request_id: u64) -> bool {
        self.walk_live_refusal_id == 0 || request_id == self.walk_live_refusal_id
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// A snapshot carrying outcome `posted_seq` reached the isolate: the live
    /// refusal guard is released only if that was the latest outcome, and a
    /// newer one stays guarded until posted.
    pub(crate) fn mark_walk_outcome_posted(&mut self, posted_seq: u64) {
        if self.walk_outcome_seq == posted_seq {
            self.walk_live_refusal_id = 0;
            // The final crossing can arrive on the same tick as the terminal
            // outcome. Keep it until the matching snapshot is accepted.
            if self
                .door_crossing
                .as_ref()
                .is_some_and(|(request_id, _)| *request_id == self.walk_outcome_request_id)
            {
                self.door_crossing = None;
            }
            if self.native_walk.is_none() {
                self.native_walk_blocked = None;
                self.walk_outcome_detail = None;
            }
        }
    }
    pub(crate) fn note_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(
            generation,
            request_id,
            to,
            radius,
            allow_teleports,
            FailureKind::Failed,
        );
    }

    /// Publish a failure whose route search proved NoPath.
    pub(crate) fn note_no_path(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(
            generation,
            request_id,
            to,
            radius,
            allow_teleports,
            FailureKind::NoPath,
        );
    }

    fn note_failure_kind(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        kind: FailureKind,
    ) {
        if request_id == 0 && self.walk_live_refusal_id != 0 {
            log_walk_arm_bot(|| {
                format!(
                    "note_failure skipped legacy-id dest={to:?} r={radius} request_id={request_id} \
                     live_refusal_id={}",
                    self.walk_live_refusal_id
                )
            });
            return;
        }
        log_walk_arm_bot(|| {
            format!(
                "note_failure generation={generation} walk_request_id={} request_id={request_id} \
                 dest={to:?} r={radius} allow_teleports={allow_teleports} seq={}",
                self.walk_request_id,
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = true;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = matches!(kind, FailureKind::NoPath);
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        // A failure raised here names no short: only the strict find's own
        // diagnosis attaches a shopping list, and it lands after this.
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_missing_carry.clear();
        if request_id != 0 && request_id != self.walk_request_id {
            self.walk_live_refusal_id = request_id;
        } else {
            self.walk_live_refusal_id = 0;
        }
    }

    /// The armed walk's route reached its end: publish a settled, not failed,
    /// outcome for `request_id` (frozen `'closest'` or `'blocked'`,
    /// `WalkExecutor.ts:316-325`, `1092-1094`), and its isolate wait settles
    /// true.
    pub(in crate::script_runtime) fn note_route_end(
        &mut self,
        generation: u64,
        request_id: u64,
        ended: EndedRoute,
        blocked: bool,
    ) {
        let EndedRoute {
            to,
            radius,
            allow_teleports,
        } = ended;
        log_walk_arm_bot(|| {
            format!(
                "note_route_end generation={generation} request_id={request_id} dest={to:?} \
                 r={radius} seq={}",
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = blocked;
        self.walk_outcome_no_path = false;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        self.native_walk_blocked = None;
        // The request arm clears stale detail. Keep this route's host detail
        // for its correlated terminal receipt.
        self.walk_missing_carry.clear();
        self.walk_live_refusal_id = 0;
    }

    pub(crate) fn clear_walk_outcome(&mut self) {
        // AbortWalk releases the current operation, not the script run:
        // preserve its published UserInput terminal until an isolate sees it.
        if self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput {
            return;
        }
        self.reset_walk_outcome();
    }

    pub(in crate::script_runtime::script_nav) fn reset_walk_outcome(&mut self) {
        self.bump_walk_outcome_seq();
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = false;
        self.walk_outcome_generation = self.route_generation;
        self.walk_outcome_request_id = 0;
        self.walk_outcome_x = 0;
        self.walk_outcome_z = 0;
        self.walk_outcome_level = 0;
        self.walk_outcome_radius = 0;
        self.route_compat_tile_intent = false;
        self.walk_outcome_allow_teleports = false;
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_live_refusal_id = 0;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        // The family posts a present empty vector: a routed outcome names no
        // short, and the clear is never omitted.
        self.walk_missing_carry.clear();
    }

    pub(crate) fn walking_decision_is_current(&self, observed_seq: u64) -> bool {
        observed_seq >= self.manual_takeover_watermark
    }

    /// The cancel reason a compiled card observes for the latest walk outcome.
    /// A manual takeover always moves the sequence but publishes `UserInput`
    /// only for a correlated request; its own outcome still becomes the
    /// watermark, so the compiled side reads `UserInput` for it.
    pub(crate) fn compiled_walk_cancel_reason(&self) -> script::native::WalkCancelReason {
        let takeover_outcome = self.manual_takeover_watermark != 0
            && self.walk_outcome_seq == self.manual_takeover_watermark;
        if takeover_outcome
            || self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput
        {
            script::native::WalkCancelReason::UserInput
        } else {
            script::native::WalkCancelReason::None
        }
    }

    /// Cancel active follow/work without sending anything over the human move.
    /// Route generation fences every late route and bank completion.
    pub(crate) fn cancel_for_manual_input(&mut self) {
        let current = self
            .requested_route
            // A live outer family may outlast an already-settled route leg.
            .filter(|_| {
                self.walk_request_id != 0 && self.walk_outcome_request_id != self.walk_request_id
            })
            .map(|(to, radius, teleports, _, _, _)| {
                (
                    self.walk_request_id,
                    to,
                    radius,
                    teleports,
                    self.route_generation,
                )
            });
        let carried = self.carried_walk.as_deref().and_then(|walk| {
            let (request_id, to, radius, allow_teleports) = match &walk.request {
                script::interact::InteractReq::Walk {
                    x,
                    z,
                    level,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    0,
                    *allow_teleports,
                ),
                script::interact::InteractReq::WalkNear {
                    x,
                    z,
                    level,
                    radius,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    *radius,
                    *allow_teleports,
                ),
                _ => return None,
            };
            Some((
                request_id,
                to,
                radius,
                allow_teleports,
                walk.route_generation,
            ))
        });
        let identity = current.or(carried);
        let native_owner = self.native_walk.is_some();
        crate::script_runtime::script_walk::abort_walk_on_bot_with_end(
            self,
            script::native::WalkEnd::UserInput,
        );
        // Route-less walking families still advance the dispatch fence, but
        // cannot manufacture a correlated receipt for legacy request id zero.
        self.bump_walk_outcome_seq();
        self.manual_takeover_watermark = self.walk_outcome_seq;
        if let Some((request_id, to, radius, teleports, generation)) =
            identity.filter(|(request_id, ..)| *request_id != 0)
        {
            self.walk_outcome_generation = generation;
            self.walk_outcome_request_id = request_id;
            self.walk_outcome_failed = true;
            self.walk_outcome_blocked = false;
            self.walk_outcome_no_path = false;
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
            self.walk_outcome_x = to.x;
            self.walk_outcome_z = to.z;
            self.walk_outcome_level = to.level;
            self.walk_outcome_radius = radius;
            self.walk_outcome_allow_teleports = teleports;
            // Native terminals travel directly to their typed owner; this
            // isolate-only guard has no compiled-slot release path.
            self.walk_live_refusal_id = if native_owner { 0 } else { request_id };
        }
        self.manual_walk_cancelled_detail = true;
    }

    /// Record the shopping list of the failure this attempt published. Only
    /// the outcome live when the diagnosis lands carries one; a superseded
    /// worker or an unpublished refusal leaves its list cleared.
    pub(crate) fn note_missing_carry(
        &mut self,
        generation: u64,
        request_id: u64,
        missing: Vec<MissingCarry>,
    ) {
        if self.route_generation != generation
            || !self.walk_outcome_failed
            || self.walk_outcome_generation != generation
            || self.walk_outcome_request_id != request_id
        {
            return;
        }
        self.walk_missing_carry = missing;
    }

}

/// Whether a published walk failure proved that no route exists.
#[derive(Clone, Copy)]
enum FailureKind {
    Failed,
    NoPath,
}

/// The native terminal a travel outcome owes its walk, when it owes one beyond
/// `Failed`.
fn native_follow_end(
    bot: &NavBot,
    outcome: &nav_executor::TravelOutcome,
) -> Option<script::native::WalkEnd> {
    Some(match outcome {
        nav_executor::TravelOutcome::Stalled {
            at,
            aiming,
            why,
            tries,
            ..
        } => script::native::WalkEnd::Stalled(Arc::new(script::native::WalkStall {
            at: *at,
            aiming: *aiming,
            why: stall_reason(why),
            tries: *tries,
        })),
        nav_executor::TravelOutcome::Relocated { from, at } => script::native::WalkEnd::Relocated(
            Arc::new(script::native::WalkRelocation {
                from: *from,
                at: *at,
            }),
        ),
        nav_executor::TravelOutcome::Refused { .. } => script::native::WalkEnd::Refused,
        nav_executor::TravelOutcome::Blocked { .. }
        | nav_executor::TravelOutcome::EntranceRefused { .. } => script::native::WalkEnd::Blocked,
        nav_executor::TravelOutcome::GateRefused {
            leg,
            crossing,
            gates,
            matched,
            ..
        } => gate_refusal_end(bot, *leg, *crossing, gates, *matched),
        nav_executor::TravelOutcome::EvidenceUnproven {
            verdict: api::selected::Truth::Unknown,
            unresolved,
            ..
        } => script::native::WalkEnd::NeedsEvidence(Arc::clone(unresolved)),
        nav_executor::TravelOutcome::EvidenceUnproven { .. } => script::native::WalkEnd::Blocked,
        _ => return None,
    })
}

fn stall_reason(why: &nav_executor::HopFailure) -> script::native::WalkStallReason {
    match why {
        nav_executor::HopFailure::Expired => script::native::WalkStallReason::Expired,
        nav_executor::HopFailure::Dropped => script::native::WalkStallReason::Dropped,
        nav_executor::HopFailure::EndBlocked => script::native::WalkStallReason::EndBlocked,
    }
}

/// A refused gate crossing names its observed refusal when the route's prereq
/// content explains it; otherwise the leg is blocked.
fn gate_refusal_end(
    bot: &NavBot,
    leg: usize,
    crossing: api::prereq_steps::CrossingId,
    gates: &Arc<[api::selected::QuestGate]>,
    matched: nav_executor::RefusalMatch,
) -> script::native::WalkEnd {
    match gate_refusal_observation(bot, leg, crossing, gates, matched) {
        Some(observation) => script::native::WalkEnd::GateRefused(observation),
        None => script::native::WalkEnd::Blocked,
    }
}

fn gate_refusal_observation(
    bot: &NavBot,
    leg: usize,
    crossing: api::prereq_steps::CrossingId,
    gates: &Arc<[api::selected::QuestGate]>,
    matched: nav_executor::RefusalMatch,
) -> Option<Arc<api::prereq_knowledge::RefusalObservation>> {
    let path = bot.route_path_for_follow()?;
    let content = path.prereq_content()?;
    content.refusal_observation(leg, crossing, gates, matched)
}

/// The host detail a native follow failure leaves on its walk: a stall names
/// its last refusal, and any other failure names its outcome.
fn native_follow_detail(outcome: &nav_executor::TravelOutcome) -> Option<Arc<str>> {
    match outcome {
        // The typed stall keeps its fields in the receipt; a refused
        // agility crossing names that refusal in the detail, which the
        // receipt prefers.
        nav_executor::TravelOutcome::Stalled {
            at,
            aiming,
            why,
            tries,
            last_refusal: Some(refusal),
        } => Some(Arc::from(format!(
            "walk stalled ({why:?}) at {at:?}, aiming at {aiming:?}, tries: {tries}, \
             last refusal: {refusal}"
        ))),
        nav_executor::TravelOutcome::Stalled { .. }
        | nav_executor::TravelOutcome::Relocated { .. } => None,
        _ => Some(Arc::from(format!("native follow failed: {outcome:?}"))),
    }
}
