//! Strange Plant: the bounded server-authenticated ownership probe
/// (idle → awaiting → authenticated), the identity bins that keep a reused
/// slot from inheriting auth, and the Pick act that walks in and picks.
use super::*;

/// One explicit ownership-probe machine. Identity-scoped rejected actors are
/// retained separately so they cannot shadow a different probe candidate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PlantProbe {
    #[default]
    Idle,
    AwaitingResponse {
        actor: PlantActor,
        deadline_ms: u64,
    },
    Authenticated {
        actor: PlantActor,
        retry_at_ms: u64,
        deadline_ms: u64,
        continues: u32,
    },
}

impl PlantProbe {
    fn actor(&self) -> Option<&PlantActor> {
        match self {
            Self::Idle => None,
            Self::AwaitingResponse { actor, .. } | Self::Authenticated { actor, .. } => Some(actor),
        }
    }
}

/// The resolved target of one Pick step: the NPC, its frozen identity and the
/// Chebyshev distance from the player.
struct PickTarget<'a> {
    npc: &'a api::snapshot::NpcView,
    actor: PlantActor,
    distance: i32,
    display_name: Option<String>,
}

impl Guardian {
    /// The plant probe in flight, `Idle` while none is.
    pub(super) fn plant(&self) -> &PlantProbe {
        const IDLE: &PlantProbe = &PlantProbe::Idle;
        match self.family() {
            Family::Pick(probe) => probe,
            _ => IDLE,
        }
    }

    /// Replace the plant probe in flight. `Idle` ends a pick's family state.
    pub(super) fn set_plant(&mut self, probe: PlantProbe) {
        if probe == PlantProbe::Idle {
            if matches!(self.family(), Family::Pick(_)) {
                self.end_family(RandomKind::Pick);
            }
            return;
        }
        self.active_mut().family = Family::Pick(probe);
    }

    pub(super) fn plant_mut(&mut self) -> Option<&mut PlantProbe> {
        match self.active.as_mut().map(|active| &mut active.family) {
            Some(Family::Pick(probe)) => Some(probe),
            _ => None,
        }
    }

    pub(super) fn clear_plant(&mut self) {
        self.set_plant(PlantProbe::Idle);
        if self.acting_kind() == Some(RandomKind::Pick) {
            self.end_solver();
        }
    }

    pub(super) fn ignore_current_plant(&mut self) {
        if let Some(actor) = self.plant().actor().cloned() {
            self.ignore_plant(actor);
        }
        self.set_plant(PlantProbe::Idle);
        if self.acting_kind() == Some(RandomKind::Pick) {
            self.end_solver();
        }
    }

    fn ignore_plant(&mut self, actor: PlantActor) {
        if let Some(existing) = self
            .plant_ignored
            .iter_mut()
            .find(|existing| existing.slot == actor.slot)
        {
            *existing = actor;
        } else {
            self.plant_ignored.push(actor);
        }
    }

    /// Remove a bin only after its slot is observed empty. If a structurally
    /// different pickable actor appears in that slot without an observed gap,
    /// replace the bin so the ambiguous replacement inherits no auth.
    pub(super) fn refresh_ignored_plants(&mut self, snap: &GameSnapshot) {
        self.plant_ignored.retain_mut(|ignored| {
            let Some(current) =
                npc_by_index(snap.npcs(), ignored.slot).and_then(PlantActor::from_npc)
            else {
                return false;
            };
            *ignored = current;
            true
        });
    }

    pub(super) fn authenticate_plant(&mut self, now_ms: u64) {
        let PlantProbe::AwaitingResponse { actor, .. } = self.plant() else {
            return;
        };
        let actor = actor.clone();
        self.set_plant(PlantProbe::Authenticated {
            actor,
            retry_at_ms: now_ms.saturating_add(PLANT_RETRY_INTERVAL_MS),
            deadline_ms: now_ms.saturating_add(PLANT_AUTH_TIMEOUT_MS),
            continues: 0,
        });
    }

    pub(super) fn note_plant_growing(&mut self, now_ms: u64) {
        if let Some(PlantProbe::Authenticated { retry_at_ms, .. }) = self.plant_mut() {
            *retry_at_ms = now_ms.saturating_add(PLANT_RETRY_INTERVAL_MS);
        }
    }

    /// Drop authentication as soon as any structural actor field changes. If
    /// a different pickable actor reused the slot, bind an ignore to the
    /// replacement so stale state can never turn into a retarget.
    pub(super) fn revalidate_plant(&mut self, snap: &GameSnapshot) {
        let Some(expected) = self.plant().actor().cloned() else {
            return;
        };
        let current = npc_by_index(snap.npcs(), expected.slot).and_then(PlantActor::from_npc);
        if current.as_ref() == Some(&expected) {
            return;
        }
        if let Some(replacement) = current {
            self.ignore_plant(replacement);
        }
        self.set_plant(PlantProbe::Idle);
        if self.acting_kind() == Some(RandomKind::Pick) {
            self.end_solver();
        }
    }

    /// Keep an in-flight probe pinned to its actor even after the player moves
    /// away and publish server authentication as `ours`. Established non-plant
    /// random kinds still preempt it.
    pub(super) fn pin_plant_event(&mut self, snap: &GameSnapshot, ev: &mut Option<DetectedRandom>) {
        match self.plant().clone() {
            PlantProbe::AwaitingResponse { actor, .. }
            | PlantProbe::Authenticated { actor, .. } => {
                if ev.as_ref().is_some_and(|e| e.kind != RandomKind::Pick) {
                    return;
                }
                let Some(npc) = npc_by_index(snap.npcs(), actor.slot) else {
                    *ev = None;
                    return;
                };
                let display_name = snap
                    .local_player()
                    .and_then(|lp| lp.player.actor.name.clone());
                let authenticated = matches!(self.plant(), PlantProbe::Authenticated { .. });
                *ev = Some(DetectedRandom {
                    kind: RandomKind::Pick,
                    name: PICK_NAME.to_string(),
                    ours: authenticated
                        || owned_pickable_plant(npc, snap.self_slot(), display_name.as_deref()),
                    npc_index: Some(actor.slot),
                });
            }
            PlantProbe::Idle => {}
        }
    }

    /// One Pick step: resolve the target, then drive the owned / featureless /
    /// probe path.
    pub(super) fn step_pick<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        ev: &DetectedRandom,
        now_ms: u64,
    ) {
        let Some(target) = self.pick_target(snap, ev) else {
            return;
        };
        run_pick(self, driver, snap, target, now_ms);
    }

    /// Resolve the NPC, its frozen identity and distance. The guards end the
    /// solver (or clear the probe) exactly where the original machine did.
    fn pick_target<'a>(
        &mut self,
        snap: &'a GameSnapshot,
        ev: &DetectedRandom,
    ) -> Option<PickTarget<'a>> {
        let (px, pz, level) = snap.tile()?;
        let Some(index) = ev.npc_index else {
            self.end_solver();
            return None;
        };
        let Some(npc) = npc_by_index(snap.npcs(), index) else {
            self.end_solver();
            return None;
        };
        let Some(actor) = PlantActor::from_npc(npc) else {
            self.clear_plant();
            return None;
        };
        let player = api::snapshot::WorldTile {
            x: px,
            z: pz,
            level,
        };
        let distance = api::query::chebyshev_to(player, npc.network);
        let display_name = snap
            .local_player()
            .and_then(|lp| lp.player.actor.name.clone());
        Some(PickTarget {
            npc,
            actor,
            distance,
            display_name,
        })
    }
}

/// Preserve the existing hard evidence path, including its allowed walk to
/// range. It does not need or inherit probe authentication.
fn run_pick<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    if owned_pickable_plant(target.npc, snap.self_slot(), target.display_name.as_deref()) {
        step_owned_pick(guardian, driver, snap, target);
        return;
    }
    if !featureless_pickable_plant(target.npc) {
        guardian.ignore_current_plant();
        return;
    }
    step_probe_pick(guardian, driver, snap, target, now_ms);
}

fn step_owned_pick<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
) {
    guardian.set_plant(PlantProbe::Idle);
    guardian
        .plant_ignored
        .retain(|ignored| ignored != &target.actor);
    if target.distance > 1 {
        walk(driver, target.npc.network.x, target.npc.network.z);
        return;
    }
    let mut ix = Interactions::new(snap, driver);
    if matches!(
        ix.interact(
            OpTarget::Npc(target.npc),
            ActionSpec::Label("Pick".to_string())
        ),
        SendResult::Refused { .. }
    ) {
        guardian.end_solver();
    }
}

fn step_probe_pick<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    match guardian.plant().clone() {
        PlantProbe::Idle => step_probe_idle(guardian, driver, snap, target, now_ms),
        PlantProbe::AwaitingResponse {
            actor: expected,
            deadline_ms,
        } => probe_waiting(guardian, target, expected, deadline_ms, now_ms),
        PlantProbe::Authenticated {
            actor: expected,
            deadline_ms,
            continues,
            ..
        } => {
            if target.actor != expected {
                guardian.ignore_plant(target.actor);
                guardian.set_plant(PlantProbe::Idle);
                guardian.end_solver();
                return;
            }
            if now_ms >= deadline_ms || continues >= MAX_PLANT_CONTINUES {
                guardian.ignore_current_plant();
                return;
            }
            probe_authenticated_step(guardian, driver, snap, target, now_ms);
        }
    }
}

fn step_probe_idle<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    if target.distance > 1 {
        guardian.end_solver();
        return;
    }
    let mut ix = Interactions::new(snap, driver);
    match ix.interact(
        OpTarget::Npc(target.npc),
        ActionSpec::Label("Pick".to_string()),
    ) {
        SendResult::Sent { .. } => {
            guardian.set_plant(PlantProbe::AwaitingResponse {
                actor: target.actor,
                deadline_ms: now_ms.saturating_add(PLANT_PROBE_TIMEOUT_MS),
            });
        }
        SendResult::Refused { .. } => {
            guardian.ignore_plant(target.actor);
            guardian.set_plant(PlantProbe::Idle);
            guardian.end_solver();
        }
    }
}

fn probe_waiting(
    guardian: &mut Guardian,
    target: PickTarget<'_>,
    expected: PlantActor,
    deadline_ms: u64,
    now_ms: u64,
) {
    if target.actor != expected {
        guardian.ignore_plant(target.actor);
        guardian.set_plant(PlantProbe::Idle);
        guardian.end_solver();
    } else if now_ms >= deadline_ms {
        guardian.ignore_current_plant();
    }
}

fn probe_authenticated_step<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    if chat_is_open(snap) {
        continue_authenticated_dialog(guardian, driver, snap);
        return;
    }
    let PlantProbe::Authenticated { retry_at_ms, .. } = guardian.plant() else {
        return;
    };
    let retry_at_ms = *retry_at_ms;
    if now_ms < retry_at_ms {
        return;
    }
    if target.distance > 1 {
        retry_walk(guardian, driver, target, now_ms);
        return;
    }
    retry_pick(guardian, driver, snap, target, now_ms);
}

fn continue_authenticated_dialog<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
) {
    let mut ix = Interactions::new(snap, driver);
    match ix.continue_dialog(None) {
        SendResult::Sent { .. } => {
            if let Some(PlantProbe::Authenticated { continues, .. }) = guardian.plant_mut() {
                *continues += 1;
            }
        }
        SendResult::Refused { .. } => guardian.ignore_current_plant(),
    }
}

fn retry_walk<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    if !walk(driver, target.npc.network.x, target.npc.network.z) {
        guardian.ignore_current_plant();
    } else if let Some(PlantProbe::Authenticated { retry_at_ms, .. }) = guardian.plant_mut() {
        *retry_at_ms = now_ms.saturating_add(PLANT_RETRY_INTERVAL_MS);
    }
}

fn retry_pick<D: Driver>(
    guardian: &mut Guardian,
    driver: &mut D,
    snap: &GameSnapshot,
    target: PickTarget<'_>,
    now_ms: u64,
) {
    let mut ix = Interactions::new(snap, driver);
    match ix.interact(
        OpTarget::Npc(target.npc),
        ActionSpec::Label("Pick".to_string()),
    ) {
        SendResult::Sent { .. } => {
            if let Some(PlantProbe::Authenticated { retry_at_ms, .. }) = guardian.plant_mut() {
                *retry_at_ms = now_ms.saturating_add(PLANT_RETRY_INTERVAL_MS);
            }
        }
        SendResult::Refused { .. } => guardian.ignore_current_plant(),
    }
}
