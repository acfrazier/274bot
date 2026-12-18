//! Bank candidate discovery: which named banks, shop-keeper rows, or ground
//! rows become routing targets for one pick request.

use std::sync::Arc;

use api::named_banks::{BankDefinition, BankOperation, NamedBank, NamedBankFacts};
use api::snapshot::WorldTile;
use nav_planner::bank_fetch::SAME_BANK;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::native_bank::{
    AccessKind as NativeAccessKind, BankPickRequest as NativeBankPickRequest, BankStandAccess,
    ServiceFacts, ServicePickOutcome, ServicePickRequest,
};

use super::request::{BankCandidate, BankCandidates, ServiceRows};

const FISHING_STAT_ID: i32 = api::Skill::Fishing.stat_id();

pub(crate) fn bank_air_distance(from: WorldTile, to: WorldTile) -> i64 {
    let dx = i64::from(from.x) - i64::from(to.x);
    let dz = i64::from(from.z) - i64::from(to.z);
    dx * dx + dz * dz
}

pub(crate) fn near_bank(from: WorldTile, bank: WorldTile) -> bool {
    from.level == bank.level && from.x.abs_diff(bank.x).max(from.z.abs_diff(bank.z)) <= 4
}

fn object_stand_access(
    bank: NamedBank,
    definition: &'static BankDefinition,
    operation: BankOperation,
) -> (Vec<WorldTile>, BankStandAccess) {
    (
        vec![bank.tile],
        BankStandAccess {
            bank,
            stand_tile: bank.tile,
            kind: NativeAccessKind::Booth,
            stand_op: 0,
            name: Some(Arc::from(operation.name)),
            choose: definition.choose.map(Arc::from),
        },
    )
}

fn same_bank_stand(
    stand: &nav_planner::pack::BankStand,
    bank_tile: WorldTile,
    definition_npc: Option<BankOperation>,
) -> bool {
    stand.tile.level == bank_tile.level
        && (stand.tile.x - bank_tile.x)
            .abs()
            .max((stand.tile.z - bank_tile.z).abs())
            <= SAME_BANK
        && definition_npc.is_none_or(|wanted| {
            matches!(
                &stand.access,
                nav_planner::pack::BankAccess::Npc { name, .. }
                    if name.eq_ignore_ascii_case(wanted.name)
            )
        })
}

fn stand_order_key(
    bank_tile: WorldTile,
    stand: &nav_planner::pack::BankStand,
) -> (usize, i64, i32, i32) {
    let kind_order = match &stand.access {
        nav_planner::pack::BankAccess::Booth { .. } => 0,
        nav_planner::pack::BankAccess::Npc { .. } => 1,
    };
    (
        kind_order,
        bank_air_distance(bank_tile, stand.tile),
        stand.tile.x,
        stand.tile.z,
    )
}

fn teller_fallback_access(bank: NamedBank) -> Option<(Vec<WorldTile>, BankStandAccess)> {
    let definition = bank.definition?;
    let npc = definition.npc?;
    Some((
        vec![bank.tile],
        BankStandAccess {
            bank,
            stand_tile: definition.tile,
            kind: NativeAccessKind::Teller,
            stand_op: 0,
            name: Some(Arc::from(npc.name)),
            choose: definition.choose.map(Arc::from),
        },
    ))
}

fn bank_default_choose(bank: &NamedBank) -> Option<Arc<str>> {
    bank.definition
        .and_then(|definition| definition.choose.map(Arc::from))
}

fn packed_stand_access(
    bank: NamedBank,
    stand: &nav_planner::pack::BankStand,
) -> (NativeAccessKind, i32, Option<Arc<str>>, Option<Arc<str>>) {
    match &stand.access {
        nav_planner::pack::BankAccess::Booth { op } => (
            NativeAccessKind::Booth,
            *op,
            Some(Arc::from(stand.name.as_str())),
            None,
        ),
        nav_planner::pack::BankAccess::Npc { name, op, choose } => (
            NativeAccessKind::Teller,
            *op,
            Some(Arc::from(name.as_str())),
            choose
                .as_deref()
                .map(Arc::from)
                .or_else(|| bank_default_choose(&bank)),
        ),
    }
}

pub(crate) fn native_bank_access(
    world: &NavWorld,
    bank: api::named_banks::NamedBank,
) -> Option<(Vec<WorldTile>, BankStandAccess)> {
    if let Some(definition) = bank.definition {
        if let Some(operation) = definition.open_first.or(definition.object) {
            return Some(object_stand_access(bank, definition, operation));
        }
    }
    let definition_npc = bank.definition.and_then(|definition| definition.npc);
    let stand = world
        .banks()
        .iter()
        .filter(|stand| same_bank_stand(stand, bank.tile, definition_npc))
        .min_by_key(|stand| stand_order_key(bank.tile, stand));
    let Some(stand) = stand else {
        return teller_fallback_access(bank);
    };
    let access_tiles: Vec<_> =
        nav_planner::bank_fetch::bank_access_tiles(&world.collision, stand).collect();
    if access_tiles.is_empty() {
        return None;
    }
    let (kind, stand_op, name, choose) = packed_stand_access(bank, stand);
    Some((
        access_tiles,
        BankStandAccess {
            bank,
            stand_tile: stand.tile,
            kind,
            stand_op,
            name,
            choose,
        },
    ))
}

/// The world, bank facts, walk state and bank preferences one bank-candidate
/// pick reads.
pub(crate) struct BankSearch<'a> {
    pub(crate) world: &'a NavWorld,
    pub(crate) facts: &'a NamedBankFacts,
    pub(crate) state: &'a WorldState,
    pub(crate) preferences: api::named_banks::BankPreferences,
    pub(crate) selected: Option<&'a api::game_data::SelectedGameData>,
}

/// The bank candidates for one pick: the search, the origin tile, the fishing
/// base and the native pick request, when a native pick drives the search.
pub(crate) fn bank_candidates(
    search: BankSearch<'_>,
    from: WorldTile,
    fishing_base: Option<i32>,
    native: Option<&NativeBankPickRequest>,
) -> BankCandidates {
    let BankSearch {
        world,
        facts,
        state,
        preferences,
        selected,
    } = search;
    let mut target_count = 0usize;
    let mut order = Vec::new();
    if let Some(native) = native {
        for &candidate in native.eligible.iter() {
            let index = usize::from(candidate);
            if index >= facts.banks().len()
                || native
                    .explicit_bank
                    .is_some_and(|explicit| usize::from(explicit) != index)
                || (!facts.banks()[index].routable && !native.allow_air_fallback)
            {
                continue;
            }
            let access = facts.banks()[index]
                .routable
                .then(|| native_bank_access(world, facts.banks()[index]))
                .flatten();
            if let Some((tiles, _)) = &access {
                target_count = target_count.saturating_add(tiles.len());
            }
            if access.is_some() || native.allow_air_fallback {
                order.push(BankCandidate { index, access });
            }
        }
    } else {
        for index in 0..facts.banks().len() {
            if !facts.banks()[index].eligible(
                |id| {
                    if id == FISHING_STAT_ID {
                        fishing_base
                    } else {
                        None
                    }
                },
                |quest| quest_admitted(quest, state, selected),
                preferences,
            ) {
                continue;
            }
            if facts.banks()[index].routable {
                target_count = target_count.saturating_add(1);
            }
            order.push(BankCandidate {
                index,
                access: None,
            });
        }
    }
    if !native.is_some_and(|native| native.allow_air_fallback) {
        order.sort_by_key(|candidate| {
            bank_air_distance(from, facts.banks()[candidate.index].air_tile())
        });
    }
    BankCandidates {
        order,
        target_count,
    }
}

/// Whether `state` proves a catalog bank's quest prerequisite: completed row,
/// or proven stage-50+ Legends' Guild entry from `PrereqCatalog`'s
/// `legends:guild-access` gate (`legends_door.rs2:6`).
fn quest_admitted(
    quest: &str,
    state: &WorldState,
    selected: Option<&api::game_data::SelectedGameData>,
) -> bool {
    let catalog = selected.and_then(api::game_data::SelectedGameData::try_prereq_steps);
    let identity = selected.and_then(api::game_data::SelectedGameData::quest_identity);
    quest_admitted_with_catalog(quest, state, catalog.as_deref(), identity)
}

fn quest_admitted_with_catalog(
    quest: &str,
    state: &WorldState,
    catalog: Option<&api::prereq_steps::PrereqCatalog>,
    identity: Option<&api::game_data::QuestIdentityFacts>,
) -> bool {
    if state.quests.contains(quest) {
        return true;
    }
    let Some((display, window)) = catalog
        .zip(identity)
        .and_then(|(c, i)| api::prereq_steps::legends_guild_access_gate(c, i))
    else {
        return false;
    };
    if !quest.eq_ignore_ascii_case(display) {
        return false;
    }
    let gate = api::selected::QuestGate::Window(window.clone());
    state
        .quest_evidence
        .as_ref()
        .is_some_and(|evidence| evidence.test(&gate) == api::selected::Truth::True)
}
/// Candidate rows over a ground stand pool, in `eligible` order. A row with no
/// stand tile gets no target. A row with `Unknown` coverage is counted: its
/// kept stands still route, but no result over the pick is proof, because a
/// stand may be missing (outside the bake, or dropped by the row cap).
/// Returns the count of target tiles and the count of unjudged rows.
fn ground_candidates(
    stands: &nav_planner::service_pick::RowStands,
    eligible: &[u16],
    order: &mut Vec<BankCandidate>,
) -> Result<(usize, u16), ServicePickOutcome> {
    let mut target_count = 0usize;
    let mut unjudged = 0u16;
    for &index in eligible {
        if usize::from(index) >= stands.rows() {
            return Err(ServicePickOutcome::NotSettled);
        }
        if stands.coverage(index) == nav_planner::service_pick::StandCoverage::Unknown {
            unjudged = unjudged.saturating_add(1);
        }
        let access = stands.access(index);
        if access.is_empty() {
            continue;
        }
        target_count = target_count
            .checked_add(access.len())
            .ok_or(ServicePickOutcome::NotSettled)?;
        order.push(BankCandidate {
            index: usize::from(index),
            access: None,
        });
    }
    Ok((target_count, unjudged))
}

/// The result of a service pick whose eligible rows gave no target tile. With
/// every row judged, no row is usable. A row of unknown stand coverage may be
/// usable, so the absence is not proven.
pub(crate) fn no_target_outcome(unjudged: u16) -> ServicePickOutcome {
    if unjudged == 0 {
        ServicePickOutcome::NoCandidate
    } else {
        ServicePickOutcome::NoPath {
            unresolved: None,
            unjudged,
        }
    }
}

fn collect_bank_service_rows(
    world: &NavWorld,
    facts: &Arc<NamedBankFacts>,
    request: &ServicePickRequest,
    order: &mut Vec<BankCandidate>,
    target_count: &mut usize,
) -> Result<(), ServicePickOutcome> {
    for &index in request.eligible.iter() {
        let bank_index = usize::from(index);
        let Some(bank) = facts.banks().get(bank_index) else {
            return Err(ServicePickOutcome::NotSettled);
        };
        if !bank.routable {
            continue;
        }
        let Some((tiles, access)) = native_bank_access(world, *bank) else {
            continue;
        };
        *target_count = target_count
            .checked_add(tiles.len())
            .ok_or(ServicePickOutcome::NotSettled)?;
        order.push(BankCandidate {
            index: bank_index,
            access: Some((tiles, access)),
        });
    }
    Ok(())
}

fn collect_shop_service_rows(
    facts: &Arc<api::service_pick::ShopKeeperFacts>,
    request: &ServicePickRequest,
    order: &mut Vec<BankCandidate>,
    target_count: &mut usize,
) -> Result<(), ServicePickOutcome> {
    for &index in request.eligible.iter() {
        let row_index = usize::from(index);
        let Some(row) = facts.rows().get(row_index) else {
            return Err(ServicePickOutcome::NotSettled);
        };
        if row.index != index {
            return Err(ServicePickOutcome::NotSettled);
        }
        let access = row.access();
        if access.is_empty() {
            continue;
        }
        *target_count = target_count
            .checked_add(access.len())
            .ok_or(ServicePickOutcome::NotSettled)?;
        order.push(BankCandidate {
            index: row_index,
            access: None,
        });
    }
    Ok(())
}

fn collect_ground_service_rows(
    world: &NavWorld,
    data: &Arc<api::game_data::SelectedGameData>,
    request: &ServicePickRequest,
    order: &mut Vec<BankCandidate>,
    target_count: &mut usize,
    rows: &mut ServiceRows,
) -> Result<(), ServicePickOutcome> {
    let stands = world.ground_stands(data);
    if stands.rows() != data.obj_spawns().len() {
        return Err(ServicePickOutcome::NotSettled);
    }
    (*target_count, rows.unjudged) = ground_candidates(stands, &request.eligible, order)?;
    rows.ground_stands = Some(Arc::clone(stands));
    Ok(())
}

pub(crate) fn service_candidates(
    world: &NavWorld,
    request: &ServicePickRequest,
) -> Result<(BankCandidates, ServiceRows), ServicePickOutcome> {
    if request.kind != request.facts.kind() {
        return Err(ServicePickOutcome::NotSettled);
    }
    let mut order = Vec::new();
    order
        .try_reserve_exact(request.eligible.len())
        .map_err(|_| ServicePickOutcome::NotSettled)?;
    let mut target_count = 0usize;
    let mut rows = ServiceRows::default();
    match &request.facts {
        ServiceFacts::Bank(facts) => {
            collect_bank_service_rows(world, facts, request, &mut order, &mut target_count)?;
        }
        ServiceFacts::ShopKeeper(facts) => {
            collect_shop_service_rows(facts, request, &mut order, &mut target_count)?;
        }
        ServiceFacts::GroundSpawn(data) => {
            collect_ground_service_rows(
                world,
                data,
                request,
                &mut order,
                &mut target_count,
                &mut rows,
            )?;
        }
    }
    Ok((
        BankCandidates {
            order,
            target_count,
        },
        rows,
    ))
}

#[cfg(test)]
#[path = "candidates_tests.rs"]
mod candidates_tests;
