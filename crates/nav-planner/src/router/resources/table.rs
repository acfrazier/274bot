//! The packed search record table: a slot arena plus a shared bucket-head and
//! tagged-link allocation, with cached lookups and cooperative growth.
use std::cmp::Ordering;

use api::snapshot::WorldTile;

use super::heap::PackedHeapEntry;
use super::slots::packed_fingerprint;
use super::slots::packed_link_id_mask;
use super::slots::read_link;
use super::slots::read_u24;
use super::slots::write_link;
use super::slots::write_tagged_link;
use super::slots::PackedLookup;
use super::slots::PackedSearchSlot;
use super::slots::PackedSearchSlotExt;
use super::slots::PACKED_ID_MASK;
use super::slots::PACKED_OPEN;
use super::slots::PACKED_ROOT_ID;
use super::slots::PACKED_SETTLED;
use crate::router::outcome::SearchCursorError;
use crate::router::sync::work_unit;
use crate::router::sync::SYNCHRONOUS_WORK;

#[cfg(unix)]
use crate::router::zeroed_buffer::ZeroedBuffer as SearchBuffer;
#[cfg(not(unix))]
type SearchBuffer<T> = Vec<T>;

const PACKED_LOOKUP_CACHE_SIZE: usize = 1024;

pub(crate) struct PackedSearchTable {
    slots: SearchBuffer<PackedSearchSlot>,
    // Bucket heads and tagged next links share one allocation. A fingerprint
    // mismatch skips the record read without changing chain order.
    links: SearchBuffer<[u8; 3]>,
    buckets: usize,
    next_unused: usize,
    free_head: u32,
    link_id_mask: u32,
    // Cached IDs carry a ten-bit hash tag in their unused upper bits.
    // Matching tags still require full key equality. Removal invalidates IDs.
    cached_ids: [u32; PACKED_LOOKUP_CACHE_SIZE],
}

impl PackedSearchTable {
    pub(in crate::router) fn empty() -> Self {
        #[cfg(unix)]
        let (slots, links) = (SearchBuffer::empty(), SearchBuffer::empty());
        #[cfg(not(unix))]
        let (slots, links) = (Vec::new(), Vec::new());
        Self {
            slots,
            links,
            buckets: 0,
            next_unused: 0,
            free_head: PACKED_ROOT_ID,
            link_id_mask: 0,
            cached_ids: [PACKED_ROOT_ID; PACKED_LOOKUP_CACHE_SIZE],
        }
    }

    pub(in crate::router) fn try_new(settle_budget: usize) -> Result<Self, SearchCursorError> {
        Self::try_new_capacity(
            Self::capacity_for(settle_budget).ok_or(SearchCursorError::Allocation)?,
        )
    }

    pub(in crate::router) fn try_new_capacity(capacity: usize) -> Result<Self, SearchCursorError> {
        if capacity == 0 {
            return Ok(Self::empty());
        }
        if capacity > PACKED_ID_MASK as usize {
            return Err(SearchCursorError::Allocation);
        }
        let buckets = Self::bucket_count_for(capacity);
        let link_count = buckets
            .checked_add(capacity)
            .ok_or(SearchCursorError::Allocation)?;
        std::alloc::Layout::array::<PackedSearchSlot>(capacity)
            .map_err(|_| SearchCursorError::Allocation)?;
        std::alloc::Layout::array::<[u8; 3]>(link_count)
            .map_err(|_| SearchCursorError::Allocation)?;
        #[cfg(unix)]
        let (slots, links) = (
            SearchBuffer::try_new(capacity)?,
            SearchBuffer::try_new(link_count)?,
        );
        #[cfg(not(unix))]
        let (slots, links) = (
            vec![PackedSearchSlot::empty(); capacity],
            vec![[0; 3]; link_count],
        );
        Ok(Self {
            slots,
            links,
            buckets,
            next_unused: 0,
            free_head: PACKED_ROOT_ID,
            link_id_mask: packed_link_id_mask(capacity),
            cached_ids: [PACKED_ROOT_ID; PACKED_LOOKUP_CACHE_SIZE],
        })
    }

    pub(in crate::router) fn capacity_for(settle_budget: usize) -> Option<usize> {
        let capacity = settle_budget.checked_add(2)?;
        if capacity > PACKED_ID_MASK as usize {
            return None;
        }
        Some(capacity)
    }

    pub(in crate::router) fn capacity(&self) -> usize {
        self.slots.len()
    }

    fn bucket_count_for(capacity: usize) -> usize {
        capacity.div_ceil(12)
    }

    fn next(&self, id: u32) -> u32 {
        read_link(self.links[self.buckets + id as usize], self.link_id_mask)
    }

    fn set_next(&mut self, id: u32, next: u32) {
        self.links[self.buckets + id as usize] = write_link(next);
    }

    pub(in crate::router) fn vacant_id(&self) -> Option<u32> {
        if self.free_head != PACKED_ROOT_ID {
            Some(self.free_head)
        } else if self.next_unused < self.slots.len() {
            u32::try_from(self.next_unused).ok()
        } else {
            None
        }
    }

    pub(in crate::router) fn try_grow(
        &mut self,
        maximum_capacity: usize,
    ) -> Result<bool, SearchCursorError> {
        let old_capacity = self.slots.len();
        if old_capacity >= maximum_capacity {
            return Ok(false);
        }
        if maximum_capacity > PACKED_ID_MASK as usize {
            return Err(SearchCursorError::Allocation);
        }
        let new_capacity = old_capacity
            .checked_mul(2)
            .ok_or(SearchCursorError::Allocation)?
            .min(maximum_capacity);
        if new_capacity <= old_capacity {
            return Ok(false);
        }
        let buckets = Self::bucket_count_for(new_capacity);
        let link_id_mask = packed_link_id_mask(new_capacity);
        let link_count = buckets
            .checked_add(new_capacity)
            .ok_or(SearchCursorError::Allocation)?;
        #[cfg(unix)]
        let mut links = SearchBuffer::try_new(link_count)?;
        #[cfg(not(unix))]
        let mut links = {
            let mut links = Vec::new();
            links
                .try_reserve_exact(link_count)
                .map_err(|_| SearchCursorError::Allocation)?;
            links.resize(link_count, [0; 3]);
            links
        };
        relink_grown(
            &self.slots[..self.next_unused],
            &self.links,
            self.buckets,
            &mut links,
            buckets,
            link_id_mask,
        );
        #[cfg(unix)]
        self.slots.try_grow(new_capacity, self.next_unused)?;
        #[cfg(not(unix))]
        {
            self.slots
                .try_reserve_exact(new_capacity - old_capacity)
                .map_err(|_| SearchCursorError::Allocation)?;
            self.slots.resize(new_capacity, PackedSearchSlot::empty());
        }
        self.links = links;
        self.buckets = buckets;
        self.link_id_mask = link_id_mask;
        // Record ids never move. Settled and queued parents, including the
        // caller's currently expanding node, remain valid after growth.
        Ok(true)
    }

    pub(in crate::router) fn slot(&self, id: u32) -> &PackedSearchSlot {
        &self.slots[id as usize]
    }

    pub(in crate::router) fn slot_mut(&mut self, id: u32) -> &mut PackedSearchSlot {
        &mut self.slots[id as usize]
    }

    pub(in crate::router) fn is_settled(&self, id: u32) -> bool {
        self.slots[id as usize].state() == PACKED_SETTLED
    }

    #[inline(always)]
    pub(in crate::router) fn locate_for_insert(
        &mut self,
        tile: WorldTile,
        balance: u32,
    ) -> Result<PackedLookup, ()> {
        if self.buckets == 0 {
            return Err(());
        }
        let hash = packed_hash(tile, balance);
        if let Some(id) = self.cached_key(hash, tile, balance) {
            return Ok(PackedLookup::Found(id));
        }
        // Keep the chain scan in this caller, not an outlined Option closure.
        if let Some(id) = self.locate_hashed(tile, balance, hash) {
            self.cached_ids[hash as usize & (PACKED_LOOKUP_CACHE_SIZE - 1)] =
                id | (hash & !PACKED_ID_MASK);
            return Ok(PackedLookup::Found(id));
        }
        self.vacant_id().map(PackedLookup::Vacant).ok_or(())
    }

    pub(in crate::router) async fn locate(
        &mut self,
        tile: WorldTile,
        balance: u32,
    ) -> Result<PackedLookup, ()> {
        if SYNCHRONOUS_WORK.get() {
            return self.locate_for_insert(tile, balance);
        }
        if self.buckets == 0 {
            return Err(());
        }
        let hash = packed_hash(tile, balance);
        let cache_index = hash as usize & (PACKED_LOOKUP_CACHE_SIZE - 1);
        if let Some(id) = self.cached_key(hash, tile, balance) {
            return Ok(PackedLookup::Found(id));
        }
        let bucket = packed_bucket(hash, self.buckets);
        let fingerprint = packed_fingerprint(hash, self.link_id_mask);
        let mut link = read_u24(self.links[bucket]);
        while link & self.link_id_mask != 0 {
            let id = (link & self.link_id_mask) - 1;
            if link & !self.link_id_mask == fingerprint {
                let slot = &self.slots[id as usize];
                if slot.tile() == tile && slot.balance() == balance {
                    self.cached_ids[cache_index] = id | (hash & !PACKED_ID_MASK);
                    return Ok(PackedLookup::Found(id));
                }
            }
            link = read_u24(self.links[self.buckets + id as usize]);
            // The first fixed key check belongs to the caller's expansion
            // or transport unit. Every additional collision yields.
            if link & self.link_id_mask != 0 {
                work_unit().await;
            }
        }
        self.vacant_id().map(PackedLookup::Vacant).ok_or(())
    }

    pub(in crate::router) fn locate_sync(&self, tile: WorldTile, balance: u32) -> Option<u32> {
        if self.buckets == 0 {
            return None;
        }
        let hash = packed_hash(tile, balance);
        match self.cached_key(hash, tile, balance) {
            Some(id) => Some(id),
            None => self.locate_hashed(tile, balance, hash),
        }
    }

    fn cached_key(&self, hash: u32, tile: WorldTile, balance: u32) -> Option<u32> {
        let entry = self.cached_ids[hash as usize & (PACKED_LOOKUP_CACHE_SIZE - 1)];
        let id = entry & PACKED_ID_MASK;
        if id == PACKED_ROOT_ID || entry & !PACKED_ID_MASK != hash & !PACKED_ID_MASK {
            return None;
        }
        let slot = &self.slots[id as usize];
        (slot.tile() == tile && slot.balance() == balance).then_some(id)
    }

    #[inline(always)]
    fn locate_hashed(&self, tile: WorldTile, balance: u32, hash: u32) -> Option<u32> {
        let bucket = packed_bucket(hash, self.buckets);
        let fingerprint = packed_fingerprint(hash, self.link_id_mask);
        let mut link = read_u24(self.links[bucket]);
        while link & self.link_id_mask != 0 {
            let id = (link & self.link_id_mask) - 1;
            if link & !self.link_id_mask == fingerprint {
                let slot = &self.slots[id as usize];
                if slot.tile() == tile && slot.balance() == balance {
                    return Some(id);
                }
            }
            link = read_u24(self.links[self.buckets + id as usize]);
        }
        None
    }

    pub(in crate::router) fn insert(
        &mut self,
        id: u32,
        tile: WorldTile,
        balance: u32,
        action: u8,
        action_index: u32,
        cost: f64,
    ) {
        if id == self.free_head {
            self.free_head = self.next(id);
        } else {
            debug_assert_eq!(id as usize, self.next_unused);
            self.next_unused += 1;
        }
        let hash = packed_hash(tile, balance);
        let bucket = packed_bucket(hash, self.buckets);
        self.links[self.buckets + id as usize] = self.links[bucket];
        self.links[bucket] = write_tagged_link(id, hash, self.link_id_mask);
        let slot = &mut self.slots[id as usize];
        slot.set_key(tile, balance, action, action_index, cost);
        slot.set_open(0);
        self.cached_ids[hash as usize & (PACKED_LOOKUP_CACHE_SIZE - 1)] =
            id | (hash & !PACKED_ID_MASK);
    }

    pub(in crate::router) fn update(&mut self, id: u32, action: u8, action_index: u32, cost: f64) {
        let slot = &mut self.slots[id as usize];
        slot.set_action(action, action_index);
        slot.set_cost(cost);
    }

    pub(in crate::router) fn settle(&mut self, id: u32, parent: u32) {
        self.slots[id as usize].set_settled(parent);
    }

    pub(in crate::router) async fn tombstone(&mut self, id: u32) {
        let slot = self.slots[id as usize];
        let hash = packed_hash(slot.tile(), slot.balance());
        let bucket = packed_bucket(hash, self.buckets);
        let mut current = read_link(self.links[bucket], self.link_id_mask);
        let mut previous = PACKED_ROOT_ID;
        while current != id {
            work_unit().await;
            assert_ne!(current, PACKED_ROOT_ID, "removed packed key is indexed");
            previous = current;
            current = self.next(current);
        }
        let next = self.links[self.buckets + id as usize];
        if previous == PACKED_ROOT_ID {
            self.links[bucket] = next;
        } else {
            self.links[self.buckets + previous as usize] = next;
        }
        let cache_index = hash as usize & (PACKED_LOOKUP_CACHE_SIZE - 1);
        if self.cached_ids[cache_index] & PACKED_ID_MASK == id {
            self.cached_ids[cache_index] = PACKED_ROOT_ID;
        }
        self.slots[id as usize].set_tombstone();
        self.set_next(id, self.free_head);
        self.free_head = id;
    }

    #[inline]
    pub(in crate::router) fn compare_candidate(
        &self,
        cost: f64,
        tile: WorldTile,
        balance: u32,
        other: u32,
    ) -> Ordering {
        let other = self.slot(other);
        let order = cost.total_cmp(&other.cost());
        if order != Ordering::Equal {
            return order;
        }
        let other_tile = other.tile();
        if other_tile.x != tile.x {
            return other_tile.x.cmp(&tile.x);
        }
        if other_tile.z != tile.z {
            return other_tile.z.cmp(&tile.z);
        }
        if other_tile.level != tile.level {
            return other_tile.level.cmp(&tile.level);
        }
        other.balance().cmp(&balance)
    }
}

/// Rebuild the bucket links of a grown table: settled and queued records are
/// rehashed into the new bucket layout, untouched records keep their old link.
fn relink_grown(
    old_slots: &[PackedSearchSlot],
    old_links: &[[u8; 3]],
    old_buckets: usize,
    links: &mut [[u8; 3]],
    buckets: usize,
    link_id_mask: u32,
) {
    for (id, slot) in old_slots.iter().enumerate() {
        if matches!(slot.state(), PACKED_OPEN | PACKED_SETTLED) {
            let hash = packed_hash(slot.tile(), slot.balance());
            let bucket = packed_bucket(hash, buckets);
            links[buckets + id] = links[bucket];
            links[bucket] = write_tagged_link(id as u32, hash, link_id_mask);
        } else {
            links[buckets + id] = old_links[old_buckets + id];
        }
    }
}

fn packed_hash(tile: WorldTile, balance: u32) -> u32 {
    let mut hash = (u64::from(tile.x as u32) << 32) | u64::from(tile.z as u32);
    hash ^= u64::from(tile.level as u32).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    hash ^= u64::from(balance).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    (hash ^ (hash >> 32)) as u32
}

fn packed_bucket(hash: u32, capacity: usize) -> usize {
    ((u64::from(hash) * capacity as u64) >> 32) as usize
}

pub(in crate::router) fn packed_predecessor_storage_bound(settle_budget: usize) -> Option<usize> {
    let capacity = settle_budget.checked_add(2)?;
    if capacity > PACKED_ID_MASK as usize {
        return None;
    }
    let links = capacity.checked_add(PackedSearchTable::bucket_count_for(capacity))?;
    #[cfg(unix)]
    {
        crate::router::zeroed_buffer::storage_bound::<PackedSearchSlot>(capacity)?.checked_add(
            crate::router::zeroed_buffer::storage_bound::<[u8; 3]>(links)?,
        )
    }
    #[cfg(not(unix))]
    {
        capacity
            .checked_mul(std::mem::size_of::<PackedSearchSlot>())?
            .checked_add(links.checked_mul(std::mem::size_of::<[u8; 3]>())?)
    }
}

pub(in crate::router) fn packed_search_storage_bound(settle_budget: usize) -> Option<usize> {
    packed_predecessor_storage_bound(settle_budget)?.checked_add(
        settle_budget
            .checked_add(2)?
            .checked_mul(std::mem::size_of::<PackedHeapEntry>())?,
    )
}
