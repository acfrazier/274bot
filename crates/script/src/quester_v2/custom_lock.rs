//! Self-contained 4-dial combination lock handler (`custom: "combination_lock"`).
//!
//! Serves both Tribal Totem (`tribal_door2` / `combodoor`) and Fremennik Trials
//! Seer's door (`combolockdoor` / `viking_seers_door1`) directly from
//! `SelectedGameData::combination_locks()` with zero legacy `crate::quester` imports.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_interact::poll_approach;
use super::exec_lookup::{chat_is_open, find_nearest_loc};
use super::schema::tile_from_array;
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkOptions};
use api::combination_lock::{normalise, CombinationAnswer, CombinationLock, DIALS};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

const ECHO_TICKS: u64 = 4;

#[derive(Deserialize)]
struct LockArgs {
    lock: String,
    door: String,
    tile: [i32; 3],
    #[serde(default = "default_radius")]
    radius: i32,
}

const fn default_radius() -> i32 {
    2
}

enum Stage {
    OpenDoor,
    AwaitUi {
        deadline: u64,
    },
    ReadRiddle,
    SetDials {
        index: usize,
        last_send: Option<u64>,
    },
    Confirm {
        chat_since: i32,
        sent_tick: Option<u64>,
    },
}

pub struct ComboLockExec {
    lock: Arc<CombinationLock>,
    door_id: i32,
    tile: WorldTile,
    radius: i32,
    walk: Option<ActionHandle<Walk>>,
    dialogue: Option<DialogueDrive>,
    reading: RiddleReading,
    stage: Stage,
    emit: PendingEmit,
}

impl ComboLockExec {
    pub fn from_args(
        args: &serde_json::Value,
        selected: &SelectedGameData,
    ) -> Result<Self, ActionError> {
        let parsed: LockArgs = serde_json::from_value(args.clone()).map_err(|err| {
            ActionError::Blocked(Arc::from(format!("combination_lock invalid args: {err}")))
        })?;
        let lock = selected
            .combination_locks()
            .and_then(|facts| facts.lock(parsed.lock.trim()))
            .ok_or_else(|| {
                ActionError::Blocked(Arc::from(format!("unknown lock `{}`", parsed.lock)))
            })?;
        let loc = selected.loc_by_config(parsed.door.trim()).ok_or_else(|| {
            ActionError::Blocked(Arc::from(format!("unknown door `{}`", parsed.door)))
        })?;
        Ok(Self {
            lock: Arc::new(lock.clone()),
            door_id: loc.id,
            tile: tile_from_array(parsed.tile),
            radius: parsed.radius.max(1),
            walk: None,
            dialogue: None,
            reading: RiddleReading::default(),
            stage: Stage::OpenDoor,
            emit: PendingEmit::new(),
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        match self.stage {
            Stage::OpenDoor => self.poll_open_door(tick, walk_opts),
            Stage::AwaitUi { deadline } => self.poll_await_ui(tick, deadline),
            Stage::ReadRiddle => self.poll_read_riddle(tick),
            Stage::SetDials { index, last_send } => self.poll_set_dials(tick, index, last_send),
            Stage::Confirm {
                chat_since,
                sent_tick,
            } => self.poll_confirm(tick, chat_since, sent_tick),
        }
    }

    fn poll_open_door(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if lock_open(&tick.cx.snapshot(), &self.lock) {
            self.stage = Stage::SetDials {
                index: 0,
                last_send: None,
            };
            return Ok(idle());
        }
        if !poll_approach(
            &mut self.walk,
            Some(self.tile),
            self.radius,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )? {
            return Ok(idle());
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(loc) = find_nearest_loc(
                &snapshot,
                Some(self.door_id),
                None,
                Some("Open"),
                Some(self.tile),
            ) else {
                return Ok(idle());
            };
            InteractReq::Loc {
                x: loc.tile.x,
                z: loc.tile.z,
                level: loc.tile.level,
                action: "Open".to_owned(),
                id: Some(loc.id),
            }
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.stage = Stage::AwaitUi {
                deadline: tick.cx.evidence().tick + 12,
            };
        }
        Ok(idle())
    }

    fn poll_await_ui(
        &mut self,
        tick: &mut NativeTick<'_>,
        deadline: u64,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = tick.cx.snapshot();
        if lock_open(&snapshot, &self.lock) {
            self.stage = Stage::SetDials {
                index: 0,
                last_send: None,
            };
            return Ok(idle());
        }
        if chat_is_open(&snapshot) {
            let choices = self.lock.read_option.iter().cloned().collect();
            self.dialogue = Some(DialogueDrive::new(choices));
            self.stage = Stage::ReadRiddle;
            return Ok(idle());
        }
        if tick.cx.evidence().tick >= deadline {
            self.stage = Stage::OpenDoor;
        }
        Ok(idle())
    }

    fn poll_read_riddle(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let snapshot = tick.cx.snapshot();
        if let Some(lines) = read_chat_modal_lines(&snapshot) {
            self.reading.read(&self.lock, &lines);
        }
        if lock_open(&snapshot, &self.lock) {
            self.dialogue = None;
            self.stage = Stage::SetDials {
                index: 0,
                last_send: None,
            };
            return Ok(idle());
        }
        let Some(drive) = self.dialogue.as_mut() else {
            self.stage = Stage::OpenDoor;
            return Ok(idle());
        };
        match drive.poll(tick.actions, &mut tick.cx) {
            DialoguePoll::Working => Ok(idle()),
            DialoguePoll::Done | DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.stage = Stage::OpenDoor;
                Ok(idle())
            }
        }
    }

    fn poll_set_dials(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
        last_send: Option<u64>,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = tick.cx.snapshot();
        if !lock_open(&snapshot, &self.lock) {
            self.stage = Stage::OpenDoor;
            return Ok(idle());
        }
        let Some(answer) = self.lock.answer(self.reading.riddle()) else {
            return Err(ActionError::Blocked(Arc::from(
                "combination lock riddle could not be matched",
            )));
        };
        if index >= DIALS {
            self.stage = Stage::Confirm {
                chat_since: latest_chat_seq(&snapshot),
                sent_tick: None,
            };
            return Ok(idle());
        }
        let Some(current) = read_dial(&snapshot, &self.lock, index) else {
            return Ok(idle());
        };
        if current == answer.dials[index] {
            self.stage = Stage::SetDials {
                index: index + 1,
                last_send: None,
            };
        } else {
            self.step_dial_click(tick, index, current, answer.dials[index], last_send);
        }
        Ok(idle())
    }

    fn step_dial_click(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
        current: i32,
        target: i32,
        last_send: Option<u64>,
    ) {
        let now = tick.cx.evidence().tick;
        if last_send.is_some_and(|t| now.saturating_sub(t) < ECHO_TICKS) {
            return;
        }
        let btn = dial_button(&self.lock, index, current, target);
        if self.emit.send(
            tick.actions,
            &mut tick.cx,
            InteractReq::IfButton { component_id: btn },
        ) {
            self.stage = Stage::SetDials {
                index,
                last_send: Some(now),
            };
        }
    }

    fn poll_confirm(
        &mut self,
        tick: &mut NativeTick<'_>,
        chat_since: i32,
        sent_tick: Option<u64>,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = tick.cx.snapshot();
        if chat_contains(&snapshot, chat_since, &self.lock.solved_message) {
            return Ok(StepPoll::Done);
        }
        if chat_contains(&snapshot, chat_since, &self.lock.failed_message) {
            self.stage = Stage::OpenDoor;
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        if let Some(sent) = sent_tick {
            if now.saturating_sub(sent) >= 10 {
                return Ok(if !lock_open(&snapshot, &self.lock) {
                    StepPoll::Done
                } else {
                    self.stage = Stage::OpenDoor;
                    idle()
                });
            }
            return Ok(idle());
        }
        let req = InteractReq::IfButton {
            component_id: self.lock.confirm,
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.stage = Stage::Confirm {
                chat_since,
                sent_tick: Some(now),
            };
        }
        Ok(idle())
    }
}

fn lock_open(snapshot: &SnapshotView<'_>, lock: &CombinationLock) -> bool {
    snapshot
        .main_modal()
        .is_some_and(|m| m.value.root == lock.interface_id)
}

fn read_dial(snapshot: &SnapshotView<'_>, lock: &CombinationLock, index: usize) -> Option<i32> {
    let comp = *lock.dial_text.get(index)?;
    let widgets = snapshot.widgets()?;
    let text = widgets
        .value
        .iter()
        .find(|w| w.component_id == comp)?
        .text
        .as_deref()?;
    lock.value_of(text)
}

fn dial_button(lock: &CombinationLock, index: usize, current: i32, target: i32) -> i32 {
    let wheel = lock.wheel();
    let forward = (target - current).rem_euclid(wheel);
    if forward * 2 <= wheel {
        lock.dial_up[index]
    } else {
        lock.dial_down[index]
    }
}

fn read_chat_modal_lines(snapshot: &SnapshotView<'_>) -> Option<Vec<String>> {
    let modal = snapshot.chat_modal()?;
    if modal.value.root < 0 {
        return None;
    }
    let widgets = snapshot.widgets()?;
    let mut lines = Vec::new();
    for w in widgets.value {
        if let Some(text) = w.text.as_deref().map(str::trim) {
            if !text.is_empty() {
                lines.push(text.to_owned());
            }
        }
    }
    (!lines.is_empty()).then_some(lines)
}

fn chat_contains(snapshot: &SnapshotView<'_>, since_seq: i32, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let lower = needle.to_ascii_lowercase();
    let found = lines
        .value
        .iter()
        .any(|r| r.text.to_ascii_lowercase().contains(&lower));
    found
}

/// What the riddle pages seen so far say about the riddle: the riddles whose
/// text holds every page that belongs to a riddle at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiddleReading {
    /// `None` until a page that belongs to a riddle is seen.
    candidates: Option<Vec<i32>>,
}

impl RiddleReading {
    /// Fold one chat page (its text lines) into the reading. A page that
    /// belongs to no riddle changes nothing.
    pub fn read(&mut self, lock: &CombinationLock, page_lines: &[String]) {
        let shown = riddles_showing(lock, page_lines);
        if shown.is_empty() {
            return;
        }
        match &mut self.candidates {
            None => self.candidates = Some(shown),
            Some(candidates) => candidates.retain(|riddle| shown.contains(riddle)),
        }
    }

    /// The riddle, once exactly one riddle fits every page read.
    pub fn riddle(&self) -> Option<i32> {
        match self.candidates.as_deref() {
            Some([only]) => Some(*only),
            _ => None,
        }
    }
}

/// The text of one shown chat page: its lines, without the pause button's
/// label, as one normalised string.
fn page_text(lock: &CombinationLock, page_lines: &[String]) -> String {
    let label = lock.continue_label.trim();
    let mut joined = String::new();
    for line in page_lines {
        if line.trim() == label {
            continue;
        }
        joined.push_str(line);
        joined.push(' ');
    }
    normalise(&joined)
}

/// Riddles whose text holds one shown page. The page is the lines of one
/// chat page; the client wraps the content's strings, so the comparison
/// ignores where lines break (`|` and wrapping alike).
fn riddles_showing(lock: &CombinationLock, page_lines: &[String]) -> Vec<i32> {
    let page = page_text(lock, page_lines);
    if page.is_empty() {
        return Vec::new();
    }
    lock.answers
        .iter()
        .filter_map(|answer| answer_shows_riddle(answer, &page))
        .collect()
}

/// The riddle `answer` answers with the shown `page`, when it answers one.
fn answer_shows_riddle(answer: &CombinationAnswer, page: &str) -> Option<i32> {
    let riddle = answer.riddle?;
    answer
        .pages
        .iter()
        .any(|text| normalise(text).contains(page))
        .then_some(riddle)
}
