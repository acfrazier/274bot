use super::*;

/// Attach evidence to a request-owned view without changing the cached base; an
/// unchanged empty value shares the original backing. A private-copy allocation
/// failure returns `RouteJobError::Allocation`.
pub(crate) fn patch_route_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
) -> Result<Arc<WorldState>, RouteJobError> {
    if evidence.is_none() && state.quest_evidence.is_none() {
        return Ok(state);
    }
    let mut private =
        super::super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    Ok(Arc::new(private))
}

/// Keep shop purchase and return coins out of both selection and execution.
/// Never subtract from the host's cached snapshot or a sibling request.
pub(crate) fn patch_route_coin_reserve(
    mut state: Arc<WorldState>,
    reserve: i32,
) -> Result<Arc<WorldState>, RouteJobError> {
    const COINS: i32 = 995;
    if reserve <= 0 {
        return Ok(state);
    }
    let Some(&held) = state.inv.get(&COINS).filter(|&&count| count > 0) else {
        return Ok(state);
    };
    let private = match Arc::get_mut(&mut state) {
        Some(private) => private,
        None => {
            let copy = super::super::try_clone_world_state(&state)
                .map_err(|_| RouteJobError::Allocation)?;
            state = Arc::new(copy);
            Arc::get_mut(&mut state).expect("private navigation state")
        }
    };
    private
        .inv
        .insert(COINS, held.saturating_sub(reserve).max(0));
    Ok(state)
}

/// Bank diagnosis may request a journal observation, not a world interaction.
/// Keep the cached snapshot immutable and use the normal fallible private copy.
pub(crate) fn patch_bank_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    context: Option<&RouteQuestContext>,
) -> Result<Arc<WorldState>, RouteJobError> {
    // No matched request-time provider means no journal diagnosis authority.
    let context = context.filter(|_| evidence.is_some());
    let establishable = match context.and_then(|context| context.prereq_catalog.as_ref()) {
        Some(catalog) => journal_establishable(catalog)?,
        None => None,
    };
    if evidence.is_none()
        && state.quest_evidence.is_none()
        && establishable.is_none()
        && state.establishable.is_none()
    {
        return Ok(state);
    }
    let mut private =
        super::super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    private.establishable = establishable;
    Ok(Arc::new(private))
}

/// The establishable windows a bank diagnosis may journal: all of them when
/// every window is journal-backed, else the journal-backed subset.
fn journal_establishable(
    catalog: &api::prereq_steps::PrereqCatalog,
) -> Result<Option<Arc<[api::selected::StageWindow]>>, RouteJobError> {
    let all = catalog.establishable_windows();
    if all.is_empty() {
        return Ok(None);
    }
    if all
        .iter()
        .all(|window| window_journal_backed(catalog, window))
    {
        return Ok(Some(all));
    }
    let mut windows = Vec::new();
    windows
        .try_reserve_exact(all.len())
        .map_err(|_| RouteJobError::Allocation)?;
    windows.extend(
        all.iter()
            .filter(|window| window_journal_backed(catalog, window))
            .cloned(),
    );
    Ok((!windows.is_empty()).then(|| Arc::from(windows)))
}

/// Whether a stage window has a journal provider in the catalog.
fn window_journal_backed(
    catalog: &api::prereq_steps::PrereqCatalog,
    window: &api::selected::StageWindow,
) -> bool {
    catalog
        .for_journal(&api::selected::QuestGate::Window(window.clone()))
        .is_some()
}
