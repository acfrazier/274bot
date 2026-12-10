//! One logical walk, with bounded prerequisite resolution between native walks.
use super::run::{
    Done, FreshJournal, JournalRefresh, PrereqBudget, PrereqRun, RepairWalk, RunEntry,
};
use crate::local_state::SlotState;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, ActionHandle, ActionLink, ActionRevoker, HandoverEntry,
    NativeActions, OuterIdentity, OuterWalk, PrereqAllow, PrereqRefusal, WalkAllow, WalkEnd,
    WalkHandover, WalkReceipt, WalkRefusal, WalkRequest,
};
use api::prereq_steps::ActionableGate;
use api::selected::QuestGate;
use std::sync::Arc;
use std::task::Poll;

/// A reissue gets the current evidence stamp. Retaining the old 40-byte stamp
/// would enlarge every ordinary native walk without preserving any policy.
struct SavedNativeWalk {
    target: api::WorldTile,
    candidate_goals: Option<crate::native::WalkGoals>,
    loc_id: Option<i32>,
    radius: u16,
    arrival: nav_planner::contract::ArrivalKind,
    options: crate::native::WalkOptions,
    evidence: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    cross: Box<[Arc<str>]>,
    avoid: Box<[Arc<str>]>,
    protect: bool,
    food_guard: bool,
    cure_guard: bool,
    allow: WalkAllow,
    dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}

impl From<WalkRequest> for SavedNativeWalk {
    fn from(request: WalkRequest) -> Self {
        let WalkRequest {
            target,
            candidate_goals,
            loc_id,
            radius,
            arrival,
            options,
            required_after: _,
            evidence,
            cross,
            avoid,
            protect,
            food_guard,
            cure_guard,
            dialogue_prefer,
            allow,
        } = request;
        Self {
            target,
            candidate_goals,
            loc_id,
            radius,
            arrival,
            options,
            evidence,
            cross,
            avoid,
            protect,
            food_guard,
            cure_guard,
            dialogue_prefer,
            allow,
        }
    }
}

impl SavedNativeWalk {
    fn request(&self, required_after: api::quest_progress::EvidenceStamp) -> WalkRequest {
        WalkRequest {
            target: self.target,
            candidate_goals: self.candidate_goals.clone(),
            loc_id: self.loc_id,
            radius: self.radius,
            arrival: self.arrival,
            options: self.options,
            required_after,
            evidence: self.evidence.clone(),
            cross: self.cross.clone(),
            avoid: self.avoid.clone(),
            protect: self.protect,
            food_guard: self.food_guard,
            cure_guard: self.cure_guard,
            allow: self.allow,
            dialogue_prefer: self.dialogue_prefer.clone(),
        }
    }

    fn repair(&self) -> RepairWalk<'_> {
        RepairWalk {
            options: self.options,
            protect: self.protect,
            food_guard: self.food_guard,
            cure_guard: self.cure_guard,
            allow: self.allow,
            cross: &self.cross,
            avoid: &self.avoid,
            evidence: self.evidence.as_ref(),
            dialogue_prefer: self.dialogue_prefer.as_ref(),
        }
    }
}

enum OriginalWalk {
    Native(SavedNativeWalk),
    Handover(OuterWalk),
}

enum Phase {
    Walking(ActionHandle<Walk>),
    Entry(HandoverEntry),
    Resolving(Box<PrereqRun>),
    /// Walk again after a resolved prerequisite, at the floor of the journal
    /// read that witnessed the gate when there was one.
    Reissue(Option<api::quest_progress::EvidenceStamp>),
    /// Walk to the original goal again after a server relocation; see
    /// [`PrereqWalk::replan`].
    Replan,
    Cancelled,
    Refreshing(Box<JournalRefresh>),
    Complete,
}

pub struct PrereqWalk {
    original: OriginalWalk,
    phase: Phase,
    budget: PrereqBudget,
    last_receipt: Option<Box<WalkReceipt>>,
    allow: PrereqAllow,
    revocation: Option<ActionLink>,
}

impl PrereqWalk {
    pub fn begin(
        mut request: WalkRequest,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        if request.evidence.is_none() {
            request.evidence = cx.stage_progress.as_ref().map(|progress| {
                Arc::clone(progress) as Arc<dyn api::quest_progress::EvidenceProvider>
            });
        }
        let handle = actions.begin::<Walk>(request.clone(), cx)?;
        Ok(Self {
            original: OriginalWalk::Native(request.into()),
            phase: Phase::Walking(handle),
            budget: PrereqBudget::default(),
            last_receipt: None,
            allow: PrereqAllow::default(),
            revocation: None,
        })
    }

    pub fn from_handover(handover: WalkHandover) -> Self {
        let allow = handover.outer.prereq_allow;
        Self {
            original: OriginalWalk::Handover(handover.outer),
            phase: Phase::Entry(handover.entry),
            budget: PrereqBudget::default(),
            last_receipt: None,
            allow,
            revocation: None,
        }
    }

    pub fn outer_identity(&self) -> Option<OuterIdentity> {
        match &self.original {
            OriginalWalk::Native(_) => None,
            OriginalWalk::Handover(outer) => Some(outer.identity),
        }
    }

    fn current_revoker(&self) -> Option<ActionRevoker> {
        match &self.phase {
            Phase::Walking(handle) => Some(handle.revoker()),
            Phase::Resolving(run) => run.revoker(),
            Phase::Refreshing(refresh) => refresh.revoker(),
            _ => None,
        }
    }

    /// Pair cancellation follows the logical action across native owners.
    /// Ordinary walks allocate no link unless a caller requests this capability.
    pub fn revoker(&mut self) -> Option<ActionRevoker> {
        if self.revocation.is_none() {
            self.revocation = Some(ActionLink::new(self.current_revoker()?));
        }
        self.revocation.as_ref().map(ActionLink::revoker)
    }

    pub fn walk_handle(&self) -> Option<&ActionHandle<Walk>> {
        match &self.phase {
            Phase::Walking(handle) => Some(handle),
            Phase::Resolving(run) => run.walk_handle(),
            _ => None,
        }
    }

    /// After a receipt that ended [`WalkEnd::Relocated`], walk again from where
    /// the player now stands to the original goal. The owner bounds how often.
    /// Returns `false` when the walk is not finished, so nothing changes.
    pub fn replan(&mut self) -> bool {
        if !matches!(self.phase, Phase::Complete) {
            return false;
        }
        self.phase = Phase::Replan;
        true
    }

    /// Dropping the only live handle revokes its queued requests. Do not click a page.
    pub fn cancel(&mut self) {
        if matches!(self.phase, Phase::Complete) {
            return;
        }
        if let Some(link) = &self.revocation {
            link.revoker().revoke();
        }
        self.phase = Phase::Cancelled;
    }

    fn receipt(&mut self, cx: &ActionContext<'_>, end: WalkEnd) -> WalkReceipt {
        let mut receipt = self
            .last_receipt
            .take()
            .map(|receipt| *receipt)
            .unwrap_or_else(|| WalkReceipt {
                request_id: match self.outer_identity() {
                    Some(OuterIdentity::Compat { request_id }) => request_id,
                    _ => 0,
                },
                evidence: cx.evidence(),
                goal: None,
                end: end.clone(),
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                prereq_allow: Some(self.allow),
            });
        receipt.end = end;
        receipt.evidence = cx.evidence();
        receipt.prereq_allow = Some(self.allow);
        receipt
    }

    fn refused(&mut self, cx: &ActionContext<'_>, refusal: PrereqRefusal) -> WalkReceipt {
        if let PrereqRefusal::Relocated(relocation) = &refusal {
            let mut receipt = self.receipt(cx, WalkEnd::Relocated(Arc::clone(relocation)));
            receipt.detail = Some(Arc::from(refusal.to_string()));
            return receipt;
        }
        let end = match refusal {
            PrereqRefusal::StepFailed { .. }
            | PrereqRefusal::StepUnwitnessed { .. }
            | PrereqRefusal::StepRepeated { .. }
            | PrereqRefusal::RefusedAfterStep { .. } => WalkEnd::Blocked,
            _ => WalkEnd::Refused,
        };
        let mut receipt = self.receipt(cx, end);
        receipt.detail = Some(Arc::from(refusal.to_string()));
        receipt.refusal = Some(WalkRefusal::Prerequisite(Arc::new(refusal)));
        receipt
    }

    fn unresolved(&mut self, cx: &ActionContext<'_>, gates: &[ActionableGate]) -> WalkReceipt {
        let gates: Arc<[QuestGate]> = gates.iter().map(|gate| gate.gate.clone()).collect();
        self.receipt(cx, WalkEnd::NeedsEvidence(gates))
    }

    fn request(&self, cx: &ActionContext<'_>) -> WalkRequest {
        match &self.original {
            OriginalWalk::Native(request) => request.request(cx.evidence()),
            OriginalWalk::Handover(outer) => WalkRequest {
                target: outer.target,
                candidate_goals: None,
                loc_id: None,
                radius: outer.radius,
                arrival: outer.arrival,
                options: outer.options,
                required_after: cx.evidence(),
                evidence: None,
                cross: outer.cross.clone(),
                avoid: outer.avoid.clone(),
                protect: false,
                food_guard: false,
                cure_guard: false,
                dialogue_prefer: None,
                allow: WalkAllow::default(),
            },
        }
    }

    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        if self.revocation.as_ref().is_some_and(ActionLink::revoked) {
            self.cancel();
        }
        let result = if cx.eligible() {
            self.poll_inner(actions, cx, state)
        } else {
            Poll::Pending
        };
        if let Some(link) = &self.revocation {
            link.replace(self.current_revoker());
        }
        result
    }

    fn poll_inner(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        loop {
            let turn = match &mut self.phase {
                Phase::Walking(handle) => {
                    let receipt = std::task::ready!(actions.poll(handle, cx))?;
                    self.after_walk(receipt, cx)
                }
                Phase::Entry(entry) => {
                    let (gates, run_entry) = entry_gates(entry);
                    self.enter(gates, run_entry, cx)?
                }
                Phase::Resolving(run) => {
                    let repair = repair_of(&self.original);
                    let outcome = std::task::ready!(run.poll_with_walk(
                        actions,
                        cx,
                        state,
                        &mut self.budget,
                        repair
                    ));
                    self.after_resolve(outcome, cx)
                }
                Phase::Refreshing(refresh) => {
                    let fresh = std::task::ready!(refresh.poll(actions, cx));
                    std::task::ready!(self.resume_refresh(actions, cx, fresh))?
                }
                Phase::Reissue(floor) => {
                    let floor = *floor;
                    std::task::ready!(self.reissue(actions, cx, floor, true))?;
                    Some(Poll::Pending)
                }
                Phase::Replan => {
                    std::task::ready!(self.reissue(actions, cx, None, false))?;
                    Some(Poll::Pending)
                }
                Phase::Cancelled => {
                    let receipt = self.receipt(cx, WalkEnd::Cancelled);
                    self.finish(receipt)
                }
                Phase::Complete => Some(Poll::Ready(Err(ActionError::Stale))),
            };
            if let Some(settled) = turn {
                return settled;
            }
        }
    }

    /// Walking phase: a native walk's receipt either settles the logical walk
    /// or hands it to the prerequisite run (`None` turns the loop again).
    fn after_walk(&mut self, mut receipt: WalkReceipt, cx: &ActionContext<'_>) -> Turn {
        if self.budget.re_issues == 0 && matches!(&self.original, OriginalWalk::Native(_)) {
            self.allow = receipt.prereq_allow.unwrap_or_default();
        }
        receipt.prereq_allow = Some(self.allow);
        if let Some(refresh) = self.stale_refresh(&receipt.end, cx) {
            if !self.budget.journal_refresh() {
                receipt.detail = Some(Arc::from(
                    "quest evidence remains unknown after the walk's bounded journal refresh",
                ));
                return self.finish(receipt);
            }
            self.retain(receipt);
            self.phase = Phase::Refreshing(Box::new(refresh));
            return None;
        }
        match handover_entry(&receipt.end) {
            Some(entry) => {
                self.retain(receipt);
                self.phase = Phase::Entry(entry);
                None
            }
            None => self.finish(receipt),
        }
    }

    /// The journal refresh a stale evidence gate asks for, when the original
    /// walk carries evidence to refresh.
    fn stale_refresh(&self, end: &WalkEnd, cx: &ActionContext<'_>) -> Option<JournalRefresh> {
        let WalkEnd::NeedsEvidence(gates) = end else {
            return None;
        };
        match &self.original {
            OriginalWalk::Native(request) => request
                .evidence
                .as_ref()
                .and_then(|evidence| JournalRefresh::for_stale(gates, evidence, cx)),
            OriginalWalk::Handover(_) => None,
        }
    }

    /// Entry phase: picks the first supported gate and starts resolving it,
    /// or settles when no gate can be resolved or the re-issue budget is spent.
    fn enter(
        &mut self,
        gates: Arc<[ActionableGate]>,
        run_entry: RunEntry,
        cx: &mut ActionContext<'_>,
    ) -> Result<Turn, ActionError> {
        let Some(gate) = PrereqRun::first_supported(&gates, &run_entry, cx) else {
            let receipt = self.unresolved(cx, &gates);
            return Ok(self.finish(receipt));
        };
        if self.budget.re_issues >= PrereqBudget::MAX_RE_ISSUES {
            let refusal = match run_entry {
                RunEntry::GateRefused(observation) => PrereqRefusal::RefusedAfterStep {
                    step: PrereqRun::identity(&gate, cx)?,
                    observation,
                },
                RunEntry::NeedsStep => PrereqRefusal::StepRepeated { gate: gate.gate },
            };
            let receipt = self.refused(cx, refusal);
            return Ok(self.finish(receipt));
        }
        let evidence = match &self.original {
            OriginalWalk::Native(request) => request.evidence.clone(),
            OriginalWalk::Handover(_) => None,
        };
        self.phase = Phase::Resolving(Box::new(
            PrereqRun::begin(gate, run_entry, self.allow).with_evidence(evidence),
        ));
        Ok(None)
    }

    /// Retains the latest native receipt for the settled end of the walk.
    fn retain(&mut self, receipt: WalkReceipt) {
        if let Some(retained) = self.last_receipt.as_mut() {
            **retained = receipt;
        } else {
            self.last_receipt = Some(Box::new(receipt));
        }
    }

    /// Settles the walk on the gate it retained when the journal refresh fails.
    fn refresh_failed(&mut self, cx: &ActionContext<'_>, reason: Arc<str>) -> WalkReceipt {
        let end = self
            .last_receipt
            .as_ref()
            .expect("journal refresh retains the unknown gate")
            .end
            .clone();
        let mut receipt = self.receipt(cx, end);
        receipt.detail = Some(reason);
        self.phase = Phase::Complete;
        receipt
    }

    fn finish(&mut self, receipt: WalkReceipt) -> Turn {
        self.phase = Phase::Complete;
        Some(Poll::Ready(Ok(receipt)))
    }

    /// Starts the next native walk after a re-issue or a replan. A reissue after
    /// a journal witness takes the read's stamp as its floor, as a journal
    /// refresh does ([`Self::resume_refresh`]), so the route tests the fact the
    /// read recorded rather than only the range preserved after it.
    fn reissue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        witnessed: Option<api::quest_progress::EvidenceStamp>,
        counted: bool,
    ) -> Poll<Result<(), ActionError>> {
        let mut request = self.request(cx);
        if let Some(floor) = witnessed {
            request.required_after = floor;
        }
        let handle = std::task::ready!(begin_walk(actions, cx, request))?;
        if counted {
            self.budget.re_issues += 1;
        }
        self.phase = Phase::Walking(handle);
        Poll::Ready(Ok(()))
    }

    /// A settled prerequisite run re-issues the walk, or refuses it.
    fn after_resolve(
        &mut self,
        outcome: Result<Done, PrereqRefusal>,
        cx: &ActionContext<'_>,
    ) -> Turn {
        match outcome {
            Ok(done) => {
                self.phase = Phase::Reissue(done.witnessed);
                None
            }
            Err(refusal) => {
                let receipt = self.refused(cx, refusal);
                self.finish(receipt)
            }
        }
    }

    /// A journal refresh that finished re-issues the walk at the fresh stamp;
    /// one that failed settles it on the gate it retained.
    fn resume_refresh(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        fresh: Result<FreshJournal, Arc<str>>,
    ) -> Poll<Result<Turn, ActionError>> {
        let fresh = match fresh {
            Ok(fresh) => fresh,
            Err(reason) => {
                let receipt = self.refresh_failed(cx, reason);
                return Poll::Ready(Ok(self.finish(receipt)));
            }
        };
        let mut request = self.request(cx);
        request.required_after = fresh.observed;
        request.evidence = Some(Arc::clone(&fresh.evidence));
        let handle = std::task::ready!(begin_walk(actions, cx, request))?;
        if let OriginalWalk::Native(request) = &mut self.original {
            request.evidence = Some(fresh.evidence);
        }
        self.phase = Phase::Walking(handle);
        Poll::Ready(Ok(Some(Poll::Pending)))
    }
}

/// The repair choice of the original request, for a prerequisite run.
fn repair_of(original: &OriginalWalk) -> RepairWalk<'_> {
    match original {
        OriginalWalk::Native(request) => request.repair(),
        OriginalWalk::Handover(outer) => RepairWalk::from_outer(outer),
    }
}

/// What one phase-machine turn produced: `None` loops again, `Some` returns.
type Turn = Option<Poll<Result<WalkReceipt, ActionError>>>;

/// Starts the next native walk; pending until the tick may begin one.
fn begin_walk(
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    request: WalkRequest,
) -> Poll<Result<ActionHandle<Walk>, ActionError>> {
    if !cx.may_begin_this_tick() {
        return Poll::Pending;
    }
    crate::native::defer_budget(actions.begin::<Walk>(request, cx))
}

fn entry_gates(entry: &HandoverEntry) -> (Arc<[ActionableGate]>, RunEntry) {
    match entry {
        HandoverEntry::NeedsStep(gates) => (Arc::clone(gates), RunEntry::NeedsStep),
        HandoverEntry::GateRefused(observation) => (
            Arc::clone(&observation.gates),
            RunEntry::GateRefused(Arc::clone(observation)),
        ),
    }
}

fn handover_entry(end: &WalkEnd) -> Option<HandoverEntry> {
    match end {
        WalkEnd::NeedsStep(gates) => Some(HandoverEntry::NeedsStep(Arc::clone(gates))),
        WalkEnd::GateRefused(observation) => {
            Some(HandoverEntry::GateRefused(Arc::clone(observation)))
        }
        _ => None,
    }
}
