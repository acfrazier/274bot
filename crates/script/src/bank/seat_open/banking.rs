//! Banking opening: the route state (scene booth, ranked walk, selector pick) and its phase machine.

use super::access::{npc_access, object_access, AccessOpen, NpcAccessArgs, ObjectAccess};
use super::booth::BoothOpen;
use super::log::LogCall;
use super::selector::SelectionResult;
use super::selector::SelectorCore;
use super::timing::{
    access_walk_options, bank_state, walk_arrived, walk_request, OpeningWalk, TimeBound,
};
use super::*;
use crate::bank::request::BankSeatDestination;
use crate::native::WalkRecoveryFrame;
use api::named_banks::BankDefinition;

pub(super) enum WorldTarget {
    Access(Option<AccessSpec>),
    Preset(WorldTile),
}

#[derive(Clone)]
pub(super) struct AccessSpec {
    pub(super) npc: Option<NpcAccessArgs>,
    pub(super) object: Option<ObjectAccess>,
}

impl AccessSpec {
    pub(super) fn from_wire(destination: &BankSeatDestination) -> Self {
        Self {
            npc: destination.npc_access.as_ref().map(npc_access),
            object: destination.object_access.as_ref().map(object_access),
        }
    }

    pub(super) fn from_bank(bank: NamedBank) -> Self {
        let definition = bank.definition;
        Self {
            npc: definition.and_then(npc_from_definition),
            object: definition.and_then(object_from_definition),
        }
    }
}

pub(super) struct WorldWalk {
    pub(super) follow: Option<(OpeningWalk, TimeBound)>,
    pub(super) target: WorldTile,
    pub(super) radius: i32,
    pub(super) bank_tile: Option<WorldTile>,
    pub(super) assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    pub(super) alternative_selected: bool,
    pub(super) next: WorldTarget,
}

impl WorldWalk {
    pub(super) fn submit(&self, cx: &mut ActionContext<'_>) -> Result<u64, ActionError> {
        cx.walk_from_bank_pick(
            walk_request(cx, self.target, self.radius, access_walk_options()),
            self.assessment.as_ref(),
        )
    }
}

pub(super) enum BankingPhase {
    Choose,
    Select(SelectorCore),
    Failed(ActionError),
    Walk(WorldWalk),
    Access(AccessOpen),
    Booth(BoothOpen),
    Ready(TimeBound),
    Done(bool),
}

pub(super) struct BankingOpen {
    pub(super) phase: BankingPhase,
    pub(super) stand: Option<WorldTile>,
    pub(super) destination: Option<BankSeatDestination>,
    pub(super) booth_name: String,
    pub(super) booth_op: String,
    pub(super) prefer_nearby: bool,
    pub(super) nearby_radius: f64,
    pub(super) preferences: BankPreferences,
    pub(super) access_log_after_walk: Option<(&'static str, &'static str)>,
    pub(super) walk_recovery: WalkRecovery,
    pub(super) log_access_on_walk_failure: bool,
}

impl BankingOpen {
    pub(super) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
        match &self.phase {
            BankingPhase::Select(select) => select.prereq_allow(cx),
            BankingPhase::Choose
            | BankingPhase::Failed(_)
            | BankingPhase::Walk(_)
            | BankingPhase::Access(_)
            | BankingPhase::Booth(_)
            | BankingPhase::Ready(_)
            | BankingPhase::Done(_) => None,
        }
    }

    pub(super) fn new(request: &BankSeatArgs, preferences: BankPreferences) -> Self {
        let (booth_name, booth_op) = request.object_access.as_ref().map_or_else(
            || ("Bank booth".to_owned(), "Use-quickly".to_owned()),
            |access| (access.name.clone(), access.op.clone()),
        );
        Self {
            phase: BankingPhase::Choose,
            stand: request.stand,
            destination: request.destination.clone(),
            booth_name,
            booth_op,
            prefer_nearby: request.prefer_nearby != Some(false),
            nearby_radius: request.nearby_radius.unwrap_or(14.0),
            preferences,
            access_log_after_walk: None,
            walk_recovery: WalkRecovery::new(1),
            log_access_on_walk_failure: request
                .obstacles
                .iter()
                .any(|obstacle| !obstacle.trim().is_empty()),
        }
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        loop {
            let phase = std::mem::replace(&mut self.phase, BankingPhase::Choose);
            match self.step(phase, cx, facts, log, log_enabled) {
                Flow::Again => {}
                Flow::Wait => return Poll::Pending,
                Flow::Done(result) => return Poll::Ready(result),
            }
        }
    }

    fn step(
        &mut self,
        phase: BankingPhase,
        cx: &mut ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match phase {
            BankingPhase::Choose => unit_flow(self.choose(cx, facts, log, log_enabled)),
            BankingPhase::Select(select) => self.step_select(select, cx, log, log_enabled),
            BankingPhase::Failed(error) => Flow::Done(Err(error)),
            BankingPhase::Walk(walk) => self.step_walk(walk, cx, facts, log),
            BankingPhase::Access(open) => self.step_access(open, cx, log, log_enabled),
            BankingPhase::Booth(open) => self.step_booth(open, cx, log, log_enabled),
            BankingPhase::Ready(deadline) => self.step_ready(deadline, cx),
            BankingPhase::Done(value) => Flow::Done(Ok(value)),
        }
    }

    fn step_select(
        &mut self,
        mut select: SelectorCore,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match select.poll(cx) {
            Poll::Pending => {
                self.phase = BankingPhase::Select(select);
                Flow::Wait
            }
            Poll::Ready(Err(error)) => Flow::Done(Err(error)),
            Poll::Ready(Ok(None)) => {
                self.phase = BankingPhase::Access(self.default_access());
                Flow::Again
            }
            Poll::Ready(Ok(Some(selection))) => self.walk_selected(selection, log, log_enabled),
        }
    }

    fn walk_selected(
        &mut self,
        selection: SelectionResult,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        self.walk_to(
            Some(selection.bank.tile),
            selection.tile,
            if selection.selected.assessment.is_some() {
                0
            } else {
                4
            },
            WorldTarget::Access(Some(AccessSpec::from_bank(selection.bank))),
            selection.selected.assessment,
        );
        if !log_enabled {
            return Flow::Again;
        }
        let tile = selection
            .bank
            .definition
            .map_or(selection.bank.tile, |definition| definition.tile);
        log.queue(
            format!(
                "no booth in scene — web-walking to the {} bank at ({}, {}, {})",
                selection.bank.name, tile.x, tile.z, tile.level
            ),
            true,
        );
        Flow::Wait
    }

    fn step_walk(
        &mut self,
        walk: WorldWalk,
        cx: &mut ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
    ) -> Flow {
        let mut walk = walk;
        if let Some((follow, deadline)) = walk.follow.take() {
            if follow.session != cx.run().session {
                // A replacement session must not borrow the old pick's grant.
                walk.assessment = None;
            } else {
                walk = match self.follow_walk(walk, follow, deadline, cx, log) {
                    Ok(walk) => walk,
                    Err(flow) => return flow,
                };
            }
        }
        self.walk_attempt(walk, cx, facts, log)
    }

    /// Settles the walk the host is following. `Ok` hands the walk back for a
    /// new attempt; `Err` is the flow that the poll returns now.
    fn follow_walk(
        &mut self,
        mut walk: WorldWalk,
        follow: OpeningWalk,
        deadline: TimeBound,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
    ) -> Result<WorldWalk, Flow> {
        let receipt = cx
            .walk_receipt(follow.request_id)
            .filter(|receipt| {
                self.walk_recovery
                    .correlates(receipt, WalkRecoveryFrame::new(cx))
            })
            .cloned();
        if receipt
            .as_ref()
            .is_some_and(|receipt| receipt.end == WalkEnd::Cancelled)
        {
            return Err(self.resubmit_cancelled(walk, follow, deadline, cx));
        }
        let arrived = walk_arrived(cx, walk.target, walk.radius);
        let Some(receipt) = settle_receipt(receipt, arrived, &follow, deadline, cx) else {
            walk.follow = Some((follow, deadline));
            self.phase = BankingPhase::Walk(walk);
            return Err(Flow::Wait);
        };
        match self
            .walk_recovery
            .observe(receipt, WalkRecoveryFrame::new(cx), false)
        {
            Some(Ok(_)) => {
                self.open_target(walk.next);
                Err(self.finish_walk_flow(log, true))
            }
            Some(Err(error)) => {
                self.phase = BankingPhase::Failed(error.into_action_error());
                Err(self.finish_walk_flow(log, false))
            }
            None => Ok(walk),
        }
    }

    /// Explicit Pause keeps the existing re-issue under new authority.
    fn resubmit_cancelled(
        &mut self,
        mut walk: WorldWalk,
        mut follow: OpeningWalk,
        deadline: TimeBound,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        match walk.submit(cx) {
            Ok(request_id) => {
                follow = OpeningWalk::new(cx, request_id);
                self.walk_recovery
                    .resumed(WalkRecoveryFrame::new(cx), request_id);
            }
            Err(ActionError::BudgetExhausted) => {}
            Err(error) => return Flow::Done(Err(error)),
        }
        walk.follow = Some((follow, deadline));
        self.phase = BankingPhase::Walk(walk);
        Flow::Wait
    }

    fn walk_attempt(
        &mut self,
        mut walk: WorldWalk,
        cx: &mut ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
    ) -> Flow {
        let attempt = match self.walk_recovery.next(WalkRecoveryFrame::new(cx)) {
            Poll::Pending => {
                self.phase = BankingPhase::Walk(walk);
                return Flow::Wait;
            }
            Poll::Ready(Err(error)) => {
                self.phase = BankingPhase::Failed(error.into_action_error());
                return self.finish_walk_flow(log, false);
            }
            Poll::Ready(Ok(attempt)) => attempt,
        };
        if matches!(attempt, WalkAttempt::Alternative(_)) && !walk.alternative_selected {
            let Some(bank) = self.alternate_bank(cx, facts, &walk) else {
                self.walk_recovery.alternatives_exhausted();
                self.phase = BankingPhase::Walk(walk);
                return Flow::Again;
            };
            retarget_alternative(&mut walk, bank);
            self.access_log_after_walk = None;
        }
        // An initial request or a different ranked target may already
        // have observed access. A fresh/re-issued request is re-admitted.
        if matches!(attempt, WalkAttempt::Initial | WalkAttempt::Alternative(_))
            && walk_arrived(cx, walk.target, walk.radius)
        {
            self.open_target(walk.next);
            return self.finish_walk_flow(log, true);
        }
        self.submit_walk(walk, attempt, cx)
    }

    fn submit_walk(
        &mut self,
        mut walk: WorldWalk,
        attempt: WalkAttempt,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        match walk.submit(cx) {
            Ok(request_id) => {
                self.walk_recovery
                    .submitted(attempt, WalkRecoveryFrame::new(cx), Some(request_id));
                walk.follow = Some((
                    OpeningWalk::new(cx, request_id),
                    TimeBound::new(cx, WORLD_WALK_TIMEOUT_MS),
                ));
            }
            Err(ActionError::BudgetExhausted) => {}
            Err(error) => return Flow::Done(Err(error)),
        }
        self.phase = BankingPhase::Walk(walk);
        Flow::Wait
    }

    /// Ends a walk step: the queued access log keeps the poll pending.
    fn finish_walk_flow(&mut self, log: &mut LogCall, walk_arrived: bool) -> Flow {
        if self.queue_access_log_after_walk(log, walk_arrived) {
            Flow::Wait
        } else {
            Flow::Again
        }
    }

    fn step_access(
        &mut self,
        mut open: AccessOpen,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match open.poll(cx, log, log_enabled) {
            Poll::Pending => {
                self.phase = BankingPhase::Access(open);
                Flow::Wait
            }
            Poll::Ready(result) => Flow::Done(result),
        }
    }

    fn step_booth(
        &mut self,
        mut open: BoothOpen,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match open.poll(cx, log, log_enabled) {
            Poll::Pending => {
                self.phase = BankingPhase::Booth(open);
                Flow::Wait
            }
            Poll::Ready(result) => Flow::Done(result),
        }
    }

    fn step_ready(&mut self, deadline: TimeBound, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, _) = bank_state(cx);
        if open && loaded {
            return Flow::Done(Ok(true));
        }
        if deadline.reached(cx) {
            return Flow::Done(Ok(false));
        }
        self.phase = BankingPhase::Ready(deadline);
        Flow::Wait
    }
}

/// Maps a choice-phase poll onto the phase machine.
fn unit_flow(poll: Poll<Result<(), ActionError>>) -> Flow {
    match poll {
        Poll::Pending => Flow::Wait,
        Poll::Ready(Err(error)) => Flow::Done(Err(error)),
        Poll::Ready(Ok(())) => Flow::Again,
    }
}

/// Settles the follow receipt: a radius route that reached its target counts as
/// arrived. Without a receipt, arrival or the deadline settles it as a failure.
fn settle_receipt(
    receipt: Option<WalkReceipt>,
    arrived: bool,
    follow: &OpeningWalk,
    deadline: TimeBound,
    cx: &mut ActionContext<'_>,
) -> Option<WalkReceipt> {
    if let Some(mut receipt) = receipt {
        // A radius route may settle as RouteEnded. The
        // same observed arrival rule still decides access.
        if arrived && receipt.end == WalkEnd::RouteEnded {
            receipt.end = WalkEnd::Arrived;
        }
        return Some(receipt);
    }
    if !(arrived || deadline.reached(cx)) {
        return None;
    }
    cx.cancel_request(follow.request_id);
    Some(WalkReceipt {
        request_id: follow.request_id,
        evidence: cx.evidence(),
        goal: None,
        end: if arrived {
            WalkEnd::Arrived
        } else {
            WalkEnd::Failed
        },
        blocked: None,
        detail: (!arrived).then(|| Arc::from("bank access walk timed out")),
        refusal: None,
        assessment: None,
        prereq_allow: None,
    })
}

fn retarget_alternative(walk: &mut WorldWalk, bank: NamedBank) {
    walk.target = bank.tile;
    walk.radius = 4;
    walk.bank_tile = Some(bank.tile);
    walk.next = WorldTarget::Access(Some(AccessSpec::from_bank(bank)));
    walk.assessment = None;
    walk.alternative_selected = true;
}

fn npc_from_definition(definition: &BankDefinition) -> Option<NpcAccessArgs> {
    definition.npc.map(|npc| NpcAccessArgs {
        name: npc.name.to_owned(),
        op: npc.op.to_owned(),
        choose: definition.choose.unwrap_or_default().to_owned(),
    })
}

fn object_from_definition(definition: &BankDefinition) -> Option<ObjectAccess> {
    if definition.npc.is_some() {
        return None;
    }
    let object = definition.object?;
    Some(ObjectAccess {
        name: object.name.to_owned(),
        op: object.op.to_owned(),
        open_first: definition
            .open_first
            .map(|opener| (opener.name.to_owned(), opener.op.to_owned())),
    })
}
