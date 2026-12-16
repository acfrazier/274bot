//! Self-contained Monkey Madness sliding tile puzzle handler (`custom: "mm_puzzle"`).
//!
//! Reads `snapshot.puzzle_board()`, plans slides with `api::clue_puzzle::solve_puzzle`,
//! clicks one piece per move via `InteractReq::PuzzleMove`, and waits for the
//! hangar cutscene arrival tile (`[2649, 4507, 0]`).

use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::schema::tile_from_array;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick};
use api::clue_puzzle::{
    is_puzzle_solved, read_puzzle_board_by, solve_puzzle, PuzzleRow, PUZZLE_BLANK_SLOT,
};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

const SOLVED_LINE: &str = "As you slide the final piece into place";
const MAX_MOVES: u32 = 480;
const MOVE_SETTLE_TICKS: u64 = 3;
const CUTSCENE_TIMEOUT_TICKS: u64 = 180;

#[derive(Deserialize)]
struct MmArgs {
    #[serde(default = "default_pieces")]
    pieces: String,
    #[serde(default = "default_arrival")]
    arrival: [i32; 3],
}

fn default_pieces() -> String {
    "reinitialisation".to_owned()
}

const fn default_arrival() -> [i32; 3] {
    [2649, 4507, 0]
}

pub struct MmPuzzleExec {
    pieces: Arc<[(i32, u8)]>,
    arrival: WorldTile,
    chat_since: Option<i32>,
    solved_at: Option<u64>,
    last_move_tick: Option<u64>,
    moves: u32,
    emit: PendingEmit,
}

impl MmPuzzleExec {
    pub fn from_args(
        args: &serde_json::Value,
        selected: &SelectedGameData,
    ) -> Result<Self, ActionError> {
        let parsed: MmArgs = serde_json::from_value(args.clone()).unwrap_or(MmArgs {
            pieces: default_pieces(),
            arrival: default_arrival(),
        });
        let prefix = parsed.pieces.trim();
        let mut pieces = Vec::with_capacity(PUZZLE_BLANK_SLOT);
        for num in 1..=PUZZLE_BLANK_SLOT {
            let alias = format!("{prefix}_{num:02}");
            let item = selected.item_by_alias(&alias).ok_or_else(|| {
                ActionError::Blocked(Arc::from(format!("missing mm_puzzle piece `{alias}`")))
            })?;
            pieces.push((item.id, (num - 1) as u8));
        }
        Ok(Self {
            pieces: pieces.into(),
            arrival: tile_from_array(parsed.arrival),
            chat_since: None,
            solved_at: None,
            last_move_tick: None,
            moves: 0,
            emit: PendingEmit::new(),
        })
    }

    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let snapshot = tick.cx.snapshot();
        let now = tick.cx.evidence().tick;
        let since = *self
            .chat_since
            .get_or_insert_with(|| latest_chat_seq(&snapshot));
        if arrived_at(&snapshot, self.arrival) {
            return Ok(StepPoll::Done);
        }
        if let Some(solved) = self.solved_at {
            if now.saturating_sub(solved) >= CUTSCENE_TIMEOUT_TICKS {
                return Err(ActionError::Blocked(Arc::from(
                    "mm_puzzle cutscene did not reach arrival tile",
                )));
            }
            return Ok(idle());
        }
        if solved_line_seen(&snapshot, since) {
            self.solved_at = Some(now);
            return Ok(idle());
        }
        self.step_board(tick, now)
    }

    fn step_board(&mut self, tick: &mut NativeTick<'_>, now: u64) -> Result<StepPoll, ActionError> {
        if self
            .last_move_tick
            .is_some_and(|t| now.saturating_sub(t) < MOVE_SETTLE_TICKS)
        {
            return Ok(idle());
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            next_puzzle_move(&snapshot, &self.pieces)?
        };
        let Some(req) = req else {
            return Ok(idle());
        };
        if self.moves >= MAX_MOVES {
            return Err(ActionError::Blocked(Arc::from(
                "mm_puzzle exceeded move budget",
            )));
        }
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.last_move_tick = Some(now);
            self.moves += 1;
        }
        Ok(idle())
    }
}

fn next_puzzle_move(
    snapshot: &SnapshotView<'_>,
    pieces: &[(i32, u8)],
) -> Result<Option<InteractReq>, ActionError> {
    let Some(obs) = snapshot.puzzle_board() else {
        return Ok(None);
    };
    let board_view = obs.value;
    let Some(board) = parse_board(&board_view, pieces) else {
        return Ok(None);
    };
    if is_puzzle_solved(&board) {
        return Ok(None);
    }
    let plan = solve_puzzle(&board)
        .ok_or_else(|| ActionError::Blocked(Arc::from("mm_puzzle board is unsolvable")))?;
    let Some(&slot_to_click) = plan.first() else {
        return Ok(None);
    };
    let req = board_view
        .items
        .iter()
        .find(|it| it.slot == slot_to_click as i32)
        .map(|item| InteractReq::PuzzleMove {
            id: item.def.id,
            slot: item.slot,
            component: board_view.component_id,
            generation: board_view.generation,
        });
    Ok(req)
}

fn parse_board(
    board_view: &api::snapshot::PuzzleBoardView<'_>,
    pieces: &[(i32, u8)],
) -> Option<api::clue_puzzle::Board> {
    if board_view.component_id < 0 || board_view.items.is_empty() {
        return None;
    }
    let rows: Vec<PuzzleRow> = board_view
        .items
        .iter()
        .map(|it| PuzzleRow {
            slot: it.slot,
            id: it.def.id,
        })
        .collect();
    read_puzzle_board_by(rows, |id| piece_slot(pieces, id))
}

fn piece_slot(pieces: &[(i32, u8)], id: i32) -> Option<u8> {
    for &(pid, slot) in pieces {
        if pid == id {
            return Some(slot);
        }
    }
    None
}

fn arrived_at(snapshot: &SnapshotView<'_>, arrival: WorldTile) -> bool {
    snapshot.here().is_some_and(|h| {
        h.value.level == arrival.level
            && (h.value.x - arrival.x)
                .abs()
                .max((h.value.z - arrival.z).abs())
                <= 2
    })
}

fn solved_line_seen(snapshot: &SnapshotView<'_>, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let lower = SOLVED_LINE.to_ascii_lowercase();
    let found = lines
        .value
        .iter()
        .any(|r| r.text.to_ascii_lowercase().contains(&lower));
    found
}
