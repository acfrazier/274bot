use super::*;

/// Pack walkable bits from a borrowed scene (`SQ_BLOCKED == 0`, same
/// `lx * height + lz` index as [`ReachFlood`]). Off-scene / missing
/// collision entries stay unset.
pub fn pack_walkable_u32(scene: &SceneView) -> Vec<u32> {
    if !scene.available || scene.width <= 0 || scene.height <= 0 {
        return Vec::new();
    }
    let width = scene.width as usize;
    let height = scene.height as usize;
    let n = width.saturating_mul(height);
    let mut words = vec![0u32; n.div_ceil(32)];
    for lx in 0..width {
        for lz in 0..height {
            let i = lx * height + lz;
            let walkable = scene
                .collision_flags
                .get(i)
                .is_some_and(|flags| flags & CollisionFlag::SQ_BLOCKED == 0);
            if walkable {
                words[i / 32] |= 1u32 << (i % 32);
            }
        }
    }
    words
}

/// One byte per in-scene tile: bit `i` is `can_step_local` along
/// `DIRS[i]`. Same borrowed [`SceneView`] as walkable packing; no
/// flood and no extra scene retain. Off-scene destinations stay unset
/// (`flags_open` on a missing flag).
pub fn pack_step_masks(scene: &SceneView) -> Vec<u8> {
    if !scene.available || scene.width <= 0 || scene.height <= 0 {
        return Vec::new();
    }
    let width = scene.width;
    let height = scene.height;
    let n = (width as usize).saturating_mul(height as usize);
    let mut masks = vec![0u8; n];
    let flags = |lx: i32, lz: i32| -> Option<i32> {
        if lx < 0 || lz < 0 || lx >= width || lz >= height {
            return None;
        }
        scene
            .collision_flags
            .get((lx as usize) * (height as usize) + (lz as usize))
            .copied()
    };
    for lx in 0..width {
        for lz in 0..height {
            let i = (lx as usize) * (height as usize) + (lz as usize);
            let mut mask = 0u8;
            for (bit, &(dx, dz)) in DIRS.iter().enumerate() {
                if can_step_local(&flags, lx, lz, dx, dz) {
                    mask |= 1u8 << (bit as u32);
                }
            }
            masks[i] = mask;
        }
    }
    masks
}

/// Borrowed world-scale static canlight plane. Index is
/// `level * width * height + z * width + x` packed 64 cells per `u64`,
/// matching the 274L sidecar. Not a scene retain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanlightPlane<'a> {
    pub bits: &'a [u64],
    pub origin_x: i32,
    pub origin_z: i32,
    pub width: i32,
    pub height: i32,
}

/// Crop the shared world canlight plane onto the posted Reach window
/// (`lx * height + lz` u32 words). `None` or non-positive window/plane
/// geometry posts an empty vector (unavailable), not an all-lightable
/// mask. A present all-zero vector of the window length is a valid mask
/// with no eligible tiles.
pub fn pack_canlight_u32(
    base_x: i32,
    base_z: i32,
    level: i32,
    width: i32,
    height: i32,
    plane: Option<CanlightPlane<'_>>,
) -> Vec<u32> {
    let Some(plane) = plane else {
        return Vec::new();
    };
    if width <= 0 || height <= 0 || plane.width <= 0 || plane.height <= 0 {
        return Vec::new();
    }
    let n = (width as usize).saturating_mul(height as usize);
    let mut words = vec![0u32; n.div_ceil(32)];
    let plane_cells = (plane.width as usize).saturating_mul(plane.height as usize);
    if plane_cells == 0 {
        return Vec::new();
    }
    for lx in 0..width as usize {
        for lz in 0..height as usize {
            let world_lx = (base_x + lx as i32) - plane.origin_x;
            let world_lz = (base_z + lz as i32) - plane.origin_z;
            if world_lx < 0 || world_lz < 0 || world_lx >= plane.width || world_lz >= plane.height {
                continue;
            }
            if level < 0 {
                continue;
            }
            let Some(world_idx) = (level as usize).checked_mul(plane_cells).and_then(|base| {
                base.checked_add((world_lz as usize) * (plane.width as usize) + world_lx as usize)
            }) else {
                continue;
            };
            let set = plane
                .bits
                .get(world_idx / 64)
                .is_some_and(|word| word & (1u64 << (world_idx % 64)) != 0);
            if set {
                let i = lx * (height as usize) + lz;
                words[i / 32] |= 1u32 << (i % 32);
            }
        }
    }
    words
}

/// One compact query view from the scene + the flood already computed
/// for entity row bits. `flood == None` posts unavailable / empty dims.
/// Posted `level` is the flood/scene plane (the same `here.level` observe
/// already bound, including `minusedlevel`); this is not a new player-plane
/// decode. Adjacent-step masks are packed from the same scene; they are
/// not a second flood. `canlight == None` posts an empty canlight vector.
pub fn pack_reach_query(scene: &SceneView, flood: Option<&ReachFlood>) -> ReachQueryView {
    pack_reach_query_plane(scene, flood, None)
}

/// [`pack_reach_query`] plus an optional borrowed world canlight plane.
pub fn pack_reach_query_plane(
    scene: &SceneView,
    flood: Option<&ReachFlood>,
    canlight: Option<CanlightPlane<'_>>,
) -> ReachQueryView {
    let Some(flood) = flood else {
        return ReachQueryView::unavailable();
    };
    if !scene.available {
        return ReachQueryView::unavailable();
    }
    let (reachable, reachable_adj) = flood.pack_u32();
    let (exact_rank, adjacent_rank) = flood.ranks();
    ReachQueryView {
        available: true,
        base_x: flood.base_x,
        base_z: flood.base_z,
        level: flood.level,
        width: flood.width,
        height: flood.height,
        walkable: pack_walkable_u32(scene),
        reachable,
        reachable_adj,
        exact_rank: exact_rank.to_vec(),
        adjacent_rank: adjacent_rank.to_vec(),
        step: pack_step_masks(scene),
        canlight: pack_canlight_u32(
            flood.base_x,
            flood.base_z,
            flood.level,
            flood.width,
            flood.height,
            canlight,
        ),
    }
}
