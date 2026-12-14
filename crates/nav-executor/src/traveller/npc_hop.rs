use super::*;

const NPC_HOP_ATTEMPTS: u32 = 3;
/// Ticks an idle NPC approach walk may sit still before re-sending the walk.
const NPC_APPROACH_RETRY_TICKS: u32 = 5;
/// Ticks a sent NPC op may sit idle with no dialog/modal before re-sending
/// (`OpNpcHandler.ts:16,27` silently drops `OPNPC1` with `UnsetMapFlag` when
/// `player.delayed || npc.delayed`).
const NPC_SILENT_RETRY_TICKS: u32 = 6;

#[derive(Default)]
pub(super) struct NpcRecovery {
    /// One leg clock, including approach, retries and fare dialogue.
    pub waited: u32,
    pub last_tick: Option<u32>,
    pub failed: [Option<(usize, WorldTile)>; NPC_HOP_ATTEMPTS as usize],
    pub dialog_started: bool,
    pub detail: Option<NpcHopBlockReason>,
}

fn cardinal_stand(snapshot: &GameSnapshot, npc: &NpcView, stand: WorldTile) -> bool {
    if stand.level != npc.network.level || !scene_standable(snapshot, stand) {
        return false;
    }
    let at = npc.network;
    let size = npc.size.max(1);
    let east = at.x + size - 1;
    let north = at.z + size - 1;
    let (mask, target, opposite) = if stand.x == at.x - 1 && (at.z..=north).contains(&stand.z) {
        (
            CollisionFlag::W_E,
            WorldTile { x: at.x, ..stand },
            CollisionFlag::W_W,
        )
    } else if stand.x == east + 1 && (at.z..=north).contains(&stand.z) {
        (
            CollisionFlag::W_W,
            WorldTile { x: east, ..stand },
            CollisionFlag::W_E,
        )
    } else if stand.z == at.z - 1 && (at.x..=east).contains(&stand.x) {
        (
            CollisionFlag::W_N,
            WorldTile { z: at.z, ..stand },
            CollisionFlag::W_S,
        )
    } else if stand.z == north + 1 && (at.x..=east).contains(&stand.x) {
        (
            CollisionFlag::W_S,
            WorldTile { z: north, ..stand },
            CollisionFlag::W_N,
        )
    } else {
        return false;
    };
    let scene = SceneQuery::new(snapshot.scene(), None);
    scene
        .collision_at(stand)
        .is_some_and(|flags| flags & mask == 0)
        && scene
            .collision_at(target)
            .is_some_and(|flags| flags & opposite == 0)
}

fn npc_ring_row(at: WorldTile, size: i32, dx: i32) -> impl Iterator<Item = WorldTile> {
    (-1..=size).filter_map(move |dz| {
        (dx == -1 || dx == size || dz == -1 || dz == size).then_some(WorldTile {
            x: at.x + dx,
            z: at.z + dz,
            level: at.level,
        })
    })
}

fn npc_ring(npc: &NpcView) -> impl Iterator<Item = WorldTile> {
    let at = npc.network;
    let size = npc.size.max(1);
    (-1..=size).flat_map(move |dx| npc_ring_row(at, size, dx))
}

/// Both stand selection and readiness use the engine's rectangle sides and
/// shared-edge wall masks. The diagonal branch is a deliberate bounded probe,
/// not engine parity: the engine's NPC op reach has no diagonal case, so a
/// diagonal click usually ends in "I can't reach that!" and spends the hop's
/// bounded retries. It is used only when the scene has no cardinal stand.
pub(super) fn npc_interaction_ready(
    snapshot: &GameSnapshot,
    here: WorldTile,
    npc: &NpcView,
) -> bool {
    if cardinal_stand(snapshot, npc, here) {
        return true;
    }
    if npc_ring(npc).any(|stand| cardinal_stand(snapshot, npc, stand)) {
        return false;
    }
    let at = npc.network;
    let size = npc.size.max(1);
    let corner = WorldTile {
        x: here.x.clamp(at.x, at.x + size - 1),
        z: here.z.clamp(at.z, at.z + size - 1),
        level: at.level,
    };
    (here.x - corner.x).abs() == 1
        && (here.z - corner.z).abs() == 1
        && scene_standable(snapshot, here)
        && SceneQuery::new(snapshot.scene(), None).can_step(here, corner)
}

fn approach_candidate(npc: &NpcView, edge: &TransportEdge, tracked: Option<usize>) -> bool {
    npc.r#type == Some(edge.loc_id as usize)
        && npc.network.level == edge.at.level
        && (tracked == Some(npc.index) || cheb(npc.network, edge.at) <= NPC_SEARCH_RADIUS)
}

type ApproachStand<'s> = (&'s NpcView, WorldTile, (bool, bool, u16, usize));

fn approach_stand_option<'s>(
    snapshot: &'s GameSnapshot,
    flood: &api::query::ReachFlood,
    npc: &'s NpcView,
    stand: WorldTile,
    failed: &[Option<(usize, WorldTile)>],
) -> Option<ApproachStand<'s>> {
    if !npc_interaction_ready(snapshot, stand, npc) || !flood.at(&stand).0 {
        return None;
    }
    let scene = snapshot.scene();
    let index = ((stand.x - scene.base_x) * scene.height + stand.z - scene.base_z) as usize;
    let cost = *flood.ranks().0.get(index)?;
    let failed_instance = failed.iter().flatten().any(|(id, _)| *id == npc.index);
    let failed_stand = failed
        .iter()
        .flatten()
        .any(|pair| *pair == (npc.index, stand));
    Some((npc, stand, (failed_instance, failed_stand, cost, npc.index)))
}

fn ranked_approach_stands<'f, 's: 'f>(
    snapshot: &'s GameSnapshot,
    flood: &'f api::query::ReachFlood,
    npc: &'s NpcView,
    failed: &'f [Option<(usize, WorldTile)>],
) -> impl Iterator<Item = ApproachStand<'s>> + 'f {
    npc_ring(npc)
        .filter_map(move |stand| approach_stand_option(snapshot, flood, npc, stand, failed))
}

struct NpcApproach<'a> {
    npc: &'a NpcView,
    stand: WorldTile,
}

pub(super) fn record_npc_sent(hop: &mut TransportHop, here: WorldTile, watermark: i32, tick: u32) {
    hop.tries += 1;
    hop.chat_seq = watermark;
    hop.sent_tile = Some(here);
    hop.approach = None;
    hop.dialog_page = None;
    hop.ticks_waited = TickCount::sent_at(tick);
}

fn send_approach_walk<D: Driver>(
    d: &mut D,
    snapshot: &GameSnapshot,
    hop: &mut TransportHop,
    options: &mut TravelOptions<'_>,
    approach: &NpcApproach<'_>,
) -> Poll {
    let here = here(snapshot);
    let Some(old) = hop.approach.as_mut() else {
        unreachable!("NPC approach selection requires its current approach state");
    };
    if old.tile == approach.stand && old.at == approach.npc.network && !old.retry_pending {
        return Poll::Watching;
    }
    let mut ix = Interactions::new(snapshot, d);
    let result = ix.walk(approach.stand);
    report_walk(options, snapshot, here, approach.stand, &result);
    match result {
        SendResult::Sent { .. } => {
            *old = ApproachHop {
                tile: approach.stand,
                at: approach.npc.network,
                sent_tick: snapshot.tick(),
                ticks_waited: TickCount::sent_at(snapshot.tick()),
                retry_pending: false,
            };
            hop.sent_tile = Some(here);
        }
        SendResult::Refused {
            reason: SendReason::OffScene | SendReason::Unreachable | SendReason::SceneUnavailable,
            ..
        } => {
            old.retry_pending = true;
            hop.npc_recovery.detail = Some(NpcHopBlockReason::ApproachRouteRefused);
        }
        SendResult::Refused { reason, .. } => {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Poll::Terminal(TravelOutcome::Refused { at: here, reason });
        }
    }
    Poll::Watching
}

/// One scene flood ranks every candidate stand/instance by actual reachable
/// route cost (BFS dequeue order), not distance from the packed spawn. The
/// tracked slot may wander beyond the initial search radius. Failed stands
/// and instances are lower priority, but remain usable when no alternative
/// exists. No flood is built when the only candidate is already operable.
pub(super) fn select_npc_approach<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
    here: WorldTile,
    tracked: Option<usize>,
    failed: &[Option<(usize, WorldTile)>],
) -> Option<(&'s NpcView, WorldTile)> {
    let mut iter = snapshot
        .npcs()
        .iter()
        .filter(|npc| approach_candidate(npc, edge, tracked));
    let first = iter.next()?;
    let alone = iter.next().is_none();
    if alone && failed.iter().all(Option::is_none) && npc_interaction_ready(snapshot, here, first) {
        return Some((first, here));
    }
    let flood = SceneQuery::new(snapshot.scene(), Some(here)).flood_reach()?;
    snapshot
        .npcs()
        .iter()
        .filter(|npc| approach_candidate(npc, edge, tracked))
        .flat_map(|npc| ranked_approach_stands(snapshot, &flood, npc, failed))
        .min_by_key(|(_, _, cost)| *cost)
        .map(|(npc, stand, _)| (npc, stand))
}

impl FollowRun {
    pub(super) fn npc_expired(&self, snapshot: &GameSnapshot, hop: &TransportHop) -> TravelOutcome {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!()
        };
        let missing = find_transport_target_instance(snapshot, edge, hop.npc_index).is_none();
        let reason = if missing {
            Some(NpcHopBlockReason::TrackedTargetMissing)
        } else {
            hop.npc_recovery.detail
        };
        if let Some(reason) = reason {
            TravelOutcome::Blocked {
                at: here(snapshot),
                leg: self.leg_index,
                why: BlockedWhy::NpcHopExpired {
                    loc_id: edge.loc_id,
                    reason,
                    attempts: hop.tries,
                    budget: self.budget,
                },
            }
        } else {
            TravelOutcome::Stalled {
                at: here(snapshot),
                aiming: hop.approach.as_ref().map_or(hop.to, |a| a.tile),
                why: if hop.sent_tile == Some(here(snapshot)) {
                    HopFailure::Dropped
                } else {
                    HopFailure::Expired
                },
                tries: hop.tries,
                last_refusal: None,
            }
        }
    }

    pub(super) fn poll_npc_approach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!()
        };
        let here = here(snapshot);
        let tracked = find_transport_target_instance(snapshot, edge, hop.npc_index);
        let current = match tracked {
            Some(TransportTarget::Npc(npc)) => Some(npc),
            _ => None,
        };
        let approach = hop.approach.as_ref().expect("NPC approach armed");
        let stable = current.is_some_and(|npc| {
            npc.network == approach.at && npc_interaction_ready(snapshot, approach.tile, npc)
        });
        let ready = current.is_some_and(|npc| npc_interaction_ready(snapshot, here, npc));
        let approach_stalled = snapshot.tick().wrapping_sub(approach.sent_tick)
            >= NPC_APPROACH_RETRY_TICKS
            && !walk_is_live(snapshot);
        if stable && !ready && !approach.retry_pending && !approach_stalled {
            return Poll::Watching;
        }
        if approach_stalled {
            if let Some(approach) = hop.approach.as_mut() {
                approach.retry_pending = true;
            }
        }
        let Some((npc, stand)) = select_npc_approach(
            snapshot,
            edge,
            here,
            hop.npc_index,
            &hop.npc_recovery.failed,
        ) else {
            hop.npc_recovery.detail = Some(if current.is_none() {
                NpcHopBlockReason::TrackedTargetMissing
            } else {
                NpcHopBlockReason::NoReachableOperableStand
            });
            return Poll::Watching;
        };
        hop.npc_index = Some(npc.index);
        hop.npc_recovery.detail = None;
        if here != stand || !npc_interaction_ready(snapshot, here, npc) {
            return send_approach_walk(d, snapshot, hop, options, &NpcApproach { npc, stand });
        }
        self.interact_npc_transport(d, snapshot, hop, options, (npc, here))
    }

    fn interact_npc_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        target: (&NpcView, WorldTile),
    ) -> Poll {
        let (npc, here) = target;
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!()
        };
        let watermark = chat_seq(snapshot);
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            TransportTarget::Npc(npc),
            edge,
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                record_npc_sent(hop, here, watermark, snapshot.tick());
                self.restart_loc_wait();
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    pub(super) fn retry_npc_reach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if hop.tries >= NPC_HOP_ATTEMPTS {
            let Leg::Transport { edge } = &hop.leg else {
                unreachable!()
            };
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Poll::Terminal(TravelOutcome::Blocked {
                at: here(snapshot),
                leg: self.leg_index,
                why: BlockedWhy::NpcReachRetriesExhausted {
                    loc_id: edge.loc_id,
                    attempts: hop.tries,
                },
            });
        }
        self.rearm_npc_retry(
            d,
            snapshot,
            hop,
            options,
            Some(NpcHopBlockReason::ReachFailure),
        )
    }

    pub(super) fn maybe_retry_silent_npc_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        if !npc_backed(edge)
            || hop.approach.is_some()
            || hop.npc_recovery.dialog_started
            || hop.tries >= NPC_HOP_ATTEMPTS
            || hop.ticks_waited.get() < NPC_SILENT_RETRY_TICKS
            || snapshot.chat_continue_component_id() != -1
            || !snapshot.chat_options().is_empty()
            || snapshot.modals().main != -1
            || walk_is_live(snapshot)
        {
            return None;
        }
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "retrying silent npc {} hop (try {}/{})",
            edge.loc_id,
            hop.tries + 1,
            NPC_HOP_ATTEMPTS
        );
        Some(self.rearm_npc_retry(d, snapshot, hop, options, None))
    }

    fn rearm_npc_retry<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        detail: Option<NpcHopBlockReason>,
    ) -> Poll {
        if let Some(index) = hop.npc_index {
            let slot = hop.tries.saturating_sub(1) as usize;
            if slot < hop.npc_recovery.failed.len() {
                hop.npc_recovery.failed[slot] =
                    Some((index, hop.sent_tile.unwrap_or_else(|| here(snapshot))));
            }
        }
        hop.chat_seq = chat_seq(snapshot);
        hop.npc_recovery.detail = detail;
        hop.npc_recovery.last_tick = Some(snapshot.tick());
        hop.approach = Some(ApproachHop {
            tile: here(snapshot),
            at: here(snapshot),
            sent_tick: snapshot.tick(),
            ticks_waited: TickCount::sent_at(snapshot.tick()),
            retry_pending: true,
        });
        self.poll_npc_approach(d, snapshot, hop, options)
    }
}
