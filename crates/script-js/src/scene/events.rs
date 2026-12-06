//! Isolate-thread producer for script-visible events derived from posted snapshots.
//!
//! Diffs posted FlatBuffer inventory, stats and varps after decode into bounded
//! last/current tables. JS only stores `this.on` callbacks.

use crate::wire::{Row, Snapshot, Stat};

const MAX_INV_SIZE: i32 = 28;
const MAX_STATS: usize = 64;
const EMPTY_ID: i32 = -1;
const EMPTY_COUNT: i32 = 0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotState {
    id: i32,
    count: i32,
    name: Option<String>,
}

impl SlotState {
    fn empty() -> Self {
        Self {
            id: EMPTY_ID,
            count: EMPTY_COUNT,
            name: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct XpState {
    index: i32,
    name: String,
    xp: i32,
    level: i32,
}

/// One public event to deliver on a gated tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeEvent {
    ChatMessage {
        type_: i32,
        username: Option<String>,
        text: String,
    },
    SkillXp {
        skill: i32,
        name: String,
        xp: i32,
        delta: i32,
    },
    SkillLevel {
        skill: i32,
        name: String,
        level: i32,
        previous: i32,
    },
    ScriptFinish {
        reason: String,
    },
    InventoryChanged {
        slot: i32,
        id: i32,
        name: Option<String>,
        count: i32,
        previous_id: i32,
        previous_count: i32,
    },
}

impl NativeEvent {
    pub fn type_name(&self) -> &'static str {
        match self {
            NativeEvent::ChatMessage { .. } => "chat.message",
            NativeEvent::SkillXp { .. } => "skill.xp",
            NativeEvent::SkillLevel { .. } => "skill.level",
            NativeEvent::ScriptFinish { .. } => "script.finish",
            NativeEvent::InventoryChanged { .. } => "inventory.changed",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObserveResult {
    pub events: Vec<NativeEvent>,
    pub diagnostic: Option<String>,
}

/// Per-isolate last delivered/seeded baselines plus latest observed tables.
/// `last_*` commits only on seed or `take_eligible`; `current_*` tracks the
/// newest posted family. Pause gates take, not absorb. `offline` sticks until
/// a real `ingame=true` observation, so omitted-ingame sparse vectors cannot
/// seed or emit.
#[derive(Debug, Default)]
pub struct NativeEventProducer {
    last_inv: Option<Vec<SlotState>>,
    last_inv_size: i32,
    last_xp: Option<Vec<XpState>>,
    current_inv: Option<Vec<SlotState>>,
    current_inv_size: i32,
    current_xp: Option<Vec<XpState>>,
    chat_seeded: bool,
    last_chat_seq: Option<i32>,
    current_chat: Option<(i32, i32, Option<String>, String)>,
    paused: bool,
    offline: bool,
}
impl NativeEventProducer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Pause freezes `take_eligible` only. Snapshot decode still absorbs
    /// into the single current table (no backlog). Resume does not emit;
    /// the next gated take returns the net against last delivered/seeded.
    pub fn set_paused(&mut self, paused: bool) -> ObserveResult {
        self.paused = paused;
        ObserveResult::default()
    }

    /// Absorb posted tables into bounded current/last state. Never emits.
    /// Invalidation (offline, inv_size 0, invalid slots) resets that family
    /// immediately, including during Pause, so a later valid table seeds.
    pub fn observe(&mut self, snap: &Snapshot<'_>) -> ObserveResult {
        if snap.has_ingame() && !snap.ingame() {
            self.offline = true;
            let last_chat_seq = self.last_chat_seq;
            self.reset_baselines();
            self.chat_seeded = true;
            self.last_chat_seq = last_chat_seq;
            // Compare the first online line with the last delivered sequence.
            return ObserveResult::default();
        }
        if self.offline {
            if !(snap.has_ingame() && snap.ingame()) {
                return ObserveResult::default();
            }
            self.offline = false;
        }

        self.absorb_stats(snap);
        self.absorb_chat(snap);
        let size_diagnostic = self.absorb_inv_size(snap);
        let diagnostic = self.absorb_inv(snap).or(size_diagnostic);

        ObserveResult {
            events: Vec::new(),
            diagnostic,
        }
    }

    fn absorb_stats(&mut self, snap: &Snapshot<'_>) {
        if !snap.has_stats() {
            return;
        }
        let current = collect_xp(snap);
        if self.last_xp.is_none() {
            self.last_xp = Some(current.clone());
        }
        self.current_xp = Some(current);
    }

    /// Seeds the latest line for a new producer. A script must not receive
    /// chat that existed before its listeners started.
    /// Omitted chat_lines are a delta omission, not a repeated event.
    fn absorb_chat(&mut self, snap: &Snapshot<'_>) {
        if !snap.has_chat_lines() {
            return;
        }
        let line = snap.chat_lines().and_then(|lines| lines.iter().next());
        if !self.chat_seeded {
            self.chat_seeded = true;
            self.last_chat_seq = line.map(|line| line.seq());
        } else if let Some(line) = line {
            self.current_chat = Some((
                line.seq(),
                line.type_(),
                line.username().map(str::to_string),
                line.text().unwrap_or_default().to_string(),
            ));
        }
    }

    /// Absorbs the posted inventory size; a size that cannot be tracked
    /// resets the family and returns its diagnostic.
    fn absorb_inv_size(&mut self, snap: &Snapshot<'_>) -> Option<String> {
        if !snap.has_inv_size() {
            return None;
        }
        let size = snap.inv_size();
        if size <= 0 {
            self.reset_inv_family();
            return None;
        }
        if size > MAX_INV_SIZE {
            self.reset_inv_family();
            return Some(format!(
                "inventory events: inv_size {size} exceeds {MAX_INV_SIZE}; family reset"
            ));
        }
        if !snap.has_inv() && self.current_inv_size != size {
            // Scalar size change without rows: do not fabricate removals.
            self.last_inv = None;
            self.current_inv = None;
        }
        self.current_inv_size = size;
        self.last_inv_size = size;
        None
    }

    /// Absorbs the posted inventory rows; `Some` is a row table that failed
    /// to expand, which clears the family.
    fn absorb_inv(&mut self, snap: &Snapshot<'_>) -> Option<String> {
        if !snap.has_inv() {
            return None;
        }
        let size = if self.current_inv_size > 0 {
            self.current_inv_size
        } else {
            self.last_inv_size
        };
        if size <= 0 {
            return None;
        }
        let rows = snap.inv().expect("has_inv checked");
        match expand_inv(rows.iter(), size) {
            Ok(slots) => {
                if self.last_inv.is_none() {
                    self.last_inv = Some(slots.clone());
                }
                self.current_inv = Some(slots);
                None
            }
            Err(reason) => {
                self.last_inv = None;
                self.current_inv = None;
                Some(reason)
            }
        }
    }

    /// Net eligible events since last seed/delivery. Empty while paused or
    /// offline. Commits current into last so a later take is not a backlog.
    pub fn take_eligible(&mut self) -> ObserveResult {
        if self.paused || self.offline {
            return ObserveResult::default();
        }
        let mut events = Vec::new();
        if let Some((seq, type_, username, text)) = self.current_chat.take() {
            if self.last_chat_seq != Some(seq) {
                self.last_chat_seq = Some(seq);
                events.push(NativeEvent::ChatMessage {
                    type_,
                    username,
                    text,
                });
            }
        }
        match (&self.last_xp, &self.current_xp) {
            (Some(last), Some(cur)) if last != cur => {
                events.extend(diff_xp(last, cur));
                let mut last = last.clone();
                merge_xp(&mut last, cur);
                self.last_xp = Some(last);
            }
            (None, Some(cur)) => {
                self.last_xp = Some(cur.clone());
            }
            _ => {}
        }
        match (&self.last_inv, &self.current_inv) {
            (Some(last), Some(cur)) if last != cur => {
                events.extend(diff_inv(last, cur));
                self.last_inv = Some(cur.clone());
            }
            (None, Some(cur)) => self.last_inv = Some(cur.clone()),
            _ => {}
        }
        ObserveResult {
            events,
            diagnostic: None,
        }
    }

    fn reset_baselines(&mut self) {
        self.last_inv = None;
        self.last_inv_size = 0;
        self.last_xp = None;
        self.reset_inv_family();
        self.current_xp = None;
        self.chat_seeded = false;
        self.last_chat_seq = None;
        self.current_chat = None;
    }

    fn reset_inv_family(&mut self) {
        self.last_inv = None;
        self.last_inv_size = 0;
        self.current_inv = None;
        self.current_inv_size = 0;
    }
}

fn collect_xp(snap: &Snapshot<'_>) -> Vec<XpState> {
    snap.stats()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .take(MAX_STATS)
        .map(|s: Stat<'_>| XpState {
            index: s.index(),
            name: s.name().unwrap_or_default().to_string(),
            xp: s.xp(),
            level: s.base(),
        })
        .collect()
}

fn diff_xp(last: &[XpState], current: &[XpState]) -> Vec<NativeEvent> {
    let mut events = Vec::new();
    for cur in current {
        if let Some(prev) = last.iter().find(|p| p.index == cur.index) {
            if cur.xp > prev.xp {
                events.push(NativeEvent::SkillXp {
                    skill: cur.index,
                    name: cur.name.clone(),
                    xp: cur.xp,
                    delta: cur.xp - prev.xp,
                });
            }
            if prev.level > 0 && cur.level != prev.level {
                events.push(NativeEvent::SkillLevel {
                    skill: cur.index,
                    name: cur.name.clone(),
                    level: cur.level,
                    previous: prev.level,
                });
            }
        }
    }
    events
}

fn merge_xp(last: &mut Vec<XpState>, current: &[XpState]) {
    for cur in current {
        if let Some(prev) = last.iter_mut().find(|p| p.index == cur.index) {
            *prev = cur.clone();
        } else if last.len() < MAX_STATS {
            last.push(cur.clone());
        }
    }
}

fn expand_inv<'a>(
    rows: impl IntoIterator<Item = Row<'a>>,
    size: i32,
) -> Result<Vec<SlotState>, String> {
    if size <= 0 || size > MAX_INV_SIZE {
        return Err(format!(
            "inventory events: invalid inv_size {size}; family reset"
        ));
    }
    let n = size as usize;
    let mut slots = vec![SlotState::empty(); n];
    let mut seen = vec![false; n];
    for row in rows {
        let slot = row.slot();
        if slot < 0 || (slot as usize) >= n {
            return Err(format!(
                "inventory events: invalid slot {slot} (size {size}); family reset"
            ));
        }
        let i = slot as usize;
        if seen[i] {
            return Err(format!(
                "inventory events: duplicate slot {slot}; family reset"
            ));
        }
        seen[i] = true;
        slots[i] = SlotState {
            id: row.id(),
            count: row.count(),
            name: row.name().map(str::to_string),
        };
    }
    Ok(slots)
}

fn diff_inv(last: &[SlotState], current: &[SlotState]) -> Vec<NativeEvent> {
    let mut events = Vec::new();
    for (i, cur) in current.iter().enumerate() {
        let prev = last.get(i).cloned().unwrap_or_else(SlotState::empty);
        if prev.id != cur.id || prev.count != cur.count {
            events.push(NativeEvent::InventoryChanged {
                slot: i as i32,
                id: cur.id,
                name: cur.name.clone(),
                count: cur.count,
                previous_id: prev.id,
                previous_count: prev.count,
            });
        }
    }
    events
}
