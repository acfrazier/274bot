//! The bounded native sort planner: move counts, insert and swap plans.

use super::*;

/// The arrange mode used to interpret a bank move.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankSortMode {
    /// Exchange the two indexed slots.
    Swap,
    /// Remove from the source slot and insert at the post-removal target index.
    Insert,
}

/// One zero-based bank-slot move.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BankMove {
    /// Source slot.
    pub from: u16,
    /// Destination slot. Insert mode uses the post-removal index.
    pub to: u16,
}

/// Typed failures from constructing or using a bounded planner.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum SortPlanError {
    /// Scratch capacity exceeds the largest representable slot count.
    #[error("bank capacity {capacity} exceeds u16::MAX")]
    CapacityTooLarge {
        /// Requested slot capacity.
        capacity: usize,
    },
    /// The input rows do not fit the caller's scratch.
    #[error("bank has {rows} rows, exceeding scratch capacity {capacity}")]
    RowsExceedCapacity {
        /// Scratch slot capacity.
        capacity: usize,
        /// Number of supplied rows.
        rows: usize,
    },
}

/// Results of one plan, including both strategy costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanSummary {
    /// Chosen strategy (ties choose swap, unless `force` selected one).
    pub mode: BankSortMode,
    /// Total swaps in the swap strategy.
    pub swap_move_count: usize,
    /// Total inserts in the insert strategy.
    pub insert_move_count: usize,
    /// Total moves in the chosen strategy.
    pub move_count: usize,
    /// Whether the observed slots were dense `0..rows.len()`.
    pub is_dense: bool,
}

/// Reusable caller-owned planner scratch.
///
/// The six full `u16` arrays and one packed anchor bitset use at most
/// `12*N + 2*ceil(N/16)` bytes of backing capacity (below the required
/// `16*N` payload ceiling), plus the fixed `Vec` headers and plan metadata.
/// Rows and move lists are never copied into owned storage. Construct this once
/// for the bank capacity and reuse it for every observed-round re-plan.
pub struct BankSortScratch {
    capacity: usize,
    len: usize,
    dense: bool,
    mode: BankSortMode,
    swap_move_count: usize,
    insert_move_count: usize,
    rows_by_slot: Vec<u16>,
    target_of: Vec<u16>,
    slot_of: Vec<u16>,
    insert_order: Vec<u16>,
    lis_tails: Vec<u16>,
    lis_prev: Vec<u16>,
    anchor_bits: Vec<u16>,
}

impl BankSortScratch {
    /// Creates reusable scratch for a bank with `capacity` slots.
    pub fn new(capacity: usize) -> Result<Self, SortPlanError> {
        if capacity > usize::from(u16::MAX) {
            return Err(SortPlanError::CapacityTooLarge { capacity });
        }
        let anchor_words = capacity.div_ceil(u16::BITS as usize);
        Ok(Self {
            capacity,
            len: 0,
            dense: false,
            mode: BankSortMode::Swap,
            swap_move_count: 0,
            insert_move_count: 0,
            rows_by_slot: vec![0; capacity],
            target_of: vec![0; capacity],
            slot_of: vec![0; capacity],
            insert_order: vec![0; capacity],
            lis_tails: vec![0; capacity],
            lis_prev: vec![u16::MAX; capacity],
            anchor_bits: vec![0; anchor_words],
        })
    }

    /// Returns the bank capacity this scratch was created for.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Plans a bank sort without owning or converting input rows.
    ///
    /// `overrides` is checked before the built-in category table. Rows with
    /// non-dense slots produce the upstream no-move swap plan.
    pub fn plan<R, F>(
        &mut self,
        rows: &[R],
        overrides: F,
        force: Option<BankSortMode>,
    ) -> Result<PlanSummary, SortPlanError>
    where
        R: BankSortRow,
        F: Fn(i32) -> Option<BankCategory>,
    {
        self.len = 0;
        self.dense = false;
        self.mode = BankSortMode::Swap;
        self.swap_move_count = 0;
        self.insert_move_count = 0;
        if rows.len() > self.capacity {
            return Err(SortPlanError::RowsExceedCapacity {
                capacity: self.capacity,
                rows: rows.len(),
            });
        }
        self.len = rows.len();
        self.rank_by_slot(rows);
        if !self.dense {
            for (index, target_slot) in self.slot_of[..self.len].iter_mut().enumerate() {
                *target_slot = u16::try_from(index).expect("slot index is within the u16 capacity");
            }
            return Ok(PlanSummary {
                mode: BankSortMode::Swap,
                swap_move_count: 0,
                insert_move_count: 0,
                move_count: 0,
                is_dense: false,
            });
        }

        self.order_inserts(rows, &overrides);
        self.swap_move_count = self.count_swaps();
        self.insert_move_count = self.count_inserts();
        let cheaper = if self.insert_move_count < self.swap_move_count {
            BankSortMode::Insert
        } else {
            BankSortMode::Swap
        };
        self.mode = force.unwrap_or(cheaper);
        let move_count = match self.mode {
            BankSortMode::Swap => self.swap_move_count,
            BankSortMode::Insert => self.insert_move_count,
        };
        Ok(PlanSummary {
            mode: self.mode,
            swap_move_count: self.swap_move_count,
            insert_move_count: self.insert_move_count,
            move_count,
            is_dense: true,
        })
    }

    /// Numbers the posted rows in slot order and records whether their slots are dense.
    fn rank_by_slot<R: BankSortRow>(&mut self, rows: &[R]) {
        for (index, row_index) in self.rows_by_slot[..self.len].iter_mut().enumerate() {
            *row_index = u16::try_from(index).expect("row index is within the u16 capacity");
        }
        self.rows_by_slot[..self.len]
            .sort_unstable_by(|&left, &right| compare_slots(rows, left, right));
        self.dense = self.rows_by_slot[..self.len]
            .iter()
            .enumerate()
            .all(|(slot, &row_index)| rows[usize::from(row_index)].slot() == slot as i32);
    }

    /// Orders the rows for an insert plan and records where each slot's row lands.
    fn order_inserts<R, F>(&mut self, rows: &[R], overrides: &F)
    where
        R: BankSortRow,
        F: Fn(i32) -> Option<BankCategory>,
    {
        for (slot, target) in self.insert_order[..self.len].iter_mut().enumerate() {
            *target = u16::try_from(slot).expect("slot index is within the u16 capacity");
        }
        let len = self.len;
        let rows_by_slot = &self.rows_by_slot;
        self.insert_order[..len].sort_unstable_by(|&left_slot, &right_slot| {
            compare_insert_slots(rows, rows_by_slot, overrides, left_slot, right_slot)
        });
        for (target_index, &source_slot) in self.insert_order[..self.len].iter().enumerate() {
            self.target_of[usize::from(source_slot)] =
                u16::try_from(target_index).expect("target index is within the u16 capacity");
            self.slot_of[target_index] = source_slot;
        }
    }

    /// Fills `out` with the first chosen moves, in upstream send order.
    ///
    /// The same first moves are returned on each call; the bank operation
    /// observes its batch and re-plans from the new snapshot.
    pub fn first_moves(&mut self, out: &mut [BankMove]) -> usize {
        let count = out.len().min(match self.mode {
            BankSortMode::Swap => self.swap_move_count,
            BankSortMode::Insert => self.insert_move_count,
        });
        if !self.dense || count == 0 {
            return 0;
        }
        match self.mode {
            BankSortMode::Swap => self.write_swap_moves(out, count),
            BankSortMode::Insert => self.write_insert_moves(out, count),
        }
    }

    /// Returns the item id at `target_index` in the planned layout.
    ///
    /// Use the same `rows` slice supplied to the preceding `plan` call.
    pub fn layout_id<R: BankSortRow>(&self, rows: &[R], target_index: usize) -> Option<i32> {
        if target_index >= self.len {
            return None;
        }
        let source_slot = usize::from(self.slot_of[target_index]);
        let row_index = usize::from(*self.rows_by_slot.get(source_slot)?);
        rows.get(row_index).map(|row| row.id())
    }

    /// Iterates unmatched ids in bank-slot order, excluding category overrides.
    /// A non-dense input has no unmatched result, matching the early plan exit.
    pub fn unmatched_ids<'a, R, F>(
        &'a self,
        rows: &'a [R],
        overrides: F,
    ) -> impl Iterator<Item = i32> + 'a
    where
        R: BankSortRow + 'a,
        F: Fn(i32) -> Option<BankCategory> + 'a,
    {
        let len = if self.dense { self.len } else { 0 };
        self.rows_by_slot[..len]
            .iter()
            .filter_map(move |&row_index| {
                let row = rows.get(usize::from(row_index))?;
                (overrides(row.id()).is_none() && is_unmatched(row)).then_some(row.id())
            })
    }

    fn count_swaps(&mut self) -> usize {
        self.insert_order[..self.len].copy_from_slice(&self.target_of[..self.len]);
        for (slot, &target) in self.target_of[..self.len].iter().enumerate() {
            self.lis_prev[usize::from(target)] =
                u16::try_from(slot).expect("slot index is within the u16 capacity");
        }
        let mut moves = 0;
        for want in 0..self.len {
            let want_u16 = u16::try_from(want).expect("slot index is within the u16 capacity");
            if self.insert_order[want] == want_u16 {
                continue;
            }
            let from = usize::from(self.lis_prev[want]);
            let displaced = usize::from(self.insert_order[want]);
            self.insert_order[want] = want_u16;
            self.insert_order[from] = u16::try_from(displaced).expect("target is within capacity");
            self.lis_prev[want] = want_u16;
            self.lis_prev[displaced] = u16::try_from(from).expect("slot is within capacity");
            moves += 1;
        }
        moves
    }

    fn count_inserts(&mut self) -> usize {
        self.build_anchor_bits();
        self.insert_order[..self.len].copy_from_slice(&self.target_of[..self.len]);
        let mut moves = 0;
        for want in 0..self.len {
            if self.is_anchor(want) {
                continue;
            }
            let want_u16 = u16::try_from(want).expect("target index is within the u16 capacity");
            let from = self.insert_order[..self.len]
                .iter()
                .position(|&value| value == want_u16)
                .expect("target permutation contains every rank");
            let to = self.insert_destination(from, want_u16);
            if to != from {
                self.move_insert_order(from, to, want_u16);
                moves += 1;
            }
        }
        moves
    }

    fn write_swap_moves(&mut self, out: &mut [BankMove], count: usize) -> usize {
        self.insert_order[..self.len].copy_from_slice(&self.target_of[..self.len]);
        for (slot, &target) in self.target_of[..self.len].iter().enumerate() {
            self.lis_prev[usize::from(target)] =
                u16::try_from(slot).expect("slot index is within the u16 capacity");
        }
        let mut written = 0;
        for want in 0..self.len {
            let want_u16 = u16::try_from(want).expect("slot index is within the u16 capacity");
            if self.insert_order[want] == want_u16 {
                continue;
            }
            let from = usize::from(self.lis_prev[want]);
            let displaced = usize::from(self.insert_order[want]);
            out[written] = BankMove {
                from: u16::try_from(from).expect("slot is within capacity"),
                to: want_u16,
            };
            written += 1;
            self.insert_order[want] = want_u16;
            self.insert_order[from] = u16::try_from(displaced).expect("target is within capacity");
            self.lis_prev[want] = want_u16;
            self.lis_prev[displaced] = u16::try_from(from).expect("slot is within capacity");
            if written == count {
                break;
            }
        }
        written
    }

    fn write_insert_moves(&mut self, out: &mut [BankMove], count: usize) -> usize {
        self.build_anchor_bits();
        self.insert_order[..self.len].copy_from_slice(&self.target_of[..self.len]);
        let mut written = 0;
        for want in 0..self.len {
            if self.is_anchor(want) {
                continue;
            }
            let want_u16 = u16::try_from(want).expect("target index is within the u16 capacity");
            let from = self.insert_order[..self.len]
                .iter()
                .position(|&value| value == want_u16)
                .expect("target permutation contains every rank");
            let to = self.insert_destination(from, want_u16);
            if to != from {
                out[written] = BankMove {
                    from: u16::try_from(from).expect("slot is within capacity"),
                    to: u16::try_from(to).expect("slot is within capacity"),
                };
                self.move_insert_order(from, to, want_u16);
                written += 1;
                if written == count {
                    break;
                }
            }
        }
        written
    }

    fn insert_destination(&self, from: usize, want: u16) -> usize {
        let mut rest_index = 0;
        let mut to = 0;
        for index in 0..self.len {
            if index == from {
                continue;
            }
            if self.insert_order[index] < want {
                to = rest_index + 1;
            }
            rest_index += 1;
        }
        to
    }

    fn move_insert_order(&mut self, from: usize, to: usize, item: u16) {
        if from > to {
            self.insert_order[to..=from].rotate_right(1);
        } else if from < to {
            self.insert_order[from..=to].rotate_left(1);
        }
        self.insert_order[to] = item;
    }

    fn build_anchor_bits(&mut self) {
        self.anchor_bits.fill(0);
        let mut lis_len = 0;
        for index in 0..self.len {
            let value = self.target_of[index];
            let mut low = 0;
            let mut high = lis_len;
            while low < high {
                let middle = (low + high) / 2;
                if self.target_of[usize::from(self.lis_tails[middle])] < value {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            self.lis_prev[index] = if low == 0 {
                u16::MAX
            } else {
                self.lis_tails[low - 1]
            };
            self.lis_tails[low] = u16::try_from(index).expect("LIS index is within capacity");
            if low == lis_len {
                lis_len += 1;
            }
        }
        if lis_len == 0 {
            return;
        }
        let mut index = self.lis_tails[lis_len - 1];
        loop {
            let target = usize::from(self.target_of[usize::from(index)]);
            self.set_anchor(target);
            let previous = self.lis_prev[usize::from(index)];
            if previous == u16::MAX {
                break;
            }
            index = previous;
        }
    }

    fn set_anchor(&mut self, index: usize) {
        let bits_per_word = u16::BITS as usize;
        self.anchor_bits[index / bits_per_word] |= 1 << (index % bits_per_word);
    }

    fn is_anchor(&self, index: usize) -> bool {
        let bits_per_word = u16::BITS as usize;
        (self.anchor_bits[index / bits_per_word] & (1 << (index % bits_per_word))) != 0
    }
}

pub(super) fn compare_rows<R: BankSortRow + ?Sized, F: Fn(i32) -> Option<BankCategory>>(
    left: &R,
    right: &R,
    overrides: &F,
) -> Ordering {
    let left_category = overrides(left.id()).unwrap_or_else(|| category_of(left));
    let right_category = overrides(right.id()).unwrap_or_else(|| category_of(right));
    left_category
        .order_index()
        .cmp(&right_category.order_index())
        .then_with(|| rank_within(left_category, left).cmp(&rank_within(right_category, right)))
        .then_with(|| right.cost().cmp(&left.cost()))
        .then_with(|| left.id().cmp(&right.id()))
}

/// Slot order of two posted rows; the row index breaks ties.
pub(super) fn compare_slots<R: BankSortRow>(rows: &[R], left: u16, right: u16) -> Ordering {
    rows[usize::from(left)]
        .slot()
        .cmp(&rows[usize::from(right)].slot())
        .then_with(|| left.cmp(&right))
}

/// Insert-plan order of two slots, through the rows that occupy them.
pub(super) fn compare_insert_slots<R, F>(
    rows: &[R],
    rows_by_slot: &[u16],
    overrides: &F,
    left_slot: u16,
    right_slot: u16,
) -> Ordering
where
    R: BankSortRow,
    F: Fn(i32) -> Option<BankCategory>,
{
    let left_row = &rows[usize::from(rows_by_slot[usize::from(left_slot)])];
    let right_row = &rows[usize::from(rows_by_slot[usize::from(right_slot)])];
    compare_rows(left_row, right_row, overrides)
        // JavaScript's array sort is stable; slot order preserves that for equal keys.
        .then_with(|| left_slot.cmp(&right_slot))
}
