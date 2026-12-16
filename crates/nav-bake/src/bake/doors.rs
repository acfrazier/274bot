//! Openable door collision faces: which wall face a straight door leaf blocks
//! on its own tile and its neighbour, and whether a door stands near a box.

use std::collections::HashSet;

use client_adapter::dash3d::{CollisionFlag, LocAngle, LocShape};

/// Whether an openable (closed) door stands within the inclusive box grown by
/// one tile on `level`.
pub(super) fn openable_door_within(
    doors: &[crate::services::OpenableDoor],
    level: i32,
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
) -> bool {
    doors.iter().any(|door| {
        door.level == level
            && door.x >= min_x - 1
            && door.x <= max_x + 1
            && door.z >= min_z - 1
            && door.z <= max_z + 1
    })
}

/// The wall faces each straight openable door blocks, on its own tile and the
/// tile it borders. A door only contributes faces when its shape is a straight
/// wall and its rotation is one of the four cardinal angles.
pub(super) fn openable_door_faces(
    doors: &[crate::services::OpenableDoor],
) -> Result<HashSet<(i32, i32, i32, u8)>, crate::GenerationError> {
    let mut faces = HashSet::with_capacity(doors.len().saturating_mul(2));
    for door in doors {
        if i32::from(door.shape) != LocShape::WALL_STRAIGHT {
            continue;
        }
        let Some((tile_flag, opposite_flag, dx, dz)) = door_face_offsets(door.rotation) else {
            continue;
        };
        faces.insert((door.x, door.z, door.level, tile_flag));
        let Some(neighbor_x) = door.x.checked_add(dx) else {
            return Err(crate::GenerationError::OpenableDoorFaceOverflow { axis: "x" });
        };
        let Some(neighbor_z) = door.z.checked_add(dz) else {
            return Err(crate::GenerationError::OpenableDoorFaceOverflow { axis: "z" });
        };
        faces.insert((neighbor_x, neighbor_z, door.level, opposite_flag));
    }
    Ok(faces)
}

/// The blocked wall flag, the opposite face flag, and the neighbour offset of
/// a door at a cardinal rotation, or `None` for an unrecognised rotation.
fn door_face_offsets(rotation: u8) -> Option<(u8, u8, i32, i32)> {
    match i32::from(rotation) {
        angle if angle == LocAngle::WEST => {
            Some((CollisionFlag::W_W as u8, CollisionFlag::W_E as u8, -1, 0))
        }
        angle if angle == LocAngle::NORTH => {
            Some((CollisionFlag::W_N as u8, CollisionFlag::W_S as u8, 0, 1))
        }
        angle if angle == LocAngle::EAST => {
            Some((CollisionFlag::W_E as u8, CollisionFlag::W_W as u8, 1, 0))
        }
        angle if angle == LocAngle::SOUTH => {
            Some((CollisionFlag::W_S as u8, CollisionFlag::W_N as u8, 0, -1))
        }
        _ => None,
    }
}
