//! Who and what the viewport's pick shapes name: the names, menu actions and
//! tiles of the scene's actors, ground items and nearby locs, copied out of
//! the snapshot with the scene so a click needs no snapshot.

use api::snapshot::{GameSnapshot, LocLayer, LocView, WorldTile};
use frontend_core::OpRef;

use super::project::TILE;

/// Locs within this many tiles of the player (with a menu action) are
/// pickable; the cap keeps a crowded scene bounded.
pub const LOC_PICK_TILES: i32 = 16;
pub const MAX_LOC_ENTRIES: usize = 256;
/// The client's menu slots a target offers.
const OPERATIONS: usize = 5;
/// Pick heights of a loc by layer, scene units.
const HEIGHT_TALL: f32 = 160.0;
const HEIGHT_FLAT: f32 = 64.0;

/// One pickable thing: what the minimenu and the Bot tab say about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub target: OpRef,
    pub name: String,
    /// The usable menu actions with their 1-based slots, in menu order.
    pub ops: Vec<(u8, String)>,
    pub tile: WorldTile,
    /// A loc's description, for Examine.
    pub note: Option<String>,
}

/// A loc's footprint for picking: its south-west corner and extent in scene
/// units, and how tall to pick it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocBox {
    pub target: OpRef,
    pub x: f32,
    pub z: f32,
    pub width: f32,
    pub length: f32,
    pub height: f32,
}

#[derive(Default)]
pub struct Book {
    pub entries: Vec<Entry>,
    pub locs: Vec<LocBox>,
    /// The ground items' targets, in the order of the scene's items.
    pub items: Vec<OpRef>,
}

impl Book {
    pub fn entry(&self, target: OpRef) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.target == target)
    }

    /// Copy the names and actions of what is on `level` round `here`. The
    /// entries a previous fill left are written over in place, so a steady
    /// scene copies without allocating.
    pub fn fill(&mut self, snapshot: &GameSnapshot, base: (i32, i32), here: WorldTile) {
        self.locs.clear();
        self.items.clear();
        let mut filled = 0;
        let level = here.level;
        for npc in snapshot.npcs().iter().filter(|npc| npc.tile.level == level) {
            let target = OpRef::Npc {
                index: npc.index as i32,
                type_id: npc.r#type.map(|id| id as i32),
            };
            let name = npc.name.as_deref();
            self.write(&mut filled, target, name, "NPC", &npc.actions, npc.tile)
                .note = None;
        }
        for player in snapshot
            .players()
            .iter()
            .filter(|player| player.actor.tile.level == level)
        {
            let target = OpRef::Player {
                index: player.index as i32,
            };
            let actor = &player.actor;
            let name = actor.name.as_deref();
            self.write(
                &mut filled,
                target,
                name,
                "Player",
                &actor.actions,
                actor.tile,
            )
            .note = None;
        }
        for item in snapshot
            .ground_items()
            .iter()
            .filter(|item| item.tile.level == level)
        {
            let target = OpRef::GroundItem {
                id: item.def.id,
                x: item.tile.x,
                z: item.tile.z,
            };
            self.items.push(target);
            let name = item.def.name.as_deref();
            self.write(&mut filled, target, name, "Item", &item.actions, item.tile)
                .note = None;
        }
        self.fill_locs(&mut filled, snapshot.locs(), base, here);
        self.entries.truncate(filled);
    }

    fn fill_locs(
        &mut self,
        filled: &mut usize,
        locs: &[LocView],
        base: (i32, i32),
        here: WorldTile,
    ) {
        let mut taken = 0;
        for loc in locs.iter().filter(|loc| loc.tile.level == here.level) {
            let near =
                (loc.tile.x - here.x).abs().max((loc.tile.z - here.z).abs()) <= LOC_PICK_TILES;
            if !near
                || !loc.actions.iter().any(|action| usable(action.as_deref()))
                || taken == MAX_LOC_ENTRIES
            {
                continue;
            }
            taken += 1;
            let target = OpRef::Loc {
                typecode: loc.typecode,
                x: loc.tile.x,
                z: loc.tile.z,
            };
            let name = loc.name.as_deref();
            self.write(filled, target, name, "Object", &loc.actions, loc.tile)
                .note
                .clone_from(&loc.description);
            self.locs.push(LocBox {
                target,
                x: (loc.tile.x - base.0) as f32 * TILE,
                z: (loc.tile.z - base.1) as f32 * TILE,
                width: loc.footprint_width.max(1) as f32 * TILE,
                length: loc.footprint_length.max(1) as f32 * TILE,
                height: match loc.layer {
                    LocLayer::Wall | LocLayer::Ground => HEIGHT_TALL,
                    LocLayer::WallDecoration | LocLayer::GroundDecoration => HEIGHT_FLAT,
                },
            });
        }
    }

    /// Entry `*filled` (reused, or new past the end) with the target, name,
    /// usable actions and tile written; the caller sets its note.
    fn write(
        &mut self,
        filled: &mut usize,
        target: OpRef,
        name: Option<&str>,
        fallback: &str,
        actions: &[Option<String>],
        tile: WorldTile,
    ) -> &mut Entry {
        if *filled == self.entries.len() {
            self.entries.push(Entry {
                target,
                name: String::new(),
                ops: Vec::new(),
                tile,
                note: None,
            });
        }
        let entry = &mut self.entries[*filled];
        *filled += 1;
        entry.target = target;
        entry.tile = tile;
        entry.name.clear();
        entry.name.push_str(name.map_or(fallback, str::trim));
        let usable_ops = actions
            .iter()
            .take(OPERATIONS)
            .enumerate()
            .filter_map(|(slot, action)| Some((slot as u8 + 1, action.as_deref()?)))
            .filter(|(_, action)| usable(Some(action)));
        let mut count = 0;
        for (slot, action) in usable_ops {
            match entry.ops.get_mut(count) {
                Some(op) => {
                    op.0 = slot;
                    op.1.clear();
                    op.1.push_str(action.trim());
                }
                None => entry.ops.push((slot, action.trim().to_owned())),
            }
            count += 1;
        }
        entry.ops.truncate(count);
        entry
    }
}

/// The client's rule for a menu slot that offers something: not empty and
/// not the hidden marker.
fn usable(action: Option<&str>) -> bool {
    action.is_some_and(|text| {
        let text = text.trim();
        !text.is_empty() && !text.eq_ignore_ascii_case("hidden")
    })
}
