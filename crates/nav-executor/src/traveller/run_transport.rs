//! Working a transport or operate route leg: the state-condition and quest
//! gate checks before a send, the approach walk, and the initial interaction.

use super::*;

/// The live-target evidence captured before an initial transport send.
struct SendProof<'s> {
    selected_npc_index: Option<usize>,
    arrival_footprint: Option<(WorldTile, i32, i32)>,
    target_name: Option<&'s str>,
}

/// The chosen approach tile and the interaction target it serves.
struct ApproachPlan {
    tile: WorldTile,
    target: TransportApproachTarget,
}

fn transport_edge_of(leg: &Leg) -> &TransportEdge {
    match leg {
        Leg::Transport { edge } => edge,
        Leg::Walk { .. } | Leg::Operate { .. } => {
            unreachable!("route transport materialized as a non-transport leg")
        }
    }
}

fn missing_worn_item(snapshot: &GameSnapshot, edge: &TransportEdge) -> Option<i32> {
    for &id in &edge.worn_all_req {
        let worn = snapshot
            .equipment()
            .iter()
            .any(|item| item.count > 0 && item.def.id == id);
        if !worn {
            return Some(id);
        }
    }
    None
}

fn pick_approach_tile(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    target: TransportApproachTarget,
) -> Option<WorldTile> {
    let here = here(snapshot);
    if let Some(tile) = edge.takeoff.or(target.stand) {
        return Some(tile);
    }
    if npc_backed(edge) {
        return None;
    }
    if loc_transport_ready(snapshot, edge, here).is_some() {
        if let Some(loc) = find_transport_loc(snapshot, edge) {
            let flood = SceneQuery::new(snapshot.scene(), Some(here)).flood_reach()?;
            return api::query::loc_approach::booth_approach(loc, snapshot.scene(), here, &flood)?
                .dest;
        }
    }
    approach_tile(snapshot, target.at, here)
}

impl FollowRun {
    pub(super) fn start_transport_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        fire_leg(options, &leg, LegPhase::Start);
        let here = here(snapshot);
        match observe_state_condition(edge, snapshot) {
            ConditionState::Ready => {}
            ConditionState::Waiting { var, observed } => {
                return self.wait_or_block_transport(
                    leg,
                    here,
                    snapshot.tick(),
                    options,
                    BlockedWhy::StateConditionUnmet { var, observed },
                );
            }
            ConditionState::Unmet { var, observed } => {
                return Some(self.block_leg(
                    options,
                    &leg,
                    here,
                    BlockedWhy::StateConditionUnmet { var, observed },
                ));
            }
        }
        if let Some(outcome) = self.check_transport_gate(
            edge,
            here,
            snapshot,
            options.quest_evidence,
            options.bypass_quest.as_ref(),
        ) {
            fire_leg(options, &leg, LegPhase::Failed);
            return Some(outcome);
        }
        self.dispatch_transport_send(d, snapshot, options, leg, here)
    }

    fn block_leg(
        &self,
        options: &mut TravelOptions<'_>,
        leg: &Leg,
        at: WorldTile,
        why: BlockedWhy,
    ) -> TravelOutcome {
        fire_leg(options, leg, LegPhase::Failed);
        TravelOutcome::Blocked {
            at,
            leg: self.leg_index,
            why,
        }
    }

    fn dispatch_transport_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        leg_here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        if edge.extra.as_ref().is_some_and(|extra| extra.walk_through) {
            return self.start_walk_through_transport(d, snapshot, options, leg, leg_here);
        }
        if edge.kind == TransportKind::Teleport {
            return self.start_teleport_hop(d, snapshot, options, leg, leg_here);
        }
        if edge.kind == TransportKind::Door && edge_loc_open(snapshot, edge) {
            return self.start_open_door_hop(d, snapshot, options, leg, leg_here);
        }
        self.dispatch_targeted_transport(d, snapshot, options, leg, leg_here)
    }

    fn dispatch_targeted_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        leg_here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let target = match self.resolve_transport_approach_target(snapshot, edge, leg_here) {
            Ok(target) => target,
            Err(blocked) => {
                return self.wait_or_block_transport(
                    leg,
                    leg_here,
                    snapshot.tick(),
                    options,
                    blocked,
                )
            }
        };
        if transport_needs_approach(snapshot, edge, leg_here, target) {
            return self.start_transport_approach(d, snapshot, options, leg, target);
        }
        self.send_initial_transport(d, snapshot, options, leg, target.npc_index)
    }

    fn start_walk_through_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        leg_here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let to = edge.to;
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(to);
        report_walk(options, snapshot, leg_here, to, &result);
        match result {
            SendResult::Sent { .. } => {
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, leg_here, snapshot);
                hop.tries = 1;
                self.transport = Some(hop);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused {
                    at: leg_here,
                    reason,
                })
            }
        }
    }

    pub(super) fn start_teleport_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        match teleport_send(snapshot, d, edge, options.staves) {
            TeleportSend::Sent => {
                let to = edge.to;
                let pass_watch = gate_pass_watch(snapshot, edge, options);
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.pass_watch = pass_watch;
                self.transport = Some(hop);
                None
            }
            TeleportSend::Refused(reason) => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
            TeleportSend::Wait(reason) => {
                self.wait_or_block_transport(leg, here, snapshot.tick(), options, reason.into())
            }
            TeleportSend::Blocked(why) => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why,
                })
            }
        }
    }

    pub(super) fn start_open_door_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let to = edge.to;
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(to);
        report_walk(options, snapshot, here, to, &result);
        match result {
            SendResult::Sent { .. } => {
                let pass_watch = gate_pass_watch(snapshot, edge, options);
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.pass_watch = pass_watch;
                self.transport = Some(hop);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Resolve the live target tile (and optional NPC instance/stand) for a
    /// non-teleport transport edge.
    ///
    /// The game only accepts an `op_loc`/`op_npc` from an operable adjacent
    /// stand. Packed `at` is the spawn, not a leash: sailors/officers/pilots
    /// wander, and OP_NPC paths to the live network route head rather than the
    /// rendered/interpolated tile.
    fn resolve_transport_approach_target(
        &self,
        snapshot: &GameSnapshot,
        edge: &TransportEdge,
        here: WorldTile,
    ) -> Result<TransportApproachTarget, BlockedWhy> {
        if npc_backed(edge) {
            match select_npc_approach(snapshot, edge, here, None, &[]) {
                Some((npc, stand)) => Ok(TransportApproachTarget {
                    npc_index: Some(npc.index),
                    stand: Some(stand),
                    at: npc.network,
                }),
                None => Err(BlockedWhy::NpcTargetUnavailable {
                    loc_id: edge.loc_id,
                    radius: NPC_SEARCH_RADIUS,
                    at: edge.at,
                }),
            }
        } else {
            Ok(TransportApproachTarget {
                npc_index: None,
                stand: None,
                at: edge.takeoff.unwrap_or(edge.at),
            })
        }
    }

    pub(super) fn start_transport_approach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        target: TransportApproachTarget,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let here = here(snapshot);
        if self
            .settle_until
            .is_some_and(|until| snapshot.tick() < until)
        {
            self.requeue_transport(leg);
            return None;
        }
        self.settle_until = None;
        let Some(tile) = pick_approach_tile(snapshot, edge, target) else {
            let blocked = BlockedWhy::TransportApproachUnavailable {
                kind: edge.kind,
                loc_id: edge.loc_id,
                at: edge.at,
            };
            return self.wait_or_block_transport(leg, here, snapshot.tick(), options, blocked);
        };
        self.arm_approach_transport(d, snapshot, options, leg, ApproachPlan { tile, target })
    }

    fn arm_approach_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        plan: ApproachPlan,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let to = edge.to;
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(plan.tile);
        let here = here(snapshot);
        report_walk(options, snapshot, here, plan.tile, &result);
        match result {
            SendResult::Sent { .. } => {
                let npc_recovery = NpcRecovery {
                    waited: self.loc_wait.get(),
                    last_tick: Some(snapshot.tick()),
                    ..Default::default()
                };
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.npc_index = plan.target.npc_index;
                hop.npc_recovery = npc_recovery;
                hop.approach = Some(ApproachHop {
                    tile: plan.tile,
                    at: plan.target.at,
                    sent_tick: snapshot.tick(),
                    ticks_waited: TickCount::sent_at(snapshot.tick()),
                    retry_pending: false,
                });
                self.transport = Some(hop);
                None
            }
            SendResult::Refused {
                reason:
                    SendReason::Unreachable | SendReason::OffScene | SendReason::SceneUnavailable,
                ..
            } if self.settle_left > 0 => {
                self.settle_left -= 1;
                self.settle_until = Some(snapshot.tick().saturating_add(SCENE_SETTLE_TICKS));
                clock_started();
                self.requeue_transport(leg);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    pub(super) fn send_initial_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        selected_npc_index: Option<usize>,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let here = here(snapshot);
        let Some(target) = find_transport_target_instance(snapshot, edge, selected_npc_index)
        else {
            let blocked = BlockedWhy::TransportTargetOutOfRange {
                kind: edge.kind,
                loc_id: edge.loc_id,
                at: edge.at,
            };
            return self.wait_or_block_transport(leg, here, snapshot.tick(), options, blocked);
        };
        let action = if edge.is_slashable_web() {
            match current_web_action(snapshot, edge, options.edges, options.quest_evidence) {
                Ok(action) => std::borrow::Cow::Owned(action),
                Err(reason) => {
                    fire_leg(options, &leg, LegPhase::Failed);
                    return Some(web_action_failure(here, self.leg_index, edge, reason));
                }
            }
        } else {
            std::borrow::Cow::Borrowed(edge)
        };
        let proof = SendProof {
            selected_npc_index,
            arrival_footprint: target.footprint(),
            target_name: target.name(),
        };
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            target,
            action.as_ref(),
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => self.arm_sent_transport(snapshot, options, leg, proof),
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    fn arm_sent_transport(
        &mut self,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        proof: SendProof<'_>,
    ) -> Option<TravelOutcome> {
        let edge = transport_edge_of(&leg);
        let to = edge.to;
        let here = here(snapshot);
        let tries = if npc_backed(edge)
            || (edge.kind == TransportKind::Door && !edge.is_slashable_web())
            || (edge.open_loc_id.is_some()
                && edge.kind != TransportKind::Door
                && edge_loc_open(snapshot, edge))
        {
            1
        } else {
            0
        };
        let open_sent_tick = (edge.kind == TransportKind::Door).then(|| snapshot.tick());
        let npc_recovery = NpcRecovery {
            waited: self.loc_wait.get(),
            last_tick: Some(snapshot.tick()),
            ..Default::default()
        };
        let refusal_watch = gate_refusal_watch(snapshot, edge, options);
        let pass_watch = gate_pass_watch(snapshot, edge, options);
        note_door_open_sent(edge, snapshot.tick(), proof.target_name, options);
        self.restart_loc_wait();
        let mut hop = TransportHop::new(leg, to, here, snapshot);
        hop.arrival_footprint = proof.arrival_footprint;
        hop.tries = tries;
        hop.npc_index = proof.selected_npc_index;
        hop.npc_recovery = npc_recovery;
        hop.open_sent_tick = open_sent_tick;
        hop.door_retry = DoorRetry::opened_at(open_sent_tick);
        hop.refusal_watch = refusal_watch;
        hop.pass_watch = pass_watch;
        self.transport = Some(hop);
        None
    }

    /// Recheck worn-all equipment, content exclusions and quest evidence
    /// before a transport send. This never changes the player's equipment
    /// or deposits an excluded item. Only evidence that disproves a quest
    /// gate stops the send: a gate left `Unknown` was admitted by the planner
    /// (proven routes first, an `Unknown` fallback only when none exists), so
    /// the server's own answer at the crossing decides it.
    pub(super) fn check_transport_gate(
        &self,
        edge: &TransportEdge,
        at: WorldTile,
        snapshot: &GameSnapshot,
        evidence: Option<&nav_planner::quest_gates::QuestEvidence>,
        bypass_quest: Option<&api::selected::QuestBypass>,
    ) -> Option<TravelOutcome> {
        if let Some(requirement) =
            nav_planner::world_state::WorldState::snapshot_exclusion_failure(edge, snapshot)
        {
            return Some(TravelOutcome::EntranceRefused {
                at,
                leg: self.leg_index,
                requirement,
            });
        }
        if let Some(missing) = missing_worn_item(snapshot, edge) {
            return Some(TravelOutcome::Blocked {
                at,
                leg: self.leg_index,
                why: BlockedWhy::WornAllRequirementUnmet {
                    kind: edge.kind,
                    loc_id: edge.loc_id,
                    item_id: missing,
                },
            });
        }
        use api::selected::Truth;
        let gates = edge.quest_gates.as_ref()?;
        let evidence = evidence?;
        let verdict = gates.test_with_bypass(Some(evidence), bypass_quest);
        if verdict != Truth::False {
            return None;
        }
        let unresolved = gates
            .gates()
            .iter()
            .filter(|gate| evidence.test(gate) == Truth::Unknown)
            .cloned()
            .collect();
        Some(TravelOutcome::EvidenceUnproven {
            at,
            leg: self.leg_index,
            verdict,
            unresolved,
        })
    }

    pub(super) fn wait_or_block_transport(
        &mut self,
        leg: Leg,
        here: WorldTile,
        tick: u32,
        options: &mut TravelOptions<'_>,
        why: BlockedWhy,
    ) -> Option<TravelOutcome> {
        if self.loc_wait.observe(tick) > self.budget {
            fire_leg(options, &leg, LegPhase::Failed);
            return Some(TravelOutcome::Blocked {
                at: here,
                leg: self.leg_index,
                why,
            });
        }
        self.requeue_transport(leg);
        None
    }
}
