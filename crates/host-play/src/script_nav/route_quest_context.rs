use super::*;
use api::quest_progress::EvidenceStamp;
use api::snapshot::GameSnapshot;
use api::snapshot::SnapshotView;

#[derive(Clone)]
pub(crate) struct RouteQuestContext {
    pub(crate) selected: Arc<api::game_data::SelectedGameData>,
    pub(crate) prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    pub(crate) stamp: EvidenceStamp,
    pub(crate) local_state: Option<Arc<script::local_state::SlotState>>,
}
/// Retain only immutable catalog ownership and the observation's actual
/// causal stamp. Status rows are copied only when a route is requested.
pub(crate) fn route_quest_context(
    slot: &script::SlotScript,
    tick: u64,
) -> Option<RouteQuestContext> {
    route_quest_context_with_data(slot, tick, slot.compiled_game_data()?)
}

pub(super) fn route_quest_context_with_data(
    slot: &script::SlotScript,
    tick: u64,
    selected: Arc<api::game_data::SelectedGameData>,
) -> Option<RouteQuestContext> {
    let api::identity::Scope::Slot(key) = slot.work_scope()? else {
        return None;
    };
    let run = slot
        .native_run()
        .or_else(|| slot.seat_run())
        .unwrap_or(api::selected::RunKey {
            slot: key.incarnation().get(),
            run: slot.runtime_generation(),
            session: slot.work_epoch(),
        });
    Some(RouteQuestContext {
        prereq_catalog: selected.try_prereq_steps(),
        selected,
        stamp: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        local_state: slot.local_state().cloned(),
    })
}

pub(crate) fn manual_route_state(
    slot: &mut script::SlotScript,
    snapshot: &GameSnapshot,
    base: &WorldState,
    profile_data: Option<&Arc<api::game_data::SelectedGameData>>,
) -> Option<(
    api::selected::RunKey,
    Option<Arc<api::prereq_steps::PrereqCatalog>>,
    WorldState,
)> {
    let selected = slot
        .compiled_game_data()
        .or_else(|| profile_data.cloned())?;
    let mut context = route_quest_context_with_data(slot, u64::from(snapshot.tick()), selected)?;
    context.stamp.run = slot.capture_manual_route_run();
    let mut state = base.clone();
    state.establishable = context
        .prereq_catalog
        .as_ref()
        .map(|catalog| catalog.establishable_windows());
    state.quest_evidence = captured_route_quests(Some(&context), snapshot, None, context.stamp);
    Some((context.stamp.run, context.prereq_catalog, state))
}

pub(super) struct RouteQuestProvider {
    pub(crate) memory: api::prereq_knowledge::SessionMemory,
    pub(crate) explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    pub(crate) ordinary: api::quest_progress::QuestListEvidenceProvider,
}

impl api::quest_progress::EvidenceProvider for RouteQuestProvider {
    fn observe_gate(
        &self,
        gate: &api::selected::QuestGate,
        required_after: EvidenceStamp,
    ) -> Option<api::prereq_knowledge::Observation> {
        Some(api::prereq_knowledge::compose(
            gate,
            required_after,
            &self.memory,
            self.explicit.as_deref(),
            &self.ordinary,
        ))
    }
}

pub(super) fn captured_route_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    required_after: EvidenceStamp,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let prepared = context.and_then(|context| {
        let quests = context.selected.try_quests()?;
        Some(
            api::quest_progress::QuestListEvidenceProvider::from_snapshot(
                &quests,
                SnapshotView::new(Some(snapshot), context.stamp),
            ),
        )
    });
    if let Some(ordinary) = prepared {
        let layout = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<RouteQuestProvider>())
            .ok()?
            .0
            .pad_to_align();
        let memory = context
            .and_then(|context| context.local_state.as_ref())
            .map(|state| state.prereq_snapshot())
            .unwrap_or_default();
        let bytes = layout
            .size()
            .checked_add(ordinary.retained_status_bytes())?
            .checked_add(
                memory
                    .retained_bytes()
                    .checked_sub(std::mem::size_of::<api::prereq_knowledge::SessionMemory>())?,
            )?;
        let provider = Arc::new(RouteQuestProvider {
            memory,
            explicit,
            ordinary,
        });
        Some(
            nav_planner::quest_gates::QuestEvidence::new(provider, required_after)
                .with_owned_provider_bytes(bytes),
        )
    } else {
        explicit
            .map(|provider| nav_planner::quest_gates::QuestEvidence::new(provider, required_after))
    }
}
/// Service selection uses the same request-time evidence view as a walk.
pub(crate) fn captured_service_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    required_after: Option<EvidenceStamp>,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let context = context?;
    captured_route_quests(
        Some(context),
        snapshot,
        None,
        required_after.unwrap_or(context.stamp),
    )
}
