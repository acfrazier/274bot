//! Tick and wall-clock bounds for the opening walks and waits, and the walk request builders.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct TimeBound {
    pub(super) deadline: Duration,
}

impl TimeBound {
    pub(super) fn new(cx: &ActionContext<'_>, millis: u64) -> Self {
        Self {
            deadline: cx
                .active_now()
                .saturating_add(Duration::from_millis(millis)),
        }
    }

    pub(super) fn reached(self, cx: &ActionContext<'_>) -> bool {
        cx.active_now() >= self.deadline
    }
}

#[derive(Clone, Copy)]
pub(super) struct TickBound {
    pub(super) tick_deadline: u64,
    pub(super) active_deadline: Duration,
}

impl TickBound {
    pub(super) fn new(cx: &ActionContext<'_>, millis: u64) -> Self {
        let ticks = ops::observed_ticks_for_millis(millis);
        let active_ms = ticks.saturating_mul(ops::SERVER_TICK_MS);
        Self {
            tick_deadline: cx.evidence().tick.saturating_add(ticks),
            active_deadline: cx
                .active_now()
                .saturating_add(Duration::from_millis(active_ms)),
        }
    }

    pub(super) fn reached(self, cx: &ActionContext<'_>) -> bool {
        cx.evidence().tick >= self.tick_deadline && cx.active_now() >= self.active_deadline
    }
}

pub(super) fn walk_request(
    cx: &ActionContext<'_>,
    target: WorldTile,
    radius: i32,
    options: WalkOptions,
) -> WalkRequest {
    build_walk_request(cx.evidence(), target, radius, options)
}

/// Pause ends the host follow; a kept relog revokes its old session.
/// The retained bank cursor revalidates that destination under fresh request
/// authority without resetting its phase's active-time deadline.
pub(super) struct OpeningWalk {
    pub(super) request_id: u64,
    pub(super) session: u64,
}

impl OpeningWalk {
    pub(super) fn new(cx: &ActionContext<'_>, request_id: u64) -> Self {
        Self {
            request_id,
            session: cx.run().session,
        }
    }

    pub(super) fn resume(
        &mut self,
        cx: &mut ActionContext<'_>,
        target: WorldTile,
        radius: i32,
        options: WalkOptions,
    ) -> Result<(), ActionError> {
        if self.session != cx.run().session
            || cx
                .walk_receipt(self.request_id)
                .is_some_and(|receipt| receipt.end == WalkEnd::Cancelled)
        {
            let request_id = cx.walk(walk_request(cx, target, radius, options))?;
            *self = Self::new(cx, request_id);
        }
        Ok(())
    }
}

pub(super) fn build_walk_request(
    required_after: api::quest_progress::EvidenceStamp,
    target: WorldTile,
    radius: i32,
    options: WalkOptions,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius: u16::try_from(radius).unwrap_or(u16::MAX),
        arrival: ArrivalKind::Reach,
        options,
        required_after,
        evidence: None,
        cross: Box::default(),
        avoid: Box::default(),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: WalkAllow::default(),
    }
}

pub(super) fn access_walk_options() -> WalkOptions {
    WalkOptions {
        allow_teleports: WalkBit::Forbid,
        allow_wilderness: WalkBit::Allow,
        allow_danger_zones: WalkBit::Inherit,
        ..WalkOptions::default()
    }
}

pub(super) fn current_tile(cx: &ActionContext<'_>) -> Option<WorldTile> {
    cx.snapshot().here().map(|here| here.value)
}

pub(super) fn in_game(cx: &ActionContext<'_>) -> bool {
    cx.snapshot().bank_session().is_some()
}

pub(super) fn bank_state(cx: &ActionContext<'_>) -> (bool, bool, u64) {
    let snapshot = cx.snapshot();
    let session = snapshot.bank_session();
    let open = session.as_ref().is_some_and(|session| session.value.open);
    let generation = session
        .as_ref()
        .map_or(u64::MAX, |session| session.value.generation);
    (open, snapshot.bank().is_some(), generation)
}

pub(super) fn bank_near(here: Option<WorldTile>, target: WorldTile, radius: i32) -> bool {
    here.is_some_and(|here| {
        here.level == target.level
            && here.x.abs_diff(target.x).max(here.z.abs_diff(target.z))
                <= u32::try_from(radius).unwrap_or(u32::MAX)
    })
}

pub(super) fn walk_arrived(cx: &ActionContext<'_>, target: WorldTile, radius: i32) -> bool {
    let snapshot = cx.snapshot();
    let Some(here) = snapshot.here() else {
        return false;
    };
    // Frozen bank walks use anchor arrival even when reach is unknown.
    // A booth click still needs the separate live operation-approach check.
    let unavailable = api::query::ReachQueryView::unavailable();
    api::query::is_arrived(here.value, target, radius, || match snapshot.reach() {
        Some(reach) => reach.value,
        None => &unavailable,
    })
}

/// Resumes an opening walk; a spent action budget keeps the walk as it was.
pub(super) fn resume_walk(
    walk: &mut OpeningWalk,
    cx: &mut ActionContext<'_>,
    target: WorldTile,
    radius: i32,
) -> Result<(), ActionError> {
    match walk.resume(cx, target, radius, access_walk_options()) {
        Err(ActionError::BudgetExhausted) => Ok(()),
        other => other,
    }
}
