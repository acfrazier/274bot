//! `Interact` row encoder.

use super::*;

pub(super) fn interact_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
    lineage: Option<u64>,
    mirror_owner: Option<u64>,
) -> WIPOffset<Interact<'b>> {
    let op_off = b.create_string(interact_op_wire(req));
    let offs = InteractRowOffs::new(b, req);
    let mut table = InteractBuilder::new(b);
    table.add_op(op_off);
    if let Some(lineage) = lineage {
        table.add_lineage(lineage);
    }
    if let Some(mirror_owner) = mirror_owner {
        table.add_mirror_owner(mirror_owner);
    }
    interact_row_family_fields(&mut table, req, &offs);
    // Inspect routes and world walks carry their avoid rectangles.
    if let Some(off) = offs.avoid {
        table.add_avoid(off);
    }
    if let Some(off) = offs.cross {
        table.add_cross(off);
    }
    table.finish()
}
