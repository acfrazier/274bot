use super::*;

/// The approach facts the retry walk reads: the pending approach and the
/// player's tile.
#[derive(Clone, Copy)]
struct ApproachFacts {
    approach: ApproachHop,
    here: WorldTile,
}

/// The settle facts of one approach poll: the approach, the player's tile and
/// the readiness the arrive arm reports.
#[derive(Clone, Copy)]
struct SettleFacts {
    approach: ApproachHop,
    here: WorldTile,
    ready: bool,
}

/// The resolved target and edge for one loc-backed send.
struct SendTarget<'a, 's> {
    edge: &'a TransportEdge,
    target: TransportTarget<'s>,
    here: WorldTile,
}

/// The facts a loc-backed send success records on the hop.
struct SendFacts<'a> {
    edge: &'a TransportEdge,
    here: WorldTile,
    arrival_footprint: Option<(WorldTile, i32, i32)>,
    chat_seq_at_send: Option<i32>,
    target_name: Option<&'a str>,
}

fn approach_failure(hop: &TransportHop, here: WorldTile) -> HopFailure {
    if hop.sent_tile == Some(here) {
        HopFailure::Dropped
    } else {
        HopFailure::Expired
    }
}

impl FollowRun {
    pub(crate) fn poll_open_leaf_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        let here = here(snapshot);
        if edge.kind == TransportKind::Door
            && edge_loc_open(snapshot, edge)
            && !door_crossed(edge, here)
        {
            return self.poll_cheap_door_hop(d, snapshot, hop, here, options);
        }
        if edge.open_loc_id.is_some()
            && edge.kind != TransportKind::Door
            && !npc_backed(edge)
            && edge_loc_open(snapshot, edge)
            && hop.tries == 0
        {
            return Some(self.poll_open_leaf_interact(d, snapshot, hop, here, options));
        }
        None
    }

    /// Cheap hop: Open was sent; the live open leaf can sit a tile off `at`.
    /// Walk through as soon as it reads open — do not sit until the troll
    /// budget while the door is already open.
    fn poll_cheap_door_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(hop.to);
        report_walk(options, snapshot, here, hop.to, &result);
        match result {
            SendResult::Sent { .. } => {
                api::host_log!(
                    Category::NavTrace,
                    Level::Debug,
                    "cheap hop walk-through to {:?}",
                    hop.to
                );
                Some(Poll::Watching)
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Some(Poll::Terminal(TravelOutcome::Refused { at: here, reason }))
            }
        }
    }

    fn poll_open_leaf_interact<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("open-leaf interact holds a transport leg");
        };
        let Some(target) = find_transport_target_instance(snapshot, edge, hop.npc_index) else {
            return Poll::Watching;
        };
        let arrival_footprint = target.footprint();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(snapshot, &mut ix, target, edge, &mut options.on_event) {
            SendResult::Sent { .. } => {
                hop.tries = 1;
                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
                hop.sent_tile = Some(here);
                hop.arrival_footprint = arrival_footprint;
                hop.pass_watch = gate_pass_watch(snapshot, edge, options);
                self.restart_loc_wait();
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    pub(crate) fn poll_slashable_web_retry<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let here = here(snapshot);
        let edge = match &hop.leg {
            Leg::Transport { edge }
                if edge.is_slashable_web()
                    && !edge_loc_open(snapshot, edge)
                    && observed_web_cut_failure(snapshot, hop.chat_seq) =>
            {
                edge.clone()
            }
            _ => return None,
        };
        let Some(target) = find_transport_target_instance(snapshot, &edge, hop.npc_index) else {
            return self.web_target_missing(snapshot, hop, &edge, here, options);
        };
        let action =
            match current_web_action(snapshot, &edge, options.edges, options.quest_evidence) {
                Ok(action) => action,
                Err(reason) => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(Poll::Terminal(web_action_failure(
                        here,
                        self.leg_index,
                        &edge,
                        reason,
                    )));
                }
            };
        hop.open_sent_tick = Some(snapshot.tick());
        let poll = self.resend_transport(
            d,
            snapshot,
            hop,
            options,
            ResendOp {
                target,
                action: &action,
            },
        );
        if matches!(poll, Poll::Watching) {
            hop.ticks_waited = TickCount::sent_at(snapshot.tick());
        }
        Some(poll)
    }

    fn web_target_missing(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        if self.loc_wait.observe(snapshot.tick()) > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Poll::Terminal(TravelOutcome::Blocked {
                at: here,
                leg: self.leg_index,
                why: BlockedWhy::SlashableWebMissingOnRetry {
                    loc_id: edge.loc_id,
                },
            }));
        }
        Some(Poll::Watching)
    }

    pub(crate) fn poll_loc_approach_and_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let here = here(snapshot);
        match self.poll_approach(d, snapshot, hop, options) {
            Poll::Watching => return Poll::Watching,
            Poll::Terminal(outcome) => return Poll::Terminal(outcome),
            Poll::LegDone => {}
        }
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge.clone(),
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport hop holds a transport leg")
            }
        };
        if edge.kind == TransportKind::Door && edge_loc_open(snapshot, &edge) {
            return Poll::Watching;
        }
        let Some(target) = find_transport_target_instance(snapshot, &edge, hop.npc_index) else {
            return self.loc_target_missing(snapshot, hop, &edge, here, options);
        };
        self.send_loc_action(
            d,
            snapshot,
            hop,
            SendTarget {
                edge: &edge,
                target,
                here,
            },
            options,
        )
    }

    fn loc_target_missing(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if self.loc_wait.observe(snapshot.tick()) > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Poll::Terminal(TravelOutcome::Blocked {
                at: here,
                leg: self.leg_index,
                why: BlockedWhy::TransportTargetOutOfRange {
                    kind: edge.kind,
                    loc_id: edge.loc_id,
                    at: edge.at,
                },
            });
        }
        Poll::Watching
    }

    fn send_loc_action<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        send: SendTarget<'_, '_>,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let action = if send.edge.is_slashable_web() {
            match current_web_action(snapshot, send.edge, options.edges, options.quest_evidence) {
                Ok(action) => std::borrow::Cow::Owned(action),
                Err(reason) => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(web_action_failure(
                        send.here,
                        self.leg_index,
                        send.edge,
                        reason,
                    ));
                }
            }
        } else {
            std::borrow::Cow::Borrowed(send.edge)
        };
        let chat_seq_at_send = (npc_backed(send.edge)
            || send.edge.is_slashable_web()
            || send.edge.kind == TransportKind::AgilityShortcut
            || has_authored_crossing_metadata(send.edge, options))
        .then(|| chat_seq(snapshot));
        let arrival_footprint = send.target.footprint();
        let target_name = send.target.name();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            send.target,
            action.as_ref(),
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                self.apply_loc_send_success(
                    hop,
                    snapshot,
                    SendFacts {
                        edge: send.edge,
                        here: send.here,
                        arrival_footprint,
                        chat_seq_at_send,
                        target_name,
                    },
                    options,
                );
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused {
                    at: send.here,
                    reason,
                })
            }
        }
    }

    fn apply_loc_send_success(
        &mut self,
        hop: &mut TransportHop,
        snapshot: &GameSnapshot,
        facts: SendFacts<'_>,
        options: &mut TravelOptions<'_>,
    ) {
        self.restart_loc_wait();
        hop.ticks_waited = TickCount::sent_at(snapshot.tick());
        hop.sent_tile = Some(facts.here);
        hop.arrival_footprint = facts.arrival_footprint;
        if let Some(seq) = facts.chat_seq_at_send {
            hop.chat_seq = seq;
        }
        hop.refusal_watch = gate_refusal_watch(snapshot, facts.edge, options);
        hop.pass_watch = gate_pass_watch(snapshot, facts.edge, options);
        hop.approach = None;
        if facts.edge.kind == TransportKind::Door {
            hop.open_sent_tick = Some(snapshot.tick());
            note_door_open_sent(facts.edge, snapshot.tick(), facts.target_name, options);
            if !facts.edge.is_slashable_web() {
                hop.tries = hop.tries.saturating_add(1);
                hop.door_retry.sent(snapshot.tick());
            }
        }
        if facts.edge.open_loc_id.is_some()
            && facts.edge.kind != TransportKind::Door
            && edge_loc_open(snapshot, facts.edge)
        {
            hop.tries = 1;
        }
    }

    /// Loc-backed approach settle: adjacency or per-arm budget expiry.
    pub(crate) fn poll_approach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let approach = hop.approach.take().expect("approach hop present");
        let here = here(snapshot);
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport approach holds a transport leg")
            }
        };
        let at = approach.at;
        let ready = if let Some(takeoff) = edge.takeoff {
            here == takeoff && loc_transport_ready(snapshot, edge, here) != Some(false)
        } else {
            loc_transport_ready(snapshot, edge, here)
                .unwrap_or(here.level == at.level && cheb(here, at) <= 1)
        };
        let approach = if approach.retry_pending && !ready {
            let (facts, decision) = self.retry_approach_walk(
                d,
                snapshot,
                hop,
                ApproachFacts { approach, here },
                options,
            );
            if let Some(poll) = decision {
                return poll;
            }
            facts.approach
        } else {
            approach
        };
        self.settle_approach(
            snapshot,
            hop,
            SettleFacts {
                approach,
                here,
                ready,
            },
            options,
        )
    }

    fn retry_approach_walk<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        facts: ApproachFacts,
        options: &mut TravelOptions<'_>,
    ) -> (ApproachFacts, Option<Poll>) {
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(facts.approach.tile);
        report_walk(options, snapshot, facts.here, facts.approach.tile, &result);
        match result {
            SendResult::Sent { .. } => {
                let mut approach = facts.approach;
                approach.retry_pending = false;
                approach.ticks_waited = TickCount::sent_at(snapshot.tick());
                approach.sent_tick = snapshot.tick();
                hop.sent_tile = Some(facts.here);
                hop.approach = Some(approach);
                (
                    ApproachFacts {
                        approach,
                        here: facts.here,
                    },
                    Some(Poll::Watching),
                )
            }
            SendResult::Refused {
                reason:
                    SendReason::OffScene | SendReason::Unreachable | SendReason::SceneUnavailable,
                ..
            } => (facts, None),
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                (
                    facts,
                    Some(Poll::Terminal(TravelOutcome::Refused {
                        at: facts.here,
                        reason,
                    })),
                )
            }
        }
    }

    fn settle_approach(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        mut facts: SettleFacts,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let ready = facts.ready;
        let arms: [(&str, Evidence<'static>); 1] = [(
            "arrived",
            Box::new(move |_now: &ReadContext<'_>, _before: &ReadContext<'_>| ready),
        )];
        let mut settle = Settle::new(
            SettleOptions {
                arms: &arms,
                budget_ticks: u32::MAX,
                budget_ms: None,
            },
            ReadContext::new(snapshot),
        );
        match settle.poll(ReadContext::new(snapshot)) {
            Some(Outcome::Matched { .. }) => Poll::LegDone,
            Some(Outcome::Expired { .. }) => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Stalled {
                    at: facts.here,
                    aiming: facts.approach.tile,
                    why: approach_failure(hop, facts.here),
                    tries: hop.tries.max(1),
                    last_refusal: None,
                })
            }
            Some(Outcome::Refused { .. }) => {
                hop.approach = Some(facts.approach);
                Poll::Watching
            }
            None => {
                if facts.approach.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    Poll::Terminal(TravelOutcome::Stalled {
                        at: facts.here,
                        aiming: facts.approach.tile,
                        why: approach_failure(hop, facts.here),
                        tries: hop.tries.max(1),
                        last_refusal: None,
                    })
                } else {
                    hop.approach = Some(facts.approach);
                    Poll::Watching
                }
            }
        }
    }
}
