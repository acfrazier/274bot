//! Build `api::ObjNames` and `api::LocDefs` views from decoded `client::config` tables.

use api::{ItemDefView, LocDefView, LocDefs, ObjNames};
use client::config::{LocType, ObjType};

/// Convert one decoded `ObjType` into an `api::ItemDefView`.
pub fn item_def_from_obj(o: &ObjType) -> ItemDefView {
    ItemDefView {
        id: o.id,
        name: (!o.name.is_empty()).then(|| o.name.clone()),
        stackable: o.stackable,
        members: o.members,
        base_value: o.cost,
        noted: o.certlink != -1,
        certificate_link: o.certlink,
        certificate_template: o.certtemplate,
    }
}

/// Convert one decoded `LocType` into an `api::LocDefView`.
pub fn loc_def_from_loc(l: &LocType) -> LocDefView {
    LocDefView {
        name: (!l.name.is_empty()).then(|| l.name.clone()),
        ops: l.op.iter().flatten().cloned().collect(),
        width: l.width,
        length: l.length,
        block_walk: l.blockwalk,
        block_range: l.blockrange,
        active: l.active,
        force_approach: l.forceapproach,
    }
}

/// Build an `api::ObjNames` lookup table from client `ObjType` definitions.
pub fn obj_names_from_objs(objs: &[ObjType]) -> ObjNames {
    let max_id = objs.iter().map(|o| o.id).max().unwrap_or(-1);
    let mut items = vec![None; (max_id + 1).max(0) as usize];
    for o in objs {
        if o.id >= 0 && (o.id as usize) < items.len() {
            items[o.id as usize] = Some(item_def_from_obj(o));
        }
    }
    for o in objs {
        if o.certtemplate == -1 || o.certlink < 0 {
            continue;
        }
        let unnoted = o.certlink as usize;
        if let Some(Some(view)) = items.get_mut(unnoted) {
            if !view.noted && view.certificate_link < 0 {
                view.certificate_link = o.id;
            }
        }
    }
    ObjNames::from_views(items)
}

/// Build an `api::LocDefs` lookup table from client `LocType` definitions.
pub fn loc_defs_from_locs(locs: &[LocType]) -> LocDefs {
    let max_id = locs.iter().map(|l| l.id).max().unwrap_or(-1);
    let len = (max_id + 1).max(0) as usize;
    let mut views = vec![None; len];
    let mut op_slot_offsets = vec![usize::MAX; len];
    let mut op_slot_lengths = vec![0; len];
    let op_slot_count = locs.iter().map(|loc| loc.op.len()).sum();
    let mut op_slots = Vec::with_capacity(op_slot_count);
    for l in locs {
        if l.id >= 0 && (l.id as usize) < views.len() {
            let id = l.id as usize;
            views[id] = Some(loc_def_from_loc(l));
            op_slot_offsets[id] = op_slots.len();
            op_slot_lengths[id] = l.op.len();
            let mut op_index = 0;
            for op in &l.op {
                if op.is_some() {
                    op_slots.push(op_index);
                    op_index += 1;
                } else {
                    op_slots.push(usize::MAX);
                }
            }
        }
    }
    LocDefs::from_parts(views, op_slot_offsets, op_slot_lengths, op_slots)
}
