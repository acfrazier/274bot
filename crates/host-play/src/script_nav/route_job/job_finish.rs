use super::*;
use crate::walk_plan::RouteSearchResultKind;
use nav_planner::router::CompactRoute;
use nav_planner::router::MissingReqView;
use nav_planner::router::MissingRequirements;

/// Whether some requirement can be met by a worn alternative.
fn has_wear_any_requirement(missing: &MissingRequirements) -> bool {
    (0..missing.len()).any(|index| {
        matches!(
            missing.requirement_at(index),
            Some(MissingReqView::WearAny { .. })
        )
    })
}

/// Supply needs of a requirement set: each worn alternative, carried or not.
fn wear_any_supply_needs(
    missing: &MissingRequirements,
) -> impl Iterator<Item = crate::walk_map::RouteSupplyNeed<'_>> + '_ {
    (0..missing.len()).filter_map(move |index| match missing.requirement_at(index) {
        Some(MissingReqView::WearAny { ids }) => Some(if missing.carried_also_satisfies(index) {
            crate::walk_map::RouteSupplyNeed::CarryOrWearAny { ids }
        } else {
            crate::walk_map::RouteSupplyNeed::WearAny { ids }
        }),
        _ => None,
    })
}

impl RouteJob {
    pub(super) fn start_assessment(&mut self) -> Result<(), RouteJobError> {
        let outcome = self.outcome.take().unwrap_or(RouteJobOutcome::NoPath);
        let future = assess_route_outcome_cooperative(
            Arc::clone(&self.request.world),
            self.lease.clone(),
            self.request.admission,
            outcome,
        );
        if std::mem::size_of_val(&future) != self.submission.assessment_future_bytes {
            return Err(RouteJobError::ResultShape);
        }
        self.assessment_future = Some(Box::pin(future));
        Ok(())
    }

    /// Whether the relaxed route needs a carried row or a worn alternative.
    /// The navigator reports a worn alternative only when none is worn.
    pub(super) fn has_supply_shortfall(&self) -> bool {
        !self.missing.is_empty()
            || self
                .missing_requirements
                .as_ref()
                .is_some_and(has_wear_any_requirement)
    }

    pub(super) fn search_result_kind(&self) -> RouteSearchResultKind {
        if let Some(settled) = self.budget_settled {
            RouteSearchResultKind::BudgetExhausted {
                settled: Some(settled),
            }
        } else if !self.blocked.is_empty()
            || matches!(
                self.native_failure.as_ref(),
                Some(script::native::WalkEnd::Blocked)
            )
        {
            RouteSearchResultKind::Danger
        } else if self.has_supply_shortfall() {
            RouteSearchResultKind::Supply
        } else if self.refusal.is_some()
            || matches!(
                self.native_failure.as_ref(),
                Some(script::native::WalkEnd::Refused | script::native::WalkEnd::NeedsEvidence(_))
            )
        {
            RouteSearchResultKind::Refusal
        } else {
            RouteSearchResultKind::NoPath
        }
    }

    pub(super) fn prereq_content_for_route(
        &self,
        route: &CompactRoute,
    ) -> Option<Arc<RoutePrereqContent>> {
        let catalog = self.request.prereq_catalog.as_ref()?;
        let run = self.state.quest_evidence.as_ref()?.required_after().run;
        let route = nav_planner::producer::compact_route_view(&self.lease, route).ok()?;
        let gates = nav_planner::router::route_establishable_quest_gates(route, &self.state)?;
        route_prereq_content(catalog, run, gates)
    }

    pub(super) fn finish(&mut self) -> RouteJobOutput {
        let outcome = self.outcome.take().unwrap_or(RouteJobOutcome::NoPath);
        self.settle_budget_refusal(&outcome);
        let search_result =
            matches!(&outcome, RouteJobOutcome::NoPath).then(|| self.search_result_kind());
        let (prereq_content, final_prereq_content) = self.outcome_prereq_contents(&outcome);
        let detail = self.finish_detail(&outcome, search_result);
        let food_route = self.outcome_food_route(&outcome);
        RouteJobOutput {
            candidate_goals: self.request.candidate_goals.is_some(),
            kind: self.kind.take().expect("route demand kind is present"),
            completion: std::mem::take(&mut self.request.completion),
            identity: self
                .identity
                .expect("executed route has an admitted identity"),
            revision: self.revision,
            generation: self.request.generation,
            request_id: self.request.request_id,
            lease: Some(self.lease.clone()),
            basis_avoid: Arc::clone(&self.basis_avoid),
            opts: self.request.opts,
            compat_v1: self.request.admission.compat_v1,
            quest_evidence: self.state.quest_evidence.clone(),
            prereq_content,
            final_prereq_content,
            outcome,
            search_result,
            assessment: self.assessment.take(),
            food_route,
            refusal: self.refusal.take(),
            blocked: std::mem::take(&mut self.blocked),
            native_failure: self.native_failure.take(),
            detail,
            missing: std::mem::take(&mut self.missing),
            bank_avoid_copy: std::mem::take(&mut self.bank_avoid_copy),
        }
    }

    /// A search that stopped on its budget is reported as incomplete, not as
    /// a proven absence of route.
    fn settle_budget_refusal(&mut self, outcome: &RouteJobOutcome) {
        if let Some(settled) = self.budget_settled {
            if matches!(outcome, RouteJobOutcome::NoPath)
                && matches!(
                    self.refusal.as_ref(),
                    None | Some(script::native::WalkRefusal::NoRouteWithinBounds { .. })
                )
            {
                self.refusal = Some(script::native::WalkRefusal::SearchIncomplete {
                    nodes_settled: Some(settled),
                });
            }
        }
        // A relaxed missing-item search can run after a strict budget stop.
        // Its requirements do not prove that a supply-gated route exists.
        if self.budget_settled.is_some() {
            self.missing.clear();
        }
    }

    fn outcome_prereq_contents(
        &self,
        outcome: &RouteJobOutcome,
    ) -> (
        Option<Arc<RoutePrereqContent>>,
        Option<Arc<RoutePrereqContent>>,
    ) {
        match outcome {
            RouteJobOutcome::Route(route) => (self.prereq_content_for_route(route), None),
            RouteJobOutcome::Bank {
                route, final_route, ..
            } => {
                let final_content = self.prereq_content_for_route(final_route);
                let current_content = route
                    .as_ref()
                    .map(|route| self.prereq_content_for_route(route))
                    .unwrap_or_else(|| final_content.clone());
                (current_content, final_content)
            }
            RouteJobOutcome::NoPath => (None, None),
        }
    }

    fn outcome_food_route(
        &self,
        outcome: &RouteJobOutcome,
    ) -> Option<Arc<script::quester::FoodRoute>> {
        if !matches!(self.kind, Some(RouteDemandKind::Advisory { .. })) {
            return None;
        }
        outcome
            .current_route()
            .and_then(|route| {
                crate::admission::measure_food_route(
                    &self.request.world,
                    nav_planner::producer::compact_route_view(&self.lease, route).ok()?,
                    self.lease.zones()?,
                    self.request.admission.input.run_ticks,
                )
            })
            .map(Arc::new)
    }

    /// Assembles the output detail: the search result, the candidate tier,
    /// the no-path explanation, and the fallback no-route text.
    fn finish_detail(
        &mut self,
        outcome: &RouteJobOutcome,
        search_result: Option<RouteSearchResultKind>,
    ) -> Option<String> {
        let mut detail = self.detail.take();
        if let Some(search_result) = search_result {
            detail = Some(Self::prepend_detail(
                format!("search_result={search_result}"),
                detail,
            ));
        }
        let final_goal = match outcome {
            RouteJobOutcome::Route(route)
            | RouteJobOutcome::Bank {
                final_route: route, ..
            } => Some(route.destination()),
            RouteJobOutcome::NoPath => None,
        };
        if let (Some(goals), Some(goal)) = (&self.request.candidate_goals, final_goal) {
            let tier = if goals.preferred().contains(&goal) {
                "preferred"
            } else {
                "fallback"
            };
            detail = Some(format!("candidate_goal_tier={tier}"));
        }
        if matches!(outcome, RouteJobOutcome::NoPath) {
            detail = self.no_path_finish_detail(detail);
        }
        detail
    }

    /// Adds the no-path explanation to `detail`; with none at all, falls back
    /// to the span-only no-route text.
    fn no_path_finish_detail(&self, detail: Option<String>) -> Option<String> {
        let detail = match self.no_path_route_detail() {
            Some(route_detail) => Some(Self::append_detail(detail, route_detail)),
            None => detail,
        };
        if detail.is_none() {
            return Some(self.no_route_span_detail());
        }
        detail
    }

    /// Puts `head` before an existing detail, joined by `; `.
    fn prepend_detail(head: String, rest: Option<String>) -> String {
        match rest {
            Some(rest) => format!("{head}; {rest}"),
            None => head,
        }
    }

    /// Appends `tail` after an existing detail, joined by `; `.
    fn append_detail(head: Option<String>, tail: String) -> String {
        match head {
            Some(head) => format!("{head}; {tail}"),
            None => tail,
        }
    }

    fn no_route_span_detail(&self) -> String {
        format!(
            "no route found from ({}, {}, {}) to ({}, {}, {}) within radius {}",
            self.request.from.x,
            self.request.from.z,
            self.request.from.level,
            self.request.to.x,
            self.request.to.z,
            self.request.to.level,
            self.request.radius
        )
    }

    /// The explanation for a failed route, from the strongest known cause:
    /// zones, then the assessed refusal, then the walk context and shortfall.
    fn no_path_route_detail(&self) -> Option<String> {
        let mut route_detail = self.zone_route_detail();
        if self.refusal.is_some() {
            route_detail = self
                .assessment
                .as_ref()
                .map(|assessment| assessment.reason.to_string())
                .or(route_detail);
        }
        if self
            .kind
            .as_ref()
            .is_some_and(|kind| matches!(kind, RouteDemandKind::Walk { authority: Some(_) }))
        {
            let context = self.walk_failure_context();
            route_detail = Some(match route_detail {
                Some(detail) => format!("{detail}; {context}"),
                None => context,
            });
        }
        if self.budget_settled.is_none() && self.has_supply_shortfall() {
            if let Some(shortfall) = self.supply_shortfall_detail() {
                route_detail = Some(match route_detail {
                    Some(nav_detail) => format!("{shortfall}; {nav_detail}"),
                    None => shortfall,
                });
            }
        }
        route_detail
    }

    fn zone_route_detail(&self) -> Option<String> {
        if !self.blocked.is_empty() {
            self.request.world.graph.zones.as_ref().map(|table| {
                format!(
                    "{}; {SCRIPT_DANGER_HINT}",
                    blocked_zone_detail(table, &self.blocked)
                )
            })
        } else if !self.zone_hint.is_empty() {
            self.request.world.graph.zones.as_ref().map(|table| {
                format!(
                    "{}; {SCRIPT_DANGER_HINT}",
                    zone_hint_detail(table, &self.zone_hint)
                )
            })
        } else {
            self.request
                .world
                .graph
                .zones
                .is_none()
                .then(|| crate::walk_map::LEGACY_ZONES_DETAIL.to_owned())
        }
    }

    fn walk_failure_context(&self) -> String {
        format!(
            "native walk route failed: {:?} arrival from ({}, {}, {}) to ({}, {}, {}) within radius {}",
            self.request.arrival,
            self.request.from.x,
            self.request.from.z,
            self.request.from.level,
            self.request.to.x,
            self.request.to.z,
            self.request.to.level,
            self.request.radius
        )
    }

    fn supply_shortfall_detail(&self) -> Option<String> {
        let worn = self
            .missing_requirements
            .iter()
            .flat_map(wear_any_supply_needs);
        let carried = self
            .missing
            .iter()
            .map(|row| crate::walk_map::RouteSupplyNeed::Carry {
                id: row.id,
                count: row.count,
            });
        let shortfall = crate::walk_map::route_supply_shortfall_detail(
            &self.request.world,
            &self.state,
            carried.chain(worn),
        )?;
        Some(crate::walk_map::ActionError::InsufficientItems { detail: shortfall }.to_string())
    }
}
