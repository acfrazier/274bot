//! The operator's saved Load order, persisted in the preferences document
//! as `profile_order`: an object keyed by each profile's vault identity
//! (its uid, as text) with a sort key per profile. One shared order serves
//! the Fleet and the Profiles window in both front ends: it orders the
//! fleet members, Load all, every fleet view and the Profiles list; Name
//! and Status are view sorts that never change it.
//!
//! The stored form is one small member per profile (`"<uid>": <key>`): a
//! preference value is at most 4,096 bytes, so the preferences service
//! holds a large order one row per profile, and one save replaces every
//! changed row in one file replacement (all of them land or none does). A
//! move changes only the moved profiles' keys. Keys leave gaps; when two
//! neighbours have none left, or a key would leave the kept range
//! (`±2^52`), the whole order is renumbered, and a stored key outside that
//! range renumbers the order when it is read. A name is never stored: a
//! rename keeps the profile's identity, so its place follows the vault
//! whether the rename commits or fails. A profile new to the vault is
//! appended; several created in one sequence since the last reconcile —
//! an imported batch — append in that creation sequence, so the batch
//! keeps the order its source file listed, whatever order its writes
//! settled in. A deleted profile's entry is kept, unordered, while its
//! deletion is not durable (a failed deletion puts it back in its place),
//! and removed by the next save once it is. A new profile's uid is above
//! every uid the order has held, so it never takes a deleted profile's
//! place. Missing, the order is seeded in vault (alphabetical) order
//! without a write.

use serde_json::Value;

use crate::selection::ProfileIdentity;

/// The preferences key of the saved Load order.
pub const PROFILE_ORDER_KEY: &str = "profile_order";

/// Where a moved profile lands relative to its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Placement {
    /// Just before the target.
    Before(ProfileIdentity),
    /// Just after the target.
    After(ProfileIdentity),
}

/// One reorder of the saved Load order ([`crate::OperatorCommand::ReorderProfiles`],
/// staged with [`crate::OperatorSession::stage_reorder`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReorderOp {
    /// Move one profile before or after another (a drag, or a move key
    /// with the neighbouring shown row as the target). Every other profile,
    /// shown or hidden by a filter, keeps its relative order.
    Move {
        /// The profile that moves.
        moving: ProfileIdentity,
        /// Where it lands.
        to: Placement,
    },
    /// Move the marked profiles to the top, in their current relative
    /// order.
    MarkedToTop,
}

/// The list a staged reorder came from. The Fleet list reorders only while
/// it shows the saved (Load) order, and its Move marked to top reads the
/// fleet model's marks. The Profiles list always shows the saved order, so
/// its moves never depend on the Fleet's temporary view sort, and it has no
/// marks to move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReorderSurface {
    /// A Fleet row or rail drag, a TUI move key, Move marked to top.
    Fleet,
    /// A Profiles-window row drag.
    Profiles,
}

/// The gap between neighbouring sort keys of a seeded or renumbered order.
const KEY_GAP: i64 = 1 << 16;

/// The largest sort key magnitude kept. A stored key outside
/// `-KEY_LIMIT..=KEY_LIMIT` renumbers the order when it is read, and a key
/// a change would put past it renumbers instead, so no key arithmetic can
/// overflow (and every key is an integer a JSON reader holds exactly).
const KEY_LIMIT: i64 = 1 << 52;

fn in_range(key: i64) -> bool {
    (-KEY_LIMIT..=KEY_LIMIT).contains(&key)
}

/// One stored entry: a profile identity (vault uid) and its sort key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    uid: i32,
    key: i64,
}

/// The saved Load order, reconciled with the vault.
/// Not `Clone`: front ends read it ([`Self::names`]); the session copies it
/// only on an operator change or a write ([`Self::snapshot`],
/// [`Self::assign_from`]), never per frame.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProfileOrder {
    /// The vault's profiles in order: name, uid and sort key (parallel).
    names: Vec<String>,
    live: Vec<Entry>,
    /// Stored entries of profiles the vault lacks while their deletion is
    /// not durable, so a failed deletion gets its place back.
    held: Vec<Entry>,
    /// The highest uid this order has held, never lowered: a new
    /// profile's uid is above it.
    max_uid: i32,
    /// The stored keys were renumbered when read: the next reconcile asks
    /// for a write.
    renumbered: bool,
}

/// Storage changes need a save. Projection changes only invalidate views.
#[derive(Debug, Default)]
pub(crate) struct Reconciled {
    pub(crate) stored_changed: bool,
    pub(crate) sequence_changed: bool,
}

impl ProfileOrder {
    /// Become a copy of `other`, reusing this order's buffers (the
    /// highest uid seen is kept).
    pub(crate) fn assign_from(&mut self, other: &Self) {
        self.names.clone_from(&other.names);
        self.live.clone_from(&other.live);
        self.held.clone_from(&other.held);
        self.max_uid = self.max_uid.max(other.max_uid);
        self.renumbered = other.renumbered;
    }

    /// Become `loaded` (a stored value just read), keeping the highest
    /// uid seen.
    pub(crate) fn replace(&mut self, loaded: Self) {
        let max_uid = self.max_uid.max(loaded.max_uid);
        *self = loaded;
        self.max_uid = max_uid;
    }

    /// The order a stored preference value holds: its `"<uid>": <key>`
    /// members (anything else is ignored), ordered by key; renumbered when
    /// a key is out of range. Names come from the vault at
    /// [`Self::reconcile`].
    pub(crate) fn from_value(value: Option<&Value>) -> Self {
        let mut order = Self::default();
        if let Some(Value::Object(members)) = value {
            for (uid, key) in members {
                let (Ok(uid), Some(key)) = (uid.parse::<i32>(), key.as_i64()) else {
                    continue;
                };
                order.held.push(Entry { uid, key });
            }
        }
        order.held.sort_by_key(|entry| (entry.key, entry.uid));
        order.max_uid = order.held.iter().map(|entry| entry.uid).max().unwrap_or(0);
        if !order.held.iter().all(|entry| in_range(entry.key)) {
            order.renumber();
            order.renumbered = true;
        }
        order
    }

    /// The stored preference value: every live entry, and every entry
    /// whose deletion is not durable yet.
    pub(crate) fn to_value(&self) -> Value {
        let mut members = serde_json::Map::with_capacity(self.live.len() + self.held.len());
        for entry in self.live.iter().chain(&self.held) {
            members.insert(entry.uid.to_string(), Value::from(entry.key));
        }
        Value::Object(members)
    }

    /// The names, in order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Whether `name` is in the order.
    pub fn contains(&self, name: &str) -> bool {
        self.names.iter().any(|candidate| candidate == name)
    }

    /// `name`'s place (0 first).
    pub fn position(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|candidate| candidate == name)
    }

    /// Every profile's name and identity, in order. The Profiles list
    /// renders this directly: no copy, no per-frame allocation.
    pub fn entries(&self) -> impl Iterator<Item = (&str, ProfileIdentity)> + '_ {
        self.names
            .iter()
            .zip(&self.live)
            .map(|(name, entry)| (name.as_str(), ProfileIdentity::uid(entry.uid)))
    }

    /// The place (0 first) of the profile `identity` names, when it is a
    /// vault profile in this order.
    pub fn position_of(&self, identity: ProfileIdentity) -> Option<usize> {
        self.live
            .iter()
            .position(|entry| ProfileIdentity::uid(entry.uid) == identity)
    }

    /// The move a drop of `moving` onto `target` asks for in a list that
    /// shows this whole order (the Profiles list): after the target when
    /// the moving profile is above it, else before it. `None` when nothing
    /// would move (the same profile, or one this order lacks).
    pub fn drop_op(&self, moving: ProfileIdentity, target: ProfileIdentity) -> Option<ReorderOp> {
        let from = self.position_of(moving)?;
        let to = self.position_of(target)?;
        if from == to {
            return None;
        }
        Some(ReorderOp::Move {
            moving,
            to: if from < to {
                Placement::After(target)
            } else {
                Placement::Before(target)
            },
        })
    }

    /// Whether an entry the vault lacks is held (its deletion is not
    /// durable yet).
    pub(crate) fn holds_deleted(&self) -> bool {
        !self.held.is_empty()
    }

    /// The highest uid this order has held.
    pub(crate) fn max_uid(&self) -> i32 {
        self.max_uid
    }

    /// Make the order hold exactly the vault's profiles (`vault`: uid and
    /// name, in vault order): a stored profile keeps its place under its
    /// current name, and a profile the order lacks is appended (seeded in
    /// vault order when nothing is stored). Profiles created since the
    /// last reconcile (`created`: their uids in creation sequence) append
    /// in that sequence instead, so a batch created in one sequence — an
    /// import, whose writes the front ends submit in file order — keeps
    /// that sequence however its writes settled; every other new profile
    /// keeps vault order after them. An entry the vault lacks stays
    /// stored, unordered, while `pending(uid)` says its deletion is not
    /// durable, and is dropped otherwise. Report storage changes
    /// separately from the displayed sequence: a rename needs a view
    /// refresh, not a save.
    pub(crate) fn reconcile<'a>(
        &mut self,
        vault: impl Iterator<Item = (i32, &'a str)>,
        pending: impl Fn(i32) -> bool,
        created: &[i32],
    ) -> Reconciled {
        let mut entries: Vec<Entry> = self.live.drain(..).chain(self.held.drain(..)).collect();
        entries.sort_by_key(|entry| (entry.key, entry.uid));
        let mut profiles: Vec<(i32, &str)> = vault.collect();
        self.max_uid = profiles
            .iter()
            .map(|(uid, _)| *uid)
            .chain(entries.iter().map(|entry| entry.uid))
            .fold(self.max_uid, i32::max);
        let (mut live, held, dropped) = match_vault_entries(entries, &mut profiles, pending);
        profiles.sort_by_key(|(uid, _)| creation_rank(created, uid));
        let added = !profiles.is_empty();
        let spent = append_new_profiles(&profiles, &mut live);
        let sequence_changed = sequence_changed(&self.names, &live);
        self.names.clear();
        for (entry, name) in live {
            self.live.push(entry);
            self.names.push(name);
        }
        self.held = held;
        if spent {
            self.renumber();
        }
        let renumbered = std::mem::take(&mut self.renumbered);
        Reconciled {
            stored_changed: added || dropped || renumbered,
            sequence_changed,
        }
    }

    /// Give every entry an evenly spaced key (no gap left): the live
    /// entries in their order, and each held entry where its key placed it
    /// among them, so a failed deletion still gets its place back. The
    /// keys stay far inside [`KEY_LIMIT`]: one gap per entry, and the
    /// entries are bounded by the preferences file.
    fn renumber(&mut self) {
        self.held.sort_by_key(|entry| (entry.key, entry.uid));
        let mut held = std::mem::take(&mut self.held).into_iter().peekable();
        let mut placed = Vec::with_capacity(held.len());
        let mut key = 0;
        for entry in &mut self.live {
            while let Some(mut deleted) = held.next_if(|deleted| deleted.key < entry.key) {
                key += KEY_GAP;
                deleted.key = key;
                placed.push(deleted);
            }
            key += KEY_GAP;
            entry.key = key;
        }
        for mut deleted in held {
            key += KEY_GAP;
            deleted.key = key;
            placed.push(deleted);
        }
        self.held = placed;
    }

    /// The key for a profile placed at `at` (between `at - 1` and the
    /// entry now at `at`), renumbering first when there is no gap or the
    /// key would leave the kept range.
    fn key_between(&mut self, at: usize) -> i64 {
        if let Some(key) = gap_at_key(&self.live, at) {
            return key;
        }
        self.renumber();
        gap_at_key(&self.live, at).unwrap_or(KEY_GAP)
    }

    /// Move `moving` before or after `target` (names). Returns whether the
    /// order changed. A move onto itself, or an unknown name, changes
    /// nothing. Only the moved profile's key changes (unless the order had
    /// to be renumbered).
    pub(crate) fn move_to(&mut self, moving: &str, target: &str, after: bool) -> bool {
        if moving == target {
            return false;
        }
        let (Some(from), Some(_)) = (self.position(moving), self.position(target)) else {
            return false;
        };
        let name = self.names.remove(from);
        let mut entry = self.live.remove(from);
        let at = self
            .position(target)
            .map_or(self.names.len(), |at| at + usize::from(after));
        if at == from {
            self.names.insert(from, name);
            self.live.insert(from, entry);
            return false;
        }
        entry.key = self.key_between(at);
        self.names.insert(at, name);
        self.live.insert(at, entry);
        true
    }

    /// Move the names `marked` accepts to the top, keeping their relative
    /// order and the others' relative order. Returns whether it changed.
    /// Only the moved profiles' keys change (unless the order had to be
    /// renumbered).
    pub(crate) fn move_to_top(&mut self, marked: impl Fn(&str) -> bool) -> bool {
        let first_unmarked = self.names.iter().position(|name| !marked(name));
        let Some(first_unmarked) = first_unmarked else {
            return false;
        };
        let moved: Vec<usize> = (first_unmarked..self.names.len())
            .filter(|&index| marked(&self.names[index]))
            .collect();
        if moved.is_empty() {
            return false;
        }
        let (mut names, mut live, rest_names, rest_live) =
            partition_marked(self.names.drain(..).zip(self.live.drain(..)), marked);
        let top = names.len();
        names.extend(rest_names);
        live.extend(rest_live);
        self.names = names;
        self.live = live;
        // The leading marked entries already above every unmarked one keep
        // their keys; the moved ones go just above the first unmarked (an
        // unmarked profile exists, so `top` is in range).
        let low = first_unmarked
            .checked_sub(1)
            .map(|index| self.live[index].key);
        match top_keys(low, self.live[top].key, top - first_unmarked) {
            Some(keys) => {
                for (entry, key) in self.live[first_unmarked..top].iter_mut().zip(keys) {
                    entry.key = key;
                }
            }
            None => self.renumber(),
        }
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Fixture seam: an order of `names` (uids 1, 2, … in that order).
    pub fn of_names_for_test(names: &[&str]) -> Self {
        let mut order = Self::default();
        order.reconcile(
            names
                .iter()
                .enumerate()
                .map(|(index, name)| (index as i32 + 1, *name)),
            |_| false,
            &[],
        );
        order
    }
}

/// The position of `uid` in the creation sequence; profiles the sequence
/// lacks sort last, so they keep vault order (the sort is stable).
fn creation_rank(created: &[i32], uid: &i32) -> usize {
    created
        .iter()
        .position(|candidate| candidate == uid)
        .unwrap_or(usize::MAX)
}

/// Match the stored entries against the vault's profiles: an entry the
/// vault has keeps its key under the vault's current name; an entry the
/// vault lacks is held while `pending` says its deletion is not durable,
/// and dropped otherwise.
fn match_vault_entries(
    entries: Vec<Entry>,
    profiles: &mut Vec<(i32, &str)>,
    pending: impl Fn(i32) -> bool,
) -> (Vec<(Entry, String)>, Vec<Entry>, bool) {
    let mut live: Vec<(Entry, String)> = Vec::with_capacity(profiles.len());
    let mut held = Vec::new();
    let mut dropped = false;
    for entry in entries {
        match profiles.iter().position(|(uid, _)| *uid == entry.uid) {
            Some(at) => {
                let (_, name) = profiles.remove(at);
                live.push((entry, name.to_string()));
            }
            None if pending(entry.uid) => held.push(entry),
            None => dropped = true,
        }
    }
    (live, held, dropped)
}

/// Append the profiles the order lacked, just-created ones first in
/// creation sequence and the rest in vault order (the sort is stable),
/// each just above the previous key. Returns whether the gaps ran out and
/// the caller must renumber; a spent key is a placeholder until then.
fn append_new_profiles(profiles: &[(i32, &str)], live: &mut Vec<(Entry, String)>) -> bool {
    let mut next = live.last().map_or(0, |(entry, _)| entry.key);
    let mut spent = false;
    for &(uid, name) in profiles {
        match next.checked_add(KEY_GAP).filter(|key| in_range(*key)) {
            Some(key) => next = key,
            None => spent = true,
        }
        live.push((Entry { uid, key: next }, name.to_string()));
    }
    spent
}

/// Whether the displayed sequence changed: a rename needs a view refresh,
/// not a save.
fn sequence_changed(names: &[String], live: &[(Entry, String)]) -> bool {
    names
        .iter()
        .map(String::as_str)
        .ne(live.iter().map(|(_, name)| name.as_str()))
}

/// The key for a profile placed at `at` (between `at - 1` and the entry
/// now at `at`), or `None` when no gap fits there in the kept range.
fn gap_at_key(live: &[Entry], at: usize) -> Option<i64> {
    let low = at.checked_sub(1).map(|i| live[i].key);
    let high = live.get(at).map(|entry| entry.key);
    let key = match (low, high) {
        (None, None) => Some(KEY_GAP),
        (Some(low), None) => low.checked_add(KEY_GAP),
        (None, Some(high)) => high.checked_sub(KEY_GAP),
        (Some(low), Some(high)) => high
            .checked_sub(low)
            .filter(|gap| *gap >= 2)
            .map(|gap| low + gap / 2),
    };
    key.filter(|key| in_range(*key))
}

/// Split drained rows into the marked ones (moved to the top, keeping
/// their relative order) and the rest (keeping theirs).
fn partition_marked(
    rows: impl Iterator<Item = (String, Entry)>,
    marked: impl Fn(&str) -> bool,
) -> (Vec<String>, Vec<Entry>, Vec<String>, Vec<Entry>) {
    let mut names = Vec::new();
    let mut live = Vec::new();
    let mut rest_names = Vec::new();
    let mut rest_live = Vec::new();
    for (name, entry) in rows {
        if marked(&name) {
            names.push(name);
            live.push(entry);
        } else {
            rest_names.push(name);
            rest_live.push(entry);
        }
    }
    (names, live, rest_names, rest_live)
}

/// The keys of `count` profiles moved between the key `low` (none: the
/// top) and `high`, evenly spaced; `None` when they do not fit there in
/// the kept range (the order is renumbered instead).
fn top_keys(low: Option<i64>, high: i64, count: usize) -> Option<Vec<i64>> {
    let count = i64::try_from(count).ok()?;
    let step = match low {
        Some(low) => high
            .checked_sub(low)?
            .checked_div(count.checked_add(1)?)
            .filter(|step| *step > 0)?,
        None => KEY_GAP,
    };
    (1..=count)
        .map(|n| spaced_key(low, high, step, n, count))
        .collect()
}

/// The key of the n-th profile moved between `low` (none: the top) and
/// `high`, evenly spaced by `step`; `None` when it leaves the kept range.
fn spaced_key(low: Option<i64>, high: i64, step: i64, n: i64, count: i64) -> Option<i64> {
    let key = match low {
        Some(low) => low.checked_add(step.checked_mul(n)?)?,
        None => high.checked_sub(step.checked_mul(count - n + 1)?)?,
    };
    Some(key).filter(|key| in_range(*key))
}
