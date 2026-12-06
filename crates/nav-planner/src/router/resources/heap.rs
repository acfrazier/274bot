//! The packed min-max heap: an entry arena ordered so the minimum sits at the
//! root and, once bounded-frontier admission needs eviction, the maximum is
//! reachable from the top level.
use std::cmp::Ordering;

use super::slots::read_u24;
use super::slots::write_u24;
use super::slots::PackedSearchSlotExt;
use super::table::PackedSearchTable;
use crate::router::outcome::SearchCursorError;
use crate::router::sync::work_unit;

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::router::resources) struct PackedHeapEntry {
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

pub(in crate::router) struct PackedMinMaxHeap {
    entries: Vec<PackedHeapEntry>,
    // Ordinary searches need only the minimum. Build the min-max ordering
    // in place only when bounded-frontier admission first needs eviction.
    min_max: bool,
}

impl PackedMinMaxHeap {
    pub(in crate::router) fn try_new(capacity: usize) -> Option<Self> {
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
    pub(in crate::router) fn try_grow_to(
        &mut self,
        capacity: usize,
    ) -> Result<(), SearchCursorError> {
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

    pub(in crate::router) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(in crate::router) fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    // Each sift has at most 22 levels. Ordinary heap work belongs to the
    // caller's bounded expansion or transport unit.
    pub(in crate::router) fn push(
        &mut self,
        table: &mut PackedSearchTable,
        node: u32,
        parent: u32,
    ) {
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

    pub(in crate::router) fn pop_min(
        &mut self,
        table: &mut PackedSearchTable,
    ) -> Option<(u32, u32)> {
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

    pub(in crate::router) async fn worst_id(
        &mut self,
        table: &mut PackedSearchTable,
    ) -> Option<u32> {
        self.enable_min_max(table).await;
        let index = self.maximum_index(table)?;
        Some(self.entries[index].node())
    }

    pub(in crate::router) async fn remove_worst(
        &mut self,
        table: &mut PackedSearchTable,
    ) -> Option<u32> {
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

    pub(in crate::router) fn decrease_key(
        &mut self,
        table: &mut PackedSearchTable,
        node: u32,
        parent: u32,
    ) {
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
