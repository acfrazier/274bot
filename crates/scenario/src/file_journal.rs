//! Bounded, role-local File observations and their receipt watermarks.

use std::collections::{BTreeMap, VecDeque};

use api::snapshot::GameSnapshot;

use crate::file_scenario::{Container, Slots};

mod checks;
mod sample;

pub use checks::{CheckContext, CheckMatch};
use sample::{
    append_item_differences, carried_items, carried_sample_item, dialogue_state,
    diff_chat_dialogue, diff_stats, sample_stat, value_record, worn_sample_item, Sample,
};

const MAX_MARKS: usize = 256;
pub(super) const MAX_RECORDS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub session: u64,
    pub tick: u64,
    pub source_serial: u64,
    /// The last journal record admitted before this mark.
    pub serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordKind {
    Stat,
    Inventory,
    Varp,
    Message,
    Dialogue,
    Session,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordSource {
    Value,
    Packet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatValues {
    pub base: Option<i32>,
    pub effective: Option<i32>,
    pub xp: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemStack {
    pub id: i32,
    pub count: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueOption {
    pub component: i32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogueState {
    pub root: i32,
    pub continue_component: i32,
    pub lines: Vec<String>,
    pub options: Vec<DialogueOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JournalData {
    Stat {
        skill: i32,
        before: Option<StatValues>,
        after: StatValues,
    },
    Inventory {
        container: Container,
        component: i32,
        slot: i32,
        /// Whether `before` is an observed state (`None` = observed empty).
        /// A packet slot event has no observed prior state until this
        /// journal saw that slot in the same session and provider epoch.
        baseline: bool,
        before: Option<ItemStack>,
        after: Option<ItemStack>,
    },
    InventoryReset {
        carried: bool,
        component: i32,
        form: PacketInventoryForm,
    },
    Message {
        sequence: i32,
        type_: i32,
        sender: Option<String>,
        text: String,
    },
    Varp {
        id: i32,
        value: i32,
    },
    Dialogue {
        before: DialogueState,
        after: DialogueState,
    },
    Session {
        previous: u64,
    },
}

impl JournalData {
    pub fn kind(&self) -> RecordKind {
        match self {
            Self::Stat { .. } => RecordKind::Stat,
            Self::Inventory { .. } | Self::InventoryReset { .. } => RecordKind::Inventory,
            Self::Message { .. } => RecordKind::Message,
            Self::Varp { .. } => RecordKind::Varp,
            Self::Dialogue { .. } => RecordKind::Dialogue,
            Self::Session { .. } => RecordKind::Session,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRecord {
    pub serial: u64,
    pub actor: u64,
    pub run_binding: u64,
    pub session: u64,
    /// Game tick when sampled. Packet events do not invent a game tick.
    pub tick: Option<u64>,
    pub source_serial: Option<u64>,
    pub application_serial: Option<u64>,
    pub source: RecordSource,
    pub data: JournalData,
}

impl JournalRecord {
    pub fn kind(&self) -> RecordKind {
        self.data.kind()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacketKinds {
    pub stats: bool,
    pub inventories: bool,
    pub vars: bool,
}

impl PacketKinds {
    fn includes(self, kind: RecordKind) -> bool {
        match kind {
            RecordKind::Stat => self.stats,
            RecordKind::Inventory => self.inventories,
            RecordKind::Varp => self.vars,
            RecordKind::Message | RecordKind::Dialogue | RecordKind::Session => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketInventoryForm {
    Full,
    Partial,
    StopTransmit,
}

/// One neutral decoded receipt. The host adapter copies these fields from the
/// selected client/API provider without exposing a decoder to this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketRecord {
    Stat {
        skill: i32,
        level: i32,
        xp: i32,
        source_serial: u64,
        application_serial: u64,
        client_session: u64,
    },
    InventorySlot {
        carried: bool,
        component: i32,
        slot: i32,
        id: Option<i32>,
        count: i32,
        form: PacketInventoryForm,
        source_serial: u64,
        application_serial: u64,
        client_session: u64,
    },
    InventoryReset {
        carried: bool,
        component: i32,
        form: PacketInventoryForm,
        source_serial: u64,
        application_serial: u64,
        client_session: u64,
    },
    Varp {
        id: i32,
        value: i32,
        source_serial: u64,
        application_serial: u64,
        client_session: u64,
    },
}

impl PacketRecord {
    fn kind(self) -> RecordKind {
        match self {
            Self::Stat { .. } => RecordKind::Stat,
            Self::InventorySlot { .. } | Self::InventoryReset { .. } => RecordKind::Inventory,
            Self::Varp { .. } => RecordKind::Varp,
        }
    }
}

#[derive(Debug)]
pub(super) struct MarkData {
    pub(super) at: Mark,
    pub(super) action_floor: usize,
    pub(super) tile: Option<(i32, i32, i32)>,
    pub(super) xp: Vec<(i32, i32)>,
    pub(super) inventory: Option<Slots>,
    pub(super) equipment: Option<Slots>,
    pub(super) bank: Option<Slots>,
    pub(super) chat_sequence: Option<i32>,
    pub(super) packet_gap_generation: [u64; 3],
}

#[derive(Debug)]
struct Action {
    session: u64,
    id: u64,
    sent: bool,
}

#[derive(Debug)]
struct PendingRecord {
    session: u64,
    tick: Option<u64>,
    source_serial: Option<u64>,
    application_serial: Option<u64>,
    source: RecordSource,
    data: JournalData,
}

fn packet_gap_index(kind: RecordKind) -> Option<usize> {
    match kind {
        RecordKind::Stat => Some(0),
        RecordKind::Inventory => Some(1),
        RecordKind::Varp => Some(2),
        RecordKind::Message | RecordKind::Dialogue | RecordKind::Session => None,
    }
}
#[derive(Clone, Copy, Debug, Default)]
struct PacketGap {
    serial: u64,
    generation: u64,
}

/// The last packet state of each carried/worn slot seen in one session and
/// provider epoch: the observed `before` of the next event of that slot.
#[derive(Debug, Default)]
struct PacketSlots {
    session: u64,
    slots: BTreeMap<(bool, i32, i32), Option<ItemStack>>,
}

/// One role's bounded journal. Records are retained independently per kind.
#[derive(Debug, Default)]
pub struct FileJournal {
    marks: BTreeMap<u64, MarkData>,
    actions: Vec<Action>,
    records: BTreeMap<RecordKind, VecDeque<JournalRecord>>,
    evicted_through: BTreeMap<RecordKind, u64>,
    sample: Option<Sample>,
    last_serial: u64,
    packet_kinds: PacketKinds,
    packet_gaps: [PacketGap; 3],
    packet_slots: PacketSlots,
    actor: u64,
    run_binding: u64,
}

impl FileJournal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind receipt identity before observations are recorded.
    pub fn set_identity(&mut self, actor: u64, run_binding: u64) {
        self.actor = actor;
        self.run_binding = run_binding;
    }

    pub fn actor_id(&self) -> u64 {
        self.actor
    }

    pub fn set_packet_provider(&mut self, kinds: PacketKinds) {
        self.packet_kinds = kinds;
    }

    pub fn packet_provider(&self) -> PacketKinds {
        self.packet_kinds
    }

    /// Record a decoder discontinuity at the current journal serial. Marks
    /// retain a per-kind generation so a later mark at the same serial does
    /// not inherit an earlier gap.
    pub fn note_packet_gap(&mut self, kinds: PacketKinds) {
        for (index, armed) in [kinds.stats, kinds.inventories, kinds.vars]
            .into_iter()
            .enumerate()
        {
            if armed {
                let gap = &mut self.packet_gaps[index];
                gap.serial = self.last_serial;
                gap.generation = gap.generation.saturating_add(1);
            }
        }
        // Slot events the journal did not see may follow; no earlier slot
        // state stays a baseline across the gap.
        if kinds.inventories {
            self.packet_slots.slots.clear();
        }
    }

    /// The newest serial at which a provider gap of `kind` was recorded, or
    /// `None` when that kind never had a gap.
    pub(super) fn packet_gap_serial(&self, kind: RecordKind) -> Option<u64> {
        packet_gap_index(kind)
            .map(|index| self.packet_gaps[index])
            .filter(|gap| gap.generation > 0)
            .map(|gap| gap.serial)
    }

    pub fn has_packet_provider(&self, kind: RecordKind) -> bool {
        self.packet_kinds.includes(kind)
    }

    pub fn mark(
        &mut self,
        handle: u64,
        snapshot: &GameSnapshot,
        session: u64,
        source_serial: u64,
    ) -> Result<Mark, String> {
        if self.marks.len() == MAX_MARKS || self.marks.contains_key(&handle) {
            return Err("scenario mark capacity or duplicate handle".into());
        }
        let at = Mark {
            session,
            tick: u64::from(snapshot.tick()),
            source_serial,
            serial: self.last_serial,
        };
        self.marks.insert(
            handle,
            MarkData {
                at,
                action_floor: self.actions.len(),
                tile: snapshot.tile(),
                xp: snapshot
                    .stats()
                    .iter()
                    .map(|stat| (stat.index, stat.xp))
                    .collect(),
                inventory: Container::Inventory.slots(snapshot),
                equipment: Container::Equipment.slots(snapshot),
                bank: Container::Bank.slots(snapshot),
                chat_sequence: snapshot.chat_lines().iter().map(|line| line.sequence).max(),
                packet_gap_generation: self.packet_gaps.map(|gap| gap.generation),
            },
        );
        Ok(at)
    }

    pub fn mark_at(&self, handle: u64) -> Option<Mark> {
        self.marks.get(&handle).map(|mark| mark.at)
    }
    pub fn last_serial(&self) -> u64 {
        self.last_serial
    }

    pub(super) fn mark_any(&self, handle: u64) -> Result<&MarkData, String> {
        self.marks
            .get(&handle)
            .ok_or_else(|| format!("unknown mark {handle}"))
    }

    pub(super) fn has_packet_gap_since(&self, mark: &MarkData, kind: RecordKind) -> bool {
        packet_gap_index(kind).is_some_and(|index| {
            self.packet_gaps[index].generation > mark.packet_gap_generation[index]
        })
    }

    pub fn has_session_change_after(&self, serial: u64, session: u64) -> bool {
        self.records_after(RecordKind::Session, serial)
            .any(|record| {
                matches!(
                    record.data,
                    JournalData::Session { previous } if previous == session
                )
            })
    }

    pub fn record_action(&mut self, session: u64, id: u64, sent: bool) -> Result<(), String> {
        if self.actions.len() == MAX_RECORDS
            || self
                .actions
                .last()
                .is_some_and(|last| last.id == id && last.session == session)
        {
            return Err("scenario action journal capacity or duplicate root".into());
        }
        self.actions.push(Action { session, id, sent });
        Ok(())
    }

    pub fn note_sent(&mut self, session: u64, id: u64) -> Result<(), String> {
        let action = self
            .actions
            .last_mut()
            .filter(|action| action.session == session && action.id == id && !action.sent)
            .ok_or("action send does not match an admitted root")?;
        action.sent = true;
        Ok(())
    }

    pub(super) fn get_mark(&self, handle: u64, session: u64) -> Result<&MarkData, String> {
        self.marks
            .get(&handle)
            .filter(|mark| mark.at.session == session)
            .ok_or_else(|| format!("unknown or foreign-session mark {handle}"))
    }

    pub fn action_sent(&self, handle: u64, session: u64) -> Result<bool, String> {
        let mark = self.get_mark(handle, session)?;
        match &self.actions[mark.action_floor..] {
            [] => Ok(false),
            [action] if action.session == session => Ok(action.sent),
            _ => Err("action_sent: expected one matching root with a native send".into()),
        }
    }

    /// Add sampled endpoint differences. An unchanged sample does not allocate.
    pub fn observe(&mut self, snapshot: &GameSnapshot, session: u64) -> Result<(), String> {
        let Some(previous) = self.sample.as_ref() else {
            self.sample = Some(Sample::capture(snapshot, session));
            return Ok(());
        };
        if previous.session != session {
            let prior = previous.session;
            let record = value_record(
                session,
                u64::from(snapshot.tick()),
                JournalData::Session { previous: prior },
            );
            self.push(record)?;
            self.sample
                .as_mut()
                .expect("sample exists")
                .refresh(snapshot, session);
            return Ok(());
        }

        let tick = u64::from(snapshot.tick());
        let mut pending = Vec::new();

        let stats_changed = diff_stats(previous, snapshot, session, tick, &mut pending);
        let carried_changed = match (&previous.carried, carried_items(snapshot)) {
            (Some(old), Some(items)) => append_item_differences(
                &mut pending,
                old,
                items,
                Container::Inventory,
                session,
                tick,
            ),
            _ => false,
        };
        let worn_changed = match (&previous.worn, snapshot.equipment_posted()) {
            (Some(old), true) => append_item_differences(
                &mut pending,
                old,
                snapshot.equipment(),
                Container::Equipment,
                session,
                tick,
            ),
            _ => false,
        };
        let mut chat_sequence = previous.chat_sequence;
        let mut dialogue_changed = false;
        if snapshot.ingame() {
            let (newest, changed) =
                diff_chat_dialogue(previous, snapshot, session, tick, &mut pending);
            chat_sequence = newest;
            dialogue_changed = changed;
        }

        self.flush_pending(pending)?;
        self.refresh_stats_sample(snapshot, stats_changed);
        self.refresh_carried_sample(snapshot, carried_changed);
        self.refresh_worn_sample(snapshot, worn_changed);
        self.refresh_chat_sample(snapshot, chat_sequence, dialogue_changed);
        Ok(())
    }

    /// Reserve the serial range for `pending` and append every record.
    fn flush_pending(&mut self, mut pending: Vec<PendingRecord>) -> Result<(), String> {
        let pending_count =
            u64::try_from(pending.len()).map_err(|_| "scenario journal serial exhausted")?;
        self.last_serial
            .checked_add(pending_count)
            .ok_or("scenario journal serial exhausted")?;
        for record in pending.drain(..) {
            self.push(record)?;
        }
        Ok(())
    }

    /// Re-sample the stats rows after a stats change, or clear them when the
    /// snapshot no longer carries stats.
    fn refresh_stats_sample(&mut self, snapshot: &GameSnapshot, stats_changed: bool) {
        let stats_missing = self.sample.as_ref().is_some_and(|s| s.stats.is_none());
        if stats_changed || stats_missing && !snapshot.stats().is_empty() {
            let sample = self.sample.as_mut().expect("sample exists");
            let rows = sample.stats.get_or_insert_with(Vec::new);
            rows.clear();
            rows.extend(snapshot.stats().iter().map(sample_stat));
        } else if snapshot.stats().is_empty() {
            self.sample.as_mut().expect("sample exists").stats = None;
        }
    }

    /// Re-sample the carried rows after a carried change, or clear them when
    /// the inventory is no longer available.
    fn refresh_carried_sample(&mut self, snapshot: &GameSnapshot, carried_changed: bool) {
        let carried_missing = self.sample.as_ref().is_some_and(|s| s.carried.is_none());
        if carried_changed || carried_missing && carried_items(snapshot).is_some() {
            let sample = self.sample.as_mut().expect("sample exists");
            let rows = sample.carried.get_or_insert_with(Vec::new);
            rows.clear();
            rows.extend(
                carried_items(snapshot)
                    .unwrap_or_default()
                    .iter()
                    .map(carried_sample_item),
            );
        } else if carried_items(snapshot).is_none() {
            self.sample.as_mut().expect("sample exists").carried = None;
        }
    }

    /// Re-sample the worn rows after a worn change, or clear them when the
    /// equipment is no longer posted.
    fn refresh_worn_sample(&mut self, snapshot: &GameSnapshot, worn_changed: bool) {
        let worn_missing = self.sample.as_ref().is_some_and(|s| s.worn.is_none());
        if worn_changed || worn_missing && snapshot.equipment_posted() {
            let sample = self.sample.as_mut().expect("sample exists");
            let rows = sample.worn.get_or_insert_with(Vec::new);
            rows.clear();
            rows.extend(snapshot.equipment().iter().map(worn_sample_item));
        } else if !snapshot.equipment_posted() {
            self.sample.as_mut().expect("sample exists").worn = None;
        }
    }

    /// Carry the chat sequence and dialogue state, or clear both when out of game.
    fn refresh_chat_sample(
        &mut self,
        snapshot: &GameSnapshot,
        chat_sequence: Option<i32>,
        dialogue_changed: bool,
    ) {
        let sample = self.sample.as_mut().expect("sample exists");
        if snapshot.ingame() {
            sample.chat_sequence = chat_sequence;
            if dialogue_changed || sample.dialogue.is_none() {
                sample.dialogue = Some(dialogue_state(snapshot));
            }
        } else {
            sample.chat_sequence = None;
            sample.dialogue = None;
        }
    }

    /// Add one selected decoded event without coalescing repeated values.
    pub fn observe_packet(&mut self, record: PacketRecord) -> Result<(), String> {
        let kind = record.kind();
        if !self.packet_kinds.includes(kind) {
            return Err(format!("packet {kind:?} provider is not armed"));
        }
        let (session, source_serial, application_serial, data) = match record {
            PacketRecord::Stat {
                skill,
                level,
                xp,
                source_serial,
                application_serial,
                client_session,
            } => (
                client_session,
                source_serial,
                application_serial,
                JournalData::Stat {
                    skill,
                    before: None,
                    after: StatValues {
                        base: None,
                        effective: Some(level),
                        xp: Some(xp),
                    },
                },
            ),
            PacketRecord::InventorySlot {
                carried,
                component,
                slot,
                id,
                count,
                form: _,
                source_serial,
                application_serial,
                client_session,
            } => {
                if self.packet_slots.session != client_session {
                    self.packet_slots.session = client_session;
                    self.packet_slots.slots.clear();
                }
                let after = id.filter(|_| count > 0).map(|id| ItemStack { id, count });
                let prior = self
                    .packet_slots
                    .slots
                    .insert((carried, component, slot), after);
                (
                    client_session,
                    source_serial,
                    application_serial,
                    JournalData::Inventory {
                        container: if carried {
                            Container::Inventory
                        } else {
                            Container::Equipment
                        },
                        component,
                        slot,
                        baseline: prior.is_some(),
                        before: prior.flatten(),
                        after,
                    },
                )
            }
            PacketRecord::InventoryReset {
                carried,
                component,
                form,
                source_serial,
                application_serial,
                client_session,
            } => {
                // A full redraw or stop-transmit invalidates per-slot baselines
                // for this container; a Partial packet updates only the slots
                // it carries and preserves previously observed baselines.
                if form != PacketInventoryForm::Partial {
                    self.packet_slots
                        .slots
                        .retain(|(owner, owner_component, _), _| {
                            (*owner, *owner_component) != (carried, component)
                        });
                }
                (
                    client_session,
                    source_serial,
                    application_serial,
                    JournalData::InventoryReset {
                        carried,
                        component,
                        form,
                    },
                )
            }
            PacketRecord::Varp {
                id,
                value,
                source_serial,
                application_serial,
                client_session,
            } => (
                client_session,
                source_serial,
                application_serial,
                JournalData::Varp { id, value },
            ),
        };
        self.push(PendingRecord {
            session,
            tick: None,
            source_serial: Some(source_serial),
            application_serial: Some(application_serial),
            source: RecordSource::Packet,
            data,
        })?;
        Ok(())
    }

    pub fn records(&self) -> impl Iterator<Item = &JournalRecord> {
        self.records.values().flat_map(|rows| rows.iter())
    }

    pub fn records_after(
        &self,
        kind: RecordKind,
        serial: u64,
    ) -> impl Iterator<Item = &JournalRecord> {
        self.records
            .get(&kind)
            .into_iter()
            .flat_map(|rows| rows.iter())
            .filter(move |record| record.serial > serial)
    }

    pub fn record_count(&self, kind: RecordKind) -> usize {
        self.records.get(&kind).map_or(0, VecDeque::len)
    }

    /// Retained collection capacity, for idle-allocation conformance checks.
    pub fn capacity(&self) -> usize {
        self.records.values().map(VecDeque::capacity).sum::<usize>() + self.actions.capacity()
    }

    pub fn history_evicted(&self, kind: RecordKind, after_serial: u64) -> bool {
        self.evicted_through
            .get(&kind)
            .is_some_and(|serial| *serial > after_serial)
    }

    fn push(&mut self, pending: PendingRecord) -> Result<u64, String> {
        let serial = self
            .last_serial
            .checked_add(1)
            .ok_or("scenario journal serial exhausted")?;
        let kind = pending.data.kind();
        let rows = self.records.entry(kind).or_default();
        if rows.len() == MAX_RECORDS {
            let evicted = rows.pop_front().expect("full record queue");
            self.evicted_through.insert(kind, evicted.serial);
        }
        rows.push_back(JournalRecord {
            serial,
            actor: self.actor,
            run_binding: self.run_binding,
            session: pending.session,
            tick: pending.tick,
            source_serial: pending.source_serial,
            application_serial: pending.application_serial,
            source: pending.source,
            data: pending.data,
        });
        self.last_serial = serial;
        Ok(serial)
    }
}
