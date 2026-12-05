use super::*;

/// The transport edge a troll hop is working on, extracted from its leg.
pub(crate) fn transport_edge_of(hop: &TransportHop) -> &TransportEdge {
    match &hop.leg {
        Leg::Transport { edge } => edge,
        Leg::Walk { .. } | Leg::Operate { .. } => {
            unreachable!("troll hop holds a transport leg")
        }
    }
}

/// The positional evidence a troll-door leaf phase needs: `here`, the derived
/// `tile`, whether the family reads open, and the located leaf (if any).
#[derive(Clone, Copy)]
struct TrollDoorState<'s> {
    here: WorldTile,
    tile: WorldTile,
    open: bool,
    loc: Option<&'s LocView>,
}

/// Record the open-leaf observation for the door-crossing progress tracker.
fn troll_record_open(
    options: &mut TravelOptions<'_>,
    snapshot: &GameSnapshot,
    leaf: Option<&LocView>,
    open: bool,
) {
    if open {
        if let Some(progress) = options
            .door_crossings
            .as_deref_mut()
            .and_then(DoorCrossings::progress)
        {
            progress.observe_open(snapshot.tick(), leaf.and_then(|loc| loc.name.as_deref()));
        }
    }
}

impl FollowRun {
    pub(crate) fn observe_door_crossing(
        &self,
        snapshot: &GameSnapshot,
        tracker: &mut DoorCrossings,
    ) {
        if let Some(hop) = self.transport.as_ref() {
            let Leg::Transport { edge } = &hop.leg else {
                return;
            };
            let at = here(snapshot);
            if !hop.troll
                || edge.kind != TransportKind::Door
                || edge.dir.is_none()
                || at.level != edge.to.level
                || !door_crossed(edge, at)
            {
                return;
            }
            tracker.complete(edge.at, snapshot.tick());
        }
    }

    pub(crate) fn troll_door<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(hop);
        let here = here(snapshot);
        let crossed = edge.dir.is_some() && here.level == edge.to.level && door_crossed(edge, here);
        if crossed {
            if let Some(tracker) = options.door_crossings.as_deref_mut() {
                tracker.complete(edge.at, snapshot.tick());
            }
        }
        if hop.ticks_waited.get() >= self.budget {
            return None;
        }
        let tile = door_tile(edge);
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "troll here={here:?} at={tile:?} cheb={} ticks_waited={} loc_wait={}",
                cheb(here, edge.at),
                hop.ticks_waited.get(),
                self.loc_wait.get()
            );
        }
        if crossed {
            return self.troll_crossed_exit(d, snapshot, hop, here, options);
        }
        let leaf = find_door_loc(snapshot, edge);
        let open = leaf.map_or_else(
            || edge_loc_open(snapshot, edge),
            |loc| loc.id != edge.loc_id,
        );
        hop.door_retry.observe(open);
        troll_record_open(options, snapshot, leaf, open);
        let state = TrollDoorState {
            here,
            tile,
            open,
            loc: leaf,
        };
        self.troll_leaf_and_send(d, snapshot, hop, options, state)
    }

    fn troll_crossed_exit<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        self.restart_loc_wait();
        if cheb(here, hop.to) <= self.close_enough {
            return None;
        }
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(hop.to);
        report_walk(options, snapshot, here, hop.to, &result);
        match result {
            SendResult::Sent { .. } => None,
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    fn troll_leaf_and_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<TravelOutcome> {
        if let Some(result) = self.troll_pending_step(d, snapshot, hop, options, state) {
            return result;
        }
        if cheb(state.here, transport_edge_of(hop).at) > 1 && !state.open {
            return self.troll_approach_walk(d, snapshot, hop, options, state);
        }
        if state.loc.is_none() {
            return self.troll_leaf_missing(snapshot, hop, options, state);
        }
        self.restart_loc_wait();
        let loc = state
            .loc
            .expect("troll door leaf present after the missing-leaf check");
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "troll door loc={} at={:?} open={} closed_id={}",
                loc.id,
                loc.tile,
                state.open,
                transport_edge_of(hop).loc_id
            );
        }
        if !state.open {
            return self.troll_open_send(d, snapshot, hop, options, state);
        }
        self.troll_walk_through(d, snapshot, hop, options, state)
    }

    fn troll_pending_step<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<Option<TravelOutcome>> {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("troll hop holds a transport leg");
        };
        let sent_tick = hop.open_sent_tick.take()?;
        if snapshot.tick() == sent_tick {
            hop.open_sent_tick = Some(sent_tick);
            return Some(None);
        }
        let step_pending = door_step_pending(edge, state.here);
        if step_pending
            && (state.open || SceneQuery::new(snapshot.scene(), None).can_step(state.here, edge.to))
        {
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.pending_door_step(edge.to);
            report_walk(options, snapshot, state.here, edge.to, &result);
            return Some(match result {
                SendResult::Sent { .. } => {
                    if let Some(progress) = options
                        .door_crossings
                        .as_deref_mut()
                        .and_then(DoorCrossings::progress)
                    {
                        progress.step_sent(snapshot.tick());
                    }
                    None
                }
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    Some(TravelOutcome::Refused {
                        at: state.here,
                        reason,
                    })
                }
            });
        }
        if step_pending {
            hop.open_sent_tick = Some(sent_tick);
        }
        None
    }

    fn troll_approach_walk<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(hop);
        let here = state.here;
        let Some(approach) = approach_tile(snapshot, edge.at, here) else {
            if self.loc_wait.observe(snapshot.tick()) > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::TrollDoorApproachUnavailable {
                        loc_id: edge.loc_id,
                        tile: state.tile,
                    },
                });
            }
            return None;
        };
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(approach);
        report_walk(options, snapshot, here, approach, &result);
        match result {
            SendResult::Sent { .. } => {}
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Refused { at: here, reason });
            }
        }
        None
    }

    fn troll_leaf_missing(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(hop);
        if self.loc_wait.observe(snapshot.tick()) <= self.budget {
            return None;
        }
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Some(TravelOutcome::Blocked {
            at: state.here,
            leg: self.leg_index,
            why: BlockedWhy::TrollDoorMissing {
                loc_id: edge.loc_id,
                tile: state.tile,
            },
        })
    }

    fn troll_open_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<TravelOutcome> {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("troll hop holds a transport leg");
        };
        let loc = state.loc.expect("an open troll door has a leaf");
        if !hop.door_retry.may_reopen(snapshot.tick()) {
            return None;
        }
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            TransportTarget::Loc(loc),
            edge,
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                hop.open_sent_tick = Some(snapshot.tick());
                note_door_open_sent(edge, snapshot.tick(), loc.name.as_deref(), options);
                hop.tries = hop.tries.saturating_add(1);
                hop.door_retry.sent(snapshot.tick());
                api::host_log!(Category::NavEvent, Level::Info, "door open sent");
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Refused {
                    at: state.here,
                    reason,
                });
            }
        }
        None
    }

    fn troll_walk_through<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        options: &mut TravelOptions<'_>,
        state: TrollDoorState<'_>,
    ) -> Option<TravelOutcome> {
        let here = state.here;
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(hop.to);
        report_walk(options, snapshot, here, hop.to, &result);
        match result {
            SendResult::Sent { .. } => {
                if let Some(progress) = options
                    .door_crossings
                    .as_deref_mut()
                    .and_then(DoorCrossings::progress)
                {
                    progress.step_sent(snapshot.tick());
                }
                api::host_log!(
                    Category::NavTrace,
                    Level::Debug,
                    "door walk-through sent to {:?}",
                    hop.to
                );
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Refused { at: here, reason });
            }
        }
        None
    }
}
