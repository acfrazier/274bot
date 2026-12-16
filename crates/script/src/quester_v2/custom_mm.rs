//! Self-contained Monkey Madness sliding tile puzzle handler (`custom: "mm_puzzle"`).
//!
//! Reads `snapshot.puzzle_board()`, plans slides with `crate::sliding_puzzle::solve_puzzle`,
//! clicks one piece per move via `InteractReq::PuzzleMove`, and waits for the
//! hangar cutscene arrival tile (`[2649, 4507, 0]`).

use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::schema::tile_from_array;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick};
use crate::sliding_puzzle::{
    apply_puzzle_move, is_puzzle_solved, read_puzzle_board_view, solve_puzzle, Board,
    PUZZLE_BLANK_SLOT,
};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

const SOLVED_LINE: &str = "As you slide the final piece into place";
const MAX_MOVES: u32 = 480;
const MAX_SETTLE_STALLS: u32 = 5;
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
    want: Option<Board>,
    stall: u32,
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
            want: None,
            stall: 0,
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
        self.step_board(tick)
    }

    fn step_board(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let Some(board) = self.read_live_board(tick) else {
            return self.settle_pending();
        };
        if is_puzzle_solved(&board) {
            self.want = None;
            return Ok(idle());
        }
        if !self.await_expected(&board) {
            return Ok(idle());
        }
        if self.moves >= MAX_MOVES {
            return Err(ActionError::Blocked(Arc::from(
                "mm_puzzle exceeded move budget",
            )));
        }
        let plan = solve_puzzle(&board)
            .ok_or_else(|| ActionError::Blocked(Arc::from("mm_puzzle board is unsolvable")))?;
        if let Some(&slot_to_click) = plan.first() {
            self.emit_move(tick, board, slot_to_click);
        }
        Ok(idle())
    }

    fn read_live_board(&self, tick: &NativeTick<'_>) -> Option<crate::sliding_puzzle::Board> {
        let snapshot = tick.cx.snapshot();
        let board_view = snapshot.puzzle_board().map(|obs| obs.value)?;
        read_puzzle_board_view(&board_view, |id| piece_slot(&self.pieces, id))
    }

    fn await_expected(&mut self, board: &crate::sliding_puzzle::Board) -> bool {
        let Some(want) = &self.want else {
            return true;
        };
        if want != board {
            self.bump_stall();
            return false;
        }
        self.want = None;
        self.stall = 0;
        true
    }

    fn emit_move(
        &mut self,
        tick: &mut NativeTick<'_>,
        board: crate::sliding_puzzle::Board,
        slot_to_click: usize,
    ) {
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(board_view) = snapshot.puzzle_board().map(|obs| obs.value) else {
                return;
            };
            board_view
                .items
                .iter()
                .find(|it| it.slot == slot_to_click as i32)
                .map(|item| InteractReq::PuzzleMove {
                    id: item.def.id,
                    slot: item.slot,
                    component: board_view.component_id,
                    generation: board_view.generation,
                })
        };
        let Some(req) = req else {
            return;
        };
        let mut want = board;
        if !apply_puzzle_move(&mut want, slot_to_click) {
            self.bump_stall();
            return;
        }
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.want = Some(want);
            self.stall = 0;
            self.moves += 1;
        }
    }

    fn bump_stall(&mut self) {
        self.stall += 1;
        if self.stall >= MAX_SETTLE_STALLS {
            self.want = None;
            self.stall = 0;
        }
    }

    fn settle_pending(&mut self) -> Result<StepPoll, ActionError> {
        if self.want.is_some() {
            self.bump_stall();
        }
        Ok(idle())
    }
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
