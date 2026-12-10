use super::*;

#[path = "npc_377.rs"]
mod npc_377;
pub(crate) use npc_377::menu_form as npc_menu_form;

mod actors;
mod bank;
mod chat;
mod inventory;
mod menu;
mod player;
mod scene;
mod trade;
mod widgets;

pub use actors::{actor_observation, attacked_by_player, PLAYER_FACE_BASE};
pub(super) use bank::BankInvSession;
pub use inventory::{cache_held_ops, tab_inv_component};
pub use menu::menu_entries;
pub(super) use scene::{empty_loc_model_stamp, loc_dirty_bits, LocRows, ProjectionDefCache};

/// The two-counter gate of the item-bearing iface families: rebuild when
/// either the iface or the inv gen moved (component ids on the iface gen,
/// TYPE_INV slot data on the inv gen).
#[derive(Default, Clone, Copy)]
pub(super) struct InvIfaceGate {
    pub(super) iface: u64,
    pub(super) inv: u64,
}

impl InvIfaceGate {
    fn moved(&mut self, client: &Client, inv_session_current: bool) -> bool {
        if !inv_session_current {
            return false;
        }
        let moved = client.gens.iface != self.iface || client.gens.inv != self.inv;
        self.iface = client.gens.iface;
        self.inv = client.gens.inv;
        moved
    }
}

pub(super) fn track(world: u64, tracked: &mut u64) -> bool {
    if *tracked == world {
        return false;
    }
    *tracked = world;
    true
}

/// Overwrite row `at` of `rows`, or append it. `make` receives the old row
/// so the new one can reuse its text buffers; steady rebuilds then copy
/// unchanged names and ops without allocating.
fn write_row<T>(rows: &mut Vec<T>, at: usize, make: impl FnOnce(Option<&mut T>) -> T) {
    match rows.get_mut(at) {
        Some(row) => {
            let fresh = make(Some(&mut *row));
            *row = fresh;
        }
        None => rows.push(make(None)),
    }
}

/// Copy `src` into `dst`, reusing `dst`'s buffer when both hold text.
fn copy_text(dst: &mut Option<String>, src: Option<&str>) {
    match (dst.as_mut(), src) {
        (Some(buffer), Some(text)) => {
            buffer.clear();
            buffer.push_str(text);
        }
        _ => *dst = src.map(str::to_owned),
    }
}

/// An actor row's text, taken from its previous row for reuse.
#[derive(Default)]
struct ActorText {
    name: Option<String>,
    actions: Vec<Option<String>>,
    overhead_text: Option<String>,
}

impl ActorText {
    /// Refill the kept buffers from the current definition and entity.
    fn fill(
        mut self,
        name: Option<&str>,
        actions: &[Option<String>],
        overhead: Option<&str>,
    ) -> Self {
        copy_text(&mut self.name, name);
        actions.clone_into(&mut self.actions);
        copy_text(&mut self.overhead_text, overhead);
        self
    }
}

/// The local player's world tile `(x, z)` from the live client (build
/// base + route head); `None` before the first `PLAYER_INFO`.
fn local_world_tile(client: &Client) -> Option<(i32, i32)> {
    client.local_player.as_ref().map(|lp| {
        (
            client.map_build_base_x + lp.route_x[0],
            client.map_build_base_z + lp.route_z[0],
        )
    })
}

fn chebyshev(ax: i32, az: i32, bx: i32, bz: i32) -> i32 {
    (ax - bx).abs().max((az - bz).abs())
}

/// The absolute world tile of an entity: its scene-local pixel coords
/// (`route * 128 + size * 64`) un-scaled by 128 and offset by the build
/// base, so every actor view is in the same world-tile space as the local
/// player's tile.
fn entity_world_tile(entity: &ClientEntity, base: (i32, i32), level: i32) -> WorldTile {
    WorldTile {
        x: base.0 + (entity.x - entity.size * 64) / 128,
        z: base.1 + (entity.z - entity.size * 64) / 128,
        level,
    }
}

/// Path-head network SW: build base plus `route[0]`. Independent of rendered
/// pixel `x`/`z` (those stay mid-route until rest pose).
fn entity_network_tile(entity: &ClientEntity, base: (i32, i32), level: i32) -> WorldTile {
    WorldTile {
        x: base.0 + entity.route_x[0],
        z: base.1 + entity.route_z[0],
        level,
    }
}

/// Projectile sources are encoded as scene-local tile centers in pixel space.
fn projectile_source_tile(src_x: i32, src_z: i32, level: i32, base: (i32, i32)) -> WorldTile {
    WorldTile {
        x: base.0 + (src_x - 64) / 128,
        z: base.1 + (src_z - 64) / 128,
        level,
    }
}

fn player_weapon(appearance: &[u16; 12]) -> Option<i32> {
    let encoded = i32::from(appearance[3]);
    (encoded >= 0x200).then_some(encoded - 0x200)
}

/// `Some(s)` for a non-empty string (iface strings are empty when unset).
fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// A component's children list, empty when it has none.
fn children_of(com: &IfType) -> &[i32] {
    com.children.as_deref().unwrap_or_default()
}

/// Depth-first search for a TYPE_INV component satisfying `accept` under
/// `root_id` (m8aq `findInvComponentIn`).
fn find_inv_component<F>(client: &Client, root_id: i32, accept: F) -> Option<i32>
where
    F: Fn(&IfType) -> bool,
{
    let mut queue = vec![root_id];
    while let Some(id) = queue.pop() {
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.r#type == ComponentType::TYPE_INV && accept(&com) {
            return Some(id);
        }
        queue.extend(children_of(&com));
    }
    None
}

/// The slot count of iface component `com_id` (`link_obj_type` length;
/// 0 when the component is absent or carries no slot table).
fn component_slot_count(client: &Client, com_id: i32) -> i32 {
    let Some(com) = client.if_(com_id as usize) else {
        return 0;
    };
    com.link_obj_type.as_ref().map_or(0, |ids| ids.len() as i32)
}

/// The obj's definition view via Task 1's mapping. An unloaded obj id
/// reads the `ObjType` defaults with the requested id (the m8aq
/// `ObjType.list` dummy type).
fn item_def_view(cache: &Cache, id: i32) -> ItemDefView {
    let mut def = match cache.objs.get(id as usize) {
        Some(o) => ItemDefView::from_obj(o),
        None => ItemDefView::from_obj(&ObjType::default()),
    };
    def.id = id;
    def
}
