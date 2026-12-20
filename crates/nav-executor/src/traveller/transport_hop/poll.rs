use super::*;

enum HopPoll {
    Keep(Poll),
    Drop(Poll),
}

impl FollowRun {
    /// One transport-hop settle step: match the positional `arrived(edge.to)`
    /// arm (level + proximity, so a level-changing transport completes only
    /// within `close_enough` of `to` on the destination level), recover an
    /// NPC reach failure within its attempt/leg bounds, retry a web only on
    /// its content failure message, or lapse the budget. Door-kind edges with a
    /// packed open leaf or cardinal crossing direction recover within that
    /// original budget; dialogue doors and slashable webs keep their own proof.
    pub(crate) fn poll_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let mut hop = self.transport.take().expect("transport hop present");
        match self.dispatch_transport_hop(d, snapshot, &mut hop, options, essence) {
            HopPoll::Keep(poll) => {
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                poll
            }
            HopPoll::Drop(poll) => poll,
        }
    }

    fn dispatch_transport_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> HopPoll {
        let here = here(snapshot);
        if let Some(poll) = self.poll_pre_send(d, snapshot, hop, options, essence) {
            return HopPoll::Keep(poll);
        }
        self.emit_transport_state(snapshot, hop, here, options);
        if let Some(poll) = self.poll_post_send(d, snapshot, hop, options) {
            return HopPoll::Keep(poll);
        }
        self.settle_transport(d, snapshot, hop, options, essence)
    }

    fn poll_pre_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Option<Poll> {
        let here = here(snapshot);
        if let Leg::Operate { .. } = &hop.leg {
            return Some(self.poll_operate(d, snapshot, hop, here, options));
        }
        if let Some(poll) = self.poll_transport_entry(snapshot, hop, options, essence) {
            return Some(poll);
        }
        if hop.approach.is_some() {
            return self.poll_approach_prechecks(snapshot, hop, here, options);
        }
        None
    }

    fn poll_transport_entry(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        let here = here(snapshot);
        if edge
            .extra
            .as_ref()
            .is_some_and(|extra| !extra.conditions.is_empty())
            && conditioned_landing(edge, here, self.close_enough)
        {
            return Some(self.handle_hop_arrived(snapshot, hop, options, essence));
        }
        if edge.extra.as_ref().is_some_and(|extra| extra.walk_through) {
            return Some(self.poll_walk_through(snapshot, hop, here, options, essence));
        }
        None
    }

    /// Before an approach sends the interaction, its state condition must
    /// still hold. A sent crossing is final; only the landing can settle it.
    fn poll_approach_prechecks(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("transport approach holds a transport leg");
        };
        match observe_state_condition(edge, snapshot) {
            ConditionState::Ready => {}
            ConditionState::Waiting { var, observed } => {
                if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(Poll::Terminal(TravelOutcome::Blocked {
                        at: here,
                        leg: self.leg_index,
                        why: BlockedWhy::StateConditionUnmet { var, observed },
                    }));
                }
                return Some(Poll::Watching);
            }
            ConditionState::Unmet { var, observed } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::StateConditionUnmet { var, observed },
                }));
            }
        }
        self.check_approach_gate(snapshot, hop, here, options)
    }

    fn check_approach_gate(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("transport approach holds a transport leg");
        };
        let outcome = self.check_transport_gate(
            edge,
            here,
            snapshot,
            options.quest_evidence,
            options.bypass_quest.as_ref(),
        )?;
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Some(Poll::Terminal(outcome))
    }

    fn emit_transport_state(
        &self,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) {
        if let (Some(cb), Leg::Transport { edge }) = (options.on_event.as_mut(), &hop.leg) {
            cb(TravelEvent::TransportState {
                tick: snapshot.tick(),
                at: here,
                kind: edge.kind,
                loc_id: edge.loc_id,
                from: edge.at,
                to: edge.to,
                open: edge_loc_open(snapshot, edge),
                approach: hop.approach.is_some(),
                troll: hop.troll,
                waited: if npc_backed(edge) && hop.approach.is_some() {
                    hop.npc_recovery.waited
                } else {
                    hop.ticks_waited.get()
                },
                loc_wait: self.loc_wait.get(),
                budget: self.budget,
                live_loc: find_transport_loc(snapshot, edge).map(|l| (l.id, l.tile)),
            });
        }
    }

    /// The armed approach phase's leg clock. The crossing phase after the
    /// interaction send keeps its own hop clock ([`TickCount::sent_at`] at the
    /// send, like a loc-backed hop), so unarmed polls never burn the
    /// approach budget and the crossing never burns the approach's.
    pub(in crate::traveller) fn poll_npc_hop_precheck<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        hop.approach.as_ref()?;
        let credit = hop
            .npc_recovery
            .last_tick
            .map_or(1, |last| TickCount::credit_since(last, snapshot.tick()));
        hop.npc_recovery.last_tick = Some(snapshot.tick());
        hop.npc_recovery.waited = hop.npc_recovery.waited.saturating_add(credit);
        if hop.npc_recovery.waited > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Poll::Terminal(self.npc_expired(snapshot, hop)));
        }
        Some(self.poll_npc_approach(d, snapshot, hop, options))
    }

    fn poll_post_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let npc_hop = matches!(&hop.leg, Leg::Transport { edge } if npc_backed(edge));
        if npc_hop {
            if let Some(poll) = self.poll_npc_hop_precheck(d, snapshot, hop, options) {
                return Some(poll);
            }
        }
        self.mark_troll_door(hop, options);
        if let Some(poll) = self.poll_door_recovery(d, snapshot, hop, options) {
            return Some(poll);
        }
        None
    }

    /// Recover within the original hop budget. A packed open leaf
    /// identifies swing doors; a cardinal direction also proves
    /// the crossing side for scripted self-closing doors without
    /// a leaf. Dialogue doors and webs keep their own settle/proof
    /// behavior.
    fn mark_troll_door(&mut self, hop: &mut TransportHop, options: &TravelOptions<'_>) {
        if hop.approach.is_some() {
            return;
        }
        let Leg::Transport { edge } = &hop.leg else {
            return;
        };
        hop.troll |= edge.kind == TransportKind::Door
            && (edge.open_loc_id.is_some() || edge.dir.is_some())
            && !edge.is_slashable_web()
            && !drives_hop_dialogs(edge, options)
            && !has_authored_crossing_metadata(edge, options);
    }

    fn poll_door_recovery<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        if hop.troll {
            if let Some(outcome) = self.troll_door(d, snapshot, hop, options) {
                return Some(Poll::Terminal(outcome));
            }
        } else if hop.approach.is_none() {
            if let Some(poll) = self.poll_open_leaf_hop(d, snapshot, hop, options) {
                return Some(poll);
            }
        }
        self.poll_after_door(d, snapshot, hop, options)
    }

    fn poll_after_door<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        if hop.approach.is_some() {
            return Some(self.poll_loc_approach_and_send(d, snapshot, hop, options));
        }
        if let Some(poll) = self.poll_slashable_web_retry(d, snapshot, hop, options) {
            return Some(poll);
        }
        if let Some(poll) = self.poll_chance_dialogue_retry(d, snapshot, hop, options) {
            return Some(poll);
        }
        if let Some(poll) = self.recover_occupied(d, snapshot, hop, options) {
            return Some(poll);
        }
        if let Some(poll) = self.relocated_by_failed_crossing(snapshot, hop, options) {
            return Some(poll);
        }
        None
    }

    fn settle_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> HopPoll {
        let here = here(snapshot);
        let edge = match &hop.leg {
            Leg::Transport { edge } => std::sync::Arc::clone(edge),
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport hop holds a transport leg")
            }
        };
        let edge = edge.as_ref();
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "transport here={here:?} to={:?} troll={} ticks_waited={} loc_id={} open={}",
                hop.to,
                hop.troll,
                hop.ticks_waited.get(),
                edge.loc_id,
                edge_loc_open(snapshot, edge),
            );
        }
        if let Some(outcome) = self.drive_hop_dialogue(d, snapshot, hop, edge, options) {
            return HopPoll::Keep(Poll::Terminal(outcome));
        }
        self.settle_wait(d, snapshot, hop, options, essence)
    }

    fn settle_wait<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> HopPoll {
        let here = here(snapshot);
        let npc_hop = matches!(&hop.leg, Leg::Transport { edge } if npc_backed(edge.as_ref()));
        let edge = transport_edge_of(hop);
        let hop_seq = hop.chat_seq;
        let hop_dialog_started = hop.npc_recovery.dialog_started;
        let arrived_arm = build_arrived_arm(snapshot, hop, edge, self.close_enough, options);
        let arrived_fn =
            move |now: &ReadContext<'_>, _before: &ReadContext<'_>| arrived_arm.eval(now);
        let unreachable_fn = move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            if npc_hop && hop_dialog_started {
                return false;
            }
            Query::new(now.chat())
                .since(hop_seq)
                .text_contains(&["i can't reach that"])
                .exists()
        };
        let arms: [(&str, api::settle::EvidenceRef<'_>); 2] =
            [("arrived", &arrived_fn), ("unreachable", &unreachable_fn)];
        let mut settle = Settle::new_ref(
            api::settle::SettleOptionsRef {
                arms: &arms,
                budget_ticks: u32::MAX,
                budget_ms: None,
            },
            ReadContext::new(snapshot),
        );
        match settle.poll(ReadContext::new(snapshot)) {
            Some(Outcome::Matched {
                arm: "unreachable", ..
            }) => HopPoll::Keep(self.handle_hop_unreachable(d, snapshot, hop, options)),
            Some(Outcome::Matched { .. }) => {
                HopPoll::Keep(self.handle_hop_arrived(snapshot, hop, options, essence))
            }
            Some(Outcome::Expired { .. }) => {
                log_prereq_hop_timeout(snapshot, hop, self.budget);
                fire_leg(options, &hop.leg, LegPhase::Failed);
                HopPoll::Keep(Poll::Terminal(hop_stalled(here, hop)))
            }
            Some(Outcome::Refused { .. }) => HopPoll::Keep(Poll::Watching),
            None => self.handle_settle_pending(d, snapshot, hop, here, npc_hop, options),
        }
    }

    fn handle_settle_pending<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        npc_hop: bool,
        options: &mut TravelOptions<'_>,
    ) -> HopPoll {
        if let Some(poll) = self.click_again_after_dialogue(snapshot, hop, options) {
            return HopPoll::Drop(poll);
        }
        let poll = self.handle_hop_still_watching(snapshot, hop, here, npc_hop, options);
        if matches!(poll, Poll::Watching) {
            if let Some(retry) = self.maybe_retry_silent_npc_hop(d, snapshot, hop, options) {
                return HopPoll::Keep(retry);
            }
        }
        HopPoll::Keep(poll)
    }

    fn poll_walk_through(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("walk-through polling holds a transport leg");
        };
        if conditioned_landing(edge, here, self.close_enough) {
            return self.handle_hop_arrived(snapshot, hop, options, essence);
        }
        match observe_state_condition(edge, snapshot) {
            ConditionState::Ready => {
                if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(hop_stalled(here, hop));
                }
            }
            ConditionState::Waiting { var, observed } => {
                if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Blocked {
                        at: here,
                        leg: self.leg_index,
                        why: BlockedWhy::StateConditionUnmet { var, observed },
                    });
                }
            }
            ConditionState::Unmet { var, observed } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::StateConditionUnmet { var, observed },
                });
            }
        }
        Poll::Watching
    }
}
