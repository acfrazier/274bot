//! Borrowed vendor candidates and bounded acquisition diagnostics.
//!
//! Pinned `keepers.npc` config/`owned_shop` joins supply identity; selected NPC
//! placements supply footprints. Display names never select a keeper. The host
//! searches the complete eligible domain; air order is only an equal-cost tie.

use super::{Looked, VendorOutcome, VendorTried};
use api::game_data::SelectedGameData;
use api::service_pick::{ResolvedShopKeeper, ServiceCandidate, ShopKeeperFacts};
use api::snapshot::WorldTile;
use std::sync::Arc;

/// The placements of `item_id` that `allowed` admits, in the routed order.
fn allowed_candidates<'a>(
    facts: &'a ShopKeeperFacts,
    data: &'a SelectedGameData,
    item_id: i32,
    members: bool,
    allowed: &'a impl Fn(&ResolvedShopKeeper) -> bool,
) -> impl Iterator<Item = ServiceCandidate<'a>> + 'a {
    facts
        .candidates_for(data, item_id, members)
        .filter(|candidate| allowed(&facts.rows()[usize::from(candidate.index)]))
}

/// Build the one retained index list for a vendor request.
///
/// Pinned item membership and non-empty validated access filter candidates.
/// `allowed` restricts explicit keeper identity or exhausted stock, never
/// area-entry eligibility. Membership, quest and skill entry gates belong to
/// the complete routed search. Access rings remain borrowed from shared world
/// facts. The exact-length collection makes one `Arc<[u16]>` allocation;
/// sorting it in place allocates nothing and never pages the routed domain.
pub fn eligible_indices(
    facts: &ShopKeeperFacts,
    data: &SelectedGameData,
    item_id: i32,
    members: bool,
    from: WorldTile,
    allowed: impl Fn(&ResolvedShopKeeper) -> bool,
) -> Arc<[u16]> {
    let count = allowed_candidates(facts, data, item_id, members, &allowed).count();
    let mut candidates = allowed_candidates(facts, data, item_id, members, &allowed);
    let mut indices: Arc<[u16]> = (0..count)
        .map(|_| candidates.next().expect("counted vendor candidate").index)
        .collect();
    Arc::get_mut(&mut indices)
        .expect("fresh vendor index list")
        .sort_unstable_by_key(|&index| {
            let tile = facts.rows()[usize::from(index)].tile;
            (
                tile.level != from.level,
                (tile.x - from.x).abs().max((tile.z - from.z).abs()),
                index,
            )
        });
    indices
}

/// Remove exhausted placement identities without confusing repeated keeper
/// types at different shops.
pub(crate) fn exclude_placements(eligible: &[u16], excluded: &[u16]) -> Arc<[u16]> {
    let count = eligible
        .iter()
        .filter(|index| !excluded.contains(index))
        .count();
    let mut remaining = eligible
        .iter()
        .copied()
        .filter(|index| !excluded.contains(index));
    (0..count)
        .map(|_| remaining.next().expect("counted eligible placement"))
        .collect()
}

/// The keeper type of the placement at `index`, when the row is posted.
fn keeper_at(facts: &ShopKeeperFacts, index: u16) -> Option<i32> {
    facts
        .rows()
        .get(usize::from(index))
        .map(|row| row.keeper.keeper_id)
}

pub(super) fn record_domain(
    facts: &ShopKeeperFacts,
    eligible: &[u16],
    looked: &mut Looked,
    outcome: VendorOutcome,
) {
    for (position, &index) in eligible.iter().enumerate() {
        let Some(row) = facts.rows().get(usize::from(index)) else {
            continue;
        };
        let keeper_id = row.keeper.keeper_id;
        if eligible[..position]
            .iter()
            .any(|&prior| keeper_at(facts, prior) == Some(keeper_id))
        {
            continue;
        }
        record_vendor(looked, keeper_id, outcome);
    }
}

pub(crate) fn record_vendor(looked: &mut Looked, keeper_id: i32, outcome: VendorOutcome) {
    if let Some(prior) = looked
        .vendors
        .iter_mut()
        .flatten()
        .find(|prior| prior.keeper_id == keeper_id)
    {
        prior.outcome = outcome;
    } else if let Some(slot) = looked.vendors.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(VendorTried { keeper_id, outcome });
    } else {
        looked.more_vendors = looked.more_vendors.saturating_add(1);
    }
}
