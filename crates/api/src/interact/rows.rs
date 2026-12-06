use super::identity::held_row_matches;
use super::wire::{PackCandidate, PackNameError, PackRow, ShopCandidate, ShopNameError, ShopRow};
use crate::snapshot::{GameSnapshot, ItemContainer, ItemView};

/// Whether a posted row's display name equals the trimmed, case-folded
/// wanted name.
fn shop_name_matches(item: &ItemView, wanted: &str) -> bool {
    item.def
        .name
        .as_deref()
        .is_some_and(|n| n.trim().to_lowercase() == wanted)
}

/// Resolve `name` in the selected posted shop container to exactly one row.
///
/// The match is the display name (trimmed, ASCII case-folded), the same
/// leniency the old name-only ops had. The result is a [`ShopRow`] identity,
/// never a guess: a name two posted objs share is
/// [`ShopNameError::Ambiguous`] with every candidate named.
pub fn shop_row_by_name(
    snapshot: &GameSnapshot,
    container: ItemContainer,
    name: &str,
) -> Result<ShopRow, ShopNameError> {
    let rows = match container {
        ItemContainer::ShopPlayer => &snapshot.shop().player,
        _ => &snapshot.shop().stock,
    };
    let wanted = name.trim().to_lowercase();
    let candidates: Vec<ShopCandidate> = rows
        .iter()
        .filter(|it| shop_name_matches(it, &wanted))
        .map(|it| ShopCandidate {
            id: it.def.id,
            name: it.def.name.clone().unwrap_or_default(),
            slot: it.slot,
            component: it.component_id,
        })
        .collect();
    match candidates.as_slice() {
        [] => Err(ShopNameError::NoMatch),
        [only] => Ok(ShopRow {
            id: only.id,
            slot: only.slot,
            component: only.component,
        }),
        many => Err(ShopNameError::Ambiguous(many.into())),
    }
}

/// Resolve one held pack row by exact obj id. `slot` selects one row when
/// several hold the same obj; `None` keeps the first row with that id.
///
/// The selector is the obj identity, never the display name: an id (or
/// id/slot pair) no held row matches is [`PackNameError::NoMatch`].
pub fn pack_row_by_id(
    snapshot: &GameSnapshot,
    id: i32,
    slot: Option<i32>,
) -> Result<PackRow, PackNameError> {
    snapshot
        .inventory()
        .iter()
        .find(|it| held_row_matches(it, id, slot))
        .map(|it| PackRow {
            id: it.def.id,
            slot: it.slot,
        })
        .ok_or(PackNameError::NoMatch)
}

/// Resolve `name` in the local player's pack to exactly one held obj.
///
/// The match is the display name (trimmed, ASCII case-folded). A name two
/// held objs share is [`PackNameError::Ambiguous`] with every candidate
/// named; a name none has is [`PackNameError::NoMatch`]. Several rows of
/// the same obj id are one candidate, and its first row names the slot.
pub fn pack_row_by_name(snapshot: &GameSnapshot, name: &str) -> Result<PackRow, PackNameError> {
    let wanted = name.trim().to_lowercase();
    let mut candidates: Vec<PackCandidate> = Vec::new();
    for item in snapshot.inventory().iter() {
        let named = shop_name_matches(item, &wanted);
        if named
            && !candidates
                .iter()
                .any(|candidate| candidate.id == item.def.id)
        {
            candidates.push(PackCandidate {
                id: item.def.id,
                name: item.def.name.clone().unwrap_or_default(),
                slot: item.slot,
            });
        }
    }
    match candidates.as_slice() {
        [] => Err(PackNameError::NoMatch),
        [only] => Ok(PackRow {
            id: only.id,
            slot: only.slot,
        }),
        many => Err(PackNameError::Ambiguous(many.into())),
    }
}
