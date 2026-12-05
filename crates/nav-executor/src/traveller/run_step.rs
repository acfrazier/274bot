//! The per-tick follow step: relocation guard, thieving-stun recovery and
//! leg dispatch.

use super::*;

impl FollowRun {
    /// One poll step: settle an active hop, or start the next leg (sending
    /// its first hop). At most one driver send per call. A settle poll that
    /// is still watching ends the call (`None`); only a matched settle may
    /// advance the run — to the next leg or to a terminal outcome.
    /// `essence` is the traveller's per-slot mine latch: a completed
    /// essence entry hop records the wizard here.
    pub(super) fn step<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Option<TravelOutcome> {
        if let Some(outcome) = self.observe_relocation(snapshot, options) {
            return Some(outcome);
        }
        if self.step_stun_recovery(snapshot, options) {
            return None;
        }
        self.step_hops(d, snapshot, options, essence)
    }

    fn step_hops<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Option<TravelOutcome> {
        loop {
            let poll = if self.walk.is_some() {
                self.poll_walk(d, snapshot, options)
            } else if self.transport.is_some() {
                self.poll_transport(d, snapshot, options, essence)
            } else {
                self.work_next_leg(d, snapshot, options, essence)
            };
            match poll {
                Poll::Terminal(outcome) => return Some(outcome),
                Poll::Watching => return None,
                Poll::LegDone => continue,
            }
        }
    }

    fn work_next_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        if let Some(tracker) = options.door_crossings.as_deref_mut() {
            tracker.end_hop();
        }
        let Some(route_leg) = self.next_leg() else {
            return Poll::Terminal(TravelOutcome::Arrived { at: here(snapshot) });
        };
        if route_leg.walk_tiles().is_some() {
            return self.start_walk_leg(d, snapshot, options, route_leg);
        }
        let leg = route_leg.into_transport();
        if self.skip_conditioned_landing(&leg, snapshot, options) {
            return Poll::LegDone;
        }
        match leg {
            Leg::Operate { .. } => self.start_operate_leg(d, snapshot, options, leg, essence),
            Leg::Transport { .. } => self.finish_transport_start(d, snapshot, options, leg),
            Leg::Walk { .. } => unreachable!("walk leg reached a transport arm"),
        }
    }

    /// A conditioned transport landing already at the player needs no hop:
    /// fire the leg's phase transitions and report it done.
    fn skip_conditioned_landing(
        &mut self,
        leg: &Leg,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
    ) -> bool {
        let Leg::Transport { edge } = leg else {
            return false;
        };
        if !edge
            .extra
            .as_ref()
            .is_some_and(|extra| !extra.conditions.is_empty())
        {
            return false;
        }
        if !conditioned_landing(edge, here(snapshot), self.close_enough) {
            return false;
        }
        fire_leg(options, leg, LegPhase::Start);
        fire_leg(options, leg, LegPhase::Done);
        self.leg_index += 1;
        true
    }

    fn finish_transport_start<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
    ) -> Poll {
        match self.start_transport_leg(d, snapshot, options, leg) {
            Some(outcome) => Poll::Terminal(outcome),
            None => Poll::Watching,
        }
    }

    /// Observe and wait out one thieving stun window before advancing any hop.
    /// Returns `true` when the traveller must wait this tick.
    pub(super) fn step_stun_recovery(
        &mut self,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
    ) -> bool {
        if !snapshot.ingame() || !snapshot.attached() {
            self.stun_wait = None;
            return false;
        }
        self.arm_stun_deferral(snapshot, options);
        self.wait_out_stun(snapshot, options)
    }

    fn arm_stun_deferral(&mut self, snapshot: &GameSnapshot, options: &mut TravelOptions<'_>) {
        if self.stun_recovery_used {
            return;
        }
        let Some(observed) = snapshot.thieving_stun_tick() else {
            return;
        };
        let pending_was_affected = self.pending_send_affected(observed);
        if snapshot.tick().wrapping_sub(observed) < THIEVING_STUN_WINDOW || pending_was_affected {
            self.stun_recovery_used = true;
            self.stun_wait = Some(observed);
            clock_started();
            if let Some(cb) = options.on_event.as_mut() {
                cb(TravelEvent::StunDeferred {
                    observed_tick: observed,
                    resume_tick: observed.wrapping_add(THIEVING_STUN_WINDOW),
                });
            }
        }
    }

    fn pending_send_affected(&self, observed: u32) -> bool {
        let after_send = |sent: u32| observed.wrapping_sub(sent) < (1u32 << 31);
        self.walk
            .as_ref()
            .is_some_and(|h| h.sent && after_send(h.sent_tick))
            || self
                .transport
                .as_ref()
                .and_then(|h| h.approach.as_ref())
                .is_some_and(|a| after_send(a.sent_tick))
    }

    fn wait_out_stun(&mut self, snapshot: &GameSnapshot, options: &mut TravelOptions<'_>) -> bool {
        let Some(observed) = self.stun_wait else {
            return false;
        };
        if snapshot.tick().wrapping_sub(observed) < THIEVING_STUN_WINDOW {
            return true;
        }
        self.stun_wait = None;
        let at = here(snapshot);
        self.release_stun_hops(snapshot, at);
        if let Some(cb) = options.on_event.as_mut() {
            cb(TravelEvent::StunResumed {
                tick: snapshot.tick(),
            });
        }
        false
    }

    fn release_stun_hops(&mut self, snapshot: &GameSnapshot, at: WorldTile) {
        if let Some(hop) = self.walk.as_mut() {
            let radius = if hop.aim_index + 1 >= hop.tiles().len() {
                0
            } else {
                self.close_enough.max(2)
            };
            if hop.sent && (at.level != hop.aim.level || cheb(at, hop.aim) > radius) {
                hop.sent = false;
            }
            if !hop.sent {
                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
            }
        }
        if let Some(approach) = self.transport.as_mut().and_then(|h| h.approach.as_mut()) {
            approach.retry_pending = true;
        }
    }

    pub(super) fn start_walk_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        route_leg: FollowLeg,
    ) -> Poll {
        let tile_count = route_leg
            .walk_tiles()
            .expect("start_walk_leg requires a walk leg")
            .len();
        fire_follow_leg(options, &route_leg, LegPhase::Start);
        if tile_count <= 1 {
            fire_follow_leg(options, &route_leg, LegPhase::Done);
            self.leg_index += 1;
            return Poll::LegDone;
        }
        let here = here(snapshot);
        let hop = WalkHop {
            leg: route_leg,
            cursor: 0,
            aim: here,
            aim_index: 0,
            sent: false,
            send_refusal: None,
            closed_leaf: None,
            ticks_waited: TickCount::sent_at(snapshot.tick()),
            budget_ticks: self.budget,
            sent_tile: None,
            sent_tick: snapshot.tick(),
            start_tile: here,
            first_sent_tick: snapshot.tick(),
            tries: 0,
            stall_idle_ticks: 0,
            stall_idle_last_tick: None,
            stall_idle_at: None,
            end_refused_ticks: 0,
            end_refused_last_tick: None,
        };
        self.send_walk_hop(d, snapshot, options, hop, here)
    }

    pub(super) fn start_operate_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let Leg::Operate { action } = &leg else {
            unreachable!("operate arm holds an operate leg");
        };
        let stand = action.stand;
        fire_leg(options, &leg, LegPhase::Start);
        self.transport = Some(TransportHop::new(leg, stand, here(snapshot), snapshot));
        self.poll_transport(d, snapshot, options, essence)
    }
}
