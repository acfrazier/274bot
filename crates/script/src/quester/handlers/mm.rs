//! Monkey Madness hangar reinitialisation board (`x:mm:solve_reinitialisation`).
//!
//! The panel loc `bunker_controlpanal` opens interface `reinitialisation_puzzle`
//! (`quest_mm.rs2:638-641` -> `mm_puzzle.rs2:32-41`). Its `com_3` is a 5x5
//! inventory of 24 pieces and one gap, shuffled by 255 random gap moves
//! (`mm_puzzle.rs2:71-85`). The step starts with that board already open: the
//! guide opens it with an `interact` step on the panel, then this step reads
//! the board the client holds, plans the slides with the shared sliding-puzzle
//! solver (`api::clue_puzzle`) and clicks one piece per observed move. The
//! shuffle is never assumed: Glough's fee leaves it one move from solved
//! (`mm_puzzle.rs2:72-75`), and every plan starts from the board as read. The
//! step ends when the cutscene the last click starts has put the player on the
//! authored `arrival` tile (`mm_puzzle.rs2:190`, just before `mm_daero` is set).
use crate::interact::InteractReq;
use crate::native::{
    ActionContext, ActionError, ActionHandle, InteractionDispatch, NativeActions, NativeMachine,
};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::families::reach;
use api::clue_puzzle::{
    apply_puzzle_move, is_puzzle_solved, read_puzzle_board_by, solve_puzzle, Board, PuzzleRow,
    PUZZLE_BLANK_SLOT, PUZZLE_SIZE,
};
use api::snapshot::PuzzleBoardView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

/// `mm_puzzle.rs2:144`: the line sent when the last piece lands, after
/// `if_close` (`:142`).
const SOLVED_MESSAGE: &str = "As you slide the final piece into place";
/// Ticks the board may take to show after the step starts. `mm_open_puzzle`
/// opens it in the same server tick as the panel's `Operate`
/// (`mm_puzzle.rs2:32-41`); the guide's `interact` step settles on that open.
const OPEN_TICKS: u64 = 5;
/// Ticks one click may take to show as a moved piece. `opheld5` runs in the
/// server tick after the packet and `inv_movetoslot` transmits in that tick
/// (`mm_puzzle.rs2:116-139`), so the move is seen one or two observed ticks
/// after the click; two more absorb a late frame.
const SETTLE_TICKS: u64 = 4;
/// Consecutive clicks that moved nothing (refused, dropped or never shown)
/// before the step fails and the runner retries it from a fresh read.
const STALL_LIMIT: u8 = 3;
/// Ticks a solved board may stay open. The completing click runs `if_close`
/// and sends the line in the same tick (`mm_puzzle.rs2:141-149`).
const SOLVED_TICKS: u64 = 3;
/// Moves one attempt may spend. The shuffle is 255 moves (`mm_puzzle.rs2:72`).
/// The planner's longest plan over 2000 such shuffles was 217 moves
/// (`plan_length_is_bounded_for_255_move_shuffles` re-checks 500 of them), so
/// this is more than twice the measured worst case.
const MAX_MOVES: u32 = 480;
/// Ticks from the timer's first run to the first cutscene teleport. The timer
/// is set 3 ticks after the line (`settimer(hangar_cutscene, 3)`,
/// `mm_puzzle.rs2:149`) and a timer runs when `currentTick >= clock +
/// interval` (`engine/src/engine/entity/Player.ts`, `processTimers`). Its
/// first run sets the flag (`:173`), fades out and sleeps `p_delay(4)`
/// (`:175`), which resumes 5 ticks later (`p_delay(n)` sets `delayedUntil =
/// currentTick + 1 + n`, `engine/src/engine/script/handlers/PlayerOps.ts`,
/// `P_DELAY`) at the first teleport (`:176`).
const TIMER_TICKS: u64 = 3;
const FADE_TICKS: u64 = 5;
/// Ticks from that first teleport to the arrival teleport: `p_delay(3)`
/// (`:181`) is 4 ticks and `p_delay(7)` (`:187`) is 8; the arrival
/// `p_teleport` (`:190`) clears the flag (`:191`) in the same tick.
const STAGE_TICKS: u64 = 12;
/// How long one cutscene holds the flag, first run to arrival: other players
/// in the area wait that long (`:158-171`).
const HOLD_TICKS: u64 = FADE_TICKS + STAGE_TICKS;
/// What each player ahead in the queue costs. The timer returns while another
/// player holds the flag, without clearing itself (`:159-171`), and runs again
/// one interval later (`processTimers` sets `clock = currentTick` before it
/// runs the script). So a waiter starts at most `TIMER_TICKS` after the hold
/// ends, when no other waiter took the flag first.
const QUEUE_STEP_TICKS: u64 = HOLD_TICKS + TIMER_TICKS;
/// Other players this step waits behind. The content has no limit and no
/// order (whichever timer runs first after a release takes the flag), and
/// nothing the client holds shows who owns it: `mm_flags` has no `transmit`
/// (`quest_mm.varp:16-17`; `VarPlayerType.transmit` defaults to false). So the
/// content gives no bound, and this is a chosen retry budget, not a derived
/// one: eight cutscenes ahead cost 160 ticks. When it is spent the step fails
/// with its detail, and the runner's bounded step retry decides what follows.
/// It never waits without bound.
const QUEUE_PLACES: u64 = 8;
/// Observed ticks a late frame may add at each of the two edges below.
const LATE_FRAME_TICKS: u64 = 2;
/// Ticks from the line until the player leaves the hangar for the first
/// teleport: the solo path plus the whole queue.
const START_TICKS: u64 =
    TIMER_TICKS + FADE_TICKS + QUEUE_PLACES * QUEUE_STEP_TICKS + LATE_FRAME_TICKS;
/// Ticks from the first teleport out of the hangar to the arrival tile.
const RUN_TICKS: u64 = STAGE_TICKS + LATE_FRAME_TICKS;

/// The map square the cutscene timer needs the player to stand in
/// (`inzone(0_37_154_0_0, 0_37_154_63_63, coord)`, `mm_puzzle.rs2:153`):
/// level 0, x 2368..=2431, z 9856..=9919. The first teleport out of it
/// (`mm_puzzle.rs2:176`) is the first observed step of the cutscene, but the
/// flag is set and the fade runs before it (`mm_puzzle.rs2:172-176`), so a
/// player still inside may already have the cutscene running: staying inside
/// proves only that no teleport-out has been observed.
fn in_hangar(tile: WorldTile) -> bool {
    tile.level == 0 && (2368..=2431).contains(&tile.x) && (9856..=9919).contains(&tile.z)
}

/// Pieces are `<prefix>_01` .. `<prefix>_24`, piece `NN` belonging in slot
/// `NN - 1` (`mm_puzzle.rs2:87-114`, `reinit_puzzle_complete`).
const PIECES: usize = PUZZLE_BLANK_SLOT;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// Object alias prefix of the 24 board pieces: `reinitialisation` names
    /// `reinitialisation_01` to `reinitialisation_24`.
    pieces: String,
    /// Where the cutscene leaves the player when it ends
    /// (`p_teleport(0_41_70_25_27)`, `mm_puzzle.rs2:190`); the step is done
    /// there, with the progress already set.
    arrival: ArrivalArg,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ArrivalArg {
    tile: [i32; 3],
    /// Source citation for this authored tile.
    source: String,
}

pub(super) const STEPS: &[crate::quester::compile::StepHandler] =
    &[crate::quester::compile::step!(
        "x:mm:solve_reinitialisation",
        1,
        Explicit,
        Args,
        compile
    )];

pub(super) const FACTS: &[crate::quester::compile::PredicateHandler] = &[];

fn compile(args: Args, cx: &CompileContext<'_>) -> Result<Arc<dyn StepPlan>, CompileError> {
    let prefix = args.pieces.trim();
    if prefix.is_empty() {
        return Err(CompileError::code("invalid-args"));
    }
    if args.arrival.source.trim().is_empty() {
        return Err(CompileError::code("tile-source-required"));
    }
    let [x, z, level] = args.arrival.tile;
    if !(0..=16383).contains(&x) || !(0..=16383).contains(&z) || !(0..=3).contains(&level) {
        return Err(CompileError::code("invalid-tile"));
    }
    let mut pieces = Vec::with_capacity(PIECES);
    for number in 1..=PIECES {
        let item = cx
            .selected
            .item_by_alias(&format!("{prefix}_{number:02}"))
            .ok_or_else(|| CompileError::code("unresolved-item"))?;
        pieces.push((item.id, (number - 1) as u8));
    }
    Ok(Arc::new(Plan {
        pieces: pieces.into(),
        arrival: WorldTile { x, z, level },
    }))
}

struct Plan {
    pieces: Arc<[(i32, u8)]>,
    arrival: WorldTile,
}

impl StepPlan for Plan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(Run {
            action: Some(cx.tick.actions.begin::<Slide>(
                SlideArgs {
                    pieces: Arc::clone(&self.pieces),
                    arrival: self.arrival,
                },
                &mut cx.tick.cx,
            )?),
        }))
    }
}

struct Run {
    action: Option<ActionHandle<Slide>>,
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = &self.action else {
            return Poll::Ready(Err(ActionError::Cancelled));
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Ready(Ok(())) => Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            })),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => Poll::Pending,
        }
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(handle) = self.action.take() {
            actions.cancel(handle);
        }
    }
}

/// One click in flight: the board it should produce and the tick it left.
struct Pending {
    request: u64,
    want: Board,
    sent: u64,
}

struct SlideArgs {
    pieces: Arc<[(i32, u8)]>,
    arrival: WorldTile,
}

struct Slide {
    pieces: Arc<[(i32, u8)]>,
    arrival: WorldTile,
    /// The tick the last piece's line was seen: the cutscene runs from it.
    solved_at: Option<u64>,
    /// The tick the player was first seen outside the hangar after the line:
    /// the first cutscene teleport has run (`mm_puzzle.rs2:176`).
    left_hangar_at: Option<u64>,
    chat_since: i32,
    started: u64,
    seen_open: bool,
    /// The tick the board was first unreadable or solved-but-open, for its bound.
    stuck_since: Option<u64>,
    pending: Option<Pending>,
    moved: u32,
    stalls: u8,
}

impl NativeMachine for Slide {
    type Args = SlideArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            pieces: args.pieces,
            arrival: args.arrival,
            solved_at: None,
            left_hangar_at: None,
            chat_since: reach::last_chat_seq(cx),
            started: cx.evidence().tick,
            seen_open: false,
            stuck_since: None,
            pending: None,
            moved: 0,
            stalls: 0,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        let tick = cx.evidence().tick;
        if self.solved_at.is_none() && reach::saw_game_message(cx, self.chat_since, SOLVED_MESSAGE)
        {
            self.solved_at = Some(tick);
        }
        if let Some(at) = self.solved_at {
            return self.cutscene(cx, tick, at);
        }
        let Some(observed) = cx.snapshot().puzzle_board() else {
            return Poll::Pending;
        };
        let view = observed.value;
        if view.component_id < 0 || view.size != PUZZLE_SIZE as i32 {
            return self.closed(cx, tick);
        }
        self.seen_open = true;
        // The rows are read straight from the borrowed widget items: no
        // per-poll buffer.
        self.board_turn(cx, tick, &view)
    }

    fn cancel(&mut self) {}
}

impl Slide {
    /// One read of the open board: settle the click in flight, bound the
    /// attempt, then plan the next click.
    fn board_turn(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        view: &PuzzleBoardView<'_>,
    ) -> Poll<Result<(), ActionError>> {
        let Some(live) = read_puzzle_board_by(
            view.items.iter().map(|item| PuzzleRow {
                slot: item.slot,
                id: item.def.id,
            }),
            |id| piece_target(&self.pieces, id),
        ) else {
            return self.stuck(tick, OPEN_TICKS, "reinitialisation board is not readable");
        };
        if let Some(outcome) = self.settle_click(cx, tick, &live) {
            return outcome;
        }
        if let Some(outcome) = self.spent() {
            return outcome;
        }
        if is_puzzle_solved(&live) {
            return self.stuck(
                tick,
                SOLVED_TICKS,
                "reinitialisation board stayed open once solved",
            );
        }
        self.stuck_since = None;
        self.plan_click(cx, tick, view, live)
    }

    /// Settles the click in flight. `Some` ends this tick's poll with that
    /// result; `None` plans again from this read.
    fn settle_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        live: &Board,
    ) -> Option<Poll<Result<(), ActionError>>> {
        let pending = self.pending.as_ref()?;
        let sent = pending.sent;
        match cx.interaction_dispatch(pending.request) {
            InteractionDispatch::Queued => Some(Poll::Pending),
            InteractionDispatch::Unsent => {
                self.lost_click();
                None
            }
            InteractionDispatch::Settled(receipt) if !receipt.accepted => {
                self.lost_click();
                None
            }
            InteractionDispatch::Settled(_) if pending.want == *live => {
                self.pending = None;
                self.moved += 1;
                self.stalls = 0;
                None
            }
            InteractionDispatch::Settled(_) if tick < sent + SETTLE_TICKS => Some(Poll::Pending),
            InteractionDispatch::Settled(_) => {
                self.lost_click();
                None
            }
        }
    }

    /// The attempt's bounds: too many clicks that moved no piece, or too many moves.
    fn spent(&self) -> Option<Poll<Result<(), ActionError>>> {
        if self.stalls >= STALL_LIMIT {
            return Some(fail("reinitialisation clicks did not move a piece"));
        }
        if self.moved >= MAX_MOVES {
            return Some(fail(
                "reinitialisation board was not solved within the move bound",
            ));
        }
        None
    }

    /// Emits the next slide of the solver's plan on the open board.
    fn plan_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        view: &PuzzleBoardView<'_>,
        live: Board,
    ) -> Poll<Result<(), ActionError>> {
        let Some(&slot) = solve_puzzle(&live).as_deref().and_then(<[usize]>::first) else {
            return fail("reinitialisation board has no plan");
        };
        let Some(row) = view.items.iter().find(|item| item.slot == slot as i32) else {
            return fail("reinitialisation plan names a slot without a piece");
        };
        let mut want = live;
        if !apply_puzzle_move(&mut want, slot) {
            return fail("reinitialisation plan made an illegal slide");
        }
        match cx.emit(InteractReq::PuzzleMove {
            id: row.def.id,
            slot: row.slot,
            component: view.component_id,
            generation: view.generation,
        }) {
            Ok(request) => {
                self.pending = Some(Pending {
                    request,
                    want,
                    sent: tick,
                });
                Poll::Pending
            }
            Err(ActionError::BudgetExhausted) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// The click was refused, dropped or never produced its board: count it
    /// and plan again from the next read.
    fn lost_click(&mut self) {
        self.pending = None;
        self.stalls += 1;
    }

    /// No open 25-slot board. Before the first sight of it, wait for the
    /// open. After it, the board closing on a click whose result was the solved
    /// board is the completion (`if_close` in `mm_puzzle.rs2:141-142`); any
    /// other close ends the attempt.
    fn closed(&mut self, cx: &ActionContext<'_>, tick: u64) -> Poll<Result<(), ActionError>> {
        if !self.seen_open {
            if tick >= self.started + OPEN_TICKS {
                return fail("reinitialisation board never opened");
            }
            return Poll::Pending;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| is_puzzle_solved(&pending.want))
        {
            self.solved_at = Some(tick);
            return self.cutscene(cx, tick, tick);
        }
        fail("reinitialisation board closed before it was solved")
    }

    /// The last piece is in: the step is done when the cutscene has teleported
    /// the player to the authored arrival tile, in the tick `mm_puzzle.rs2:190`
    /// runs (`mm_daero` follows at `:192`).
    ///
    /// The wait has two parts, split on the first teleport out of the hangar.
    /// Until it, the timer may be returning while another player holds either
    /// cutscene area (`:158-171`), which the client cannot see: the wait keeps
    /// going for `START_TICKS`, which includes `QUEUE_PLACES` cutscenes ahead.
    /// After it, the cutscene is ours and takes `STAGE_TICKS` more.
    fn cutscene(
        &mut self,
        cx: &ActionContext<'_>,
        tick: u64,
        at: u64,
    ) -> Poll<Result<(), ActionError>> {
        let here = cx.snapshot().here().map(|here| here.value);
        if here == Some(self.arrival) {
            return Poll::Ready(Ok(()));
        }
        if self.left_hangar_at.is_none() && here.is_some_and(|tile| !in_hangar(tile)) {
            self.left_hangar_at = Some(tick);
        }
        match self.left_hangar_at {
            Some(left) if tick >= left + RUN_TICKS => {
                fail("reinitialisation cutscene did not reach its arrival tile")
            }
            None if tick >= at + START_TICKS => fail(
                "reinitialisation: the player did not leave the hangar within the wait \
                 allowance while waiting for the cutscene (the content may queue the \
                 cutscene while another player's cutscene holds the hangar area, \
                 mm_puzzle.rs2:158-171, though the flag is set and the fade runs \
                 before the player teleports out, mm_puzzle.rs2:172-176; the client \
                 cannot see who holds it)",
            ),
            _ => Poll::Pending,
        }
    }

    /// A board that cannot be acted on yet: unreadable, or solved and still
    /// open. It is waited out for `bound` ticks, then fails.
    fn stuck(
        &mut self,
        tick: u64,
        bound: u64,
        what: &'static str,
    ) -> Poll<Result<(), ActionError>> {
        let since = *self.stuck_since.get_or_insert(tick);
        if tick >= since + bound {
            return fail(what);
        }
        Poll::Pending
    }
}

/// The slot a piece belongs in, when the piece is one of the board's pieces.
fn piece_target(pieces: &[(i32, u8)], id: i32) -> Option<u8> {
    pieces
        .iter()
        .find(|(piece, _)| *piece == id)
        .map(|(_, target)| *target)
}

fn fail(reason: &'static str) -> Poll<Result<(), ActionError>> {
    Poll::Ready(Err(ActionError::Failed(Arc::from(reason))))
}

