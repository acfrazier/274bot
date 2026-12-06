//! Native adapter for the shared walk correlation and arrival core.
use super::walk_wait::{HostOutcome, Observation, WalkKey, WalkSlot};
use super::{
    ActionContext, ActionError, HoldResume, NativeMachine, PrereqAllow, WalkEnd, WalkReceipt,
    WalkRequest,
};
use api::selected::QuestGate;
use api::snapshot::SnapshotView;
use nav_planner::contract::ArrivalKind;
use nav_planner::contract::{WalkDestination, WALK_DESTINATIONS};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::task::Poll;

/// Whether gathering should walk home after a bank or a missing target.
pub fn should_walk_home_to_gather_anchor(
    distance: Option<f64>,
    arrive_radius: Option<f64>,
) -> bool {
    let Some(distance) = distance.filter(|value| value.is_finite()) else {
        return false;
    };
    let radius = arrive_radius
        .filter(|value| value.is_finite())
        .map_or(8.0, f64::floor)
        .max(0.0);
    distance > radius
}

/// Whether a gather miss is far enough from camp to use the soft return.
pub fn should_soft_home_from_gather_miss(distance: Option<f64>, leash: Option<f64>) -> bool {
    let Some(distance) = distance.filter(|value| value.is_finite()) else {
        return false;
    };
    let leash = leash
        .filter(|value| value.is_finite())
        .unwrap_or(crate::gather_locations::DEFAULT_CAMP_RADIUS)
        .floor()
        .max(2.0);
    let threshold = 20.0_f64.max(leash.min(28.0));
    distance > threshold
}

/// Whether the tile belongs to the contract Rune Essence mine square.
pub const fn in_ess_mine(x: i32, z: i32) -> bool {
    x >> 6 == 45 && z >> 6 == 75
}

/// The selected named walk destinations in their user-visible order.
pub fn walk_destinations() -> &'static [WalkDestination] {
    WALK_DESTINATIONS
}

/// Resolve a trimmed, case-insensitive destination name.
pub fn resolve_destination(name: &str) -> Option<&'static WalkDestination> {
    let key = name.trim();
    WALK_DESTINATIONS
        .iter()
        .find(|destination| destination.name.eq_ignore_ascii_case(key))
}

/// Observed ticks that a walk request may wait for the host to take it, plan
/// its route and start following it, before the follower's first progress
/// replaces this ([`ActionContext::walk_progress`]). Measured: six native
/// walks of the `nav_arrival_live_tests` cells on Engine A (Varrock to Port
/// Sarim, yew grove, tower top and basement, Lumbridge door, Gnome maze) all
/// had their route followed one observed tick after the request
/// (`N6-1123/plan-wait/*/cell.log`, `native-walk-request` and
/// `native-walk-allowance` lines of the earlier build; maximum 1 tick). The margin is 60 ticks,
/// one hop clock of the route follower's default budget
/// (`nav-executor/src/traveller.rs:550`), for planning that is cooperative
/// host work with no tick bound (`nav_planner::router::NODE_BUDGET` counts
/// places). The measured set is small, so the margin is a policy.
pub const WALK_PLAN_WAIT_TICKS: u32 = 1 + 60;

/// No progress has been read yet. The ledger numbers its posts from 0 and
/// wraps before it reaches this value.
const NO_POST: u32 = u32::MAX;

/// The `detail` of the receipt that ends a walk at its deadline.
const DEADLINE_DETAIL: &str =
    "walk receipt deadline expired before the host reported a terminal result";

/// Whether this receipt is the one that [`Walk`] makes when it reaches its
/// deadline, not one that the host reported.
pub fn is_deadline_receipt(receipt: &WalkReceipt) -> bool {
    receipt.end == WalkEnd::Failed && receipt.detail.as_deref() == Some(DEADLINE_DETAIL)
}
/// Login's `initalltabs` opens the quest tab and calls `update_questlist`.
/// Give unresolved gates one later tick for quest-list colour updates to
/// reach the snapshot before reporting missing evidence.
const QUEST_LIST_STATUS_WAIT_TICKS: u64 = 1;

/// Clockwise adjacent tiles from east, stably ranked farthest from `away`.
pub fn step_off_candidates(from: api::WorldTile, away: (i32, i32)) -> [api::WorldTile; 8] {
    const COMPASS: [(i32, i32); 8] = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];
    let mut candidates = COMPASS.map(|(dx, dz)| api::WorldTile {
        x: from.x + dx,
        z: from.z + dz,
        level: from.level,
    });
    let distance = |tile: api::WorldTile| tile.x.abs_diff(away.0).max(tile.z.abs_diff(away.1));
    for index in 1..candidates.len() {
        let candidate = candidates[index];
        let score = distance(candidate);
        let mut at = index;
        while at > 0 && distance(candidates[at - 1]) < score {
            candidates.swap(at - 1, at);
            at -= 1;
        }
    }
    candidates
}

pub struct Walk {
    // Retain only fields missing from the correlation core, which already
    // owns the target, radius and request ID ([`WalkSlot::request`]).
    replay: Box<WalkReplay>,
    quest_list_wait_since: Option<u64>,
    quest_list_retry_used: bool,
    /// The [`ActionContext::eligible_ticks`] count at which the walk ends: a
    /// progress watchdog. The route follower ends its own follow within
    /// `clock + 1` observed ticks of starting an enforced clock, so the
    /// deadline is the eligible count at the follower's last progress post
    /// plus the longest clock in force plus one, and each new post moves it.
    /// Before the first post it is [`WALK_PLAN_WAIT_TICKS`] from the request.
    /// A guardian hold, a pause, a not-ready frame and a Blocked interval are
    /// not eligible ticks, and a walk that is polled rarely reads the same
    /// count as one polled every tick. It never reads a clock (`AGENTS.md`
    /// content-timed waits).
    deadline: u64,
    /// The progress post that `deadline` was last set from, or [`NO_POST`].
    progress_seq: u32,
    wait: WalkSlot,
}

/// What the walk needs besides the correlation core's target, radius and
/// request ID: the loc identity, arrival mode, candidate goals and required
/// evidence it reads, and the rest of the request, to send it again if the
/// host drops it unsent in a guardian hold ([`NativeMachine::after_hold`]).
/// Boxed: one allocation per live walk, which a resend reuses.
struct WalkReplay {
    required_after: api::quest_progress::EvidenceStamp,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    candidate_goals: Option<super::WalkGoals>,
    options: super::WalkOptions,
    coin_reserve: i32,
    evidence: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    cross: Box<[Arc<str>]>,
    avoid: Box<[Arc<str>]>,
    protect: bool,
    food_guard: bool,
    cure_guard: bool,
    allow: super::WalkAllow,
    dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}

impl WalkReplay {
    /// Keep everything of `request` but its target and radius.
    fn of(request: &WalkRequest, coin_reserve: i32) -> Box<Self> {
        Box::new(Self {
            required_after: request.required_after,
            loc_id: request.loc_id,
            arrival: request.arrival,
            candidate_goals: request.candidate_goals.clone(),
            options: request.options,
            coin_reserve,
            evidence: request.evidence.clone(),
            cross: request.cross.clone(),
            avoid: request.avoid.clone(),
            protect: request.protect,
            food_guard: request.food_guard,
            cure_guard: request.cure_guard,
            allow: request.allow,
            dialogue_prefer: request.dialogue_prefer.clone(),
        })
    }

    /// The request again, to the correlation core's target and radius.
    fn request(
        &self,
        key: WalkKey,
        required_after: api::quest_progress::EvidenceStamp,
    ) -> WalkRequest {
        WalkRequest {
            target: key.tile,
            radius: u16::try_from(key.radius).expect("walk radius originated as u16"),
            loc_id: self.loc_id,
            arrival: self.arrival,
            required_after,
            candidate_goals: self.candidate_goals.clone(),
            options: self.options,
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
}

fn walk_key(request: &WalkRequest) -> WalkKey {
    WalkKey {
        tile: request.target,
        radius: i32::from(request.radius),
        allow_teleports: request.options.allow_teleports.explicit(),
    }
}

struct Frame<'a> {
    snapshot: SnapshotView<'a>,
    outcome: HostOutcome,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    candidate_goals: bool,
    goal: Option<api::WorldTile>,
}

fn quest_list_status_observed(
    gates: &[QuestGate],
    quests: Option<&api::quest_facts::QuestCatalog>,
    snapshot: SnapshotView<'_>,
) -> bool {
    let mut has_complete_gate = false;
    for gate in gates {
        if let QuestGate::Complete(quest) = gate {
            has_complete_gate = true;
            if !quests
                .and_then(|quests| {
                    api::quest_progress::quest_list_status(quests, &quest.0, snapshot)
                })
                .is_some_and(|status| status.value != api::snapshot::QuestListStatus::Unknown)
            {
                return false;
            }
        }
    }
    if has_complete_gate {
        return true;
    }
    snapshot
        .quest_statuses()
        .is_some_and(|rows| any_known_quest_status(rows.value))
}

fn any_known_quest_status(rows: &[api::snapshot::QuestStatusView]) -> bool {
    rows.iter()
        .any(|row| row.status() != api::snapshot::QuestListStatus::Unknown)
}

fn reach_walkable(snapshot: SnapshotView<'_>, tile: api::WorldTile) -> bool {
    snapshot
        .reach()
        .is_some_and(|reach| reach.value.walkable(tile))
}

impl Observation for Frame<'_> {
    fn outcome(&self) -> HostOutcome {
        self.outcome
    }

    fn cancelled(&self) -> bool {
        false // The action owner fence rejects revoked polls before entry.
    }

    fn arrived(&self, key: WalkKey) -> bool {
        let key = if self.candidate_goals {
            let Some(tile) = self.goal else {
                return false;
            };
            WalkKey {
                tile,
                radius: 0,
                ..key
            }
        } else {
            key
        };
        let Some(player) = self.snapshot.local_player() else {
            return false;
        };
        // Arrival is a server-coordinate fact, not render interpolation.
        let here = player.value.player.network;
        match (self.arrival, self.loc_id) {
            (ArrivalKind::Area, None) => {
                api::query::arrived_in_area(here, key.tile, key.radius, |tile| {
                    reach_walkable(self.snapshot, tile)
                })
            }
            (ArrivalKind::Area, Some(_)) => false,
            (ArrivalKind::Reach, loc_id) => {
                crate::reach_rules::arrived(self.snapshot, here, key.tile, key.radius, loc_id)
            }
        }
    }
    fn moving(&self) -> Option<bool> {
        self.snapshot
            .local_player()
            .map(|player| player.value.player.actor.moving)
    }
}
fn deadline_failure_receipt(
    request_id: u64,
    evidence: api::quest_progress::EvidenceStamp,
) -> WalkReceipt {
    WalkReceipt {
        goal: None,
        request_id,
        evidence,
        end: WalkEnd::Failed,
        blocked: None,
        detail: Some(std::sync::Arc::from(DEADLINE_DETAIL)),
        refusal: None,
        assessment: None,
        prereq_allow: None,
    }
}

impl Walk {
    /// A new host request replaces the old one: its route is not planned yet,
    /// so the walk waits [`WALK_PLAN_WAIT_TICKS`] for the follower's first
    /// progress, which then replaces this deadline.
    fn await_plan(&mut self, cx: &ActionContext<'_>) {
        self.deadline = cx
            .eligible_ticks()
            .saturating_add(u64::from(WALK_PLAN_WAIT_TICKS));
    }

    /// The current host walk request. Dropping the machine does not revoke
    /// the host follow, so an owner that abandons it passes this ID to
    /// [`ActionContext::cancel_request`] before it cancels the machine.
    pub(crate) fn request_id(&self) -> u64 {
        self.wait
            .request()
            .expect("walk correlation remains active")
            .0
    }

    /// Read the effective grants from this walk's fresh terminal receipt.
    pub(crate) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
        cx.walk_receipt(self.request_id())
            .filter(|receipt| receipt.evidence.meets(self.replay.required_after))
            .and_then(|receipt| receipt.prereq_allow)
    }

    fn replan_after_quest_list_wait(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let required_after = cx.evidence();
        let (_, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        let request_id = cx.walk_reserving_coins(
            self.replay.request(key, required_after),
            self.replay.coin_reserve,
        )?;
        self.replay.required_after = required_after;
        self.quest_list_wait_since = None;
        self.quest_list_retry_used = true;
        self.await_plan(cx);
        self.wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(())
    }

    pub(crate) fn begin_reserving_coins(
        request: WalkRequest,
        coin_reserve: i32,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let key = walk_key(&request);
        let replay = WalkReplay::of(&request, coin_reserve);
        let request_id = cx.walk_reserving_coins(request, coin_reserve)?;
        let mut wait = WalkSlot::new();
        wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(Self {
            replay,
            quest_list_wait_since: None,
            quest_list_retry_used: false,
            deadline: cx
                .eligible_ticks()
                .saturating_add(u64::from(WALK_PLAN_WAIT_TICKS)),
            progress_seq: NO_POST,
            wait,
        })
    }
}

impl NativeMachine for Walk {
    type Args = WalkRequest;
    type Output = WalkReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Self::begin_reserving_coins(request, 0, cx)
    }

    const RESUMES_AFTER_HOLD: bool = true;

    /// The host follows an armed walk through a guardian hold: it freezes the
    /// route and carries on from where the player stands afterwards. Only a
    /// walk the host dropped unsent in the hold has no follow and no receipt
    /// to come, so this sends that one again, once, unless the player already
    /// stands at its goal.
    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        let (request_id, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        if cx.walk_receipt(request_id).is_some() {
            return Ok(HoldResume::Kept("the walk already has its receipt"));
        }
        if !cx.walk_unsent(request_id) {
            return Ok(HoldResume::Kept(
                "the host armed the walk and still follows it",
            ));
        }
        let frame = Frame {
            snapshot: cx.snapshot(),
            outcome: HostOutcome::empty(),
            loc_id: self.replay.loc_id,
            arrival: self.replay.arrival,
            candidate_goals: self.replay.candidate_goals.is_some(),
            goal: None,
        };
        if !frame.candidate_goals && frame.arrived(key) {
            return Ok(HoldResume::Kept("the player already stands at the goal"));
        }
        let request_id = cx.walk_reserving_coins(
            self.replay.request(key, self.replay.required_after),
            self.replay.coin_reserve,
        )?;
        self.await_plan(cx);
        self.wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(HoldResume::Reissued("walk request"))
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let (request_id, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        if let Some(receipt) = cx
            .walk_receipt(request_id)
            .filter(|receipt| receipt.end == WalkEnd::UserInput)
        {
            return Poll::Ready(Ok(receipt.clone()));
        }
        self.track_progress(cx, request_id);
        let expired = cx.eligible_ticks() >= self.deadline;
        if !cx.evidence().meets(self.replay.required_after) {
            return pending_or_expire(cx, request_id, expired);
        }
        if self.quest_evidence_needed(cx, request_id) {
            return self.poll_quest_evidence(cx, request_id, expired);
        }
        self.poll_follow(cx, request_id, key, expired)
    }

    fn cancel(&mut self) {
        self.wait.reset();
    }
}

/// Each start of an enforced clock in the follower is a progress post with the eligible count
/// of the post itself, so a late read of the post does not stretch the deadline.
fn pending_or_expire(
    cx: &mut ActionContext<'_>,
    request_id: u64,
    expired: bool,
) -> Poll<Result<WalkReceipt, ActionError>> {
    if !expired {
        return Poll::Pending;
    }
    cx.cancel_request(request_id);
    Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())))
}

fn with_detail(mut receipt: WalkReceipt, detail: &'static str) -> WalkReceipt {
    receipt.detail = Some(Arc::from(detail));
    receipt
}

/// What one quest-list observation tick reached.
enum QuestWait {
    Observed,
    Pending,
    Exhausted,
}

impl Walk {
    fn track_progress(&mut self, cx: &ActionContext<'_>, request_id: u64) {
        // Each start of an enforced clock in the follower is a progress post
        // with the eligible count of the post itself, so a late read of the
        // post does not stretch the deadline.
        if let Some((seq, baseline, clock)) = cx.walk_progress(request_id) {
            if self.progress_seq != seq {
                self.progress_seq = seq;
                self.deadline = baseline.saturating_add(u64::from(clock)).saturating_add(1);
            }
        }
    }

    fn quest_evidence_needed(&self, cx: &ActionContext<'_>, request_id: u64) -> bool {
        cx.walk_receipt(request_id).is_some_and(|receipt| {
            receipt.evidence.meets(self.replay.required_after)
                && matches!(&receipt.end, WalkEnd::NeedsEvidence(_))
        })
    }

    fn poll_quest_evidence(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
        expired: bool,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        if expired {
            return pending_or_expire(cx, request_id, true);
        }
        let receipt = cx
            .walk_receipt(request_id)
            .expect("quest-evidence receipt remains correlated")
            .clone();
        self.quest_evidence_outcome(cx, request_id, receipt)
    }

    fn quest_evidence_outcome(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
        receipt: WalkReceipt,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        if self.quest_list_retry_used {
            return Poll::Ready(Ok(with_detail(
                receipt,
                "fresh route still needs quest evidence after one quest-list-triggered retry",
            )));
        }
        match self.observe_quest_status(cx, request_id, &receipt) {
            Ok(QuestWait::Observed) => match self.replan_after_quest_list_wait(cx) {
                Ok(()) => Poll::Pending,
                Err(error) => Poll::Ready(Err(error)),
            },
            Ok(QuestWait::Pending) => Poll::Pending,
            Ok(QuestWait::Exhausted) => Poll::Ready(Ok(with_detail(
                receipt,
                "no usable quest-list status was observed after one game tick",
            ))),
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn observe_quest_status(
        &mut self,
        cx: &ActionContext<'_>,
        request_id: u64,
        receipt: &WalkReceipt,
    ) -> Result<QuestWait, ActionError> {
        let WalkEnd::NeedsEvidence(gates) = &receipt.end else {
            unreachable!("quest-evidence receipt was checked above");
        };
        let first_observation = self.quest_list_wait_since.is_none();
        let tick = cx.evidence().tick;
        let started = *self.quest_list_wait_since.get_or_insert(tick);
        let snapshot = cx.snapshot();
        let quest_rows = snapshot.quest_statuses().map(|statuses| statuses.value);
        // The catalog is prepared off-pump. This access only borrows its
        // cached rows and uses the provider's canonical ID-to-display match.
        let data = api::game_data::for_revision(cx.revision())
            .map_err(|error| ActionError::Unavailable(Arc::from(error.to_string())))?;
        let quests = data.try_quests();
        let gate_status_observed =
            quest_list_status_observed(gates, quests.as_deref(), snapshot);
        if first_observation || tick != started {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "walk-quest-list-observation request={} tick={} gates={gates:?} gate_status_observed={} rows={quest_rows:?}",
                request_id,
                tick,
                gate_status_observed,
            );
        }
        if gate_status_observed {
            return Ok(QuestWait::Observed);
        }
        if tick.saturating_sub(started) < QUEST_LIST_STATUS_WAIT_TICKS {
            return Ok(QuestWait::Pending);
        }
        Ok(QuestWait::Exhausted)
    }

    /// The follower's own outcome: the host receipt, the owner's observed frame, and the arrival.
    fn poll_follow(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
        key: WalkKey,
        expired: bool,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        let receipt = cx
            .walk_receipt(request_id)
            .filter(|receipt| receipt.evidence.meets(self.replay.required_after));
        let outcome = receipt.map_or_else(HostOutcome::empty, |receipt| HostOutcome {
            seq: receipt.evidence.sequence,
            generation: receipt.evidence.run.run,
            request_id: receipt.request_id,
            failed: !matches!(
                receipt.end,
                WalkEnd::Arrived | WalkEnd::RouteEnded | WalkEnd::Blocked
            ),
            blocked: receipt.end == WalkEnd::Blocked,
            no_path: receipt.end == WalkEnd::NoPath,
            key,
        });
        let frame = Frame {
            snapshot: cx.snapshot(),
            outcome,
            loc_id: self.replay.loc_id,
            arrival: self.replay.arrival,
            candidate_goals: self.replay.candidate_goals.is_some(),
            goal: receipt.and_then(|receipt| receipt.goal),
        };
        if !self.wait.poll(request_id, &frame) {
            return pending_or_expire(cx, request_id, expired);
        }
        if let Some(receipt) = receipt {
            if !matches!(receipt.end, WalkEnd::Arrived | WalkEnd::RouteEnded) {
                return Poll::Ready(Ok(receipt.clone()));
            }
        }
        // An arrival on a new level or in a rebuilt build area is reported on
        // the next tick: this tick's locs can still be the old ones, and the
        // owner's next click would choose from them.
        if cx.entered_scene() {
            return pending_or_expire(cx, request_id, expired);
        }
        if frame.arrived(key) {
            let detail = receipt.and_then(|receipt| receipt.detail.clone());
            return Poll::Ready(Ok(WalkReceipt {
                goal: frame.goal,
                request_id,
                evidence: cx.evidence(),
                end: WalkEnd::Arrived,
                blocked: None,
                detail,
                refusal: None,
                assessment: None,
                prereq_allow: receipt.and_then(|receipt| receipt.prereq_allow),
            }));
        }
        match receipt {
            Some(receipt) => Poll::Ready(Ok(receipt.clone())),
            None => pending_or_expire(cx, request_id, expired),
        }
    }
}
