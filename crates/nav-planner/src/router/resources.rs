//! Resource labels are shared by walk nodes and change only at paid hops.
//! Generous inventories keep the original tile-only search after a conservative
//! proof that no simple path can exhaust a stack.
//! World tiles hash their scalar identity in one write. Metered labels include
//! the balance in the same write, retaining the original scalar bytes.
use super::compact::Leg;
use super::edge_relax::edge_allowed;
use super::edge_relax::Relax;
use super::outcome::SearchCursorError;
use super::search_options::CostModel;
use super::sync::dedup_sorted_by_cooperative;
use super::sync::sort_unstable_by_cooperative;
use super::sync::work_unit;
use super::sync::SYNCHRONOUS_WORK;
use super::*;
use std::hash::{Hash, Hasher};

#[cfg(unix)]
use super::zeroed_buffer::ZeroedBuffer as SearchBuffer;
#[cfg(not(unix))]
type SearchBuffer<T> = Vec<T>;

pub(super) const RESOURCE_LIMIT: usize = 64;
pub(super) const BALANCE_LIMIT: usize = 4096;

pub(super) trait SearchKey: Copy + Eq + Hash {
    fn tile(self) -> WorldTile;
    fn at(self, tile: WorldTile) -> Self;
    fn tie(self) -> u32;
    fn from_parts(tile: WorldTile, tie: u32) -> Self;
}

impl SearchKey for WorldTile {
    fn tile(self) -> WorldTile {
        self
    }
    fn at(self, tile: WorldTile) -> Self {
        tile
    }
    fn tie(self) -> u32 {
        0
    }
    fn from_parts(tile: WorldTile, _: u32) -> Self {
        tile
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ResourceKey {
    tile: WorldTile,
    balance: u32,
}

impl Hash for ResourceKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&self.tile.x.to_ne_bytes());
        bytes[4..8].copy_from_slice(&self.tile.z.to_ne_bytes());
        bytes[8..12].copy_from_slice(&self.tile.level.to_ne_bytes());
        bytes[12..].copy_from_slice(&self.balance.to_ne_bytes());
        state.write(&bytes);
    }
}

impl SearchKey for ResourceKey {
    fn tile(self) -> WorldTile {
        self.tile
    }
    fn at(self, tile: WorldTile) -> Self {
        Self { tile, ..self }
    }
    fn tie(self) -> u32 {
        self.balance
    }
    fn from_parts(tile: WorldTile, balance: u32) -> Self {
        Self { tile, balance }
    }
}
const PACKED_ID_BITS: u32 = 22;
const PACKED_ID_MASK: u32 = (1 << PACKED_ID_BITS) - 1;
pub(super) const PACKED_ROOT_ID: u32 = PACKED_ID_MASK;
const PACKED_STATUS_SHIFT: u32 = PACKED_ID_BITS;
const PACKED_OPEN: u32 = 1;
const PACKED_SETTLED: u32 = 2;
const PACKED_TOMBSTONE: u32 = 3;
const PACKED_BALANCE_MASK: u16 = 0x3fff;
const PACKED_ACTION_SHIFT: u32 = 14;
// Primitive fields let Vec use its zeroed-allocation specialization.
// The fields are tile coordinates, cost bits, balance/action, edge ID and state.
pub(super) type PackedSearchSlot = ([i32; 3], [u8; 8], u16, [u8; 3], [u8; 3]);
const _: () = assert!(
    std::mem::size_of::<PackedSearchSlot>() == 28 && std::mem::align_of::<PackedSearchSlot>() == 4
);

pub(super) trait PackedSearchSlotExt: Copy {
    #[cfg(not(unix))]
    fn empty() -> Self;
    fn cost(self) -> f64;
    fn set_cost(&mut self, cost: f64);
    fn balance(self) -> u32;
    fn action(self) -> u8;
    fn action_index(self) -> u32;
    fn tile(self) -> WorldTile;
    fn set_key(&mut self, tile: WorldTile, balance: u32, action: u8, action_index: u32, cost: f64);
    fn set_action(&mut self, action: u8, action_index: u32);
    fn state(self) -> u32;
    fn state_payload(self) -> u32;
    fn set_open(&mut self, position: usize);
    fn set_settled(&mut self, parent: u32);
    fn set_tombstone(&mut self);
    fn heap_position(self) -> usize;
    fn parent(self) -> u32;
}

impl PackedSearchSlotExt for PackedSearchSlot {
    #[cfg(not(unix))]
    fn empty() -> Self {
        ([0; 3], [0; 8], 0, [0; 3], [0; 3])
    }

    fn cost(self) -> f64 {
        f64::from_ne_bytes(self.1)
    }

    fn set_cost(&mut self, cost: f64) {
        self.1 = cost.to_ne_bytes();
    }

    fn balance(self) -> u32 {
        u32::from(self.2 & PACKED_BALANCE_MASK)
    }

    fn action(self) -> u8 {
        (self.2 >> PACKED_ACTION_SHIFT) as u8
    }

    fn action_index(self) -> u32 {
        read_u24(self.3)
    }

    fn tile(self) -> WorldTile {
        WorldTile {
            x: self.0[0],
            z: self.0[1],
            level: self.0[2],
        }
    }

    fn set_key(&mut self, tile: WorldTile, balance: u32, action: u8, action_index: u32, cost: f64) {
        self.0 = [tile.x, tile.z, tile.level];
        self.2 = balance as u16 & PACKED_BALANCE_MASK;
        self.set_action(action, action_index);
        self.set_cost(cost);
    }

    fn set_action(&mut self, action: u8, action_index: u32) {
        self.2 = (self.2 & PACKED_BALANCE_MASK) | (u16::from(action) << PACKED_ACTION_SHIFT);
        self.3 = write_u24(action_index);
    }

    fn state(self) -> u32 {
        read_u24(self.4) >> PACKED_STATUS_SHIFT
    }

    fn state_payload(self) -> u32 {
        read_u24(self.4) & PACKED_ID_MASK
    }

    fn set_open(&mut self, position: usize) {
        assert!(
            position <= u32::MAX as usize,
            "table capacity is at most PACKED_ID_MASK, so a heap position fits in 22 bits"
        );
        self.4 = write_u24((PACKED_OPEN << PACKED_STATUS_SHIFT) | position as u32);
    }

    fn set_settled(&mut self, parent: u32) {
        self.4 = write_u24((PACKED_SETTLED << PACKED_STATUS_SHIFT) | (parent & PACKED_ID_MASK));
    }

    fn set_tombstone(&mut self) {
        self.4 = write_u24(PACKED_TOMBSTONE << PACKED_STATUS_SHIFT);
    }

    fn heap_position(self) -> usize {
        self.state_payload() as usize
    }

    fn parent(self) -> u32 {
        self.state_payload()
    }
}

fn read_u24(bytes: [u8; 3]) -> u32 {
    u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16)
}

fn write_u24(value: u32) -> [u8; 3] {
    [value as u8, (value >> 8) as u8, (value >> 16) as u8]
}

fn read_link(bytes: [u8; 3], id_mask: u32) -> u32 {
    (read_u24(bytes) & id_mask).wrapping_sub(1) & PACKED_ID_MASK
}

fn write_link(id: u32) -> [u8; 3] {
    write_u24((id + 1) & PACKED_ID_MASK)
}

fn packed_link_id_mask(capacity: usize) -> u32 {
    (1u32 << (usize::BITS - capacity.leading_zeros())) - 1
}

fn packed_fingerprint(hash: u32, id_mask: u32) -> u32 {
    // Bucket reduction uses the upper hash bits. Rotate lower bits into the
    // spare link bits: at least two bits, and more for smaller tables.
    hash.rotate_left(16) & (0x00ff_ffff ^ id_mask)
}

fn write_tagged_link(id: u32, hash: u32, id_mask: u32) -> [u8; 3] {
    write_u24(((id + 1) & PACKED_ID_MASK) | packed_fingerprint(hash, id_mask))
}

pub(crate) enum PackedLookup {
    Found(u32),
    Vacant(u32),
}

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
    pub(super) fn empty() -> Self {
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

    pub(super) fn try_new(settle_budget: usize) -> Result<Self, SearchCursorError> {
        Self::try_new_capacity(
            Self::capacity_for(settle_budget).ok_or(SearchCursorError::Allocation)?,
        )
    }

    pub(super) fn try_new_capacity(capacity: usize) -> Result<Self, SearchCursorError> {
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

    pub(super) fn capacity_for(settle_budget: usize) -> Option<usize> {
        let capacity = settle_budget.checked_add(2)?;
        if capacity > PACKED_ID_MASK as usize {
            return None;
        }
        Some(capacity)
    }

    pub(super) fn capacity(&self) -> usize {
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

    pub(super) fn vacant_id(&self) -> Option<u32> {
        if self.free_head != PACKED_ROOT_ID {
            Some(self.free_head)
        } else if self.next_unused < self.slots.len() {
            u32::try_from(self.next_unused).ok()
        } else {
            None
        }
    }

    pub(super) fn try_grow(&mut self, maximum_capacity: usize) -> Result<bool, SearchCursorError> {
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
        for (id, slot) in self.slots[..self.next_unused].iter().enumerate() {
            if matches!(slot.state(), PACKED_OPEN | PACKED_SETTLED) {
                let hash = packed_hash(slot.tile(), slot.balance());
                let bucket = packed_bucket(hash, buckets);
                links[buckets + id] = links[bucket];
                links[bucket] = write_tagged_link(id as u32, hash, link_id_mask);
            } else {
                links[buckets + id] = self.links[self.buckets + id];
            }
        }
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

    pub(super) fn slot(&self, id: u32) -> &PackedSearchSlot {
        &self.slots[id as usize]
    }

    pub(super) fn slot_mut(&mut self, id: u32) -> &mut PackedSearchSlot {
        &mut self.slots[id as usize]
    }

    pub(super) fn is_settled(&self, id: u32) -> bool {
        self.slots[id as usize].state() == PACKED_SETTLED
    }

    #[inline(always)]
    pub(super) fn locate_for_insert(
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

    pub(super) async fn locate(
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

    pub(super) fn locate_sync(&self, tile: WorldTile, balance: u32) -> Option<u32> {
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

    pub(super) fn insert(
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

    pub(super) fn update(&mut self, id: u32, action: u8, action_index: u32, cost: f64) {
        let slot = &mut self.slots[id as usize];
        slot.set_action(action, action_index);
        slot.set_cost(cost);
    }

    pub(super) fn settle(&mut self, id: u32, parent: u32) {
        self.slots[id as usize].set_settled(parent);
    }

    pub(super) async fn tombstone(&mut self, id: u32) {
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
    pub(super) fn compare_candidate(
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

pub(super) fn packed_predecessor_storage_bound(settle_budget: usize) -> Option<usize> {
    let capacity = settle_budget.checked_add(2)?;
    if capacity > PACKED_ID_MASK as usize {
        return None;
    }
    let links = capacity.checked_add(PackedSearchTable::bucket_count_for(capacity))?;
    #[cfg(unix)]
    {
        super::zeroed_buffer::storage_bound::<PackedSearchSlot>(capacity)?
            .checked_add(super::zeroed_buffer::storage_bound::<[u8; 3]>(links)?)
    }
    #[cfg(not(unix))]
    {
        capacity
            .checked_mul(std::mem::size_of::<PackedSearchSlot>())?
            .checked_add(links.checked_mul(std::mem::size_of::<[u8; 3]>())?)
    }
}

pub(super) fn packed_search_storage_bound(settle_budget: usize) -> Option<usize> {
    packed_predecessor_storage_bound(settle_budget)?.checked_add(
        settle_budget
            .checked_add(2)?
            .checked_mul(std::mem::size_of::<PackedHeapEntry>())?,
    )
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PackedHeapEntry {
    node: [u8; 3],
    parent: [u8; 3],
}

impl PackedHeapEntry {
    fn new(node: u32, parent: u32) -> Self {
        Self {
            node: write_u24(node),
            parent: write_u24(parent),
        }
    }

    fn node(self) -> u32 {
        read_u24(self.node)
    }

    fn parent(self) -> u32 {
        read_u24(self.parent)
    }
}

pub(super) struct PackedMinMaxHeap {
    entries: Vec<PackedHeapEntry>,
    // Ordinary searches need only the minimum. Build the min-max ordering
    // in place only when bounded-frontier admission first needs eviction.
    min_max: bool,
}

impl PackedMinMaxHeap {
    pub(super) fn try_new(capacity: usize) -> Option<Self> {
        let mut entries = Vec::new();
        entries.try_reserve_exact(capacity).ok()?;
        Some(Self {
            entries,
            min_max: false,
        })
    }
    /// Grow to the record table's capacity without reallocating the heap in place.
    ///
    /// Each growth allocates an exact-capacity buffer, copies only live entries,
    /// then drops the old buffer.
    pub(super) fn try_grow_to(&mut self, capacity: usize) -> Result<(), SearchCursorError> {
        if capacity <= self.entries.capacity() {
            return Ok(());
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(capacity)
            .map_err(|_| SearchCursorError::Allocation)?;
        entries.extend_from_slice(&self.entries);
        self.entries = entries;
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    // Each sift has at most 22 levels. Ordinary heap work belongs to the
    // caller's bounded expansion or transport unit.
    pub(super) fn push(&mut self, table: &mut PackedSearchTable, node: u32, parent: u32) {
        let position = self.entries.len();
        // The caller grows the heap with the record table before a push
        // (`try_grow_to`), so a push never reallocates the buffer in place.
        debug_assert!(position < self.entries.capacity());
        self.entries.push(PackedHeapEntry::new(node, parent));
        table.slot_mut(node).set_open(position);
        if self.min_max {
            self.bubble_up(position, table);
        } else {
            self.bubble_up_binary(position, table);
        }
    }

    pub(super) fn pop_min(&mut self, table: &mut PackedSearchTable) -> Option<(u32, u32)> {
        let first = *self.entries.first()?;
        let last = self.entries.pop().expect("nonempty packed heap");
        if !self.entries.is_empty() {
            self.entries[0] = last;
            if self.min_max {
                table.slot_mut(last.node()).set_open(0);
                self.trickle_down_min(0, table);
            } else {
                self.trickle_down_binary(0, table);
            }
        }
        Some((first.node(), first.parent()))
    }

    pub(super) async fn worst_id(&mut self, table: &mut PackedSearchTable) -> Option<u32> {
        self.enable_min_max(table).await;
        let index = self.maximum_index(table)?;
        Some(self.entries[index].node())
    }

    pub(super) async fn remove_worst(&mut self, table: &mut PackedSearchTable) -> Option<u32> {
        self.enable_min_max(table).await;
        let index = self.maximum_index(table)?;
        work_unit().await;
        let removed = self.entries[index].node();
        let last = self.entries.pop().expect("nonempty packed heap");
        if index < self.entries.len() {
            self.entries[index] = last;
            table.slot_mut(last.node()).set_open(index);
            self.repair_at(index, table);
        }
        Some(removed)
    }

    pub(super) fn decrease_key(&mut self, table: &mut PackedSearchTable, node: u32, parent: u32) {
        let position = table.slot(node).heap_position();
        self.entries[position].parent = write_u24(parent);
        if !self.min_max {
            self.bubble_up_binary(position, table);
            return;
        }
        if is_min_level(position) {
            self.bubble_up_min(position, table);
            return;
        }
        let parent_position = (position - 1) / 2;
        if self
            .compare_positions(position, parent_position, table)
            .is_lt()
        {
            self.swap(position, parent_position, table);
            self.bubble_up_min(parent_position, table);
            self.trickle_down_max(position, table);
        } else {
            self.trickle_down_max(position, table);
        }
    }

    fn bubble_up_binary(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        let entry = self.entries[position];
        let slot = *table.slot(entry.node());
        while position != 0 {
            let parent = (position - 1) / 2;
            let parent_entry = self.entries[parent];
            if !table
                .compare_candidate(
                    slot.cost(),
                    slot.tile(),
                    slot.balance(),
                    parent_entry.node(),
                )
                .is_lt()
            {
                break;
            }
            self.entries[position] = parent_entry;
            table.slot_mut(parent_entry.node()).set_open(position);
            position = parent;
        }
        self.entries[position] = entry;
        table.slot_mut(entry.node()).set_open(position);
    }

    fn trickle_down_binary(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        let start = position;
        let entry = self.entries[position];
        let slot = *table.slot(entry.node());
        // A replacement from the last leaf usually belongs near the bottom.
        // Promote the smaller child without comparing the replacement at each
        // level, then find its final position on the return path. The result
        // matches the classic sift-down only because every (tile, balance)
        // key occurs at most once in the heap, so the comparator never ties.
        while position * 2 + 1 < self.entries.len() {
            let left = position * 2 + 1;
            let right = left + 1;
            let child = if right < self.entries.len()
                && self.compare_positions(right, left, table).is_lt()
            {
                right
            } else {
                left
            };
            let child_entry = self.entries[child];
            self.entries[position] = child_entry;
            table.slot_mut(child_entry.node()).set_open(position);
            position = child;
        }
        while position > start {
            let parent = (position - 1) / 2;
            let parent_entry = self.entries[parent];
            if !table
                .compare_candidate(
                    slot.cost(),
                    slot.tile(),
                    slot.balance(),
                    parent_entry.node(),
                )
                .is_lt()
            {
                break;
            }
            self.entries[position] = parent_entry;
            table.slot_mut(parent_entry.node()).set_open(position);
            position = parent;
        }
        self.entries[position] = entry;
        table.slot_mut(entry.node()).set_open(position);
    }

    async fn enable_min_max(&mut self, table: &mut PackedSearchTable) {
        if self.min_max {
            return;
        }
        for position in (0..self.entries.len() / 2).rev() {
            work_unit().await;
            if is_min_level(position) {
                self.trickle_down_min(position, table);
            } else {
                self.trickle_down_max(position, table);
            }
        }
        self.min_max = true;
    }

    fn bubble_up(&mut self, position: usize, table: &mut PackedSearchTable) {
        if position == 0 {
            return;
        }
        let parent = (position - 1) / 2;
        if is_min_level(position) {
            if self.compare_positions(position, parent, table).is_gt() {
                self.swap(position, parent, table);
                self.bubble_up_max(parent, table);
            } else {
                self.bubble_up_min(position, table);
            }
        } else if self.compare_positions(position, parent, table).is_lt() {
            self.swap(position, parent, table);
            self.bubble_up_min(parent, table);
        } else {
            self.bubble_up_max(position, table);
        }
    }

    fn bubble_up_min(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        while position >= 3 {
            let grandparent = (position - 3) / 4;
            if self.compare_positions(position, grandparent, table).is_lt() {
                self.swap(position, grandparent, table);
                position = grandparent;
            } else {
                break;
            }
        }
    }

    fn bubble_up_max(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        while position >= 3 {
            let grandparent = (position - 3) / 4;
            if self.compare_positions(position, grandparent, table).is_gt() {
                self.swap(position, grandparent, table);
                position = grandparent;
            } else {
                break;
            }
        }
    }

    fn trickle_down_min(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        loop {
            let Some(candidate) = self.extreme_descendant(position, table, true) else {
                return;
            };
            if is_grandchild(position, candidate) {
                if self.compare_positions(candidate, position, table).is_lt() {
                    self.swap(candidate, position, table);
                    let parent = (candidate - 1) / 2;
                    if self.compare_positions(candidate, parent, table).is_gt() {
                        self.swap(candidate, parent, table);
                    }
                    position = candidate;
                } else {
                    return;
                }
            } else {
                if self.compare_positions(candidate, position, table).is_lt() {
                    self.swap(candidate, position, table);
                }
                return;
            }
        }
    }

    fn trickle_down_max(&mut self, mut position: usize, table: &mut PackedSearchTable) {
        loop {
            let Some(candidate) = self.extreme_descendant(position, table, false) else {
                return;
            };
            if is_grandchild(position, candidate) {
                if self.compare_positions(candidate, position, table).is_gt() {
                    self.swap(candidate, position, table);
                    let parent = (candidate - 1) / 2;
                    if self.compare_positions(candidate, parent, table).is_lt() {
                        self.swap(candidate, parent, table);
                    }
                    position = candidate;
                } else {
                    return;
                }
            } else {
                if self.compare_positions(candidate, position, table).is_gt() {
                    self.swap(candidate, position, table);
                }
                return;
            }
        }
    }

    fn repair_at(&mut self, position: usize, table: &mut PackedSearchTable) {
        if position == 0 {
            self.trickle_down_min(position, table);
            return;
        }
        let parent = (position - 1) / 2;
        if is_min_level(position) {
            if self.compare_positions(position, parent, table).is_gt() {
                self.swap(position, parent, table);
                self.bubble_up_max(parent, table);
                self.trickle_down_max(parent, table);
                self.trickle_down_min(position, table);
            } else if position >= 3
                && self
                    .compare_positions(position, (position - 3) / 4, table)
                    .is_lt()
            {
                let grandparent = (position - 3) / 4;
                self.swap(position, grandparent, table);
                self.bubble_up_min(grandparent, table);
                self.trickle_down_min(position, table);
            } else {
                self.trickle_down_min(position, table);
            }
        } else if self.compare_positions(position, parent, table).is_lt() {
            self.swap(position, parent, table);
            self.bubble_up_min(parent, table);
            self.trickle_down_min(parent, table);
            self.trickle_down_max(position, table);
        } else if position >= 3
            && self
                .compare_positions(position, (position - 3) / 4, table)
                .is_gt()
        {
            let grandparent = (position - 3) / 4;
            self.swap(position, grandparent, table);
            self.bubble_up_max(grandparent, table);
            self.trickle_down_max(position, table);
        } else {
            self.trickle_down_max(position, table);
        }
    }

    fn maximum_index(&self, table: &PackedSearchTable) -> Option<usize> {
        match self.entries.len() {
            0 => None,
            1 => Some(0),
            2 => Some(1),
            _ if self.compare_positions(1, 2, table).is_gt() => Some(1),
            _ => Some(2),
        }
    }

    fn extreme_descendant(
        &self,
        position: usize,
        table: &PackedSearchTable,
        minimum: bool,
    ) -> Option<usize> {
        let mut best = None;
        let first_child = position * 2 + 1;
        let second_child = first_child + 1;
        for candidate in [first_child, second_child] {
            if candidate < self.entries.len()
                && best.is_none_or(|best| {
                    let order = self.compare_positions(candidate, best, table);
                    if minimum {
                        order.is_lt()
                    } else {
                        order.is_gt()
                    }
                })
            {
                best = Some(candidate);
            }
        }
        let first_grandchild = position * 4 + 3;
        for candidate in first_grandchild..first_grandchild + 4 {
            if candidate < self.entries.len()
                && best.is_none_or(|best| {
                    let order = self.compare_positions(candidate, best, table);
                    if minimum {
                        order.is_lt()
                    } else {
                        order.is_gt()
                    }
                })
            {
                best = Some(candidate);
            }
        }
        best
    }

    // Keep borrowed record loads in the sift loop instead of spilling around a call.
    #[inline(always)]
    fn compare_positions(&self, left: usize, right: usize, table: &PackedSearchTable) -> Ordering {
        let left = table.slot(self.entries[left].node());
        table.compare_candidate(
            left.cost(),
            left.tile(),
            left.balance(),
            self.entries[right].node(),
        )
    }

    fn swap(&mut self, left: usize, right: usize, table: &mut PackedSearchTable) {
        self.entries.swap(left, right);
        let left_id = self.entries[left].node();
        let right_id = self.entries[right].node();
        table.slot_mut(left_id).set_open(left);
        table.slot_mut(right_id).set_open(right);
    }
}

fn is_min_level(position: usize) -> bool {
    ((usize::BITS - (position + 1).leading_zeros() - 1) & 1) == 0
}

fn is_grandchild(parent: usize, candidate: usize) -> bool {
    candidate >= parent * 4 + 3
}

pub(super) trait Budget {
    type Key: SearchKey;
    const METERED: bool;
    fn start(&self, tile: WorldTile) -> Self::Key;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool;
    async fn cross<'a>(
        &mut self,
        key: Self::Key,
        edge: EdgeFactsRef<'a>,
        state: &WorldState,
        relax: Relax,
    ) -> Result<Option<Self::Key>, ()>;
    fn finish(self, tree: PackedSearchTable, reached: HashMap<WorldTile, u32>) -> Predecessors;
}

pub(super) struct Unmetered;
impl Budget for Unmetered {
    type Key = WorldTile;
    fn start(&self, tile: WorldTile) -> WorldTile {
        tile
    }
    const METERED: bool = false;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool {
        edge_allowed(state, edge, relax)
    }
    async fn cross<'a>(
        &mut self,
        key: WorldTile,
        _: EdgeFactsRef<'a>,
        _: &WorldState,
        _: Relax,
    ) -> Result<Option<WorldTile>, ()> {
        Ok(Some(key))
    }
    fn finish(self, tree: PackedSearchTable, _: HashMap<WorldTile, u32>) -> Predecessors {
        Predecessors::Tiles(tree)
    }
}

pub(super) struct ResourceBudget {
    ids: Vec<i32>,
    balances: Vec<[i32; RESOURCE_LIMIT]>,
    intern: HashMap<[i32; RESOURCE_LIMIT], u32>,
}

pub(crate) async fn can_carry<'a>(
    edge: EdgeFactsRef<'a>,
    state: &WorldState,
    returned: &HashSet<i32>,
) -> bool {
    for &(id, count) in edge.item_req() {
        work_unit().await;
        if state.inv.get(&id).copied().unwrap_or(0) < count && !returned.contains(&id) {
            return false;
        }
    }
    for &(id, packed_count) in edge.consumed_req() {
        work_unit().await;
        let carried = state.inv.get(&id).copied().unwrap_or(0);
        if carried < edge.consumption_count(id, packed_count, carried) && !returned.contains(&id) {
            return false;
        }
    }
    true
}
impl ResourceBudget {
    pub(super) async fn new(
        graph: &TransportGraph,
        state: &WorldState,
        teleports: bool,
        relax: Relax,
    ) -> Result<Option<Self>, ()> {
        if matches!(relax, Relax::CarryWorn | Relax::CarryWornUnknownQuest) {
            return Ok(None);
        }
        let edges = || all_route_edges(graph, teleports);
        let mut has_paid_hop = false;
        for edge in edges() {
            work_unit().await;
            if !edge.consumed_req().is_empty() && edge_allowed(state, edge, relax) {
                has_paid_hop = true;
                break;
            }
        }
        // No paid hop can be the first one: no returns can then become available.
        if !has_paid_hop {
            return Ok(None);
        }

        let mut carry_rows = 0usize;
        let mut return_rows = 0usize;
        for edge in edges() {
            work_unit().await;
            carry_rows = carry_rows
                .checked_add(edge.item_req().len())
                .and_then(|rows| rows.checked_add(edge.consumed_req().len()))
                .and_then(|rows| rows.checked_add(edge.item_returns().len()))
                .ok_or(())?;
            return_rows = return_rows
                .checked_add(edge.item_returns().len())
                .ok_or(())?;
        }
        let mut possible_returns = HashSet::new();
        possible_returns.try_reserve(return_rows).map_err(|_| ())?;
        loop {
            let mut changed = false;
            for edge in edges() {
                work_unit().await;
                if !fixed_allowed(state, edge, relax)
                    || !can_carry(EdgeFactsRef::Compact(edge), state, &possible_returns).await
                {
                    continue;
                }
                for &(id, _) in edge.item_returns() {
                    work_unit().await;
                    if possible_returns.insert(id) {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let mut totals = HashMap::<i32, i64>::new();
        totals.try_reserve(carry_rows).map_err(|_| ())?;
        let mut held = HashMap::<i32, i32>::new();
        held.try_reserve(carry_rows).map_err(|_| ())?;
        let mut ids = Vec::new();
        ids.try_reserve_exact(carry_rows).map_err(|_| ())?;
        for (index, edge) in edges().enumerate() {
            work_unit().await;
            if !fixed_allowed(state, edge, relax)
                || !can_carry(EdgeFactsRef::Compact(edge), state, &possible_returns).await
            {
                continue;
            }
            let multiplicity = if edge.player_delta().is_some() && index < graph.edge_count() {
                let (min, max) = graph.takeoff_bounds(index);
                (i64::from(max.x) - i64::from(min.x) + 1)
                    * (i64::from(max.z) - i64::from(min.z) + 1)
            } else {
                1
            };
            for &(id, packed_count) in edge.consumed_req() {
                work_unit().await;
                let count = edge.consumption_count(id, packed_count, i32::MAX);
                let total = totals.entry(id).or_default();
                *total = total.saturating_add(i64::from(count).saturating_mul(multiplicity));
                ids.push(id);
            }
            for &(id, _) in edge.item_returns() {
                work_unit().await;
                ids.push(id);
            }
            for &(id, count) in edge.item_req() {
                work_unit().await;
                let peak = held.entry(id).or_default();
                *peak = (*peak).max(count);
            }
        }

        // Every shortest unconstrained path is simple (positive hop costs).
        // Each absolute landing is visited at most once; relative edges can
        // be used once per admissible takeoff. Ignoring credits gives an upper
        // bound, including a held gate after all spend.
        // A returned variant can unlock a held gate even with ample inputs.
        let mut enough = true;
        for (&id, &total) in &totals {
            work_unit().await;
            if i64::from(state.inv.get(&id).copied().unwrap_or(0))
                < total.saturating_add(i64::from(held.get(&id).copied().unwrap_or(0)))
            {
                enough = false;
                break;
            }
        }
        if enough {
            for (&id, &count) in &held {
                work_unit().await;
                if state.inv.get(&id).copied().unwrap_or(0) < count
                    && (totals.contains_key(&id) || possible_returns.contains(&id))
                {
                    enough = false;
                    break;
                }
            }
        }
        if enough {
            return Ok(None);
        }

        sort_unstable_by_cooperative(&mut ids, |left, right| left.cmp(right)).await;
        dedup_sorted_by_cooperative(&mut ids).await;
        if ids.len() > RESOURCE_LIMIT {
            return Err(());
        }
        let mut initial = [0; RESOURCE_LIMIT];
        for (index, id) in ids.iter().enumerate() {
            work_unit().await;
            initial[index] = state.inv.get(id).copied().unwrap_or(0).max(0);
        }
        let mut balances = Vec::new();
        balances.try_reserve_exact(1).map_err(|_| ())?;
        balances.push(initial);
        let mut intern = HashMap::new();
        intern.try_reserve(1).map_err(|_| ())?;
        intern.insert(initial, 0);
        Ok(Some(Self {
            ids,
            balances,
            intern,
        }))
    }

    fn count(&self, balance: &[i32; RESOURCE_LIMIT], state: &WorldState, id: i32) -> i32 {
        self.ids.binary_search(&id).map_or_else(
            |_| state.inv.get(&id).copied().unwrap_or(0),
            |index| balance[index],
        )
    }
}
/// All route edges: walk edges plus, when `teleports` is set, teleport edges.
fn all_route_edges(
    graph: &TransportGraph,
    teleports: bool,
) -> impl Iterator<Item = EdgeRef<'_>> + '_ {
    graph
        .edges()
        .chain(graph.teleports().filter(move |_| teleports))
}

pub(super) fn fixed_allowed<'a>(
    state: &WorldState,
    edge: impl EdgeFacts<'a>,
    relax: Relax,
) -> bool {
    let fixed_requirements = match relax {
        Relax::Strict | Relax::UnknownQuest | Relax::ActionableQuest(_) => {
            state.fixed_reqs_allow(edge)
        }
        Relax::EntranceExclusions => state.fixed_reqs_allow_ignoring_exclusions(edge),
        Relax::CarryWorn | Relax::CarryWornUnknownQuest => {
            unreachable!("unmetered diagnosis")
        }
    };
    fixed_requirements
        && state.worn_req_allows(edge)
        && (relax == Relax::EntranceExclusions || state.worn_all_req_allows(edge))
        && match relax {
            Relax::Strict | Relax::EntranceExclusions => state.quest_gates(edge) == Truth::True,
            Relax::UnknownQuest => state.quest_gates(edge) != Truth::False,
            Relax::ActionableQuest(relaxation) => relaxation.allows(state, edge),
            Relax::CarryWorn | Relax::CarryWornUnknownQuest => {
                unreachable!("unmetered diagnosis")
            }
        }
}

impl Budget for ResourceBudget {
    type Key = ResourceKey;
    fn start(&self, tile: WorldTile) -> ResourceKey {
        ResourceKey { tile, balance: 0 }
    }
    const METERED: bool = true;
    fn allowed<'a>(&self, state: &WorldState, edge: impl EdgeFacts<'a>, relax: Relax) -> bool {
        fixed_allowed(state, edge, relax)
    }
    async fn cross<'a>(
        &mut self,
        key: ResourceKey,
        edge: EdgeFactsRef<'a>,
        state: &WorldState,
        _: Relax,
    ) -> Result<Option<ResourceKey>, ()> {
        let mut balance = self.balances[key.balance as usize];
        for &(id, count) in edge.item_req() {
            work_unit().await;
            if self.count(&balance, state, id) < count {
                return Ok(None);
            }
        }
        if edge.consumed_req().is_empty() && edge.item_returns().is_empty() {
            return Ok(Some(key));
        }
        for &(id, packed_count) in edge.consumed_req() {
            work_unit().await;
            let Ok(index) = self.ids.binary_search(&id) else {
                return Ok(None);
            };
            let count = edge.consumption_count(id, packed_count, balance[index]);
            if balance[index] < count {
                return Ok(None);
            }
            balance[index] -= count;
        }
        for &(id, count) in edge.item_returns() {
            work_unit().await;
            let index = self.ids.binary_search(&id).map_err(|_| ())?;
            balance[index] = balance[index].saturating_add(count);
        }
        let index = if let Some(&index) = self.intern.get(&balance) {
            index
        } else {
            if self.balances.len() == BALANCE_LIMIT {
                return Err(());
            }
            self.balances.try_reserve(1).map_err(|_| ())?;
            self.intern.try_reserve(1).map_err(|_| ())?;
            let index = u32::try_from(self.balances.len()).map_err(|_| ())?;
            self.balances.push(balance);
            self.intern.insert(balance, index);
            index
        };
        Ok(Some(ResourceKey {
            balance: index,
            ..key
        }))
    }
    fn finish(self, tree: PackedSearchTable, reached: HashMap<WorldTile, u32>) -> Predecessors {
        Predecessors::Resources { tree, reached }
    }
}

pub(crate) enum Predecessors {
    Tiles(PackedSearchTable),
    Resources {
        tree: PackedSearchTable,
        // The map key already holds the tile. Retain only its first settled
        // resource balance, not another copy of the same coordinates.
        reached: HashMap<WorldTile, u32>,
    },
}

pub(super) enum BacktraceStep {
    Walk { tile: WorldTile },
    Transport { tile: WorldTile, index: usize },
    Teleport { tile: WorldTile, index: usize },
    EssenceReturn { tile: WorldTile, portal: usize },
}

pub(super) struct RouteBacktrace<'a> {
    tree: &'a PackedSearchTable,
    current: Option<u32>,
    tile: WorldTile,
}

impl RouteBacktrace<'_> {
    pub(super) fn current_tile(&self) -> WorldTile {
        self.tile
    }

    pub(super) fn next(&mut self) -> Option<BacktraceStep> {
        let current = self.current?;
        let slot = *self.tree.slot(current);
        let parent = slot.parent();
        if parent == PACKED_ROOT_ID {
            self.current = None;
            return None;
        }
        let tile = self.tile;
        self.tile = self.tree.slot(parent).tile();
        self.current = Some(parent);
        let index = slot.action_index() as usize;
        Some(match slot.action() {
            0 => BacktraceStep::Walk { tile },
            1 => BacktraceStep::Transport { tile, index },
            2 => BacktraceStep::Teleport { tile, index },
            _ => BacktraceStep::EssenceReturn {
                tile,
                portal: index,
            },
        })
    }
}

impl Predecessors {
    pub(super) fn empty() -> Self {
        Self::Tiles(PackedSearchTable::empty())
    }

    pub(super) fn capacity(&self) -> usize {
        match self {
            Self::Tiles(tree) => tree.capacity(),
            Self::Resources { tree, reached } => tree.capacity() + reached.capacity(),
        }
    }

    pub(super) fn backtrace(&self, to: WorldTile) -> Option<RouteBacktrace<'_>> {
        Some(match self {
            Self::Tiles(tree) => RouteBacktrace {
                tree,
                current: tree.locate_sync(to, 0),
                tile: to,
            },
            Self::Resources { tree, reached } => {
                let &balance = reached.get(&to)?;
                RouteBacktrace {
                    tree,
                    current: tree.locate_sync(to, balance),
                    tile: to,
                }
            }
        })
    }

    pub(super) fn reconstruct(
        &self,
        to: WorldTile,
        graph: &TransportGraph,
        model: CostModel,
        essence: Option<&EssenceSession>,
    ) -> (Vec<Leg>, f64) {
        super::reconstruct_packed(self, to, graph, model, essence)
    }
}
