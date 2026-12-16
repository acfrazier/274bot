//! Sliding-puzzle plan: the frozen grouped BFS over a board the caller
//! reconstructed from the posted page, and the frozen gap fill the
//! reconstruction is made of. Pure over the caller's own page rows and the
//! selected piece map: nothing here reads `host().snapshot`, an inventory, a
//! loc page or `identify_step`, so a missing page is not an error of either
//! read.
//!
//! Frozen source of truth: `puzzleLogic.ts` (`GROUPS`, `NEIGHBOURS`,
//! `puzzleNeighbours`, `isPuzzleSolved`, `isValidBoard`, `applyPuzzleMove`,
//! `readPuzzleBoard`, `search`, `solvePuzzle`) in
//! `experiments/rs2b0t/src/bot/api/ai/clues/`. A board cell holds the **target
//! slot** of the piece sitting in it, or `None` for the gap, exactly as the
//! frozen `PuzzleBoard` does. The frozen `PuzzleBox.ts` sequencing
//! (`boardNow`, `MOVE_SETTLE_MS`, `MAX_MOVES`, `STALL_LIMIT`, the close) is the
//! caller's own arm, not this module's.
//!
//! The frozen `PUZZLE_PIECE_SLOT` table is **not** copied: the three 24-piece
//! runs are read off the selected items' own aliases, so the map is a
//! derivation from the pin rather than a second table beside it. A board whose
//! pieces are a mixture of two runs has duplicate targets and is
//! unsolvable-as-read, the way frozen `isValidBoard` rejects it.
//!
//! The clue puzzle box reads its boards through [`read_puzzle_board`]; the
//! Monkey Madness reinitialisation step reads its own panel through
//! [`read_puzzle_board_view`], with the same solver.

use api::game_data::SelectedGameData;

/// Frozen `PUZZLE_WIDTH * PUZZLE_WIDTH`: the slots in one board.
pub const PUZZLE_SIZE: usize = 25;

/// Frozen `PUZZLE_SIZE - 1`: the slot the gap has to end on.
pub const PUZZLE_BLANK_SLOT: usize = 24;

/// Frozen groups: cells are placed in these batches and each batch is frozen
/// once solved. Frozen `search` state is one group's piece slots plus the gap,
/// so the batch that carries a row's last two cells — or the final 3×3 — is
/// what lets the search find the rotation that frees them instead of a
/// hardcoded escape sequence.
const GROUPS: [&[u8]; 14] = [
    &[0],
    &[1],
    &[2],
    &[3, 4],
    &[5],
    &[10],
    &[15, 20],
    &[6],
    &[7],
    &[8, 9],
    &[11],
    &[16, 21],
    &[12, 13, 14],
    &[17, 18, 19, 22, 23],
];

/// The widest frozen group, and so the longest piece list one search encodes.
const MAX_GROUP: usize = 5;

/// Frozen fail-closed search bound: a group's own state space is at most
/// `P(22, 3) = 9240` states (the `[3, 4]` batch against 22 unfrozen cells), so
/// a search that would visit more than this is not a live board's group and
/// returns `None` instead of running away. The bound is per group and the
/// caller's call is what it runs on.
const GROUP_VISIT_CAP: usize = 16_384;

/// The selected piece alias prefix: the three 24-piece runs are
/// `trail_slidingpuzzleb01`–`b24`, `c01`–`c24` and `d01`–`d24`, one run per
/// picture set, each numbering the board's target slots `1`–`24`.
const PIECE_ALIAS_PREFIX: &str = "trail_slidingpuzzle";

/// One posted board row: the slot the piece sits in and the piece's own item
/// id — the frozen `{ slot, id }` page the interface stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PuzzleRow {
    pub slot: i32,
    pub id: i32,
}

/// A reconstructed board: slot → the target slot of the piece standing there,
/// or `None` for the gap. The frozen `PuzzleBoard` of the same length.
pub type Board = [Option<u8>; PUZZLE_SIZE];

/// The frozen `NEIGHBOURS`: a full board is never a distance away from
/// wrapping, so the left and right neighbours of a row's edge cells simply do
/// not exist. `NONE` pads a cell that has fewer than four.
const NONE: u8 = u8::MAX;

/// Every slot's 4-adjacent neighbours in the frozen order — left, right, up,
/// down — with no wrap across a row's edge.
const NEIGHBOURS: [[u8; 4]; PUZZLE_SIZE] = build_neighbours();

const fn build_neighbours() -> [[u8; 4]; PUZZLE_SIZE] {
    let mut out = [[NONE; 4]; PUZZLE_SIZE];
    let mut slot = 0;
    while slot < PUZZLE_SIZE {
        let col = slot % 5;
        let row = slot / 5;
        let mut next = 0;
        if col > 0 {
            out[slot][next] = (slot - 1) as u8;
            next += 1;
        }
        if col < 4 {
            out[slot][next] = (slot + 1) as u8;
            next += 1;
        }
        if row > 0 {
            out[slot][next] = (slot - 5) as u8;
            next += 1;
        }
        if row < 4 {
            out[slot][next] = (slot + 5) as u8;
        }
        slot += 1;
    }
    out
}

/// `slot`'s frozen neighbours, in the frozen order. A slot off the board has
/// none: the caller never indexes a neighbour it did not read.
fn neighbours(slot: usize) -> impl Iterator<Item = usize> {
    NEIGHBOURS
        .get(slot)
        .copied()
        .unwrap_or([NONE; 4])
        .into_iter()
        .filter(|neighbour| *neighbour != NONE)
        .map(usize::from)
}

/// The selected piece map: which board target slot one posted piece id belongs
/// to, or `None` when this pin holds no such piece.
///
/// The frozen `PUZZLE_PIECE_SLOT` is not pasted here. Every piece item of the
/// three runs is named `trail_slidingpuzzle<set><NN>`, so its target slot is
/// `NN - 1` — the same derivation for all three sets, and the only one: an id
/// the selected items do not hold, an item that is not a piece, and an alias
/// outside the three runs all have no slot rather than a guessed one.
pub fn slot_of_piece(selected: Option<&SelectedGameData>, id: i32) -> Option<u8> {
    let alias = selected?.item_by_id(id)?.alias.as_deref()?;
    let rest = alias.strip_prefix(PIECE_ALIAS_PREFIX)?;
    let target = match rest.as_bytes() {
        [b'b' | b'c' | b'd', tens, ones] if tens.is_ascii_digit() && ones.is_ascii_digit() => {
            (tens - b'0') * 10 + (ones - b'0')
        }
        _ => return None,
    };
    if !(1..=PUZZLE_BLANK_SLOT as u8).contains(&target) {
        return None;
    }
    Some(target - 1)
}

/// The frozen `readPuzzleBoard`: the posted sparse page plus the piece map
/// filled into a board, or `None` until the page carries all 24 pieces and
/// leaves exactly one slot empty.
///
/// A row whose piece the map cannot place, a row off the board, and a second
/// row for a slot this page already filled are all the same refusal — the read
/// fails closed rather than filling a board the interface did not post. The
/// gap is the slot no row named; the page itself is never padded to 25.
pub fn read_puzzle_board(rows: &[PuzzleRow], selected: Option<&SelectedGameData>) -> Option<Board> {
    read_puzzle_board_by(rows.iter().copied(), |id| slot_of_piece(selected, id))
}

/// [`read_puzzle_board`] over a caller-owned piece map. Another 5×5 board
/// with the same mechanics (the Monkey Madness reinitialisation panel) names
/// its own pieces: `target_of` returns the target slot of one piece id, or
/// `None` for an id the board does not hold. The fail-closed reads are the
/// same: a piece the map cannot place, a row off the board, a second row for
/// one slot, and a page that is not 24 pieces around one gap all read `None`.
/// The rows are consumed as they come, so a caller reading borrowed widget
/// items needs no row buffer.
pub fn read_puzzle_board_by(
    rows: impl IntoIterator<Item = PuzzleRow>,
    target_of: impl Fn(i32) -> Option<u8>,
) -> Option<Board> {
    let mut board: Board = [None; PUZZLE_SIZE];
    let mut filled = 0usize;
    for row in rows {
        let target = target_of(row.id)?;
        let slot = usize::try_from(row.slot).ok()?;
        if slot >= PUZZLE_SIZE || board[slot].is_some() {
            return None;
        }
        board[slot] = Some(target);
        filled += 1;
    }
    (filled == PUZZLE_BLANK_SLOT).then_some(board)
}

/// The frozen `readPuzzleBoard` over a posted `PuzzleBoardView`: the observed
/// rows are read straight from the view's borrowed items, so a caller needs no
/// row buffer. The board is unreadable unless the view reports the frozen
/// `PUZZLE_SIZE` slot count and every posted row is a piece the map can place.
pub fn read_puzzle_board_view(
    view: &api::snapshot::PuzzleBoardView<'_>,
    target_of: impl Fn(i32) -> Option<u8>,
) -> Option<Board> {
    if view.size != PUZZLE_SIZE as i32 {
        return None;
    }
    let mut board: Board = [None; PUZZLE_SIZE];
    let mut filled = 0usize;
    for item in view.items {
        let target = target_of(item.def.id)?;
        let slot = usize::try_from(item.slot).ok()?;
        if slot >= PUZZLE_SIZE || board[slot].is_some() {
            return None;
        }
        board[slot] = Some(target);
        filled += 1;
    }
    (filled == PUZZLE_BLANK_SLOT).then_some(board)
}

/// The frozen `isPuzzleSolved`: every slot holds the piece that belongs in it
/// and the gap sits on `PUZZLE_BLANK_SLOT`.
///
/// This is the reconstructed board's own predicate — never the observed slot
/// count, never the posted row count and never the board session generation,
/// which says only whether the page is the session the caller is reading.
pub fn is_puzzle_solved(board: &Board) -> bool {
    board
        .iter()
        .enumerate()
        .all(|(slot, cell)| *cell == (slot != PUZZLE_BLANK_SLOT).then_some(slot as u8))
}

/// The frozen `isValidBoard`: 24 distinct targets and exactly one gap. A mixed
/// picture set has two pieces for one target and none for another, so it is
/// not a valid board and no plan is invented for it.
fn valid_board(board: &Board) -> bool {
    let mut seen = [false; PUZZLE_BLANK_SLOT];
    let mut gaps = 0usize;
    for cell in board {
        let Some(target) = *cell else {
            gaps += 1;
            continue;
        };
        let target = usize::from(target);
        if target >= PUZZLE_BLANK_SLOT || seen[target] {
            return false;
        }
        seen[target] = true;
    }
    gaps == 1 && seen.iter().all(|seen| *seen)
}

/// The frozen `applyPuzzleMove`: slide the piece standing on `slot` into the
/// gap beside it, and report whether that was a legal move. Only a 4-adjacent
/// non-wrapping neighbour that is the gap takes the piece, so a click is never
/// a move across the board's edge.
pub fn apply_puzzle_move(board: &mut Board, slot: usize) -> bool {
    if board.get(slot).copied().flatten().is_none() {
        return false;
    }
    let Some(gap) = neighbours(slot).find(|neighbour| board[*neighbour].is_none()) else {
        return false;
    };
    board[gap] = board[slot];
    board[slot] = None;
    true
}

/// The frozen `solvePuzzle`: the slots to click, in order, or `None` when the
/// board is not a valid one or a group of it cannot be placed at all. A solved
/// board is `Some(vec![])`.
///
/// Each frozen group is searched on its own — its pieces' slots and the gap,
/// with every already-placed cell skipped — and frozen once its leg lands, so
/// a later leg can never disturb a solved batch. The plan is the legs
/// concatenated; the caller clicks its first slot and replans from the live
/// board rather than walking the rest out.
pub fn solve_puzzle(board: &Board) -> Option<Vec<usize>> {
    if !valid_board(board) {
        return None;
    }
    let mut work = *board;
    let mut frozen = [false; PUZZLE_SIZE];
    let mut moves = Vec::new();
    for group in GROUPS {
        let mut pieces = [0u8; MAX_GROUP];
        for (index, target) in group.iter().enumerate() {
            pieces[index] = work.iter().position(|cell| *cell == Some(*target))? as u8;
        }
        let gap = work.iter().position(Option::is_none)? as u8;
        let leg = search(&pieces[..group.len()], gap, group, &frozen)?;
        for slot in &leg {
            apply_puzzle_move(&mut work, *slot);
        }
        for target in group {
            frozen[usize::from(*target)] = true;
        }
        moves.extend(leg);
    }
    is_puzzle_solved(&work).then_some(moves)
}

/// The frozen per-group BFS over `gap` followed by each of the group's piece
/// slots, base 25, so one number names one state.
///
/// A step slides the piece beside the gap into it, which is the click the
/// caller dispatches; a goal state has every group piece on its own target and
/// the gap outside the group. Frozen cells are skipped, so a batch the board
/// already placed is never disturbed. The breadth-first order is what keeps
/// the leg short — the first goal reached is a shortest one — and the caller
/// only ever clicks `leg[0]`.
fn search(
    start: &[u8],
    start_gap: u8,
    group: &[u8],
    frozen: &[bool; PUZZLE_SIZE],
) -> Option<Vec<usize>> {
    if group_solved(start, start_gap, group) {
        return Some(Vec::new());
    }
    let start_key = encode_state(start, start_gap);
    let mut from: std::collections::HashMap<u64, (u64, u8)> =
        std::collections::HashMap::with_capacity(64);
    from.insert(start_key, (start_key, NONE));
    let mut frontier = vec![start_key];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for key in frontier {
            let (pieces, gap) = decode_state(key, start.len());
            for step in neighbours(usize::from(gap)) {
                if frozen[step] {
                    continue;
                }
                let mut pieces = pieces;
                if let Some(index) = pieces.iter().position(|piece| usize::from(*piece) == step) {
                    pieces[index] = gap;
                }
                let reached = encode_state(&pieces[..start.len()], step as u8);
                if from.contains_key(&reached) {
                    continue;
                }
                if from.len() >= GROUP_VISIT_CAP {
                    return None;
                }
                from.insert(reached, (key, step as u8));
                if group_solved(&pieces[..start.len()], step as u8, group) {
                    return Some(trace_leg(&from, reached, start_key));
                }
                next.push(reached);
            }
        }
        frontier = next;
    }
    None
}

/// One group state as a single base-25 number: the gap, then every piece
/// slot, most significant first.
fn encode_state(pieces: &[u8], gap: u8) -> u64 {
    let mut key = u64::from(gap);
    for piece in pieces {
        key = key * PUZZLE_SIZE as u64 + u64::from(*piece);
    }
    key
}

/// The piece slots and gap one `key` names, reading `count` piece slots.
fn decode_state(mut key: u64, count: usize) -> ([u8; MAX_GROUP], u8) {
    let mut pieces = [0u8; MAX_GROUP];
    for index in (0..count).rev() {
        pieces[index] = (key % PUZZLE_SIZE as u64) as u8;
        key /= PUZZLE_SIZE as u64;
    }
    (pieces, key as u8)
}

/// Whether every group piece stands on its own target and the gap sits
/// outside the group.
fn group_solved(pieces: &[u8], gap: u8, group: &[u8]) -> bool {
    !group.contains(&gap)
        && pieces
            .iter()
            .zip(group)
            .all(|(piece, target)| piece == target)
}

/// The clicks from the start to `reached`, walking the recorded parents
/// back and reversing them.
fn trace_leg(
    from: &std::collections::HashMap<u64, (u64, u8)>,
    reached: u64,
    start_key: u64,
) -> Vec<usize> {
    let mut leg = Vec::new();
    let mut cursor = reached;
    while cursor != start_key {
        let (previous, click) = from[&cursor];
        leg.push(usize::from(click));
        cursor = previous;
    }
    leg.reverse();
    leg
}
