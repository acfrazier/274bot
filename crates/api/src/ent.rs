//! Host-owned Ent NPC identity facts.
//!
//! Public contract is revision-independent across supported 274/289 game data.
//! `npc.pack` maps 444..=452 to `macro_ent_*` and 453 to `suit_of_armour` on
//! both revisions. Lifetime 60 is the `npc_add(..., 60)` / `loc_del(60)`
//! duration in `scripts/macro events/scripts/woodcutting/macro_event_ent.rs2`
//! on both revisions. Generated `SelectedGameData` item rows do not carry NPC
//! ids; these constants are the public binding, not a copied JS table.
//!
//! The supplied-array tile lookup is script behavior and lives in
//! `script::ent`; this module stays the shared identity contract.

/// Ent NPC type ids from selected `npc.pack` (`macro_ent_tree1`..=`macro_ent_magic`).
/// 453 is `suit_of_armour` and is not an Ent.
pub const ENT_NPC_IDS: &[i32] = &[444, 445, 446, 447, 448, 449, 450, 451, 452];

/// First id after the Ent pack; `suit_of_armour` on both selected caches.
pub const SUIT_OF_ARMOUR_NPC_ID: i32 = 453;

/// Ent despawn duration in ticks (`npc_add` duration in `macro_event_ent.rs2`).
pub const ENT_LIFE_TICKS: i32 = 60;

/// True when `id` is one of the selected-cache Ent NPC types.
pub fn is_ent_npc_id(id: i32) -> bool {
    ENT_NPC_IDS.contains(&id)
}
