use super::identity::held_row_matches;
use super::wire::{PackCandidate, PackNameError, PackRow, ShopCandidate, ShopNameError, ShopRow};
use crate::snapshot::{GameSnapshot, ItemContainer, ItemView};

/// Whether a posted row's display name equals the trimmed, ASCII case-folded
/// wanted name without allocating.
fn shop_name_matches(item: &ItemView, wanted: &str) -> bool {
    item.def.name.as_deref().is_some_and(|n| {
        let trimmed = n.trim();
        if trimmed.is_ascii() && wanted.is_ascii() {
            trimmed.eq_ignore_ascii_case(wanted)
        } else {
            trimmed
                .chars()
                .flat_map(char::to_lowercase)
                .eq(wanted.chars().flat_map(char::to_lowercase))
        }
    })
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
    let wanted = name.trim();
    let mut first: Option<&ItemView> = None;
    let mut ambiguous: Vec<ShopCandidate> = Vec::new();
    for it in rows {
        if !shop_name_matches(it, wanted) {
            continue;
        }
        match first {
            None => first = Some(it),
            Some(prev) => {
                if ambiguous.is_empty() {
                    ambiguous.push(ShopCandidate {
                        id: prev.def.id,
                        name: prev.def.name.clone().unwrap_or_default(),
                        slot: prev.slot,
                        component: prev.component_id,
                    });
                }
                ambiguous.push(ShopCandidate {
                    id: it.def.id,
                    name: it.def.name.clone().unwrap_or_default(),
                    slot: it.slot,
                    component: it.component_id,
                });
            }
        }
    }
    if !ambiguous.is_empty() {
        return Err(ShopNameError::Ambiguous(ambiguous.into()));
    }
    first
        .map(|only| ShopRow {
            id: only.def.id,
            slot: only.slot,
            component: only.component_id,
        })
        .ok_or(ShopNameError::NoMatch)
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
    let wanted = name.trim();
    let mut first: Option<&ItemView> = None;
    let mut ambiguous: Vec<PackCandidate> = Vec::new();
    for item in snapshot.inventory().iter() {
        if !shop_name_matches(item, wanted) {
            continue;
        }
        match first {
            None => first = Some(item),
            Some(prev) if prev.def.id == item.def.id => {}
            Some(prev) => {
                if ambiguous.is_empty() {
                    ambiguous.push(PackCandidate {
                        id: prev.def.id,
                        name: prev.def.name.clone().unwrap_or_default(),
                        slot: prev.slot,
                    });
                }
                if !ambiguous.iter().any(|c| c.id == item.def.id) {
                    ambiguous.push(PackCandidate {
                        id: item.def.id,
                        name: item.def.name.clone().unwrap_or_default(),
                        slot: item.slot,
                    });
                }
            }
        }
    }
    if !ambiguous.is_empty() {
        return Err(PackNameError::Ambiguous(ambiguous.into()));
    }
    first
        .map(|only| PackRow {
            id: only.def.id,
            slot: only.slot,
        })
        .ok_or(PackNameError::NoMatch)
}
