use super::{
    ActorTargetView, AttackMarks, ChatLineView, ChatOptionView, GameSnapshot, GroundItemView,
    HitmarksView, ItemView, LocView, LocalPlayerView, MakeProductView, ModalView, NpcView,
    PlayerView, ProjectileView, PuzzleBoardView, QuestStatusView, ShopView, SideTabView, StatView,
    TradeView, VarpView, WidgetRoot, WidgetView, WorldStateView, WorldTile,
};
use crate::bank_memory::BankMemory;
use crate::quest_progress::EvidenceStamp;
use crate::selected::Truth;
use crate::stock::Stock;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Debug, Clone, Copy)]
pub struct Observed<T> {
    pub value: T,
    pub stamp: EvidenceStamp,
}

#[derive(Debug, Clone, Copy)]
pub struct JournalModalView<'a> {
    pub root: i32,
    pub texts: &'a [String],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankSessionView {
    pub open: bool,
    pub generation: u64,
    /// `modals().side` (`-1` none): a close is acknowledged once it is
    /// released or changed.
    pub side: i32,
}

/// A journal page borrowed from the currently open main root. The caller
/// supplies the selected catalog's root and title component; widget order is
/// never used to infer which text is the title.
#[derive(Clone, Copy)]
pub struct JournalWidgetView<'a> {
    pub title: &'a str,
    root: i32,
    title_component: i32,
    widgets: &'a [super::WidgetView],
}

impl<'a> JournalWidgetView<'a> {
    /// Body text in the host's observed widget order, without the title.
    pub fn lines(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.widgets.iter().filter_map(|widget| {
            (widget.root == super::WidgetRoot::Main
                && widget.root_component_id == self.root
                && widget.component_id != self.title_component
                && !widget.hidden)
                .then_some(widget.text.as_deref())
                .flatten()
        })
    }
}

/// A host frame borrow; readiness comes from the snapshot, never caller flags.
#[derive(Clone, Copy)]
pub struct SnapshotView<'a> {
    snapshot: Option<&'a GameSnapshot>,
    stamp: EvidenceStamp,
    reach: Option<&'a crate::query::ReachQueryView>,
    bank_memory: Option<&'a BankMemory>,
    world_members: Truth,
}

/// Newest-first chat lines with sequence strictly after `since`.
#[derive(Debug, Clone, Copy)]
pub struct ChatLines<'a> {
    lines: &'a [ChatLineView],
    since: i32,
}

impl<'a> ChatLines<'a> {
    pub fn iter(&self) -> impl Iterator<Item = &'a ChatLineView> + '_ {
        self.lines.iter().filter(|line| line.sequence > self.since)
    }
}

/// Chat-modal observation: closed is `root == -1`, not a missing field.
#[derive(Debug, Clone, Copy)]
pub struct ChatModalView<'a> {
    pub root: i32,
    pub texts: &'a [String],
    pub options: &'a [ChatOptionView],
    pub continue_component_id: i32,
}

/// Fingerprint the native dialogue page, not the unrelated chat-history ring.
/// Roots and Continue visibility are acknowledged separately by the driver.
/// Borrowed content is hashed in modal walk order without copying the page.
pub fn chat_page_fingerprint<'a, T: Hash>(
    texts: &[T],
    options: impl IntoIterator<Item = (i32, &'a str)>,
) -> u64 {
    let mut hash = DefaultHasher::new();
    texts.hash(&mut hash);
    for (component_id, text) in options {
        component_id.hash(&mut hash);
        text.hash(&mut hash);
    }
    hash.finish()
}

/// Match rendered dialogue text across adjacent widgets without allocating.
/// Widget boundaries contribute one space. Matching ignores ASCII case.
pub fn chat_page_matches<T: AsRef<str>>(texts: &[T], fragment: &str) -> bool {
    let Some((first, rest)) = fragment.as_bytes().split_first() else {
        return false;
    };
    if fragment_in_texts(texts, fragment) {
        return true;
    }
    let mut bytes = texts
        .iter()
        .flat_map(|line| line.as_ref().bytes().chain(std::iter::once(b' ')));
    while let Some(byte) = bytes.next() {
        if byte.eq_ignore_ascii_case(first) {
            let mut tail = bytes.clone();
            if rest
                .iter()
                .all(|expected| tail_byte_matches(&mut tail, expected))
            {
                return true;
            }
        }
    }
    false
}

fn fragment_in_line<T: AsRef<str>>(line: &T, fragment: &str) -> bool {
    line.as_ref()
        .as_bytes()
        .windows(fragment.len())
        .any(|bytes| bytes.eq_ignore_ascii_case(fragment.as_bytes()))
}

fn fragment_in_texts<T: AsRef<str>>(texts: &[T], fragment: &str) -> bool {
    texts.iter().any(|line| fragment_in_line(line, fragment))
}

fn tail_byte_matches<I: Iterator<Item = u8>>(tail: &mut I, expected: &u8) -> bool {
    tail.next()
        .is_some_and(|byte| byte.eq_ignore_ascii_case(expected))
}

/// Local combat observation from the player actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatView {
    pub in_combat: bool,
    pub target: Option<ActorTargetView>,
}

mod view_actors;
mod view_bank;
mod view_lifecycle;
mod view_ui;
