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

pub(super) use actors::actor_observation;
pub use actors::{attacked_by_player, PLAYER_FACE_BASE};
pub use inventory::cache_held_ops;
pub(super) use inventory::tab_inv_component;
pub(super) use menu::menu_entries;
pub(super) use scene::loc_dirty_bits;

pub(super) struct InvMove {
    pub(super) iface_changed: bool,
    pub(super) dirty: Vec<i32>,
    pub(super) full: bool,
    pub(super) moved: bool,
}

pub(super) fn inv_move(gate: &InvIfaceGate, client: &Client, inv_session_current: bool) -> InvMove {
    if !inv_session_current {
        return InvMove {
            iface_changed: false,
            dirty: Vec::new(),
            full: false,
            moved: false,
        };
    }
    let iface_changed = client.gens.iface != gate.iface;
    let inv_changed = client.gens.inv != gate.inv;
    let dirty = if inv_changed {
        client
            .inventory_packet_states_since(gate.inv)
            .map(|(component, _)| component)
            .collect()
    } else {
        Vec::new()
    };
    let full = iface_changed
        || (inv_changed && (dirty.is_empty() || client.gens.inv != gate.inv + dirty.len() as u64));
    InvMove {
        iface_changed,
        dirty,
        full,
        moved: iface_changed || inv_changed,
    }
}

pub(super) fn advance_gate(gate: &mut InvIfaceGate, client: &Client) {
    gate.iface = client.gens.iface;
    gate.inv = client.gens.inv;
}

pub(super) fn inv_dirty_for(move_: &InvMove, components: &[i32]) -> bool {
    move_.dirty.iter().any(|dirty| components.contains(dirty))
}

pub(super) fn track(world: u64, tracked: &mut u64) -> bool {
    if *tracked == world {
        return false;
    }
    *tracked = world;
    true
}

fn write_row<T>(rows: &mut Vec<T>, at: usize, make: impl FnOnce(Option<&mut T>) -> T) {
    match rows.get_mut(at) {
        Some(row) => {
            let fresh = make(Some(&mut *row));
            *row = fresh;
        }
        None => rows.push(make(None)),
    }
}

fn copy_text(dst: &mut Option<String>, src: Option<&str>) {
    match (dst.as_mut(), src) {
        (Some(buffer), Some(text)) => {
            buffer.clear();
            buffer.push_str(text);
        }
        _ => *dst = src.map(str::to_owned),
    }
}

fn copy_actions(dst: &mut Vec<Option<String>>, src: &[Option<String>]) {
    dst.truncate(src.len());
    for (slot, action) in dst.iter_mut().zip(src.iter()) {
        copy_text(slot, action.as_deref());
    }
    for action in src.iter().skip(dst.len()) {
        dst.push(action.clone());
    }
}

#[derive(Default)]
struct ActorText {
    name: Option<String>,
    actions: Vec<Option<String>>,
    overhead_text: Option<String>,
}

impl ActorText {
    fn fill(
        mut self,
        name: Option<&str>,
        actions: &[Option<String>],
        overhead: Option<&str>,
    ) -> Self {
        copy_text(&mut self.name, name);
        copy_actions(&mut self.actions, actions);
        copy_text(&mut self.overhead_text, overhead);
        self
    }
}

fn local_world_tile(client: &Client) -> Option<(i32, i32)> {
    client.local_player.as_ref().map(|lp| {
        (
            client.map_build_base_x + lp.route_x[0],
            client.map_build_base_z + lp.route_z[0],
        )
    })
}

fn entity_world_tile(entity: &ClientEntity, base: (i32, i32), level: i32) -> WorldTile {
    WorldTile {
        x: base.0 + (entity.x - entity.size * 64) / 128,
        z: base.1 + (entity.z - entity.size * 64) / 128,
        level,
    }
}

fn entity_network_tile(entity: &ClientEntity, base: (i32, i32), level: i32) -> WorldTile {
    WorldTile {
        x: base.0 + entity.route_x[0],
        z: base.1 + entity.route_z[0],
        level,
    }
}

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

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn children_of(com: &IfType) -> &[i32] {
    com.children.as_deref().unwrap_or_default()
}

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

fn component_slot_count(client: &Client, com_id: i32) -> i32 {
    let Some(com) = client.if_(com_id as usize) else {
        return 0;
    };
    com.link_obj_type.as_ref().map_or(0, |ids| ids.len() as i32)
}

fn item_def_view(cache: &Cache, id: i32) -> ItemDefView {
    let mut def = match cache.objs.get(id as usize) {
        Some(o) => item_def_from_obj(o),
        None => item_def_from_obj(&ObjType::default()),
    };
    def.id = id;
    def
}
