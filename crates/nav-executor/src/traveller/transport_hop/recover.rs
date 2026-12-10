use super::*;

/// The loc interaction and edge a resend hop sends again.
pub(crate) struct ResendOp<'s, 'e> {
    pub(crate) target: TransportTarget<'s>,
    pub(crate) action: &'e TransportEdge,
}

/// The positional and clock evidence an occupied-transport recovery needs.
#[derive(Clone, Copy)]
struct OccupiedFacts {
    here: WorldTile,
    tick: u32,
    counted: u32,
    spent: u32,
    crossing_ticks: u32,
    kind: TransportKind,
    loc_id: i32,
}

/// The agility-crossing identity of a hop's leg, or `None` for any other leg.
fn occupied_leg_facts(hop: &TransportHop) -> Option<(TransportKind, i32, u32)> {
    let Leg::Transport { edge } = &hop.leg else {
        return None;
    };
    if edge.kind != TransportKind::AgilityShortcut {
        return None;
    }
    Some((edge.kind, edge.loc_id, edge.ticks.max(1) as u32))
}

/// Observed ticks a displaced player must stand on one tile before its
/// crossing counts as ended off the landing. A failure arm's forcemove steps
/// the player one tile per tick (289 `skill_agility/scripts/agility.rs2:18-43,125-128`).
/// A success arm stands longest on its exactmove end tile:
/// `~agility_exactmove(.., 2, ..)` ends in `p_delay(2)` (`agility.rs2:94-100`),
/// three observed ticks before `p_teleport($walk_coord)` lands
/// (`skill_agility/scripts/shortcuts.rs2:198-226` fullstyle,
/// `quests/quest_death/scripts/quest_death.rs2:103-118` death_fullstyle).
/// Their packed `ticks` (2) end before that stop when the send was adjacent,
/// so this count alone keeps them alive: the three ticks plus two of slack.
const FAILED_CROSSING_STILL_TICKS: u32 = 5;

fn emit_transport_busy(
    options: &mut TravelOptions<'_>,
    facts: OccupiedFacts,
    message: Option<&OccupiedMessage>,
    resume_tick: Option<u32>,
    tries: u32,
) {
    let Some(cb) = options.on_event.as_mut() else {
        return;
    };
    cb(TravelEvent::TransportBusy {
        tick: facts.tick,
        kind: facts.kind,
        loc_id: facts.loc_id,
        at: facts.here,
        message: message.map(|message| message.text),
        resume_tick,
        tries,
    });
}

fn continue_boxed_busy_dialog<D: Driver>(
    d: &mut D,
    snapshot: &GameSnapshot,
    message: Option<&OccupiedMessage>,
) {
    if message.is_some_and(|message| message.boxed) && snapshot.chat_continue_component_id() != -1 {
        let mut ix = Interactions::new(snapshot, d);
        let _ = ix.continue_dialog(None);
    }
}

impl FollowRun {
    pub(crate) fn handle_hop_unreachable<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let here = here(snapshot);
        let npc_hop = matches!(&hop.leg, Leg::Transport { edge } if npc_backed(edge));
        if npc_hop {
            if hop.ticks_waited.get() > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(self.npc_expired(snapshot, hop));
            }
            return self.retry_npc_reach(d, snapshot, hop, options);
        }
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Poll::Terminal(TravelOutcome::Refused {
            at: here,
            reason: SendReason::Unreachable,
        })
    }

    pub(crate) fn handle_hop_arrived(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let here = here(snapshot);
        let entry_wizard = {
            let edge = transport_edge_of(hop);
            is_essence_entry_edge(edge).then_some(edge.loc_id)
        };
        if let Some(mut watch) = hop.pass_watch.take() {
            let count = watch.ticks.observe(snapshot.tick());
            PrereqHopWaitLog {
                wait: "pass",
                crossing: watch.crossing,
                since: watch.since,
                at: snapshot.tick(),
                count,
                bound: watch.bound,
                end: "pass",
                hop_budget: self.budget,
            }
            .emit();
        }
        if let Some(poll) = self.agility_arrival_wait(snapshot, hop, options, here) {
            return poll;
        }
        if let Some(session) = entry_wizard.and_then(essence_session_for_wizard) {
            *essence = Some(session);
            api::host_log!(
                Category::NavEvent,
                Level::Info,
                "essence entry latched wizard {} -> {:?}",
                session.wizard_npc,
                session.return_tile
            );
        }
        self.dialogue = DialogueRun::default();
        fire_leg(options, &hop.leg, LegPhase::Done);
        self.leg_index += 1;
        Poll::LegDone
    }

    fn agility_arrival_wait(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        here: WorldTile,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        let delay = edge.ticks.max(0) as u32;
        if edge.kind != TransportKind::AgilityShortcut || delay == 0 {
            return None;
        }
        let tick = snapshot.tick();
        if hop.sent_tile.is_some() {
            hop.sent_tile = None;
            hop.occupied.mark = hop.ticks_waited.observe(tick).saturating_sub(1);
        }
        let landed = hop
            .ticks_waited
            .observe(tick)
            .saturating_sub(hop.occupied.mark);
        if landed < delay {
            if hop.ticks_waited.get() > self.budget {
                log_prereq_hop_timeout(snapshot, hop, self.budget);
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(Poll::Terminal(hop_stalled(here, hop)));
            }
            return Some(Poll::Watching);
        }
        None
    }

    pub(crate) fn handle_hop_still_watching(
        &self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        npc_hop: bool,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        hop.ticks_waited.observe(snapshot.tick());
        if npc_hop && hop.ticks_waited.get() > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Poll::Terminal(self.npc_expired(snapshot, hop));
        }
        if hop.ticks_waited.get() > self.budget {
            log_prereq_hop_timeout(snapshot, hop, self.budget);
            fire_leg(options, &hop.leg, LegPhase::Failed);
            Poll::Terminal(hop_stalled(here, hop))
        } else {
            Poll::Watching
        }
    }

    /// Send the hop's loc interaction again on `target`: the tail the
    /// web-cut and occupied-transport retries share. Each send counts as a
    /// try. The hop clock is the caller's: the web-cut retry restarts it,
    /// the occupied-transport retry keeps it running.
    pub(crate) fn resend_transport<'s, D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &'s GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        op: ResendOp<'s, '_>,
    ) -> Poll {
        let here = here(snapshot);
        let chat_seq_at_send = chat_seq(snapshot);
        let arrival_footprint = op.target.footprint();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            op.target,
            op.action,
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                hop.chat_seq = chat_seq_at_send;
                hop.sent_tile = Some(here);
                hop.arrival_footprint = arrival_footprint;
                hop.tries = hop.tries.saturating_add(1);
                hop.pass_watch = gate_pass_watch(snapshot, op.action, options);
                self.restart_loc_wait();
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Recover an agility crossing the server refused because another
    /// player holds the obstacle. `None`: nothing to recover on this poll.
    pub(crate) fn recover_occupied<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let facts = self.occupied_facts(snapshot, hop)?;
        match self.notice_occupied_refusal(d, snapshot, hop, options, facts) {
            None => self.resend_occupied(d, snapshot, hop, options, facts),
            Some(poll) => poll,
        }
    }

    fn occupied_facts(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
    ) -> Option<OccupiedFacts> {
        let (kind, loc_id, crossing_ticks) = occupied_leg_facts(hop)?;
        let here = here(snapshot);
        let tick = snapshot.tick();
        let counted = hop.ticks_waited.get();
        let spent = hop.ticks_waited.observe(tick);
        Some(OccupiedFacts {
            here,
            tick,
            counted,
            spent,
            crossing_ticks,
            kind,
            loc_id,
        })
    }

    fn notice_occupied_refusal<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        facts: OccupiedFacts,
    ) -> Option<Option<Poll>> {
        if hop.occupied.resume_tick.is_some() {
            return None;
        }
        if hop.sent_tile != Some(facts.here) {
            return Some(None);
        }
        let refusal = observed_occupied_refusal(snapshot, hop.chat_seq);
        let message = refusal.and_then(|index| OCCUPIED_MESSAGES.get(index));
        let attempt = facts.counted.saturating_sub(hop.occupied.mark);
        if message.is_none() && attempt <= facts.crossing_ticks {
            return Some(None);
        }
        let hold = message.map_or(0, |message| message.hold);
        hop.tries = hop.tries.max(1);
        hop.occupied.last = Some(refusal.map_or(LastRefusal::NotStarted, |index| {
            LastRefusal::Busy(index as u8)
        }));
        let retry = facts.spent.saturating_add(hold) <= self.budget;
        let resume_tick = facts.tick.saturating_add(hold);
        emit_transport_busy(
            options,
            facts,
            message,
            retry.then_some(resume_tick),
            hop.tries,
        );
        if !retry {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Some(Poll::Terminal(hop_stalled(facts.here, hop))));
        }
        hop.occupied.resume_tick = Some(resume_tick);
        continue_boxed_busy_dialog(d, snapshot, message);
        None
    }

    fn resend_occupied<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        facts: OccupiedFacts,
    ) -> Option<Poll> {
        if !hop.occupied.resume_tick.is_some_and(|rt| facts.tick >= rt) {
            return None;
        }
        if facts.spent > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Poll::Terminal(hop_stalled(facts.here, hop)));
        }
        let edge = transport_edge_of(hop).clone();
        let target = find_transport_target_instance(snapshot, &edge, hop.npc_index)?;
        hop.occupied.resume_tick = None;
        let poll = self.resend_transport(
            d,
            snapshot,
            hop,
            options,
            ResendOp {
                target,
                action: &edge,
            },
        );
        if matches!(poll, Poll::Watching) {
            hop.occupied.mark = facts.spent;
        }
        Some(poll)
    }

    /// End the follow as [`TravelOutcome::Relocated`] when an agility
    /// crossing's failure arm moved the player off the route: the crossing's
    /// measured ticks have passed since the latest send, and the player has
    /// stood still for [`FAILED_CROSSING_STILL_TICKS`] away from both the send
    /// tile and the landing. A takeoff edge lands on its exact tile, as its
    /// arrival arm reads it (`arrival.rs` `takeoff_arm`). 289
    /// `quests/quest_horror/scripts/basalt_rocks.rs2:37-52` rolls
    /// `stat_random(agility, 5, 255)` and forcemoves a slipped player four or
    /// five tiles back, behind the previous rock jump, so the crossing cannot
    /// be sent again from there; the owner plans a new route from the new
    /// tile. A player still on the send tile is the occupied recovery's case.
    pub(crate) fn relocated_by_failed_crossing(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let (_, _, crossing_ticks) = occupied_leg_facts(hop)?;
        let here = here(snapshot);
        let close_enough = if transport_edge_of(hop).takeoff.is_some() {
            0
        } else {
            self.close_enough
        };
        let landed = hop.to.level == here.level
            && (hop.to.x - here.x).abs().max((hop.to.z - here.z).abs()) <= close_enough;
        let from = hop.sent_tile.filter(|sent| *sent != here);
        let (false, None, Some(from)) = (landed, hop.occupied.resume_tick, from) else {
            hop.occupied.still = None;
            return None;
        };
        let spent = hop.ticks_waited.observe(snapshot.tick());
        let since = match hop.occupied.still {
            Some((tile, since)) if tile == here => since,
            _ => {
                hop.occupied.still = Some((here, spent));
                return None;
            }
        };
        if spent.saturating_sub(hop.occupied.mark) <= crossing_ticks
            || spent.saturating_sub(since) < FAILED_CROSSING_STILL_TICKS
        {
            return None;
        }
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Some(Poll::Terminal(TravelOutcome::Relocated { from, at: here }))
    }
}
