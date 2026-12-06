//! Sampled endpoint state (stats, carried/worn items, chat, dialogue) and the
//! diffs the File journal records between successive samples.

use api::snapshot::{ChatLineView, GameSnapshot, ItemView, StatView};

use crate::file_scenario::Container;

use super::{
    DialogueOption, DialogueState, ItemStack, JournalData, PendingRecord, RecordSource, StatValues,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SampleStat {
    pub(super) skill: i32,
    pub(super) values: StatValues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SampleItem {
    pub(super) container: Container,
    pub(super) component: i32,
    pub(super) slot: i32,
    pub(super) value: ItemStack,
}

#[derive(Debug)]
pub(super) struct Sample {
    pub(super) session: u64,
    pub(super) stats: Option<Vec<SampleStat>>,
    pub(super) carried: Option<Vec<SampleItem>>,
    pub(super) worn: Option<Vec<SampleItem>>,
    pub(super) chat_sequence: Option<i32>,
    pub(super) dialogue: Option<DialogueState>,
}

impl Sample {
    pub(super) fn capture(snapshot: &GameSnapshot, session: u64) -> Self {
        Self {
            session,
            stats: sample_stats(snapshot),
            carried: carried_items(snapshot).map(|rows| sample_items(rows, Container::Inventory)),
            worn: snapshot
                .equipment_posted()
                .then(|| sample_items(snapshot.equipment(), Container::Equipment)),
            chat_sequence: newest_chat_sequence(snapshot),
            dialogue: snapshot.ingame().then(|| dialogue_state(snapshot)),
        }
    }

    pub(super) fn refresh(&mut self, snapshot: &GameSnapshot, session: u64) {
        let fresh = Self::capture(snapshot, session);
        self.session = fresh.session;
        replace_option_vec(&mut self.stats, fresh.stats);
        replace_option_vec(&mut self.carried, fresh.carried);
        replace_option_vec(&mut self.worn, fresh.worn);
        self.chat_sequence = fresh.chat_sequence;
        self.dialogue = fresh.dialogue;
    }
}

/// One skill row sampled from the snapshot.
pub(super) fn sample_stat(stat: &StatView) -> SampleStat {
    SampleStat {
        skill: stat.index,
        values: StatValues {
            base: Some(stat.base),
            effective: Some(stat.effective),
            xp: Some(stat.xp),
        },
    }
}

/// Sampled skill rows, or `None` when the snapshot carries no stats.
fn sample_stats(snapshot: &GameSnapshot) -> Option<Vec<SampleStat>> {
    if snapshot.stats().is_empty() {
        return None;
    }
    Some(snapshot.stats().iter().map(sample_stat).collect())
}

/// Newest chat sequence while in game, else `None`.
fn newest_chat_sequence(snapshot: &GameSnapshot) -> Option<i32> {
    if !snapshot.ingame() {
        return None;
    }
    snapshot.chat_lines().iter().map(|line| line.sequence).max()
}

fn replace_option_vec<T>(target: &mut Option<Vec<T>>, source: Option<Vec<T>>) {
    match source {
        Some(source) => {
            if let Some(target) = target.as_mut() {
                target.clear();
                target.extend(source);
            } else {
                *target = Some(source);
            }
        }
        None => *target = None,
    }
}

/// The carried inventory rows when the snapshot has a ready, non-empty inventory.
pub(super) fn carried_items(snapshot: &GameSnapshot) -> Option<&[ItemView]> {
    (snapshot.inventory_ready() && snapshot.inventory_size() > 0).then(|| snapshot.inventory())
}

fn sample_items(items: &[ItemView], container: Container) -> Vec<SampleItem> {
    items
        .iter()
        .map(|item| SampleItem {
            container,
            component: item.component_id,
            slot: item.slot,
            value: ItemStack {
                id: item.def.id,
                count: item.count,
            },
        })
        .collect()
}

/// Queue an inventory record for every carried/worn slot whose value changed.
pub(super) fn append_item_differences(
    pending: &mut Vec<PendingRecord>,
    before: &[SampleItem],
    after: &[ItemView],
    container: Container,
    session: u64,
    tick: u64,
) -> bool {
    let mut changed = false;
    for old in before {
        let current = after
            .iter()
            .find(|item| item.component_id == old.component && item.slot == old.slot);
        let next = current.map(|item| ItemStack {
            id: item.def.id,
            count: item.count,
        });
        if next != Some(old.value) {
            pending.push(PendingRecord {
                session,
                tick: Some(tick),
                source_serial: None,
                application_serial: None,
                source: RecordSource::Value,
                data: JournalData::Inventory {
                    container,
                    component: old.component,
                    slot: old.slot,
                    baseline: true,
                    before: Some(old.value),
                    after: next,
                },
            });
            changed = true;
        }
    }
    for item in after {
        if !before
            .iter()
            .any(|old| old.component == item.component_id && old.slot == item.slot)
        {
            pending.push(PendingRecord {
                session,
                tick: Some(tick),
                source_serial: None,
                application_serial: None,
                source: RecordSource::Value,
                data: JournalData::Inventory {
                    container,
                    component: item.component_id,
                    slot: item.slot,
                    baseline: true,
                    before: None,
                    after: Some(ItemStack {
                        id: item.def.id,
                        count: item.count,
                    }),
                },
            });
            changed = true;
        }
    }
    changed
}

fn message_record(line: &ChatLineView, session: u64, tick: u32) -> PendingRecord {
    PendingRecord {
        session,
        tick: Some(u64::from(tick)),
        source_serial: None,
        application_serial: None,
        source: RecordSource::Value,
        data: JournalData::Message {
            sequence: line.sequence,
            type_: line.type_,
            sender: line.username.clone(),
            text: line.text.clone(),
        },
    }
}

/// The snapshot's current dialogue state.
pub(super) fn dialogue_state(snapshot: &GameSnapshot) -> DialogueState {
    DialogueState {
        root: snapshot.modals().chat,
        continue_component: snapshot.chat_continue_component_id(),
        lines: snapshot.chat_modal_texts().to_vec(),
        options: snapshot
            .chat_options()
            .iter()
            .map(|option| DialogueOption {
                component: option.component_id,
                text: option.text.clone(),
            })
            .collect(),
    }
}
fn dialogue_matches(snapshot: &GameSnapshot, state: &DialogueState) -> bool {
    state.root == snapshot.modals().chat
        && state.continue_component == snapshot.chat_continue_component_id()
        && state.lines.as_slice() == snapshot.chat_modal_texts()
        && state.options.len() == snapshot.chat_options().len()
        && state
            .options
            .iter()
            .zip(snapshot.chat_options())
            .all(|(old, new)| old.component == new.component_id && old.text == new.text)
}

/// A value-source pending record sampled at `tick`.
pub(super) fn value_record(session: u64, tick: u64, data: JournalData) -> PendingRecord {
    PendingRecord {
        session,
        tick: Some(tick),
        source_serial: None,
        application_serial: None,
        source: RecordSource::Value,
        data,
    }
}

/// One carried (inventory) slot as a sample row.
pub(super) fn carried_sample_item(item: &ItemView) -> SampleItem {
    SampleItem {
        container: Container::Inventory,
        component: item.component_id,
        slot: item.slot,
        value: ItemStack {
            id: item.def.id,
            count: item.count,
        },
    }
}

/// One worn (equipment) slot as a sample row.
pub(super) fn worn_sample_item(item: &ItemView) -> SampleItem {
    SampleItem {
        container: Container::Equipment,
        component: item.component_id,
        slot: item.slot,
        value: ItemStack {
            id: item.def.id,
            count: item.count,
        },
    }
}

/// Stat rows that changed between the previous sample and the snapshot.
pub(super) fn diff_stats(
    previous: &Sample,
    snapshot: &GameSnapshot,
    session: u64,
    tick: u64,
    pending: &mut Vec<PendingRecord>,
) -> bool {
    let mut stats_changed = false;
    if snapshot.stats().is_empty() {
        return stats_changed;
    }
    let Some(old) = &previous.stats else {
        return stats_changed;
    };
    for stat in snapshot.stats() {
        let after = StatValues {
            base: Some(stat.base),
            effective: Some(stat.effective),
            xp: Some(stat.xp),
        };
        let before = old
            .iter()
            .find(|row| row.skill == stat.index)
            .map(|row| row.values);
        if before != Some(after) {
            pending.push(value_record(
                session,
                tick,
                JournalData::Stat {
                    skill: stat.index,
                    before,
                    after,
                },
            ));
            stats_changed = true;
        }
    }
    stats_changed |= old.len() != snapshot.stats().len();
    stats_changed
}

/// Chat lines and dialogue state that changed since the previous sample.
/// Returns the newest chat sequence and whether a dialogue record was queued.
pub(super) fn diff_chat_dialogue(
    previous: &Sample,
    snapshot: &GameSnapshot,
    session: u64,
    tick: u64,
    pending: &mut Vec<PendingRecord>,
) -> (Option<i32>, bool) {
    let start = previous.chat_sequence.unwrap_or(i32::MIN);
    let mut newest = previous.chat_sequence;
    for line in snapshot.chat_lines().iter().rev() {
        if line.sequence > start {
            pending.push(message_record(line, session, snapshot.tick()));
            newest = Some(newest.map_or(line.sequence, |value| value.max(line.sequence)));
        }
    }
    let mut dialogue_changed = false;
    if previous
        .dialogue
        .as_ref()
        .is_some_and(|old| !dialogue_matches(snapshot, old))
    {
        let old = previous.dialogue.as_ref().expect("dialogue was compared");
        pending.push(value_record(
            session,
            tick,
            JournalData::Dialogue {
                before: old.clone(),
                after: dialogue_state(snapshot),
            },
        ));
        dialogue_changed = true;
    }
    (newest, dialogue_changed)
}
