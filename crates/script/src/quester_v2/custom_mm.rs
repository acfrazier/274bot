//! Monkey Madness handlers.
//!
//! `custom: "mm_puzzle"` reads `snapshot.puzzle_board()`, plans slides with
//! `api::clue_puzzle::solve_puzzle`, clicks one piece per move via
//! `InteractReq::PuzzleMove`, and waits for the hangar cutscene arrival tile
//! (`[2649, 4507, 0]`).
//!
//! `custom: "mm_jail_escape"` sneaks out of the Ape Atoll jail past the gorilla
//! patrol of `mm_jail.rs2` `mm_jail_patrol`. A guard knocks out any player within
//! Chebyshev 1 of its south-west tile (`huntall(npc_coord, 1, ^vis_lineofsight)`),
//! and the corridor out of the cell is its patrol line, so the handler waits for
//! the patroller to leave the corridor westward (route index 10 -> 11), follows it
//! two tiles behind, and dashes along `z = 2798` past the guard room once both
//! guards stand inside it.

use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_lookup::chat_is_open;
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

/// `mm_trefaji` and `mm_aberab` (`quest_mm.npc`, size 2, `timer=2`).
const JAIL_GUARDS: [usize; 2] = [1431, 1432];
const JAIL_DOOR_ID: i32 = 4799;
const JAIL_DOOR: WorldTile = jail_tile(2771, 2795);
const DOOR_FRONT: WorldTile = jail_tile(2771, 2796);
/// West of the door: Chebyshev >= 2 from every `mm_jail_patrol_route` stop.
const HIDE: WorldTile = jail_tile(2769, 2796);
/// Patrol stops 1 and 11; west of it the guard room door opens onto `z = 2799`.
const DASH_FROM: WorldTile = jail_tile(2770, 2798);
const DASH_ROW_END: WorldTile = jail_tile(2765, 2798);
const EXIT: WorldTile = jail_tile(2765, 2797);
/// Door front -> north up the patrol corridor -> west into the strip below the guard room.
const ROUTE: [WorldTile; 9] = [
    jail_tile(2772, 2797),
    jail_tile(2772, 2798),
    jail_tile(2772, 2799),
    jail_tile(2772, 2800),
    jail_tile(2772, 2801),
    jail_tile(2771, 2801),
    jail_tile(2770, 2800),
    jail_tile(2770, 2799),
    DASH_FROM,
];
/// Guard-room swap (`mm_jail_patrol` index 13) happens once the leaving guard's
/// south-west tile is inside `0_43_43_12_48..0_43_43_17_52`.
const GUARD_ROOM_MIN_Z: i32 = 2800;
/// Stops 11 and 12 pause 6 ticks each (`mm_jail_patrol_pause`); later starts meet the relief guard.
const GO_WINDOW_TICKS: u64 = 12;
/// `oploc1,mm_jail_door`: `p_delay(2)` then the door walk-through.
const PICK_SETTLE_TICKS: u64 = 5;
const WALK_RESEND_TICKS: u64 = 3;
const ESCAPE_TIMEOUT_TICKS: u64 = 3000;

const fn jail_tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

#[derive(Clone, Copy)]
struct JailGuard {
    index: usize,
    sw: WorldTile,
    last_dz: i32,
    was_in_corridor_north: bool,
}

#[derive(Default)]
pub struct MmJailEscapeExec {
    emit: PendingEmit,
    guards: Vec<JailGuard>,
    corridor_exit_tick: Option<u64>,
    started: Option<u64>,
    picked_at: Option<u64>,
    sent: Option<(WorldTile, u64)>,
    committed: bool,
    dashing: bool,
}

impl MmJailEscapeExec {
    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) > ESCAPE_TIMEOUT_TICKS {
            return Err(ActionError::Blocked(
                "mm_jail_escape did not get past the jail patrol".into(),
            ));
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(here) = snapshot.here().map(|h| h.value) else {
                return Ok(idle());
            };
            if !in_jail(here) {
                return Ok(StepPoll::Done);
            }
            self.observe(&snapshot, now);
            if chat_is_open(&snapshot) {
                Some(InteractReq::ContinueDialog { component_id: None })
            } else {
                self.next_move(here, now)
            }
        };
        if let Some(req) = req {
            self.emit.send(tick.actions, &mut tick.cx, req);
        }
        Ok(idle())
    }

    fn observe(&mut self, snapshot: &SnapshotView<'_>, now: u64) {
        let Some(npcs) = snapshot.npcs() else {
            return;
        };
        for npc in npcs.value {
            if npc.r#type.is_some_and(|t| JAIL_GUARDS.contains(&t)) {
                self.track(npc.index, npc.network, now);
            }
        }
    }

    fn track(&mut self, index: usize, sw: WorldTile, now: u64) {
        let Some(guard) = self.guards.iter_mut().find(|g| g.index == index) else {
            self.guards.push(JailGuard {
                index,
                sw,
                last_dz: 0,
                was_in_corridor_north: in_corridor_north(sw),
            });
            return;
        };
        if in_corridor_north(sw) {
            guard.was_in_corridor_north = true;
        } else if guard.was_in_corridor_north && in_strip(sw) {
            self.corridor_exit_tick = Some(now);
            guard.was_in_corridor_north = false;
        }
        if sw.z != guard.sw.z {
            guard.last_dz = (sw.z - guard.sw.z).signum();
        }
        guard.sw = sw;
    }

    fn next_move(&mut self, here: WorldTile, now: u64) -> Option<InteractReq> {
        if in_cell(here) {
            self.committed = false;
            self.dashing = false;
            return self.cell_move(here, now);
        }
        if self.dashing || dash_ready(here, &self.guards) {
            self.dashing = true;
            let target = if here.x > DASH_ROW_END.x {
                DASH_ROW_END
            } else {
                EXIT
            };
            return self.walk(here, target, now);
        }
        let in_door_area = in_door_area(here);
        if in_door_area && !self.committed && !self.go(now) {
            return self.walk(here, HIDE, now);
        }
        self.committed = true;
        let next = if in_door_area {
            0
        } else {
            next_hop_index(here)
        };
        match furthest_safe_hop(next, &self.guards) {
            Some(hop) => self.walk(here, hop, now),
            None => self.hold(here, now),
        }
    }

    fn cell_move(&mut self, here: WorldTile, now: u64) -> Option<InteractReq> {
        if self
            .picked_at
            .is_some_and(|t| now.saturating_sub(t) < PICK_SETTLE_TICKS)
        {
            return None;
        }
        if self.guards.iter().any(threatens_door) {
            return self.leave_door_row(here, now);
        }
        self.picked_at = Some(now);
        self.sent = None;
        Some(InteractReq::Loc {
            x: JAIL_DOOR.x,
            z: JAIL_DOOR.z,
            level: JAIL_DOOR.level,
            action: "Pick-lock".to_owned(),
            id: Some(JAIL_DOOR_ID),
        })
    }

    /// `blockrange=no` on the door and posts: the door row is in sight of the patrol's south stops.
    fn leave_door_row(&mut self, here: WorldTile, now: u64) -> Option<InteractReq> {
        if here.z != JAIL_DOOR.z {
            return None;
        }
        let away = WorldTile {
            z: JAIL_DOOR.z - 1,
            ..here
        };
        self.walk(here, away, now)
    }

    fn go(&self, now: u64) -> bool {
        self.corridor_exit_tick
            .is_some_and(|t| now.saturating_sub(t) <= GO_WINDOW_TICKS)
    }

    fn walk(&mut self, here: WorldTile, target: WorldTile, now: u64) -> Option<InteractReq> {
        if here == target {
            return None;
        }
        let fresh = self
            .sent
            .is_some_and(|(t, at)| t == target && now.saturating_sub(at) < WALK_RESEND_TICKS);
        if fresh {
            return None;
        }
        self.sent = Some((target, now));
        Some(walk_to(target))
    }

    /// Stops short when the next hop turned unsafe while a longer walk is in flight.
    fn hold(&mut self, here: WorldTile, now: u64) -> Option<InteractReq> {
        let moving = self.sent.is_some_and(|(t, _)| t != here);
        if !moving {
            return None;
        }
        self.sent = Some((here, now));
        Some(walk_to(here))
    }
}

const fn walk_to(tile: WorldTile) -> InteractReq {
    InteractReq::WalkTo {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

fn jail_chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

fn in_cell(t: WorldTile) -> bool {
    ((2770..=2776).contains(&t.x) && (2793..=2794).contains(&t.z))
        || ((2771..=2776).contains(&t.x) && t.z == JAIL_DOOR.z)
}

fn in_jail(t: WorldTile) -> bool {
    t.level == 0
        && (((2766..=2776).contains(&t.x) && (2793..=2797).contains(&t.z))
            || ((2764..=2773).contains(&t.x) && (2798..=2804).contains(&t.z)))
}

fn in_door_area(t: WorldTile) -> bool {
    !in_cell(t) && t.z <= 2797 && t.x <= DOOR_FRONT.x
}

fn in_corridor(sw: WorldTile) -> bool {
    sw.x >= DOOR_FRONT.x && (JAIL_DOOR.z..=2802).contains(&sw.z)
}

fn in_corridor_north(sw: WorldTile) -> bool {
    sw.x >= DOOR_FRONT.x && sw.z >= GUARD_ROOM_MIN_Z
}

fn in_strip(sw: WorldTile) -> bool {
    sw.x <= DASH_FROM.x && (DASH_FROM.z..=GUARD_ROOM_MIN_Z).contains(&sw.z)
}

/// A guard can reach the door front before a pick and the door walk finish,
/// unless it is still heading north with its pause at the far end ahead.
fn threatens_door(guard: &JailGuard) -> bool {
    let heading_away = guard.last_dz > 0 && guard.sw.z < GUARD_ROOM_MIN_Z;
    jail_chebyshev(guard.sw, DOOR_FRONT) <= 1 || (in_corridor(guard.sw) && !heading_away)
}

fn dash_ready(here: WorldTile, guards: &[JailGuard]) -> bool {
    let past_start = here.z == DASH_FROM.z && here.x < DASH_FROM.x;
    past_start || (here == DASH_FROM && guards.iter().all(|g| g.sw.z >= GUARD_ROOM_MIN_Z))
}

fn next_hop_index(here: WorldTile) -> usize {
    let (index, distance) = ROUTE
        .iter()
        .enumerate()
        .map(|(i, hop)| (i, jail_chebyshev(here, *hop)))
        .min_by_key(|&(_, d)| d)
        .unwrap_or((0, 0));
    if distance == 0 {
        index + 1
    } else {
        index
    }
}

/// Furthest hop from `next` whose tiles up to it all stay outside every guard's hunt range.
fn furthest_safe_hop(next: usize, guards: &[JailGuard]) -> Option<WorldTile> {
    ROUTE
        .get(next..)?
        .iter()
        .copied()
        .take_while(|hop| outside_hunt_range(*hop, guards))
        .last()
}

fn outside_hunt_range(tile: WorldTile, guards: &[JailGuard]) -> bool {
    guards.iter().all(|g| jail_chebyshev(g.sw, tile) >= 2)
}
