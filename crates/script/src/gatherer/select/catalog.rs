//! Catalog lookups for gathering methods, spots and targets, and the plan a
//! chosen placement produces.

use super::candidate::Pick;
use super::region::fishing_spot_eligible;
use super::{TargetPlan, MAX_PRODUCTS};
use crate::gatherer::area::WorkArea;
use api::gather_methods::{
    known_rows, AccessPolicy, GatherCatalog, GatherMethod, GatherSkill, GatherSpot, TargetClass,
};
use api::selected::{EntityId, Knowledge, Truth};
use api::snapshot::NpcView;
use std::sync::Arc;

pub(super) fn complete_spots(method: &GatherMethod) -> Option<&[GatherSpot]> {
    match &method.spots {
        Knowledge::Known(spots) => Some(spots),
        Knowledge::Partial { .. } | Knowledge::Unknown(_) => None,
    }
}

pub(super) fn known_resource_target(method: &GatherMethod, entity: EntityId) -> bool {
    let Some(targets) = known_targets(method) else {
        return false;
    };
    targets.iter().any(|target| {
        target.entity == entity
            && target.class == TargetClass::Resource
            && matches!(target.respawn, Knowledge::Known(_))
    })
}

pub(super) fn npc_type_id(npc: &NpcView) -> Option<i32> {
    i32::try_from(npc.r#type?).ok()
}

pub(super) fn access_allowed(
    catalog: &GatherCatalog,
    method: &GatherMethod,
    spot: &GatherSpot,
    policy: AccessPolicy,
) -> bool {
    match catalog.access(method, spot) {
        Ok(Truth::True) => true,
        Ok(Truth::Unknown) => policy == AccessPolicy::Possible,
        Ok(Truth::False) | Err(_) => false,
    }
}

pub(super) fn known_targets(method: &GatherMethod) -> Option<&[api::gather_methods::GatherTarget]> {
    match &method.targets {
        Knowledge::Known(rows) => Some(rows),
        Knowledge::Partial { known, .. } => Some(known),
        Knowledge::Unknown(_) => None,
    }
}

pub(super) fn respawn_max(method: &GatherMethod, spot: &GatherSpot) -> u32 {
    let Some(targets) = known_targets(method) else {
        return 0;
    };
    let Some(target) = targets.iter().find(|target| {
        target.entity == spot.entity && matches!(target.respawn, Knowledge::Known(_))
    }) else {
        return 0;
    };
    let Knowledge::Known(Some(fact)) = &target.respawn else {
        return 0;
    };
    let Knowledge::Known(scale) = &fact.scale else {
        return 0;
    };
    scale.max_ticks
}

/// Eligible fishing placements of `method` in the work area with a known
/// resource target; `None` when the method's placements are not complete.
pub(super) fn fishing_pass_spots(
    method: &GatherMethod,
    area: WorkArea,
) -> Option<impl Iterator<Item = &GatherSpot>> {
    Some(complete_spots(method)?.iter().filter(move |spot| {
        fishing_spot_eligible(spot, area) && known_resource_target(method, spot.entity)
    }))
}

pub(super) fn make_plan(catalog: &GatherCatalog, pick: &Pick<'_>, skill_stat: i32) -> TargetPlan {
    let method = pick.method;
    let spot = pick.spot;
    let (op_slot, op_label) = catalog.op(method).ok().flatten().unwrap_or((1, "Mine"));
    let _ = op_slot;
    let mut products = [0; MAX_PRODUCTS];
    let mut products_len = 0;
    for product in known_rows(&method.products).iter() {
        if products_len == MAX_PRODUCTS {
            break;
        }
        if !products[..products_len].contains(&product.item) {
            products[products_len] = product.item;
            products_len += 1;
        }
    }
    if method.skill == GatherSkill::Mining {
        for &gem in catalog.incidental_gem_ids() {
            if products_len == MAX_PRODUCTS {
                break;
            }
            if !products[..products_len].contains(&gem) {
                products[products_len] = gem;
                products_len += 1;
            }
        }
    }
    let alias = catalog
        .alias(spot.entity)
        .or_else(|| catalog.alias(target_entity(method)))
        .unwrap_or(method.id.0.as_ref());
    TargetPlan {
        entity: spot.entity,
        tile: pick.tile,
        op: Arc::from(op_label),
        alias: Arc::from(alias),
        products,
        products_len: products_len as u8,
        skill_stat,
        method_index: pick.method_index,
        npc_index: pick.npc_index,
    }
}

pub(super) fn target_entity(method: &GatherMethod) -> EntityId {
    known_targets(method)
        .and_then(|rows| rows.first())
        .map_or(EntityId::Loc(-1), |target| target.entity)
}
