//! The original walk policy, borrowed by a prerequisite owner only while it polls.
use crate::native::{OuterWalk, WalkAllow, WalkGoals, WalkOptions, WalkRequest};
use crate::quester::families::reach;
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::WorldTile;
use std::sync::Arc;

/// Borrow the original policy only while polling. The runner retains no
/// second request or permission box between ticks.
#[derive(Clone, Copy, Default)]
pub(crate) struct RepairWalk<'a> {
    pub(in crate::quester::prereq) options: WalkOptions,
    pub(in crate::quester::prereq) protect: bool,
    pub(in crate::quester::prereq) food_guard: bool,
    pub(in crate::quester::prereq) cure_guard: bool,
    pub(in crate::quester::prereq) allow: WalkAllow,
    pub(in crate::quester::prereq) cross: &'a [Arc<str>],
    pub(in crate::quester::prereq) avoid: &'a [Arc<str>],
    pub(in crate::quester::prereq) evidence: Option<&'a Arc<dyn EvidenceProvider>>,
    pub(in crate::quester::prereq) dialogue_prefer:
        Option<&'a api::crossing_dialogue::AnswerPreference>,
}
impl<'a> RepairWalk<'a> {
    pub(crate) fn from_outer(outer: &'a OuterWalk) -> Self {
        Self {
            options: outer.options,
            cross: &outer.cross,
            avoid: &outer.avoid,
            ..Self::default()
        }
    }
    pub(super) fn request(
        self,
        target: WorldTile,
        radius: u16,
        observed: EvidenceStamp,
    ) -> WalkRequest {
        let mut request = reach::walk_request(target, radius, None, observed);
        request.options = self.options;
        request.protect = self.protect;
        request.food_guard = self.food_guard;
        request.cure_guard = self.cure_guard;
        request.allow = self.allow;
        request.cross = self.cross.into();
        request.avoid = self.avoid.into();
        request.evidence = self.evidence.cloned();
        request.dialogue_prefer = self.dialogue_prefer.cloned();
        request
    }
    pub(super) fn request_goals(
        self,
        target: WorldTile,
        goals: WalkGoals,
        observed: EvidenceStamp,
    ) -> WalkRequest {
        let mut request = self.request(target, 0, observed);
        request.candidate_goals = Some(goals);
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        request
    }
}
