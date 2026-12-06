use super::*;

/// The observed position and clock of one operate poll.
#[derive(Clone, Copy)]
struct OperateFacts {
    here: WorldTile,
    elapsed: u32,
}

impl FollowRun {
    pub(crate) fn poll_operate<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let Leg::Operate { action } = &hop.leg else {
            unreachable!("operate polling holds an operate leg");
        };
        let action = action.clone();
        let elapsed = hop.ticks_waited.observe(snapshot.tick());
        let facts = OperateFacts { here, elapsed };
        if let Some(poll) = self.operate_blockers(snapshot, hop, &action, facts, options) {
            return poll;
        }
        if elapsed > self.budget {
            return self.operate_wait_or_expire(hop, &action, here, elapsed, options);
        }
        if !hop.door_retry.may_reopen(snapshot.tick()) {
            return Poll::Watching;
        }
        self.send_operate(d, snapshot, hop, &action, options)
    }

    /// The operate leg's observed blockers, in order: the target spec
    /// observation, the stand check, then the lever probe.
    fn operate_blockers(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        action: &OperateAction,
        facts: OperateFacts,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        if let Some(poll) = self.observe_operate_spec(snapshot, hop, action, facts, options) {
            return Some(poll);
        }
        if facts.here != action.stand {
            hop.last_operate_reason = Some(OperateNotAllowedReason::WrongStand {
                expected: action.stand,
                observed: facts.here,
            });
            return Some(self.operate_wait_or_expire(
                hop,
                action,
                facts.here,
                facts.elapsed,
                options,
            ));
        }
        if let Some(poll) = self.observe_operate_probe(snapshot, hop, action, facts, options) {
            return Some(poll);
        }
        None
    }

    fn observe_operate_spec(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        action: &OperateAction,
        facts: OperateFacts,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        match action.spec.observe(snapshot) {
            Observed::Value(value) if value == action.to => {
                fire_leg(options, &hop.leg, LegPhase::Done);
                self.leg_index += 1;
                Some(Poll::LegDone)
            }
            Observed::Value(value) if value != action.from => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Some(Poll::Terminal(TravelOutcome::Blocked {
                    at: facts.here,
                    leg: self.leg_index,
                    why: BlockedWhy::OperateStateUnexpected {
                        loc_id: action.loc_id,
                        at: action.at,
                        value,
                    },
                }))
            }
            Observed::Value(_) => None,
            Observed::Unknown(why) => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::StateUnknown(why));
                Some(self.operate_wait_or_expire(hop, action, facts.here, facts.elapsed, options))
            }
        }
    }

    fn observe_operate_probe(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        action: &OperateAction,
        facts: OperateFacts,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        match (Probe {
            tile: action.at,
            layer: action.layer,
            content: SlotContent::Loc(action.loc_id),
        })
        .observe(snapshot)
        {
            ProbeSeen::Holds => None,
            ProbeSeen::Differs => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::LeverAbsent);
                Some(self.operate_wait_or_expire(hop, action, facts.here, facts.elapsed, options))
            }
            ProbeSeen::Unknown(why) => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::LeverUnknown(why));
                Some(self.operate_wait_or_expire(hop, action, facts.here, facts.elapsed, options))
            }
        }
    }

    fn operate_wait_or_expire(
        &mut self,
        hop: &TransportHop,
        action: &OperateAction,
        here: WorldTile,
        elapsed: u32,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if elapsed <= self.budget {
            return Poll::Watching;
        }
        let why = if hop.tries == 0 {
            BlockedWhy::OperateNotAllowed {
                loc_id: action.loc_id,
                at: action.at,
                why: hop
                    .last_operate_reason
                    .expect("an operation without sends expires after an observed blocker"),
            }
        } else {
            BlockedWhy::OperateNoEffect {
                loc_id: action.loc_id,
                at: action.at,
                sends: hop.tries,
            }
        };
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Poll::Terminal(TravelOutcome::Blocked {
            at: here,
            leg: self.leg_index,
            why,
        })
    }

    fn send_operate<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        action: &OperateAction,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let loc = snapshot
            .locs()
            .iter()
            .find(|loc| {
                loc.id == action.loc_id && loc.tile == action.at && loc.layer == action.layer
            })
            .expect("a satisfied operation probe has its live loc");
        let result = Interactions::new(snapshot, d).interact(
            OpTarget::Loc(loc),
            ActionSpec::Operation(i32::from(action.option)),
        );
        emit_operate_attempt(options, snapshot, loc, action, &result);
        match result {
            SendResult::Sent { .. } => {
                hop.tries = hop.tries.saturating_add(1);
                hop.door_retry.sent(snapshot.tick());
                hop.last_operate_reason = None;
            }
            SendResult::Refused { reason, .. } => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::SendRefused(reason));
            }
        }
        Poll::Watching
    }
}

fn emit_operate_attempt(
    options: &mut TravelOptions<'_>,
    snapshot: &GameSnapshot,
    loc: &LocView,
    action: &OperateAction,
    result: &SendResult<'_>,
) {
    let Some(cb) = options.on_event.as_mut() else {
        return;
    };
    cb(TravelEvent::OperateAttempt {
        tick: snapshot.tick(),
        loc_id: action.loc_id,
        actual_id: loc.id,
        target: action.at,
        option: i32::from(action.option),
        refusal: match result {
            SendResult::Sent { .. } => None,
            SendResult::Refused { reason, .. } => Some(*reason),
        },
    });
}
