use super::cache::ArrivalStepPage;
use super::landmark::ArrivalLandmarkCell;
use super::layers::{ArrivalLayerCell, ArrivalLayerPage};
use super::*;

/// The full tile-coordinate rectangle in which the collision provider may
/// return `Some`. These bounds reserve memory only; they never clip reads or
/// synthesize `None`. The callback must return `None` outside this domain on
/// every level.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ArrivalCollisionBounds {
    origin_x: i32,
    origin_z: i32,
    width: usize,
    height: usize,
}

impl ArrivalCollisionBounds {
    /// Constructs a checked provider rectangle with half-open width and height.
    ///
    /// Returns `None` if its last tile would not fit in signed world coordinates.
    pub fn new(origin_x: i32, origin_z: i32, width: usize, height: usize) -> Option<Self> {
        let end_x = i64::from(origin_x).checked_add(i64::try_from(width).ok()?)?;
        let end_z = i64::from(origin_z).checked_add(i64::try_from(height).ok()?)?;
        if (width != 0 && end_x - 1 > i64::from(i32::MAX))
            || (height != 0 && end_z - 1 > i64::from(i32::MAX))
        {
            return None;
        }
        Some(Self {
            origin_x,
            origin_z,
            width,
            height,
        })
    }

    /// The minimum x coordinate in the provider rectangle.
    pub const fn origin_x(self) -> i32 {
        self.origin_x
    }

    /// The minimum z coordinate in the provider rectangle.
    pub const fn origin_z(self) -> i32 {
        self.origin_z
    }

    /// The provider rectangle's width in tiles.
    pub const fn width(self) -> usize {
        self.width
    }

    /// The provider rectangle's height in tiles.
    pub const fn height(self) -> usize {
        self.height
    }

    pub(super) fn page_capacity_with_halo(self) -> Option<usize> {
        fn axis_pages(length: usize) -> Option<usize> {
            if length == 0 {
                return Some(0);
            }
            length.checked_div(ARRIVAL_PAGE_SIDE)?.checked_add(2)
        }

        axis_pages(self.width)?.checked_mul(axis_pages(self.height)?)
    }
}

fn arrival_heap_vec_bytes<T>(capacity: usize) -> Option<usize> {
    capacity.checked_mul(std::mem::size_of::<T>())
}

fn arrival_heap_hash_bytes(entry_bytes: usize, entries: usize) -> Option<usize> {
    if entries == 0 {
        return Some(0);
    }
    let required_buckets = entries.checked_mul(8)?.checked_add(6)?.checked_div(7)?;
    let buckets = required_buckets.max(16).checked_next_power_of_two()?;
    let bucket_storage = buckets.checked_mul(entry_bytes)?;
    let control_storage = buckets.checked_add(16)?;
    bucket_storage.checked_add(control_storage)?.checked_mul(2)
}

fn arrival_heap_add(total: &mut usize, bytes: usize) -> Option<()> {
    *total = total.checked_add(bytes)?;
    Some(())
}

/// Returns an upper bound, in bytes, for heap storage owned by one arrival call.
///
/// The bound includes cached pages, flood arrays, candidate scratch, rounded
/// hash-table capacities, and old/new storage overlap during growth.
/// It excludes the caller's `candidates` buffer, callback captures, yield-future
/// storage, and allocator metadata. Add `candidate_capacity * size_of::<WorldTile>()`
/// and the opaque future size. Use `size_of_val` on an unpolled future.
///
/// The callback must return `None` outside `bounds` on every level. The bounds
/// reserve memory only. They do not clip collision queries. This function
/// returns `None` if checked arithmetic fails.
pub fn arrival_candidates_heap_bound(
    radius: i32,
    candidate_capacity: usize,
    bounds: ArrivalCollisionBounds,
) -> Option<usize> {
    let Ok(radius) = usize::try_from(radius) else {
        return Some(0);
    };
    if candidate_capacity == 0 {
        return Some(0);
    }
    let radius = radius.min(104);
    let goal_side = radius.checked_mul(2)?.checked_add(1)?;
    let budget = goal_side.checked_mul(goal_side)?;
    let replay_entries = budget.checked_mul(8)?.checked_add(1)?;
    let fallback = bound_fallback(replay_entries)?;
    if radius == 0 {
        return Some(fallback);
    }
    let side = radius.checked_mul(6)?.checked_add(3)?;
    let page_capacity = bounds.page_capacity_with_halo()?;
    let parts = HeapBoundParts::new(side, goal_side, page_capacity, budget, candidate_capacity)?;
    Some(parts.peak()?.max(fallback))
}

fn bound_fallback(replay_entries: usize) -> Option<usize> {
    arrival_heap_hash_bytes(std::mem::size_of::<(i32, i32)>(), replay_entries)?
        .checked_add(arrival_heap_vec_bytes::<(i32, i32)>(replay_entries)?)
}

fn bound_cache(cells: usize, page_capacity: usize) -> Option<(usize, usize)> {
    let cache_bytes = arrival_heap_vec_bytes::<Option<i32>>(cells)?
        .checked_add(arrival_heap_vec_bytes::<u16>(cells)?)?
        .checked_add(arrival_heap_vec_bytes::<Box<ArrivalStepPage>>(
            page_capacity,
        )?)?
        .checked_add(arrival_heap_vec_bytes::<(i32, i32)>(page_capacity)?)?
        .checked_add(arrival_heap_hash_bytes(
            std::mem::size_of::<((i32, i32), usize)>(),
            page_capacity,
        )?)?;
    let cache_pages = arrival_heap_vec_bytes::<ArrivalStepPage>(page_capacity)?;
    Some((cache_bytes, cache_pages))
}

fn bound_dense(cells: usize, side: usize, goal_side: usize) -> Option<(usize, usize, usize)> {
    let stride = side.checked_add(1)?;
    let contour = stride.checked_mul(4)?;
    let exit_capacity = goal_side.checked_mul(4)?;
    let boundary_seed_capacity = side.saturating_sub(1).checked_mul(4)?;
    let dense_bytes = arrival_heap_vec_bytes::<u32>(cells.checked_mul(4)?)?
        .checked_add(arrival_heap_vec_bytes::<bool>(cells)?)?
        .checked_add(arrival_heap_vec_bytes::<u8>(cells)?)?
        .checked_add(arrival_heap_vec_bytes::<u32>(stride.checked_mul(stride)?)?)?
        .checked_add(arrival_heap_vec_bytes::<usize>(exit_capacity)?)?;
    let flood_queues = cells
        .checked_mul(3)?
        .checked_add(contour)?
        .checked_add(boundary_seed_capacity)?
        .checked_mul(std::mem::size_of::<usize>())?;
    let contour_depths = arrival_heap_vec_bytes::<u32>(contour)?;
    Some((dense_bytes, flood_queues, contour_depths))
}

fn bound_candidates(candidate_capacity: usize) -> Option<usize> {
    let candidate_bytes_per_entry = std::mem::size_of::<bool>()
        .checked_add(std::mem::size_of::<(usize, usize)>())?
        .checked_add(std::mem::size_of::<usize>())?
        .checked_add(std::mem::size_of::<(usize, usize)>())?
        .checked_add(std::mem::size_of::<u32>())?;
    candidate_capacity.checked_mul(candidate_bytes_per_entry)
}

fn bound_landmarks(budget: usize) -> Option<usize> {
    let landmark_capacity = budget.checked_mul(2)?.checked_add(1)?;
    arrival_heap_hash_bytes(
        std::mem::size_of::<(usize, ArrivalLandmarkCell)>(),
        landmark_capacity,
    )?
    .checked_add(arrival_heap_vec_bytes::<usize>(landmark_capacity)?)?
    .checked_add(arrival_heap_vec_bytes::<usize>(landmark_capacity)?)
}

fn bound_layers(
    cells: usize,
    page_capacity: usize,
    budget: usize,
    page_cells: usize,
) -> Option<(usize, usize)> {
    let layer_queue_entries = ARRIVAL_LAYER_BATCH.checked_mul(budget.checked_add(1)?)?;
    let layer_page_count = page_capacity.min(layer_queue_entries);
    let layer_state_entries = layer_queue_entries.min(page_cells);
    let layer_state_capacity = layer_state_entries
        .checked_mul(2)?
        .checked_add(layer_page_count.checked_mul(2)?)?
        .min(page_cells);
    let layer_base = arrival_heap_vec_bytes::<ArrivalLayerCell>(cells)?
        .checked_add(arrival_heap_vec_bytes::<usize>(cells)?)?
        .checked_add(arrival_heap_vec_bytes::<Option<Box<ArrivalLayerPage>>>(
            page_capacity,
        )?)?
        .checked_add(arrival_heap_vec_bytes::<usize>(layer_queue_entries)?)?;
    let layer_states = arrival_heap_vec_bytes::<ArrivalLayerCell>(layer_state_capacity)?
        .checked_add(arrival_heap_vec_bytes::<ArrivalLayerCell>(
            ARRIVAL_PAGE_CELLS,
        )?)?;
    let layer_pages =
        arrival_heap_vec_bytes::<ArrivalLayerPage>(layer_page_count)?.checked_add(layer_states)?;
    Some((layer_base, layer_pages))
}

fn bound_replay_marks(cells: usize, page_capacity: usize, replay_entries: usize) -> Option<usize> {
    cells
        .div_ceil(u64::BITS as usize)
        .checked_mul(std::mem::size_of::<u64>())?
        .checked_add(arrival_heap_vec_bytes::<[u64; WINDOW_MARK_WORDS]>(
            page_capacity,
        )?)?
        .checked_add(arrival_heap_vec_bytes::<usize>(replay_entries)?)
}

/// The summed storage groups of one arrival call, ready for peak comparison.
struct HeapBoundParts {
    cache_bytes: usize,
    cache_pages: usize,
    dense_bytes: usize,
    candidates: usize,
    landmarks: usize,
    layer_base: usize,
    layer_pages: usize,
    replay_marks: usize,
    flood_queues: usize,
    contour_depths: usize,
}

impl HeapBoundParts {
    fn new(
        side: usize,
        goal_side: usize,
        page_capacity: usize,
        budget: usize,
        candidate_capacity: usize,
    ) -> Option<Self> {
        let cells = side.checked_mul(side)?;
        let replay_entries = budget.checked_mul(8)?.checked_add(1)?;
        let page_cells = page_capacity.checked_mul(ARRIVAL_PAGE_CELLS)?;
        let (cache_bytes, cache_pages) = bound_cache(cells, page_capacity)?;
        let (dense_bytes, flood_queues, contour_depths) = bound_dense(cells, side, goal_side)?;
        let candidates = bound_candidates(candidate_capacity)?;
        let landmarks = bound_landmarks(budget)?;
        let (layer_base, layer_pages) = bound_layers(cells, page_capacity, budget, page_cells)?;
        let replay_marks = bound_replay_marks(cells, page_capacity, replay_entries)?;
        Some(Self {
            cache_bytes,
            cache_pages,
            dense_bytes,
            candidates,
            landmarks,
            layer_base,
            layer_pages,
            replay_marks,
            flood_queues,
            contour_depths,
        })
    }

    fn peak(&self) -> Option<usize> {
        let mut classification_peak = self.cache_bytes;
        arrival_heap_add(&mut classification_peak, self.cache_pages)?;
        arrival_heap_add(&mut classification_peak, self.dense_bytes)?;
        arrival_heap_add(&mut classification_peak, self.candidates)?;
        arrival_heap_add(&mut classification_peak, self.landmarks)?;
        arrival_heap_add(&mut classification_peak, self.layer_base)?;
        arrival_heap_add(
            &mut classification_peak,
            self.layer_pages.max(self.replay_marks),
        )?;
        let mut flood_peak = self.cache_bytes;
        arrival_heap_add(&mut flood_peak, self.dense_bytes)?;
        arrival_heap_add(&mut flood_peak, self.contour_depths)?;
        arrival_heap_add(&mut flood_peak, self.flood_queues)?;
        Some(classification_peak.max(flood_peak))
    }
}
