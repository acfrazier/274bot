//! The compact equipment grid the editors draw and the labels they call
//! each worn slot.

use api::loadout::WornSlot;

/// The compact equipment grid the editors draw, five rows of three columns;
/// `None` is a spacer.
pub static WORN_LAYOUT: [[Option<WornSlot>; 3]; 5] = [
    [None, Some(WornSlot::Hat), None],
    [
        Some(WornSlot::Back),
        Some(WornSlot::Front),
        Some(WornSlot::Quiver),
    ],
    [
        Some(WornSlot::RightHand),
        Some(WornSlot::Torso),
        Some(WornSlot::LeftHand),
    ],
    [None, Some(WornSlot::Legs), None],
    [
        Some(WornSlot::Hands),
        Some(WornSlot::Feet),
        Some(WornSlot::Ring),
    ],
];

/// What the editors call a worn slot.
pub fn worn_slot_label(slot: WornSlot) -> &'static str {
    match slot {
        WornSlot::Hat => "Hat",
        WornSlot::Back | WornSlot::Front => gear_slot_label(slot),
        WornSlot::RightHand => "Weapon",
        WornSlot::Torso => "Body",
        WornSlot::LeftHand => "Shield",
        WornSlot::Legs => "Legs",
        WornSlot::Hands => "Hands",
        WornSlot::Feet => "Feet",
        WornSlot::Ring => "Ring",
        WornSlot::Quiver => "Quiver",
    }
}

/// The label of the two gear slots the editors rename.
fn gear_slot_label(slot: WornSlot) -> &'static str {
    match slot {
        WornSlot::Back => "Cape",
        WornSlot::Front => "Amulet",
        _ => "Cape",
    }
}
