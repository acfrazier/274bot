use super::*;

/// One thing a route needs that the account lacks, as the navigator names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteSupplyNeed<'a> {
    /// A carried stack of `count` of obj `id`.
    Carry { id: i32, count: i32 },
    /// Any one of these objs worn.
    WearAny { ids: &'a [i32] },
    /// Any one of these objs carried or worn (a tool the content accepts in
    /// the inventory or in the hand).
    CarryOrWearAny { ids: &'a [i32] },
}

impl<'a> From<&'a nav_planner::router::MissingReq> for RouteSupplyNeed<'a> {
    fn from(requirement: &'a nav_planner::router::MissingReq) -> Self {
        match requirement {
            nav_planner::router::MissingReq::Carry { id, count } => Self::Carry {
                id: *id,
                count: *count,
            },
            nav_planner::router::MissingReq::WearAny { ids } => Self::WearAny { ids },
            nav_planner::router::MissingReq::CarryOrWearAny { ids } => Self::CarryOrWearAny { ids },
        }
    }
}

impl<'a> From<nav_planner::router::MissingReqView<'a>> for RouteSupplyNeed<'a> {
    fn from(requirement: nav_planner::router::MissingReqView<'a>) -> Self {
        match requirement {
            nav_planner::router::MissingReqView::Carry { id, count } => Self::Carry { id, count },
            nav_planner::router::MissingReqView::WearAny { ids } => Self::WearAny { ids },
        }
    }
}

/// The refusal text for what a route still needs, one clause per shortfall:
/// a carried stack that is short, or an any-of worn requirement with none of
/// its alternatives worn. `None` when the state already holds everything.
pub(crate) fn route_supply_shortfall_detail<'a>(
    world: &NavWorld,
    state: &WorldState,
    requirements: impl IntoIterator<Item = RouteSupplyNeed<'a>>,
) -> Option<String> {
    let shortfalls: Vec<_> = requirements
        .into_iter()
        .filter_map(|need| shortfall_clause(world, state, need))
        .collect();
    (!shortfalls.is_empty()).then(|| shortfalls.join("; "))
}

/// One clause of the shortfall text, or `None` when the state meets `need`.
fn shortfall_clause(
    world: &NavWorld,
    state: &WorldState,
    need: RouteSupplyNeed<'_>,
) -> Option<String> {
    match need {
        RouteSupplyNeed::Carry { id, count } => carry_shortfall(world, state, id, count),
        RouteSupplyNeed::WearAny { ids } => wear_any_shortfall(world, state, ids),
        RouteSupplyNeed::CarryOrWearAny { ids } => carry_or_wear_shortfall(world, state, ids),
    }
}

/// The item's name, or `item #id` when the navigator has none.
fn item_name(world: &NavWorld, id: i32) -> String {
    world
        .transport_item_name(id)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("item #{id}"))
}

fn carry_shortfall(world: &NavWorld, state: &WorldState, id: i32, count: i32) -> Option<String> {
    let carried = state.inv.get(&id).copied().unwrap_or(0);
    let short = count.saturating_sub(carried);
    if short <= 0 {
        return None;
    }
    Some(format!(
        "{short} more {} (need {count}, carrying {carried})",
        item_name(world, id)
    ))
}

fn wear_any_shortfall(world: &NavWorld, state: &WorldState, ids: &[i32]) -> Option<String> {
    let none_worn = !ids.is_empty() && !ids.iter().any(|id| state.worn.contains(id));
    if !none_worn {
        return None;
    }
    let names: Vec<_> = ids.iter().map(|&id| item_name(world, id)).collect();
    Some(format!("wear one of {} (none is worn)", names.join(", ")))
}

fn carry_or_wear_shortfall(world: &NavWorld, state: &WorldState, ids: &[i32]) -> Option<String> {
    let none_held = !ids.is_empty()
        && !ids
            .iter()
            .any(|id| state.worn.contains(id) || state.inv.get(id).copied().unwrap_or(0) > 0);
    if !none_held {
        return None;
    }
    let names: Vec<_> = ids.iter().map(|&id| item_name(world, id)).collect();
    Some(format!(
        "carry or wear one of {} (none is carried or worn)",
        names.join(", ")
    ))
}
