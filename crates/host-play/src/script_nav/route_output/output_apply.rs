use super::*;

pub(super) fn apply_route_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut output: RouteJobOutput,
    reservation: Option<OwnerResultReservation>,
) {
    let _completion = output.completion;
    if let Some(search_result) = output.search_result {
        log_walk_arm_bot(|| {
            format!(
                "route_search search_result={search_result} generation={} request_id={}",
                output.generation, output.request_id
            )
        });
    }
    match output.kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if !authority.live() {
                return;
            }
            let lease = output.lease.as_ref();
            let route_ticks = lease
                .zip(output.outcome.current_route())
                .map_or(0, |(lease, route)| compact_route_ticks(lease, route));
            let food_route = output.food_route.take();
            let no_path = matches!(output.outcome, RouteJobOutcome::NoPath);
            let detail = output
                .assessment
                .as_ref()
                .map(|assessment| Arc::clone(&assessment.reason))
                .or_else(|| {
                    no_path.then(|| Arc::from("No route within the request's hard constraints"))
                });
            let detail = match (output.search_result, detail) {
                (Some(search_result), Some(detail)) => Some(Arc::from(format!(
                    "search_result={search_result}; {detail}"
                ))),
                (Some(search_result), None) => {
                    Some(Arc::from(format!("search_result={search_result}")))
                }
                (None, detail) => detail,
            };
            let detail = Some(Arc::from(format!(
                "{}; food exposure: {}",
                detail.as_deref().unwrap_or("route assessment"),
                if food_route.is_some() {
                    "planned route"
                } else {
                    "walking hunt-range fallback (no assessed route)"
                },
            )));
            let refusal = output.refusal.take().or_else(|| {
                no_path.then_some(script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                })
            });
            let receipt = script::native::AssessReceipt {
                request_id: authority.request_id().get(),
                evidence,
                assessment: output.assessment.take(),
                refusal,
                detail,
                route_ticks,
                food_route,
            };
            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            if let Some(bot) = all.get_mut(name) {
                let stored =
                    bot.advisory_request_id == authority.request_id().get() && authority.live();
                log_walk_arm(name, || {
                    format!(
                        "assess-result request_id={} stored={stored} route_ticks={} refusal={:?}",
                        receipt.request_id, receipt.route_ticks, receipt.refusal
                    )
                });
                if stored {
                    bot.assess_result = Some(Box::new((authority, receipt)));
                }
            }
        }
        RouteDemandKind::Walk { authority } => {
            if authority.as_ref().is_some_and(|owner| !owner.live()) {
                return;
            }
            let Some(lease) = output.lease.take() else {
                publish_accepted_route_failure(
                    navs,
                    name,
                    output.generation,
                    output.request_id,
                    RouteDemandKind::Walk { authority },
                    "route job omitted its navigation lease",
                );
                return;
            };
            let mut reservation = reservation;
            let no_path = matches!(&output.outcome, RouteJobOutcome::NoPath);
            let (route_path, pending, custody) = match output.outcome {
                RouteJobOutcome::NoPath => (None, None, None),
                RouteJobOutcome::Route(route) => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (path, custody) = make_compact_route_path(
                        route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.prereq_content.take(),
                    );
                    (Some(path), None, Some(custody))
                }
                RouteJobOutcome::Bank {
                    steps,
                    route,
                    final_route,
                } => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "bank route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (final_path, final_custody) = make_compact_route_path(
                        final_route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.final_prereq_content.take(),
                    );
                    let (path, custody) = match route {
                        Some(route) => make_compact_route_path(
                            route,
                            &lease,
                            output.identity,
                            output.revision,
                            reservation,
                            output.prereq_content.take(),
                        ),
                        None => (final_path.clone(), final_custody),
                    };
                    let pending = PendingBankFetch {
                        steps,
                        dest: final_path.destination(),
                        opts: output.opts,
                        final_route: final_path,
                        avoid: std::mem::take(&mut output.bank_avoid_copy),
                        progress: Default::default(),
                    };
                    (Some(path), Some(pending), Some(custody))
                }
            };

            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            let Some(bot) = all.get_mut(name) else {
                return;
            };
            if bot.route_generation != output.generation || bot.walk_request_id != output.request_id
            {
                return;
            }
            let chosen_goal = if output.candidate_goals {
                pending.as_ref().map_or_else(
                    || route_path.as_ref().map(RoutePath::destination),
                    |pending| Some(pending.dest),
                )
            } else {
                None
            };
            if let Some(assessment) = output.assessment.as_ref() {
                crate::admission::log(Some(name), assessment, output.compat_v1);
            }
            bot.risk_refusal = output
                .refusal
                .take()
                .map(|refusal| Box::new((output.request_id, refusal)));
            bot.assessment = output.assessment.take();
            if bot.risk_refusal.is_some() {
                if let Some(assessment) = bot.assessment.as_ref() {
                    bot.last_assessment = Some(Arc::clone(assessment));
                }
            }
            let native_failure = output.native_failure.take().or_else(|| {
                bot.risk_refusal
                    .as_ref()
                    .map(|_| script::native::WalkEnd::Refused)
            });
            let native_failure = if no_path
                && native_failure
                    .as_ref()
                    .is_none_or(|failure| *failure == script::native::WalkEnd::Failed)
            {
                Some(script::native::WalkEnd::NoPath)
            } else {
                native_failure
            };
            let native_refused = native_failure == Some(script::native::WalkEnd::Refused);
            let detail = output.detail.take().map(Arc::from);
            let blocked = std::mem::take(&mut output.blocked);
            if let Some(path) = route_path {
                let Some(custody) = custody else {
                    return;
                };
                if !bot.publish_compact_route(
                    output.generation,
                    output.request_id,
                    output.identity,
                    output.revision,
                    output.opts.allow_teleports,
                    CompactRouteHandover {
                        route: path,
                        pending,
                        custody,
                        quest_evidence: output.quest_evidence.clone(),
                    },
                ) {
                    return;
                }
                if let Some(goal) = chosen_goal {
                    // Recovery follows the chosen exact goal, not the caller's
                    // ranking tile that may be in another component.
                    if let Some(key) = bot.requested_route.as_mut() {
                        key.0 = goal;
                    }
                }
                if bot.route_basis.is_none() {
                    bot.route_basis = Some(Arc::new(crate::admission::RouteBasis {
                        options: output.opts,
                        avoid: Arc::clone(&output.basis_avoid),
                        quest_evidence: output.quest_evidence.clone(),
                    }));
                }
                bot.admission_pending = true;
                bot.walk_outcome_detail = detail;
                if bot.walk_outcome_generation == output.generation
                    && bot.walk_outcome_request_id == output.request_id
                {
                    bot.native_walk_failure = native_failure.map(|end| (output.request_id, end));
                    bot.native_walk_blocked = if native_refused {
                        (!blocked.is_empty())
                            .then(|| (output.request_id, Arc::<[ZoneKey]>::from(blocked)))
                    } else {
                        None
                    };
                }
            } else {
                bot.publish_compact_route_failure(
                    output.generation,
                    output.request_id,
                    detail,
                    std::mem::take(&mut output.missing),
                    native_failure,
                    blocked,
                );
            }
            drop(reservation.take());
        }
    }
}

pub(super) fn route_stage_retained_bytes(
    result: &RouteStageResult,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    match result {
        RouteStageResult::Complete(output) => route_output_retained_bytes(output),
        RouteStageResult::Continue(job) => job
            .owned_retained_bytes()
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RouteDemand>()))
            .and_then(|bytes| bytes.checked_add(OwnerResultReservation::storage_bytes()))
            .map(Some)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow),
    }
}

pub(super) fn retain_route_continuation(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut job: Box<RouteJob>,
    previous_identity: WorkIdentity,
    previous_revision: InputRevision,
    reservation: OwnerResultReservation,
) {
    let generation = job.generation();
    let request_id = job.request_id();
    let kind = job
        .kind
        .as_ref()
        .expect("continuation retains its demand kind")
        .clone();
    if job.identity != Some(previous_identity) || job.revision != previous_revision {
        return;
    }
    let preparation = job.prepare_continuation();
    if let Err(error) = preparation {
        drop(job);
        publish_accepted_route_failure(
            navs,
            name,
            generation,
            request_id,
            kind,
            &error.to_string(),
        );
        return;
    }
    job.gap_custody = Some(reservation);
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if bot.route_ticket.is_some() || bot.pending_route.is_some() {
        return;
    }
    let current = match &kind {
        RouteDemandKind::Walk { authority } => {
            bot.route_generation == generation
                && bot.walk_request_id == request_id
                && authority.as_ref().is_none_or(|authority| authority.live())
        }
        RouteDemandKind::Advisory { authority, .. } => {
            bot.advisory_request_id == request_id && authority.live()
        }
    };
    if current {
        bot.pending_route = Some(Box::new(RouteDemand::Prepared(job)));
    }
}

pub(super) fn harvest_route_terminal(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    let (ticket, identity, revision, generation, request_id, kind) = {
        let all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(owner) = all.get(name).and_then(|bot| bot.route_ticket.as_ref()) else {
            return;
        };
        (
            owner.ticket(),
            owner.identity,
            owner.revision,
            owner.generation,
            owner.request_id,
            owner.kind.clone(),
        )
    };
    let reservation = {
        let service = shared.lock();
        match service.borrow_terminal(&ticket) {
            Ok(None) => return,
            Err(error) => RouteReservation::Failed(error.to_string()),
            Ok(Some(Settlement::Completed(output))) => match route_stage_retained_bytes(output) {
                Err(error) => RouteReservation::Refused(error),
                Ok(None) => RouteReservation::NotNeeded,
                Ok(Some(bytes)) => match ledger.try_reserve_bytes(bytes) {
                    Ok(reservation) => RouteReservation::Reserved(Some(reservation)),
                    Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
                        RouteReservation::Full
                    }
                    Err(error) => RouteReservation::Refused(error),
                },
            },
            Ok(Some(Settlement::Failed(_))) | Ok(Some(Settlement::Cancelled(_))) => {
                RouteReservation::NotNeeded
            }
        }
    };
    if matches!(&reservation, RouteReservation::Full) {
        return;
    }
    if !route_ticket_is_current(navs, name, identity, revision) {
        return;
    }
    let consumed = shared.lock().consume(&ticket);
    let settlement = match consumed {
        Ok(settlement) => settlement,
        Err(error) => {
            let owner = take_route_ticket_owner(navs, name, identity, revision);
            drop(owner);
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
            return;
        }
    };
    let Some(mut owner) = take_route_ticket_owner(navs, name, identity, revision) else {
        return;
    };
    owner.settled();
    drop(owner);
    match (settlement, reservation) {
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::Reserved(reservation),
        ) => apply_route_output(navs, name, output, reservation),
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::NotNeeded,
        ) => apply_route_output(navs, name, output, None),
        (
            Settlement::Completed(RouteStageResult::Continue(job)),
            RouteReservation::Reserved(Some(reservation)),
        ) => {
            retain_route_continuation(navs, name, job, identity, revision, reservation);
        }
        (Settlement::Completed(output), RouteReservation::Failed(detail)) => {
            drop(output);
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (settlement, RouteReservation::Refused(error)) => {
            drop(settlement);
            publish_route_owner_refusal(navs, name, generation, request_id, kind, error);
        }
        (
            Settlement::Completed(RouteStageResult::Continue(_)),
            RouteReservation::NotNeeded | RouteReservation::Reserved(None),
        ) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route continuation has no retained-input custody",
            );
        }
        (Settlement::Failed(error), RouteReservation::NotNeeded) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Failed(error), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &format!("{error}; {detail}"),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::NotNeeded) => {}
        (Settlement::Cancelled(_), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (Settlement::Failed(error), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route work was cancelled",
            );
        }
        (_, RouteReservation::Full) => unreachable!("full owner results keep the terminal"),
    }
}
