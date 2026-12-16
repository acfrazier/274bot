//! Script-side Ent lookup over a caller-supplied NPC list.
//!
//! Ent identity (ids, lifetime) is revision-independent and stays shared in
//! `api::ent`; this helper answers "is an Ent standing on this tile" from the
//! supplied rows only. It never scans the posted scene or copies the world,
//! and it is not the guardian `tree spirit` evade.

use api::ent::is_ent_npc_id;
use api::snapshot::WorldTile;

/// True when a supplied NPC row is an Ent standing on `tile`.
///
/// Uses the caller-supplied `(id, tile)` list only. Does not read the
/// current posted scene or copy the world.
pub fn ent_npc_on_tile<I>(npcs: I, tile: WorldTile) -> bool
where
    I: IntoIterator<Item = (i32, WorldTile)>,
{
    npcs.into_iter()
        .any(|(id, npc_tile)| is_ent_npc_id(id) && npc_tile == tile)
}
