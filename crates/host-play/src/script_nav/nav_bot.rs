use super::*;
use crate::walk_plan::RouteSearchResultKind;
use api::identity::Cancellation;
use api::identity::WorkIdentity;
use api::work::InputRevision;

#[path = "nav_bot/compat_walk.rs"]
mod compat_walk;
pub(crate) use compat_walk::CompatWalkBot;
#[path = "nav_bot/walk_outcome.rs"]
mod walk_outcome;

impl NavBot {
    pub(crate) fn compat_walk_request_id(&self) -> Option<u64> {
        self.compat_walk.as_ref().map(|walk| walk.request_id)
    }

    pub(crate) fn has_route(&self) -> bool {
        self.route.is_some() || self.compact_route.is_some()
    }

    /// Whether the slot has route or advisory work that needs a pump turn.
    pub(crate) fn route_work_pending(&self) -> bool {
        self.route_ticket.is_some() || self.pending_route.is_some()
    }

    /// Host walking work in progress: a followed route, route work waiting for
    /// a pump turn or worker, a bank fetch, or a carried walk. A registered
    /// native walk owner is not part of it; it stays live after its route
    /// arrives.
    pub(crate) fn walk_work_live(&self) -> bool {
        self.has_route()
            || self.route_work_pending()
            || self.bank_fetch.is_some()
            || self.carried_walk.is_some()
    }

    /// An admitted walk may have neither path installed while its worker
    /// runs. An advisory or an already-ended owner does not own the guard.
    pub(crate) fn walk_observation_active(&self) -> bool {
        self.has_route()
            || self.bank_fetch.is_some()
            || self.admission_pending
            || self.route_ticket.as_ref().is_some_and(|owner| {
                owner.active && matches!(owner.kind, RouteDemandKind::Walk { .. })
            })
            || self
                .pending_route
                .as_ref()
                .and_then(|demand| demand.kind())
                .is_some_and(|kind| matches!(kind, RouteDemandKind::Walk { .. }))
    }

    /// Abandon the walk's route work (its accepted ticket and queued demand)
    /// when bank work takes over the nav entry or the walk is revoked or ended.
    /// A live advisory and its result stay; only an already-revoked advisory is
    /// dropped without a receipt, since nobody awaits it.
    pub(crate) fn supersede_walk_route_work(&mut self) {
        if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| owner.kind.walk_cleanup_discards())
        {
            if let Some(mut owner) = self.route_ticket.take() {
                owner.abandon(Cancellation::Superseded);
            }
        }
        if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_none_or(|kind| kind.walk_cleanup_discards())
        {
            self.pending_route = None;
        }
        log_walk_arm_bot(|| {
            format!(
                "walk-cleanup kept_advisory_ticket={} kept_advisory_pending={} assess_result={:?} advisory_request_id={}",
                self.route_ticket.is_some(),
                self.pending_route.is_some(),
                self.assess_result
                    .as_ref()
                    .map(|result| result.1.request_id),
                self.advisory_request_id
            )
        });
    }

    /// The host ends all advisory route work of the slot (a pause, relog or end
    /// of run): live work gets one correlated refusal receipt, revoked work is
    /// dropped without one. The caller must not clear `assess_result` after.
    pub(crate) fn cancel_advisory_route_work(&mut self, detail: &str) {
        let from_ticket = if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| matches!(owner.kind, RouteDemandKind::Advisory { .. }))
        {
            self.route_ticket.take().map(|mut owner| {
                owner.abandon(Cancellation::ScopeInvalidated);
                owner.kind.clone()
            })
        } else {
            None
        };
        let from_pending = if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }))
        {
            self.pending_route.take().and_then(|demand| {
                let kind = demand.kind();
                (*demand).signal_completion();
                kind
            })
        } else {
            None
        };
        // At most one advisory is current: the one the slot last queued.
        for kind in [from_ticket, from_pending].into_iter().flatten() {
            if let RouteDemandKind::Advisory {
                authority,
                evidence,
            } = kind
            {
                if authority.live() && self.advisory_request_id == authority.request_id().get() {
                    self.assess_result = Some(Box::new((
                        authority.clone(),
                        advisory_refusal(&authority, evidence, detail),
                    )));
                }
            }
        }
    }

    /// Native request IDs belong to their run, within the bound compiled slot.
    pub(super) fn route_work_scope(&self, kind: &RouteDemandKind) -> Option<Scope> {
        let slot_scope = self
            .work_scope
            .filter(|scope| matches!(scope, Scope::Slot(_)))?;
        let scope = match kind {
            RouteDemandKind::Walk {
                authority: Some(authority),
            }
            | RouteDemandKind::Advisory { authority, .. } => Scope::Run(authority.run()),
            RouteDemandKind::Walk { authority: None } => slot_scope,
        };
        slot_scope.contains(&scope).then_some(scope)
    }
    pub(crate) fn route_destination(&self) -> Option<WorldTile> {
        if let Some(compact) = self.compact_route.as_ref() {
            return Some(RoutePath::destination(compact));
        }
        self.route.as_ref().map(|route| route.dest)
    }

    pub(crate) fn route_path_for_follow(&self) -> Option<RoutePath> {
        if let Some(compact) = self.compact_route.clone() {
            return Some(compact);
        }
        self.route
            .as_ref()
            .map(|route| RoutePath::legacy(Arc::clone(route)))
    }

    pub(crate) fn install_route_path(&mut self, route: RoutePath) {
        match route {
            RoutePath::Legacy(route) => {
                self.route = Some(route);
                self.compact_route = None;
            }
            compact @ RoutePath::Compact { .. } => {
                self.route = None;
                self.compact_route = Some(compact);
            }
        }
    }

    pub(crate) fn publish_compact_route(
        &mut self,
        generation: u64,
        request_id: u64,
        identity: WorkIdentity,
        revision: InputRevision,
        allow_teleports: bool,
        handover: CompactRouteHandover,
    ) -> bool {
        let CompactRouteHandover {
            route,
            pending,
            custody,
            quest_evidence,
        } = handover;
        let Some(plan) = route.plan() else {
            return false;
        };
        if self.route_generation != generation
            || self.walk_request_id != request_id
            || plan.identity() != identity
            || plan.revision() != revision
        {
            return false;
        }
        self.traveller.clear();
        self.install_route_path(route);
        self.route_result_custody = Some(custody);
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
        self.route_quest_evidence = quest_evidence;
        true
    }

    pub(crate) fn publish_compact_route_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        detail: Option<Arc<str>>,
        missing: Vec<MissingCarry>,
        native_failure: Option<script::native::WalkEnd>,
        blocked: Box<[ZoneKey]>,
    ) {
        if self.route_generation != generation || self.walk_request_id != request_id {
            return;
        }
        if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
            if self.armed_outcome_may_publish(request_id) {
                if matches!(
                    native_failure.as_ref(),
                    Some(script::native::WalkEnd::NoPath)
                ) {
                    self.note_no_path(generation, request_id, to, radius, allow_teleports);
                } else {
                    self.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
        }
        self.note_missing_carry(generation, request_id, missing);
        if self.walk_outcome_generation == generation && self.walk_outcome_request_id == request_id
        {
            let native_refused = matches!(
                native_failure.as_ref(),
                Some(script::native::WalkEnd::Refused)
            );
            self.native_walk_failure = native_failure.map(|end| (request_id, end));
            self.walk_outcome_detail = detail;
            self.native_walk_blocked = if native_refused {
                (!blocked.is_empty()).then(|| (request_id, Arc::<[ZoneKey]>::from(blocked)))
            } else {
                None
            };
        }
        self.requested_route = None;
    }
    pub(crate) fn route_projection(&self) -> Option<crate::walk_map::RouteProjectionPath<'_>> {
        self.compact_route
            .as_ref()
            .map(RoutePath::projection)
            .or_else(|| {
                self.route
                    .as_deref()
                    .map(crate::walk_map::RouteProjectionPath::Legacy)
            })
    }

    pub(crate) fn clear_route(&mut self) {
        self.route = None;
        self.compact_route = None;
    }

    pub(crate) fn ordinary_movement_owned(&self, tick: u16) -> bool {
        self.compat_walk_handed_over()
            || self.native_walk.as_ref().is_some_and(|owner| owner.live())
            || self.has_route()
            || self.bank_fetch.is_some()
            || self
                .walk_guard_off
                .as_ref()
                .is_some_and(|off| off.blocks_nav(tick))
            || self.combat_prayer_off.is_some()
    }

    /// Whether a script walk is armed, in flight or following.
    pub(crate) fn script_walk_armed(&self) -> bool {
        self.compat_walk.is_some()
            || self.has_route()
            || self.bank_fetch.is_some()
            || self.route_work_pending()
            || self.requested_route.is_some()
            || self.walk_request_id != 0
    }

    pub(crate) fn publish_route(
        &mut self,
        generation: u64,
        request_id: u64,
        allow_teleports: bool,
        outcome: RouteOutcome,
    ) {
        // Superseded workers and aborted/restarted runs keep a newer
        // route_generation. A late NoPath for the same dest must not publish.
        if self.route_generation != generation {
            log_walk_arm_bot(|| {
                format!(
                    "publish_route discard-stale-generation published={generation} \
                     live={} request_id={request_id} outcome={}",
                    self.route_generation,
                    walk_arm_outcome_tag(&outcome)
                )
            });
            return;
        }
        let (route, pending) = match outcome {
            RouteOutcome::Routed(route) => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route Routed request_id={request_id} walk_request_id={} \
                         route_dest={:?}",
                        self.walk_request_id, route.dest
                    )
                });
                (Arc::new(route), None)
            }
            RouteOutcome::BankSession { pending, route } => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route BankSession request_id={request_id} walk_request_id={} \
                         route_dest={:?} session_steps={} session_dest={:?}",
                        self.walk_request_id,
                        route.dest,
                        pending.steps.len(),
                        pending.dest
                    )
                });
                (Arc::new(route), Some(pending))
            }
            outcome @ (RouteOutcome::NoPath | RouteOutcome::IncompleteSearch { .. }) => {
                log_walk_arm_bot(|| {
                    let search_result = match &outcome {
                        RouteOutcome::NoPath => RouteSearchResultKind::NoPath,
                        RouteOutcome::IncompleteSearch { search_result } => *search_result,
                        RouteOutcome::Routed(_) | RouteOutcome::BankSession { .. } => {
                            unreachable!()
                        }
                    };
                    format!(
                        "publish_route search_result={search_result} request_id={request_id} \
                         walk_request_id={} may_publish={}",
                        self.walk_request_id,
                        self.armed_outcome_may_publish(request_id)
                    )
                });
                if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
                    if self.armed_outcome_may_publish(request_id) {
                        self.note_no_path(generation, request_id, to, radius, allow_teleports);
                    }
                }
                // The retained route belongs to the previous request. A later
                // request for this failed destination must be allowed to retry.
                self.requested_route = None;
                return;
            }
        };
        self.traveller.clear();
        self.route = Some(route);
        self.compact_route = None;
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
    }
}
