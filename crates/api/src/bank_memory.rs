//! The last-seen whole bank of one account (design-bank-snapshot §1.3–§1.5).
//!
//! The host owns one memory per account and fills it from the open bank
//! through [`BankMemory::track`]; the account's persisted hint (the
//! `bank-hints` domain of the process local-state service, `host-play`'s
//! `local_state`) fills it at login through [`BankMemory::load_hint`]. Rows are
//! `(obj id, count)` pairs sorted by id, unique, unnoted, every count
//! positive, so a count is a binary search and never a copy. A memory that
//! was never filled is `Unknown`: `count` answers `None`, never an observed
//! zero. A loaded **empty** bank is `Session` with every count `Some(0)`.

use crate::snapshot::{GameSnapshot, ItemView};

/// The most rows a persisted hint may carry; a longer file is rejected and
/// the memory stays `Unknown` (design-bank-snapshot §1.4).
pub const MAX_HINT_ROWS: usize = 1024;

/// Where the rows came from (design-bank-snapshot §2.4 keys every negative
/// decision on this).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Origin {
    /// Never observed in this process and no hint loaded.
    #[default]
    Unknown,
    /// Loaded from the persisted hint, or carried across a relog: advisory.
    Hint,
    /// Observed at an open bank this login: final.
    Session,
}

/// When the rows were observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedAt {
    pub unix_secs: u64,
    pub tick: u64,
    pub bank_session: u64,
}

/// Why [`BankMemory::load_hint`] refused a row set (design-bank-snapshot
/// §1.4): the rows must be at most [`MAX_HINT_ROWS`], every count positive,
/// and the ids strictly increasing, or `count`'s binary search is wrong.
/// File-level rejects (schema, identity, io) are the state service's own;
/// the neutral projection is `local_state::ValidationReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintRowsError {
    TooManyRows,
    NonPositiveCount,
    Unsorted,
    DuplicateId,
}

impl std::fmt::Display for HintRowsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            HintRowsError::TooManyRows => "more than the row cap",
            HintRowsError::NonPositiveCount => "a count that is not positive",
            HintRowsError::Unsorted => "ids out of order",
            HintRowsError::DuplicateId => "a duplicate id",
        })
    }
}

impl std::error::Error for HintRowsError {}

/// What one frame did to the memory ([`BankMemory::track`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameEvent {
    /// No loaded bank moved and no bank closed.
    Unchanged,
    /// The first loaded table of a bank session: the rows were replaced.
    /// The owner logs this one, once per bank session.
    Opened,
    /// The loaded bank's packet generation moved again: the rows follow.
    Observed,
    /// The loaded → not-loaded edge: the bank session ended. The owner
    /// saves the hint now, once per bank session.
    Closed,
}

#[derive(Debug)]
pub struct BankMemory {
    /// Sorted unique ids, unnoted, every count > 0. Capacity is reserved
    /// from the bank's slot count on the first loaded observe and never
    /// shrinks, so a later observe allocates nothing.
    rows: Vec<(i32, i32)>,
    /// `None` while never observed (`Unknown`).
    observed_at: Option<ObservedAt>,
    origin: Origin,
    /// Bumps on every observe, load and relog so a reader can detect change.
    generation: u64,
    /// `bank_snapshot_generation` mirrored while the bank is loaded; `None`
    /// while it is not. The loaded → `None` edge is the close.
    live_generation: Option<u64>,
    /// Rows observed since the last hint save.
    dirty: bool,
}

impl Default for BankMemory {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            observed_at: None,
            origin: Origin::Unknown,
            generation: 0,
            live_generation: None,
            dirty: false,
        }
    }
}

impl BankMemory {
    /// Whether the rows mean anything: `Hint` or `Session`.
    pub fn known(&self) -> bool {
        self.origin != Origin::Unknown
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }

    pub fn observed_at(&self) -> Option<ObservedAt> {
        self.observed_at
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Rows observed since the last hint save.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// The hint owner published the rows of `generation`, which it took
    /// under a guard it has since released: nothing is pending unless the
    /// memory moved meanwhile (a later observe, load or relog bumps the
    /// generation and keeps `dirty`, so the newer rows reach the next save
    /// point).
    pub fn mark_saved(&mut self, generation: u64) {
        if self.generation == generation {
            self.dirty = false;
        }
    }

    /// The reserved row capacity (the FLOOR pin: it grows once, on the
    /// first loaded observe, and never on a later one).
    pub fn capacity(&self) -> usize {
        self.rows.capacity()
    }

    /// The stock of `id`: `None` while `Unknown`, `Some(0)` for an id the
    /// known bank does not hold. A note is another id and is never stored.
    pub fn count(&self, id: i32) -> Option<i32> {
        self.known().then(|| stock_of(&self.rows, id))
    }

    /// Every known row, sorted by id: the planner input, borrowed.
    pub fn rows(&self) -> &[(i32, i32)] {
        &self.rows
    }

    /// Replace the rows with a loaded bank table (design-bank-snapshot
    /// §1.3): the per-slot rows are folded by id (a duplicate id's count
    /// joins the kept row with `saturating_add`, `count <= 0` rows are
    /// dropped), sorted and unique. The capacity is reserved from
    /// `bank_size`, the withdraw component's slot count, so a 3-row first
    /// open never reallocates on a 40-row second one. An empty `rows` is a
    /// loaded empty bank: `Session`, every count `Some(0)`.
    pub fn observe(&mut self, rows: &[ItemView], bank_size: i32, at: ObservedAt) {
        self.rows.clear();
        self.rows.reserve(usize::try_from(bank_size).unwrap_or(0));
        self.rows.extend(
            rows.iter()
                .filter(|row| row.count > 0)
                .map(|row| (row.def.id, row.count)),
        );
        fold_sorted(&mut self.rows);
        self.origin = Origin::Session;
        self.observed_at = Some(at);
        self.generation = self.generation.wrapping_add(1);
        self.dirty = true;
    }

    /// Fill an `Unknown` memory from the persisted hint (design-bank-snapshot
    /// §1.4): `Hint` origin, the file's rows as they are, nothing to save.
    /// The rows must already be sorted, unique and positive, or the file is
    /// refused whole and the memory is left as it was.
    pub fn load_hint(
        &mut self,
        rows: Vec<(i32, i32)>,
        unix_secs: u64,
    ) -> Result<(), HintRowsError> {
        check_hint_rows(&rows)?;
        self.rows = rows;
        self.origin = Origin::Hint;
        self.observed_at = Some(ObservedAt {
            unix_secs,
            tick: 0,
            bank_session: 0,
        });
        self.generation = self.generation.wrapping_add(1);
        self.live_generation = None;
        self.dirty = false;
        Ok(())
    }

    /// A new login of the same account in this process (design-bank-snapshot
    /// §1.4): the rows stay, `dirty` stays (an unsaved session is saved at
    /// the next close or end), and a known memory becomes `Hint` — nothing
    /// proves the bank is unchanged since logout. The first loaded observe
    /// of the new session flips it back to `Session`.
    pub fn relogged(&mut self) {
        self.live_generation = None;
        if self.known() {
            self.origin = Origin::Hint;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Whether [`Self::track`] would change anything on this frame: a loaded
    /// bank whose packet generation moved, or the loaded → closed edge. A
    /// read, so the slot thread takes no write lock on an idle frame.
    pub fn frame_due(&self, snapshot: &GameSnapshot) -> bool {
        if snapshot.bank_loaded() {
            self.live_generation != snapshot.bank_snapshot_generation()
        } else {
            self.live_generation.is_some()
        }
    }

    /// Mirror one frame of the open bank (design-bank-snapshot §1.3): a
    /// loaded table whose packet generation moved replaces the rows, and the
    /// loaded → not-loaded edge is the close the owner saves on. Only a
    /// loaded table is observed — an open bank still transmitting is not.
    pub fn track(&mut self, snapshot: &GameSnapshot, unix_secs: u64) -> FrameEvent {
        if snapshot.bank_loaded() {
            let generation = snapshot.bank_snapshot_generation();
            if self.live_generation == generation {
                return FrameEvent::Unchanged;
            }
            self.observe(
                snapshot.bank(),
                snapshot.bank_size(),
                ObservedAt {
                    unix_secs,
                    tick: u64::from(snapshot.tick()),
                    bank_session: snapshot.bank_session_generation(),
                },
            );
            let first = self.live_generation.is_none();
            self.live_generation = generation;
            if first {
                FrameEvent::Opened
            } else {
                FrameEvent::Observed
            }
        } else if self.live_generation.take().is_some() {
            FrameEvent::Closed
        } else {
            FrameEvent::Unchanged
        }
    }

    /// An offline memory with these rows and origin. The rows are folded the
    /// way the host observes them: sorted, unique, positive counts only.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn seeded(rows: &[(i32, i32)], origin: Origin) -> Self {
        let mut folded: Vec<(i32, i32)> = rows
            .iter()
            .copied()
            .filter(|&(_, count)| count > 0)
            .collect();
        fold_sorted(&mut folded);
        Self {
            rows: folded,
            observed_at: (origin != Origin::Unknown).then_some(ObservedAt {
                unix_secs: 0,
                tick: 0,
                bank_session: 0,
            }),
            origin,
            generation: u64::from(origin != Origin::Unknown),
            live_generation: None,
            dirty: false,
        }
    }
}

/// The stock of `id` in sorted rows: `0` for an id the bank does not hold.
fn stock_of(rows: &[(i32, i32)], id: i32) -> i32 {
    rows.binary_search_by_key(&id, |&(row, _)| row)
        .map_or(0, |index| rows[index].1)
}

/// Sort positive `(id, count)` rows by id and fold duplicate ids into one
/// row, in place: no allocation.
fn fold_sorted(rows: &mut Vec<(i32, i32)>) {
    rows.sort_unstable_by_key(|&(id, _)| id);
    rows.dedup_by(|next, kept| {
        if next.0 == kept.0 {
            kept.1 = kept.1.saturating_add(next.1);
            true
        } else {
            false
        }
    });
}

/// The §1.4 row rules a hint file must already satisfy.
pub(crate) fn check_hint_rows(rows: &[(i32, i32)]) -> Result<(), HintRowsError> {
    if rows.len() > MAX_HINT_ROWS {
        return Err(HintRowsError::TooManyRows);
    }
    if rows.iter().any(|&(_, count)| count <= 0) {
        return Err(HintRowsError::NonPositiveCount);
    }
    for pair in rows.windows(2) {
        match pair[0].0.cmp(&pair[1].0) {
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => return Err(HintRowsError::DuplicateId),
            std::cmp::Ordering::Greater => return Err(HintRowsError::Unsorted),
        }
    }
    Ok(())
}

/// The account a name logs in as, by the client's own decoder:
/// `JString.toRawUsername(JString.toUserhash(name))`. `None` when the hash
/// spells no account at all (it is zero: no letter or digit). The bank hint
/// file is keyed by this identity (`local_state::AccountKey`); it lives
/// here because `api` is the crate that maps onto `client`, so `script`
/// stays client-free.
pub fn login_identity(name: &str) -> Option<String> {
    let hash = client::util::JString::to_userhash(name);
    (hash != 0).then(|| client::util::JString::to_raw_username(hash as i64))
}
