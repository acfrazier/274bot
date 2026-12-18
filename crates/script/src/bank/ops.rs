//! The one bank transfer kernel. Compiled cards ([`crate::native_bank`]),
//! native bank seats, and the host dispatch paths for their requests all
//! decide through here.
//!
//! The kernel is stateless and copies nothing. Callers pass the rows they
//! already hold through [`BankRow`]: native `ItemView` and isolate `ItemRow`
//! both implement it, so a scan never converts or collects a row. Machines
//! own the clocks, the emits and the loops; the kernel only decides.
//!
//! Where callers' historic semantics differ — the kernel withdraw ladder
//! vs the frozen [`next_chunk`] ladder, the fill rules of `withdrawLoad`
//! vs the host's [`fill_click_in`], folded vs normalized label matching —
//! each keeps its own named policy below. They decide alike wherever the
//! content labels (bank `option1..5`) reach.

use crate::interact::InteractReq;
use api::snapshot::{ItemView, LocView, NpcView, WorldTile};
use serde_json::Value;
use std::sync::Arc;

/// The production world tick duration. Server content advances on the 600 ms
/// engine tick; observed packet bursts can contain several such ticks at once.
pub const SERVER_TICK_MS: u64 = 600;
/// Distinct observed ticks after which a native bank wait expires. Native
/// banking counts observed game ticks only. The JavaScript seat rows keep the
/// frozen elapsed-time floor of their `Bank` API (`observed_wait_expired_with_time_bound`).
pub const TRANSFER_OBSERVED_TICK_LIMIT: u64 = 8;
/// Round a duration up to the first complete production server tick.
pub const fn observed_ticks_for_millis(millis: u64) -> u64 {
    millis.saturating_add(SERVER_TICK_MS - 1) / SERVER_TICK_MS
}

/// A native bank wait expires once `tick_limit` observed ticks have passed
/// since it started. It never reads a clock (`AGENTS.md` content-timed
/// waits): every wait checks the awaited state before it checks this.
pub fn observed_wait_expired(started_tick: u64, current_tick: u64, tick_limit: u64) -> bool {
    current_tick.saturating_sub(started_tick) >= tick_limit
}

/// The dual bound of the JavaScript seat rows, whose pause-aware clock owns
/// an elapsed-time floor that the frozen `Bank` API states in milliseconds.
pub fn observed_wait_expired_with_time_bound(
    started_tick: u64,
    current_tick: u64,
    time_bound_reached: bool,
    tick_limit: u64,
) -> bool {
    current_tick.saturating_sub(started_tick) >= tick_limit && time_bound_reached
}
/// Frozen wait for a usable side backpack before an until-empty deposit fails.
pub const DEPOSIT_VIEW_MS: u64 = 1_200;
/// Frozen `for (let guard = 0; guard < 32; guard++)` deposit rounds.
pub const MAX_DEPOSITS: u8 = 32;
/// Cap on bounded transfer lists; shared capacity-deposit keeps are exempt.
pub const MAX_MEMO: usize = 64;
/// One bank deposit preservation rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepRule {
    /// Preserve every copy of this item.
    All(i32),
    /// Preserve at least `count` copies; excess copies remain deposit candidates.
    AtLeast { id: i32, count: i32 },
    /// Preserve at least `count` copies; a bank-full refusal skips only this
    /// optional item, then the bank continues with other deposit candidates.
    BestEffortAtLeast { id: i32, count: i32 },
}
impl KeepRule {
    pub const fn id(self) -> i32 {
        match self {
            Self::All(id) | Self::AtLeast { id, .. } | Self::BestEffortAtLeast { id, .. } => id,
        }
    }

    pub const fn minimum_count(self) -> Option<i32> {
        match self {
            Self::All(_) => None,
            Self::AtLeast { count, .. } | Self::BestEffortAtLeast { count, .. } => Some(count),
        }
    }
}

/// Return the bit for a keep rule that may be skipped after a bank-full
/// refusal. Rule lists are bounded by [`MAX_MEMO`].
pub fn best_effort_keep_bit(keep: &[KeepRule], id: i32) -> Option<u64> {
    let index = keep.iter().position(
        |rule| matches!(rule, KeepRule::BestEffortAtLeast { id: keep_id, .. } if *keep_id == id),
    )?;
    (index < u64::BITS as usize).then(|| 1_u64 << index)
}

/// A deposit dispatch or content refusal, distinct from an observed transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DepositFailure {
    #[error("{}", self.message())]
    DispatchRefused,
    #[error("{}", self.message())]
    DispatchMissing,
    #[error("{}", self.message())]
    NoCountFall,
    #[error("{}", self.message())]
    FullStack,
    #[error("{}", self.message())]
    BankFull,
    #[error("{}", self.message())]
    Unbankable,
}

impl DepositFailure {
    /// Shared user-facing text for status, traces and `Display`, without allocation.
    pub const fn message(self) -> &'static str {
        match self {
            Self::DispatchRefused => "bank deposit dispatch was refused",
            Self::DispatchMissing => "bank deposit dispatch receipt was not observed",
            Self::NoCountFall => "bank deposit did not move inventory",
            Self::FullStack => "bank deposit refused: full stack in bank",
            Self::BankFull => "bank deposit refused: bank is full",
            Self::Unbankable => "bank deposit refused: item cannot be banked",
        }
    }
}

/// Exact messages emitted by `interface_bank/scripts/bank.rs2:87-98,129-159`.
/// Callers must scope these to game messages newer than the dispatch baseline.
pub fn deposit_content_refusal(message: &str) -> Option<DepositFailure> {
    if message.eq_ignore_ascii_case("You already have a full stack of that item in the bank.") {
        Some(DepositFailure::FullStack)
    } else if message.eq_ignore_ascii_case("You don't have enough space in your bank account.")
        || message
            .eq_ignore_ascii_case("You need to subscribe for a members account if you want to")
        || message.eq_ignore_ascii_case("store any more items in the bank.")
    {
        Some(DepositFailure::BankFull)
    } else if message.eq_ignore_ascii_case("A magical force prevents you from banking this item!")
        || message.eq_ignore_ascii_case("You have more urgent things to do with this anthem!")
        || message.eq_ignore_ascii_case("Sorry, you can't bank the monkey!")
    {
        Some(DepositFailure::Unbankable)
    } else {
        None
    }
}

pub trait BankRow {
    fn id(&self) -> i32;
    fn count(&self) -> i32;
    fn name(&self) -> Option<&str>;
    /// `None` when the representation omitted the slot (isolate `ItemRow`).
    fn slot(&self) -> Option<i32>;
    /// `None` when the representation omitted the component.
    fn component_id(&self) -> Option<i32>;
    /// Length of the 1-based op table, holes included.
    fn op_len(&self) -> i32;
    /// The non-empty label at 1-based op slot `one_based`. `None` for a hole
    /// and for any slot outside `1..=op_len()` (op 0 is never valid).
    fn op_label(&self, one_based: i32) -> Option<&str>;
    /// `None` when a row representation omits item stackability.
    fn stackable(&self) -> Option<bool> {
        None
    }
}

/// The 0-based index of 1-based op slot `one_based`, if it is one.
pub fn op_index(one_based: i32) -> Option<usize> {
    usize::try_from(one_based).ok()?.checked_sub(1)
}

impl BankRow for ItemView {
    fn id(&self) -> i32 {
        self.def.id
    }

    fn count(&self) -> i32 {
        self.count
    }

    fn name(&self) -> Option<&str> {
        self.def.name.as_deref()
    }

    fn slot(&self) -> Option<i32> {
        Some(self.slot)
    }

    fn component_id(&self) -> Option<i32> {
        Some(self.component_id)
    }

    fn op_len(&self) -> i32 {
        i32::try_from(self.actions.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.actions
            .get(op_index(one_based)?)?
            .as_deref()
            .filter(|label| !label.is_empty())
    }
    fn stackable(&self) -> Option<bool> {
        Some(self.def.stackable)
    }
}

/// JS `a.toLowerCase() === b.toLowerCase()` without allocating for ASCII.
pub fn same_name(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// Every positive-count row id whose display name matches `name`, in row
/// order. A noted and an unnoted variant of one name are two ids.
pub fn ids_named<'a, R: BankRow>(rows: &'a [R], name: &'a str) -> impl Iterator<Item = i32> + 'a {
    rows.iter()
        .filter(move |row| row.count() > 0 && row_named(*row, name))
        .map(BankRow::id)
}

/// Whether a row's display name matches `name`.
pub fn row_named<R: BankRow>(row: &R, name: &str) -> bool {
    row.name().is_some_and(|actual| same_name(actual, name))
}

pub fn named_counts<'a, R: BankRow>(
    rows: &'a [R],
    name: &'a str,
) -> impl Iterator<Item = i32> + 'a {
    rows.iter()
        .filter(move |row| row_named(*row, name))
        .map(BankRow::count)
}

/// JS truthiness for values already converted at a callback boundary.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Total count of `id` across `rows`.
pub fn count_id<R: BankRow>(rows: &[R], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.id() == id)
        .map(BankRow::count)
        .sum()
}

/// Whether `pack` still holds this positive item row. When both components
/// expose a slot, identity includes the slot as well as the object id.
pub fn pack_has_current_row<R: BankRow>(pack: &[R], id: i32, slot: Option<i32>) -> bool {
    pack.iter().any(|main| {
        main.count() > 0
            && main.id() == id
            && match (main.slot(), slot) {
                (Some(main), Some(side)) => main == side,
                _ => true,
            }
    })
}

/// Taken slots: every row with a positive count.
pub fn occupied<R: BankRow>(rows: &[R]) -> i32 {
    i32::try_from(rows.iter().filter(|row| row.count() > 0).count()).unwrap_or(i32::MAX)
}

/// Whether every slot of a posted pack of `inv_size` slots is taken; an
/// unposted size (`<= 0`) is never full.
pub fn pack_full<R: BankRow>(inv: &[R], inv_size: i32) -> bool {
    inv_size > 0 && occupied(inv) >= inv_size
}

/// Label chars as the deleted host `norm_action` folded them: the full
/// Unicode lowercase of `value` (exactly `str::to_lowercase`), with every
/// Unicode whitespace char (VT and NBSP included), `-` and `_` gone.
///
/// Lazy and allocation-free for every label without a capital sigma: the
/// standard lowercase mapping is per-char except for `Σ`, whose final-sigma
/// rule depends on the Unicode `Cased`/`Case_Ignorable` tables that `char`
/// does not expose. A label containing `Σ` is folded through
/// `str::to_lowercase` itself (allocating; such labels are rare and come
/// only from scripts), so it matches exactly.
pub fn normalized_action_chars(value: &str) -> impl Iterator<Item = char> + '_ {
    let chars = if value.contains('\u{3a3}') {
        FoldSource::Lowered(value.to_lowercase().chars().collect::<Vec<_>>().into_iter())
    } else {
        FoldSource::PerChar {
            chars: value.chars(),
            pending: None,
        }
    };
    chars.filter(|&c| kept(c))
}

enum FoldSource<'a> {
    /// Context-free path: each source char's own lowercase expansion
    /// (full Unicode lowercase can expand one char into several, e.g.
    /// `İ` → `i̇`).
    PerChar {
        chars: std::str::Chars<'a>,
        pending: Option<std::char::ToLowercase>,
    },
    /// A label with a capital sigma, lowered by `str::to_lowercase`.
    Lowered(std::vec::IntoIter<char>),
}

impl Iterator for FoldSource<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        match self {
            Self::Lowered(chars) => chars.next(),
            Self::PerChar { chars, pending } => loop {
                if let Some(c) = pending.as_mut().and_then(Iterator::next) {
                    return Some(c);
                }
                *pending = Some(chars.next()?.to_lowercase());
            },
        }
    }
}

/// The fold keeps a lowered char unless it is Unicode whitespace (per
/// `char::is_whitespace`, so VT counts), `-` or `_`.
fn kept(c: char) -> bool {
    !c.is_whitespace() && c != '-' && c != '_'
}

/// `Withdraw-1`, `withdraw 1` and `Withdraw_1` are one label.
pub fn normalized_action_eq(actual: &str, expected: &str) -> bool {
    normalized_action_chars(actual).eq(normalized_action_chars(expected))
}

/// The 1-based op slot whose normalized label equals `wanted`.
pub fn action_op<R: BankRow>(row: &R, wanted: &str) -> Option<i32> {
    (1..=row.op_len()).find(|&op| op_normalized_eq(row, op, wanted))
}

/// Whether the op at `op` carries a label that normalizes to `wanted`.
fn op_normalized_eq<R: BankRow>(row: &R, op: i32, wanted: &str) -> bool {
    row.op_label(op)
        .is_some_and(|label| normalized_action_eq(label, wanted))
}

/// The All op: the first label whose normalized form contains `all`
/// (even inside another word), 1-based. No fallback: a row without such
/// a label has no All op.
pub fn all_op<R: BankRow>(row: &R) -> Option<i32> {
    (1..=row.op_len()).find(|&op| row.op_label(op).is_some_and(contains_all))
}

/// The sweep op: the All op, else the last non-empty label (frozen
/// `depositAllMatching` / `bestOpIndex`).
pub fn sweep_op<R: BankRow>(row: &R) -> Option<i32> {
    all_op(row).or_else(|| last_labelled_op(row))
}

/// The last op slot that carries any label.
fn last_labelled_op<R: BankRow>(row: &R) -> Option<i32> {
    (1..=row.op_len())
        .rev()
        .find(|&op| row.op_label(op).is_some())
}

/// The hunt's X-label spelling: `-` and space are one separator (other
/// separators are not), the ends are trimmed after that replacement, and
/// the rest folds ASCII case. `Withdraw-X` and `withdraw x` match
/// `Withdraw X`; `Withdraw_X` and `Withdraw  X` do not.
pub fn dash_space_eq(actual: &str, expected: &str) -> bool {
    let edge = |c: char| c.is_whitespace() || c == '-';
    let start = actual.find(|c: char| !edge(c)).unwrap_or(actual.len());
    let end = actual.rfind(|c: char| !edge(c)).map_or(start, |at| {
        at + actual[at..].chars().next().map_or(0, char::len_utf8)
    });
    let actual = &actual.as_bytes()[start..end];
    let expected = expected.as_bytes();
    actual.len() == expected.len()
        && actual.iter().zip(expected).all(|(&got, &want)| {
            let got = if got == b'-' { b' ' } else { got };
            got.eq_ignore_ascii_case(&want)
        })
}

fn contains_all(label: &str) -> bool {
    let mut window = ['\0'; 3];
    normalized_action_chars(label).any(|c| {
        window = [window[1], window[2], c];
        window == ['a', 'l', 'l']
    })
}

/// The withdraw mode a caller asked for in one open bank session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteIntent {
    /// The game resets to Item whenever the bank opens.
    #[default]
    Item,
    Noted,
}

/// The intent for the open session `open_generation`. An intent stored for
/// another session is Item: opening the bank reset the toggle.
pub fn note_intent(stored_generation: u64, stored: NoteIntent, open_generation: u64) -> NoteIntent {
    if stored_generation == open_generation {
        stored
    } else {
        NoteIntent::Item
    }
}

/// The host maps this onto the live Note/Item pair (`set_note_mode`).
pub fn note_req(want: NoteIntent) -> InteractReq {
    InteractReq::SetNoteMode {
        on: matches!(want, NoteIntent::Noted),
    }
}

/// Whether an item row lists `op`, case-insensitively.
pub fn item_offers<R: BankRow>(row: &R, op: &str) -> bool {
    for slot in 1..=row.op_len() {
        if row
            .op_label(slot)
            .is_some_and(|have| have.eq_ignore_ascii_case(op))
        {
            return true;
        }
    }
    false
}

mod amount;
mod booth;
mod close;
mod deposit;
mod fill;
mod withdraw;

pub use amount::*;
pub use booth::*;
pub use close::*;
pub use deposit::*;
pub use fill::*;
pub use withdraw::*;
