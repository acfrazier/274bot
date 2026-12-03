//! Four-dial combination locks (`x:lock:combination`): the Tribal Totem
//! security door (`tribal_door2`) and the Fremennik Seer's door
//! (`combolockdoor`).
//!
//! One capability serves both. Everything about a lock is read from the
//! generated `combination_locks` facts (`api::combination_lock`, extracted
//! from the content scripts by `tools/game-data/extractors/combination-locks.ts`):
//! the interface and its dial, arrow and confirm components, the letter wheel,
//! the accepted combinations, the riddle text each riddle door shows, the menu
//! answer that shows it, and the messages the confirm script sends. The Path
//! names only the lock interface, the door loc and the anchor.
//!
//! A lock with one fixed combination (the totem door) opens its interface on
//! the door's Open op (`quest_totem.rs2` `[oploc1,combodoor]`). A riddle lock
//! (the Seer's door) first shows a mesbox and a menu; the answer that reads the
//! riddle shows its two mesbox pages and then opens the lock
//! (`viking_peer.rs2` `[oploc1,viking_seers_door1]`, `viking_seer_read_riddle`).
//! The machine drives those pages with the shared dialogue driver, takes the
//! riddle from the pages the client shows, and sets the dials to that riddle's
//! combination.
use crate::dialogue_outcome::DialogueOutcome;
use crate::interact::InteractReq;
use crate::native::{
    ActionContext, ActionError, ActionHandle, HoldResume, InteractionDispatch, NativeActions,
    NativeMachine,
};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::families::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use crate::quester::families::dialogue::{
    self, Dialogue, DialogueArgs, DialogueOptions, DialogueTarget, DIALOGUE_APPROACH_SLACK_TICKS,
};
use crate::quester::prereq::{reach::PrereqReach, walk::PrereqWalk};
use api::combination_lock::{CombinationLock, RiddleReading, DIALS};
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// The lock script reads an `if_button` once per cycle and echoes the new dial
/// letter with `if_settext` in that cycle (`quest_totem.rs2`,
/// `tribal_door_combo`). Allow one dispatch, one engine read, and the shared
/// dialogue observation tick.
const BUTTON_ECHO_TICKS: u64 = 2 + dialogue::DIALOGUE_OBSERVE_TICKS;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct AnchorArg {
    tile: [i32; 3],
    #[serde(default)]
    source: String,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// Lock interface alias in the generated combination-lock facts:
    /// `tribal_door2` (the Tribal Totem security door) or `combolockdoor`
    /// (the Fremennik Seer's door). The answer comes from content.
    lock: String,
    /// Door loc config name whose Open op presents the lock (`combodoor`,
    /// `viking_seers_door1`).
    door: String,
    anchor: AnchorArg,
    #[serde(default)]
    radius: i32,
}

pub(super) const STEPS: &[crate::quester::compile::StepHandler] =
    &[crate::quester::compile::step!(
        "x:lock:combination",
        1,
        Explicit,
        Args,
        compile
    )];

pub(super) const FACTS: &[crate::quester::compile::PredicateHandler] = &[];

fn compile(args: Args, cx: &CompileContext<'_>) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.anchor.source.trim().is_empty() {
        return Err(CompileError::code("tile-source-required"));
    }
    let tile = args.anchor.tile;
    if !(0..=16383).contains(&tile[0])
        || !(0..=16383).contains(&tile[1])
        || !(0..=3).contains(&tile[2])
    {
        return Err(CompileError::code("invalid-tile"));
    }
    let lock = cx
        .selected
        .combination_locks()
        .and_then(|facts| facts.lock(args.lock.trim()))
        .ok_or_else(|| CompileError::code("unresolved-lock"))?;
    let loc = cx
        .selected
        .loc_by_config(&args.door)
        .ok_or_else(|| CompileError::code("unresolved-loc"))?;
    if !loc.ops.iter().any(|op| op.eq_ignore_ascii_case("Open")) {
        return Err(CompileError::code("unavailable-op"));
    }
    let approach = loc.approach_op("Open");
    Ok(Arc::new(Plan {
        lock: Arc::new(lock.clone()),
        door_id: loc.id,
        door_name: Arc::from(args.door),
        tile: WorldTile {
            x: tile[0],
            z: tile[1],
            level: tile[2],
        },
        radius: args.radius.max(1),
        approach,
    }))
}

struct Plan {
    lock: Arc<CombinationLock>,
    door_id: i32,
    door_name: Arc<str>,
    tile: WorldTile,
    radius: i32,
    approach: reach::ApproachMode,
}

impl StepPlan for Plan {
    fn begin(&self, _cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(Run {
            lock: Arc::clone(&self.lock),
            door_id: self.door_id,
            door_name: Arc::clone(&self.door_name),
            tile: self.tile,
            radius: self.radius,
            approach: self.approach,
            walk: None,
            recovery: ApproachRecovery::default(),
            reach: None,
            stage: Stage::Door,
            reading: RiddleReading::default(),
            dialogue: None,
            combo: None,
        }))
    }

    /// The lock interface can stay open when a run ends early; the runner may
    /// close it before a journal read.
    fn append_modal_roots(&self, roots: &mut Vec<i32>) {
        roots.push(self.lock.interface_id);
    }

    fn settle_timeout(&self) -> Duration {
        Duration::from_secs(12)
    }
}

/// Where the run is. The first two stages wait on the door's own reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Walk into the anchor area and click Open on the door.
    Door,
    /// The Open click was accepted; the server walks the player to the door
    /// and runs the op on arrival. Wait for its first reply, a chat page or
    /// the lock interface, until this observed tick.
    Awaiting { deadline: u64 },
    /// A riddle door's conversation: the dialogue driver clicks through the
    /// pages, and the riddle is read from them.
    Reading,
    /// The lock interface is open and the dials are being set.
    Dials,
}

struct Run {
    lock: Arc<CombinationLock>,
    door_id: i32,
    door_name: Arc<str>,
    tile: WorldTile,
    radius: i32,
    approach: reach::ApproachMode,
    walk: Option<PrereqWalk>,
    recovery: ApproachRecovery,
    reach: Option<PrereqReach>,
    stage: Stage,
    reading: RiddleReading,
    dialogue: Option<ActionHandle<Dialogue>>,
    combo: Option<ActionHandle<Combo>>,
}

impl Run {
    fn failed(why: &str) -> Poll<Result<StepOutcome, ActionError>> {
        Poll::Ready(Err(ActionError::Failed(Arc::from(why))))
    }

    /// Observed ticks the door gets to answer an accepted Open. The server
    /// walks the player to the door first: one tile per cycle (conservatively;
    /// running covers two), at most the anchor radius on each side of the
    /// anchor, then the op runs and writes its first page or interface in that
    /// cycle, plus the dialogue driver's input and observation slack
    /// (`dialogue.rs` `DIALOGUE_APPROACH_SLACK_TICKS`).
    fn open_ticks(&self) -> u64 {
        2 * self.radius.max(1) as u64 + u64::from(DIALOGUE_APPROACH_SLACK_TICKS)
    }

    /// Fold the chat page now shown into the riddle reading. Only a page with
    /// a Continue button and no menu can be a riddle page.
    fn read_riddle_page(&mut self, cx: &ActionContext<'_>) {
        if self.lock.read_option.is_none() {
            return;
        }
        let Some(chat) = cx.snapshot().chat_modal() else {
            return;
        };
        let chat = chat.value;
        if chat.root != -1 && chat.continue_component_id >= 0 && chat.options.is_empty() {
            self.reading.read(&self.lock, chat.texts);
        }
    }

    /// The lock is open: begin setting the dials for the riddle that was read
    /// (or the lock's fixed combination).
    fn open_dials(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let riddle = if self.lock.read_option.is_some() {
            if self.reading.contradicted() {
                return Self::failed("the riddle pages shown name two different riddles");
            }
            let Some(riddle) = self.reading.riddle() else {
                return Self::failed("the lock opened before its riddle was read");
            };
            Some(riddle)
        } else {
            None
        };
        let Some(answer) = self.lock.answer(riddle) else {
            return Self::failed("the lock has no combination for this riddle");
        };
        let dials = answer.dials;
        self.combo = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<Combo>(
                ComboArgs {
                    lock: Arc::clone(&self.lock),
                    dials,
                },
                &mut cx.tick.cx,
            )
        ))?);
        self.stage = Stage::Dials;
        Poll::Pending
    }

    /// Begin the shared dialogue driver on the page the door showed. The first
    /// page must be the one the door presents before its menu, or the menu
    /// itself: another page (for example the warning that leaving by this door
    /// fails the trial, `viking_peer.rs2:282-287`) is not clicked.
    fn begin_reading(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let option = self.lock.read_option.clone().unwrap_or_default();
        let at_door = cx.tick.cx.snapshot().chat_modal().is_some_and(|chat| {
            let chat = chat.value;
            self.lock.is_intro_page(chat.texts)
                || (!chat.options.is_empty()
                    && chat
                        .options
                        .iter()
                        .any(|choice| choice.text.trim().eq_ignore_ascii_case(option.trim())))
        });
        if !at_door {
            return Self::failed("the door showed a page other than its riddle lock");
        }
        let options = DialogueOptions {
            prefer: Arc::from([Arc::<str>::from(option)]),
            strict: true,
            chat_only: true,
            ..DialogueOptions::default()
        };
        self.dialogue = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<Dialogue>(
                DialogueArgs {
                    target: DialogueTarget::Continuation,
                    options,
                },
                &mut cx.tick.cx,
            )
        ))?);
        self.stage = Stage::Reading;
        Poll::Pending
    }
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(walk) = self.walk.as_mut() {
            match walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(receipt)) => {
                    self.walk = None;
                    std::task::ready!(settle_approach_walk(
                        &mut self.recovery,
                        receipt,
                        &cx.tick.cx,
                    ))?;
                }
            }
        }
        // The riddle pages are read wherever they pass, before the dialogue
        // driver clicks Continue on them.
        self.read_riddle_page(&cx.tick.cx);
        let ui_open = lock_ui_open(&cx.tick.cx, &self.lock);
        match self.stage {
            Stage::Door | Stage::Awaiting { .. } if ui_open => self.open_dials(cx),
            Stage::Door => self.poll_door(cx),
            Stage::Awaiting { deadline } => {
                if dialogue::page_open(&cx.tick.cx) {
                    if self.lock.read_option.is_none() {
                        return Self::failed("the door opened a dialogue, not its lock");
                    }
                    return self.begin_reading(cx);
                }
                if cx.tick.cx.evidence().tick > deadline {
                    return Self::failed("the door never presented its lock");
                }
                Poll::Pending
            }
            Stage::Reading => {
                let handle = self.dialogue.as_ref().expect("reading dialogue");
                match dialogue::poll_dialogue(cx.tick.actions, handle, &mut cx.tick.cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                    Poll::Ready(Ok(DialogueOutcome::Failed)) => {
                        Self::failed("the door's dialogue did not lead to its lock")
                    }
                    Poll::Ready(Ok(DialogueOutcome::Completed)) => {
                        self.dialogue = None;
                        if ui_open {
                            self.open_dials(cx)
                        } else {
                            Self::failed("the door's dialogue ended without opening its lock")
                        }
                    }
                }
            }
            Stage::Dials => match cx
                .tick
                .actions
                .poll(self.combo.as_ref().expect("combo"), &mut cx.tick.cx)
            {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(())) => Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                })),
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            },
        }
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        if let Some(reach) = self.reach.as_mut() {
            reach.cancel();
        }
        self.walk = None;
        self.reach = None;
        self.dialogue = None;
        self.combo = None;
    }
}

impl Run {
    /// Walk into the anchor area, then click Open on the door.
    fn poll_door(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let here = cx.tick.cx.snapshot().here();
        let approach_loc = if self.approach == reach::ApproachMode::Never {
            false
        } else {
            let none = reach::Avoid::default();
            reach::choose_loc(
                &cx.tick.cx,
                Some(self.door_id),
                Some(&self.door_name),
                Some("Open"),
                reach::loc_area(Some(self.tile), self.radius, None, self.approach),
                None,
                &none,
            )
            .any()
            .is_some()
        };
        if !here.is_some_and(|obs| reach::within(obs.value, self.tile, self.radius)) && !approach_loc
        {
            let mut request = reach::walk_request(
                self.tile,
                self.radius.max(1) as u16,
                None,
                cx.required_after,
            );
            // The gate above is the authored anchor radius; any
            // standable tile inside it is close enough to open the door.
            request.arrival = nav_planner::contract::ArrivalKind::Area;
            self.walk = Some(std::task::ready!(begin_approach_walk(
                &mut self.recovery,
                request,
                cx,
            ))?);
            return Poll::Pending;
        }
        self.recovery.reset();
        if self.reach.is_none() {
            self.reach = Some(PrereqReach::begin(
                reach::ReachArgs {
                    kind: reach::ReachKind::Loc {
                        id: Some(self.door_id),
                        name: Some(Arc::clone(&self.door_name)),
                    },
                    op: Arc::from("Open"),
                    anchor: Some(self.tile),
                    radius: self.radius,
                    wait_if_missing: true,
                    target_tile: None,
                    reachable_only: false,
                    approach: self.approach,
                },
                cx.tick.actions,
                &mut cx.tick.cx,
            )?);
            return Poll::Pending;
        }
        let handle = self.reach.as_mut().expect("reach");
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(false)) => Self::failed("the lock door was not reached"),
            Poll::Ready(Ok(true)) => {
                self.reach = None;
                let deadline = cx.tick.cx.evidence().tick + self.open_ticks();
                self.stage = Stage::Awaiting { deadline };
                Poll::Pending
            }
        }
    }
}

struct ComboArgs {
    lock: Arc<CombinationLock>,
    dials: [i32; DIALS],
}

enum ComboPhase {
    Dial {
        index: usize,
        last: Option<i32>,
        clicks: u8,
        deadline: u64,
        request_id: Option<u64>,
    },
    Confirm {
        chat_since: i32,
        request_id: Option<u64>,
        sent: bool,
        deadline: u64,
    },
}

/// Sets the four dials and presses confirm. Each press is a content-timed
/// step: the script echoes the new letter with `if_settext` in the cycle that
/// reads the press, so the next decision waits for the echo
/// ([`BUTTON_ECHO_TICKS`]) and repeats a press whose echo never came.
struct Combo {
    lock: Arc<CombinationLock>,
    dials: [i32; DIALS],
    phase: ComboPhase,
}

impl NativeMachine for Combo {
    type Args = ComboArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if !lock_ui_open(cx, &args.lock) {
            return Err(ActionError::Failed(Arc::from(
                "combination lock interface is not open",
            )));
        }
        Ok(Self {
            lock: args.lock,
            dials: args.dials,
            phase: ComboPhase::Dial {
                index: 0,
                last: None,
                clicks: 0,
                // The interface's text packets may still be arriving.
                deadline: cx.evidence().tick + BUTTON_ECHO_TICKS,
                request_id: None,
            },
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        match self.phase {
            ComboPhase::Dial {
                index,
                last,
                clicks,
                deadline,
                request_id,
            } => self.poll_dial(cx, index, last, clicks, deadline, request_id),
            ComboPhase::Confirm {
                chat_since,
                request_id,
                sent,
                deadline,
            } => self.poll_confirm(cx, chat_since, request_id, sent, deadline),
        }
    }

    fn cancel(&mut self) {}

    const RESUMES_AFTER_HOLD: bool = true;

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        let tick = cx.evidence().tick;
        match self.phase {
            ComboPhase::Dial {
                request_id: None, ..
            } => Ok(HoldResume::Kept("no dial click is pending")),
            ComboPhase::Dial {
                index,
                last,
                clicks,
                request_id: Some(request_id),
                ..
            } => {
                let current = dial_value(cx, &self.lock, index);
                let goal_met = current == Some(self.dials[index]);
                let changed = current.is_some_and(|value| Some(value) != last);
                let (queued, unsent) = match cx.interaction_dispatch(request_id) {
                    InteractionDispatch::Queued => (true, false),
                    InteractionDispatch::Unsent => (false, true),
                    InteractionDispatch::Settled(_) => (false, false),
                };
                if queued && !goal_met && !changed {
                    return Ok(HoldResume::Kept("the host still holds the dial click"));
                }
                if !queued && !unsent {
                    return Ok(HoldResume::Kept(
                        "the dial click was dispatched; waiting for its echo",
                    ));
                }
                cx.cancel_request(request_id);
                self.phase = ComboPhase::Dial {
                    index,
                    last: None,
                    clicks: clicks.saturating_sub(1),
                    deadline: tick + BUTTON_ECHO_TICKS,
                    request_id: None,
                };
                Ok(if goal_met {
                    HoldResume::Kept("the dial already shows its goal")
                } else {
                    HoldResume::Reissued("lock dial click")
                })
            }
            ComboPhase::Confirm {
                request_id: None, ..
            } => Ok(HoldResume::Kept("no confirm click is pending")),
            ComboPhase::Confirm {
                chat_since,
                request_id: Some(request_id),
                deadline,
                ..
            } => {
                let goal_met = reach::saw_game_message(cx, chat_since, &self.lock.solved_message)
                    || reach::saw_game_message(cx, chat_since, &self.lock.failed_message);
                let (queued, unsent) = match cx.interaction_dispatch(request_id) {
                    InteractionDispatch::Queued => (true, false),
                    InteractionDispatch::Unsent => (false, true),
                    InteractionDispatch::Settled(_) => (false, false),
                };
                if queued && !goal_met {
                    return Ok(HoldResume::Kept("the host still holds the confirm click"));
                }
                if !queued && !unsent {
                    return Ok(HoldResume::Kept(
                        "the confirm click was dispatched; waiting for the lock's response",
                    ));
                }
                cx.cancel_request(request_id);
                self.phase = ComboPhase::Confirm {
                    chat_since,
                    request_id: None,
                    sent: goal_met,
                    deadline: if goal_met {
                        deadline
                    } else {
                        tick + BUTTON_ECHO_TICKS
                    },
                };
                Ok(if goal_met {
                    HoldResume::Kept("the lock already answered")
                } else {
                    HoldResume::Reissued("lock confirm click")
                })
            }
        }
    }
}

impl Combo {
    fn poll_dial(
        &mut self,
        cx: &mut ActionContext<'_>,
        index: usize,
        last: Option<i32>,
        clicks: u8,
        deadline: u64,
        request_id: Option<u64>,
    ) -> Poll<Result<(), ActionError>> {
        if !lock_ui_open(cx, &self.lock) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock interface closed",
            ))));
        }
        let tick = cx.evidence().tick;
        let target = self.dials[index];
        let current = dial_value(cx, &self.lock, index);
        let had_request = request_id.is_some();
        let (last, clicks, deadline) = if let Some(request_id) = request_id {
            let (queued, unsent, receipt_tick) = match cx.interaction_dispatch(request_id) {
                InteractionDispatch::Queued => (true, false, None),
                InteractionDispatch::Unsent => (false, true, None),
                InteractionDispatch::Settled(receipt) => {
                    (false, false, Some(receipt.evidence.tick))
                }
            };
            if queued && (current.is_none() || current == last) {
                return Poll::Pending;
            }
            if queued || unsent {
                cx.cancel_request(request_id);
                (None, clicks.saturating_sub(1), tick + BUTTON_ECHO_TICKS)
            } else {
                (
                    last,
                    clicks,
                    receipt_tick.expect("settled interaction has a receipt") + BUTTON_ECHO_TICKS,
                )
            }
        } else {
            (last, clicks, deadline)
        };
        if had_request {
            self.phase = ComboPhase::Dial {
                index,
                last,
                clicks,
                deadline,
                request_id: None,
            };
        }
        let Some(current) = current else {
            // The dial text is written with the interface, so an unreadable
            // dial is one whose packets are still arriving.
            if tick <= deadline {
                return Poll::Pending;
            }
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock dial is not readable",
            ))));
        };
        if current == target {
            let next = index + 1;
            if next >= DIALS {
                let chat_since = reach::last_chat_seq(cx);
                self.phase = ComboPhase::Confirm {
                    chat_since,
                    request_id: None,
                    sent: false,
                    deadline: tick + BUTTON_ECHO_TICKS,
                };
                return self.poll_confirm(cx, chat_since, None, false, tick + BUTTON_ECHO_TICKS);
            }
            self.phase = ComboPhase::Dial {
                index: next,
                last: None,
                clicks: 0,
                deadline: tick + BUTTON_ECHO_TICKS,
                request_id: None,
            };
            return Poll::Pending;
        }
        // A press is repeated only after its echo is overdue.
        if last == Some(current) && tick <= deadline {
            return Poll::Pending;
        }
        if clicks > u8::try_from(self.lock.wheel()).unwrap_or(u8::MAX) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock dial did not reach its letter",
            ))));
        }
        let request_id = match cx.emit(InteractReq::IfButton {
            component_id: dial_button(&self.lock, index, current, target),
        }) {
            Ok(request_id) => request_id,
            Err(error) => return budget_retry(error),
        };
        self.phase = ComboPhase::Dial {
            index,
            last: Some(current),
            clicks: clicks.saturating_add(1),
            deadline: tick + BUTTON_ECHO_TICKS,
            request_id: Some(request_id),
        };
        Poll::Pending
    }

    fn poll_confirm(
        &mut self,
        cx: &mut ActionContext<'_>,
        chat_since: i32,
        request_id: Option<u64>,
        sent: bool,
        deadline: u64,
    ) -> Poll<Result<(), ActionError>> {
        if reach::saw_game_message(cx, chat_since, &self.lock.solved_message) {
            if let Some(request_id) = request_id {
                let settled = matches!(
                    cx.interaction_dispatch(request_id),
                    InteractionDispatch::Settled(_)
                );
                if !settled {
                    cx.cancel_request(request_id);
                }
            }
            return Poll::Ready(Ok(()));
        }
        if reach::saw_game_message(cx, chat_since, &self.lock.failed_message) {
            if let Some(request_id) = request_id {
                let settled = matches!(
                    cx.interaction_dispatch(request_id),
                    InteractionDispatch::Settled(_)
                );
                if !settled {
                    cx.cancel_request(request_id);
                }
            }
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock refused the combination",
            ))));
        }
        let tick = cx.evidence().tick;
        let (sent, deadline) = if let Some(request_id) = request_id {
            let (queued, unsent, receipt_tick) = match cx.interaction_dispatch(request_id) {
                InteractionDispatch::Queued => (true, false, None),
                InteractionDispatch::Unsent => (false, true, None),
                InteractionDispatch::Settled(receipt) => {
                    (false, false, Some(receipt.evidence.tick))
                }
            };
            if queued {
                return Poll::Pending;
            }
            if unsent {
                cx.cancel_request(request_id);
                self.phase = ComboPhase::Confirm {
                    chat_since,
                    request_id: None,
                    sent: false,
                    deadline: tick + BUTTON_ECHO_TICKS,
                };
                return Poll::Pending;
            }
            let deadline = receipt_tick.expect("settled interaction has a receipt")
                + BUTTON_ECHO_TICKS;
            self.phase = ComboPhase::Confirm {
                chat_since,
                request_id: None,
                sent: true,
                deadline,
            };
            (true, deadline)
        } else {
            (sent, deadline)
        };
        if !sent {
            let request_id = match cx.emit(InteractReq::IfButton {
                component_id: self.lock.confirm,
            }) {
                Ok(request_id) => request_id,
                Err(error) => return budget_retry(error),
            };
            self.phase = ComboPhase::Confirm {
                chat_since,
                request_id: Some(request_id),
                sent: false,
                deadline: tick + BUTTON_ECHO_TICKS,
            };
            return Poll::Pending;
        }
        if tick > deadline {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock did not answer the combination",
            ))));
        }
        Poll::Pending
    }
}

/// A dial or confirm click finds this observed tick's one event already spent
/// (`ledger.rs` `TickBudget::event`), for example when a fresh snapshot in the
/// same tick already shows the letter that the last click echoed
/// (`quest_totem.rs2` `tribal_door_combo` ends in `if_settext`). Phase state
/// is only committed after a successful emit, so waiting one tick repeats the
/// same decision; any other emit error still ends the step.
fn budget_retry(error: ActionError) -> Poll<Result<(), ActionError>> {
    crate::native::defer_budget(Err(error))
}

fn lock_ui_open(cx: &ActionContext<'_>, lock: &CombinationLock) -> bool {
    cx.snapshot()
        .main_modal()
        .is_some_and(|modal| modal.value.root == lock.interface_id)
}

fn dial_value(cx: &ActionContext<'_>, lock: &CombinationLock, index: usize) -> Option<i32> {
    let id = *lock.dial_text.get(index)?;
    let widgets = cx.snapshot().widgets()?;
    let text = widgets
        .value
        .iter()
        .find(|widget| widget.component_id == id)?
        .text
        .as_deref()?;
    lock.value_of(text)
}

/// Shortest rotation on the lock's wheel: the up arrow turns a dial forward
/// (`change +1`), the down arrow back, and the script wraps the last value to
/// 0 and 0 to the last (`calc_tribaldoor_value`). Forward when that is at
/// most half the wheel.
fn dial_button(lock: &CombinationLock, index: usize, current: i32, target: i32) -> i32 {
    let wheel = lock.wheel();
    let forward = (target - current).rem_euclid(wheel);
    if forward * 2 <= wheel {
        lock.dial_up[index]
    } else {
        lock.dial_down[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{HostEffect, WalkEnd};
    use crate::quester::families::tests::{
        local_player, local_player_with_network, post_walk_receipt, with_tick, with_tick_snapshots,
    };
    use api::combination_lock::CombinationAnswer;
    use api::snapshot::{ChatLineView, ChatOptionView, GameSnapshot, WidgetKind, WidgetRoot, WidgetView};

    const ROOT: i32 = 1000;

    /// A riddle lock shaped like the Seer's door; the words and the riddle
    /// text are the fixture's own, not any content's.
    fn riddle_lock() -> CombinationLock {
        CombinationLock {
            interface: "toy_riddle".to_string(),
            interface_id: ROOT,
            dial_text: [1010, 1011, 1012, 1013],
            dial_down: [1020, 1022, 1024, 1026],
            dial_up: [1021, 1023, 1025, 1027],
            confirm: 1030,
            alphabet: ('A'..='Z').map(|letter| letter.to_string()).collect(),
            solved_message: "You have solved it!".to_string(),
            failed_message: "You have failed.".to_string(),
            read_option: Some("Read the riddle".to_string()),
            intro_page: Some("There is a lock on this door. Read the plaque.".to_string()),
            continue_label: "Click here to continue".to_string(),
            answers: vec![
                CombinationAnswer {
                    riddle: Some(0),
                    pages: vec![
                        "My first is in sun,|my second is in sea.".to_string(),
                        "My whole is warm.||What am I?".to_string(),
                    ],
                    dials: [12, 8, 13, 3],
                },
                CombinationAnswer {
                    riddle: Some(1),
                    pages: vec![
                        "My first is in moon.|My second is in lake.".to_string(),
                        "My whole is cold.|What am I?".to_string(),
                    ],
                    dials: [19, 17, 4, 4],
                },
            ],
            source: Vec::new(),
        }
    }

    /// A lock with one fixed combination, shaped like the totem door.
    fn fixed_lock(dials: [i32; DIALS]) -> CombinationLock {
        CombinationLock {
            interface: "toy_fixed".to_string(),
            read_option: None,
            intro_page: None,
            solved_message: "The combination seems right!".to_string(),
            failed_message: "This combination is wrong.".to_string(),
            answers: vec![CombinationAnswer {
                riddle: None,
                pages: Vec::new(),
                dials,
            }],
            ..riddle_lock()
        }
    }

    fn arc(lock: CombinationLock) -> Arc<CombinationLock> {
        Arc::new(lock)
    }

    fn plan(lock: Arc<CombinationLock>, tile: WorldTile, radius: i32) -> Plan {
        Plan {
            lock,
            door_id: 716,
            door_name: Arc::from("combodoor"),
            tile,
            radius,
            approach: reach::ApproachMode::Never,
        }
    }

    fn with_step<R>(
        tick: &mut crate::native::NativeTick<'_>,
        f: impl FnOnce(&mut crate::quester::compile::StepContext<'_, '_>) -> R,
    ) -> R {
        let quests = api::quest_facts::QuestCatalog::empty();
        let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
        let choices = crate::quester::choices::QuestChoices::default();
        let required_after = tick.cx.evidence();
        f(&mut crate::quester::compile::StepContext {
            tick,
            quests: &quests,
            progress: &[],
            required_after,
            banks: &banks,
            choices: &choices,
        })
    }

    /// The harness accepts the newest interaction without draining its outbox,
    /// so later polls can observe the same request's dispatch receipt.
    fn accept_latest_interaction(
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        tick: u64,
    ) {
        let Some(action) = ledger.as_ref().and_then(|ledger| ledger.outbox.last()) else {
            return;
        };
        if !matches!(&action.effect, HostEffect::Interaction(_)) {
            return;
        }
        let authority = action.authority();
        let request_id = authority.request_id().get();
        if ledger.as_ref().is_some_and(|ledger| {
            ledger
                .interaction
                .is_some_and(|receipt| receipt.request_id == request_id)
        }) {
            return;
        }
        crate::quester::families::tests::host_accepts(ledger, &authority, tick);
    }

    /// The door approach is gated on `reach::within` against the authored
    /// anchor and radius, so it must accept any standable tile in that area
    /// rather than demand a path onto the door tile. The server tile controls
    /// approach even when the rendered player is already at the door.
    #[test]
    fn network_coords_door_approach_walks_the_anchor_area() {
        if !api::test_support::game_data_available() {
            return;
        }
        let door = WorldTile {
            x: 2658,
            z: 3322,
            level: 0,
        };
        let plan = plan(arc(fixed_lock([10, 20, 17, 19])), door, 2);
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player_with_network(
            door,
            WorldTile {
                x: 2640,
                z: 3322,
                level: 0,
            },
        ));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox.last().unwrap().effect
        else {
            panic!("the door approach must emit a native walk");
        };
        assert_eq!(request.target, door);
        assert_eq!(request.radius, 2);
        assert_eq!(request.loc_id, None);
        assert_eq!(
            request.arrival,
            nav_planner::contract::ArrivalKind::Area,
            "the authored door radius accepts any standable tile inside it"
        );
    }

    #[test]
    fn lock_door_retries_a_failed_walk_on_the_next_tick() {
        if !api::test_support::game_data_available() {
            return;
        }
        let tile = WorldTile {
            x: 12,
            z: 34,
            level: 0,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player(WorldTile {
            x: 30,
            z: 40,
            level: 0,
        }));
        let mut ledger = None;
        let plan = plan(arc(fixed_lock([10, 20, 17, 19])), tile, 1);
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        post_walk_receipt(
            &mut ledger,
            2,
            crate::native::WalkEnd::Failed,
            Some("lock approach failed"),
        );
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        let retry = ledger.as_ref().unwrap().outbox.last().unwrap();
        let HostEffect::Walk(request) = &retry.effect else {
            panic!("the next attempt should be a fresh lock approach walk");
        };
        assert_eq!(request.target, tile);
        assert_eq!(request.required_after.tick, 3);
    }

    const FAR_DOOR: WorldTile = WorldTile {
        x: 12,
        z: 34,
        level: 0,
    };

    /// A door run begun with the player far from its anchor, so its first poll sends the approach.
    fn far_door_run() -> (
        GameSnapshot,
        Option<Box<crate::native::ledger::Ledger>>,
        Box<dyn StepRun>,
    ) {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player(WorldTile {
            x: 30,
            z: 40,
            level: 0,
        }));
        let mut ledger = None;
        let plan = plan(arc(fixed_lock([10, 20, 17, 19])), FAR_DOOR, 1);
        let run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        (snapshot, ledger, run)
    }

    fn poll_at(
        run: &mut Box<dyn StepRun>,
        snapshot: &GameSnapshot,
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        tick: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        with_tick(snapshot, ledger, tick, |native| {
            with_step(native, |cx| run.poll(cx))
        })
    }

    /// Remember each walk request the run has put in the outbox, once.
    fn note_walks(ledger: &Option<Box<crate::native::ledger::Ledger>>, issued: &mut Vec<u64>) {
        for action in &ledger.as_ref().unwrap().outbox {
            let id = action.request_id.get();
            if matches!(&action.effect, HostEffect::Walk(_)) && !issued.contains(&id) {
                issued.push(id);
            }
        }
    }

    /// The door approach is one recovery episode: one fresh plan after the first failure, sent on
    /// a later observed tick, and the second failure ends the step with its own detail.
    #[test]
    fn lock_door_walk_ends_with_the_last_failure_after_one_fresh_plan() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, mut ledger, mut run) = far_door_run();
        let mut issued = Vec::new();
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 2).is_pending());
        note_walks(&ledger, &mut issued);
        post_walk_receipt(&mut ledger, 2, WalkEnd::Failed, Some("first failure"));
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 2).is_pending());
        note_walks(&ledger, &mut issued);
        assert_eq!(issued.len(), 1, "the retry waits for a later observed tick");
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 3).is_pending());
        note_walks(&ledger, &mut issued);
        assert_eq!(issued.len(), 2, "one fresh plan");
        post_walk_receipt(&mut ledger, 3, WalkEnd::Failed, Some("second failure"));
        match poll_at(&mut run, &snapshot, &mut ledger, 3) {
            Poll::Ready(Err(ActionError::Blocked(detail))) => {
                assert_eq!(detail.as_ref(), "second failure");
            }
            _ => panic!("the second failure ends the approach with its own detail"),
        }
        note_walks(&ledger, &mut issued);
        assert_eq!(issued.len(), 2, "the allowance is spent");
    }

    /// `NoPath` over the same tile has nowhere new to try: the fresh plan waits for the player to
    /// stand somewhere else, so the step ends with the host's detail.
    #[test]
    fn lock_door_no_path_from_the_same_tile_ends_the_approach() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, mut ledger, mut run) = far_door_run();
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 2).is_pending());
        post_walk_receipt(&mut ledger, 2, WalkEnd::NoPath, Some("lock approach failed"));
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 2).is_pending());
        match poll_at(&mut run, &snapshot, &mut ledger, 3) {
            Poll::Ready(Err(ActionError::Blocked(detail))) => {
                assert_eq!(detail.as_ref(), "lock approach failed");
            }
            _ => panic!("a walk that found no path from this tile ends the approach"),
        }
    }

    #[test]
    fn lock_door_manual_movement_ends_the_approach_at_once() {
        if !api::test_support::game_data_available() {
            return;
        }
        let (snapshot, mut ledger, mut run) = far_door_run();
        assert!(poll_at(&mut run, &snapshot, &mut ledger, 2).is_pending());
        post_walk_receipt(&mut ledger, 2, WalkEnd::UserInput, None);
        assert!(matches!(
            poll_at(&mut run, &snapshot, &mut ledger, 2),
            Poll::Ready(Err(ActionError::UserInput))
        ));
    }

    #[test]
    fn the_plan_lets_the_runner_close_the_lock_interface() {
        let plan = plan(
            arc(riddle_lock()),
            WorldTile {
                x: 1,
                z: 1,
                level: 0,
            },
            1,
        );
        let mut roots = Vec::new();
        plan.append_modal_roots(&mut roots);
        assert_eq!(roots, vec![ROOT]);
    }

    #[test]
    fn dial_picks_the_shorter_rotation() {
        let lock = riddle_lock();
        let (a, b, n, o, k, u, z) = (0, 1, 13, 14, 10, 20, 25);
        assert_eq!(dial_button(&lock, 0, a, b), lock.dial_up[0], "one step forward");
        assert_eq!(
            dial_button(&lock, 1, a, n),
            lock.dial_up[1],
            "13 forward ties to up"
        );
        assert_eq!(
            dial_button(&lock, 2, a, o),
            lock.dial_down[2],
            "14 forward is 12 back"
        );
        assert_eq!(
            dial_button(&lock, 3, a, z),
            lock.dial_down[3],
            "wrap-around down"
        );
        assert_eq!(dial_button(&lock, 0, k, u), lock.dial_up[0], "ten forward");
        assert_eq!(
            dial_button(&lock, 0, k, a),
            lock.dial_down[0],
            "ten steps back beats sixteen forward"
        );
        // A smaller wheel takes its own half: of four letters, 2 forward ties to up.
        let mut small = riddle_lock();
        small.alphabet.truncate(4);
        assert_eq!(dial_button(&small, 0, 0, 2), small.dial_up[0]);
        assert_eq!(dial_button(&small, 0, 0, 3), small.dial_down[0]);
    }

    fn dial_widget(component_id: i32, letter: &str) -> WidgetView {
        WidgetView {
            kind: WidgetKind::Widget,
            inventory_ready: false,
            component_id,
            layer_id: component_id,
            parent_id: ROOT,
            root_component_id: ROOT,
            root: WidgetRoot::Main,
            type_: 4,
            button_type: 0,
            client_code: 0,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            scroll_height: 0,
            scroll_position: 0,
            hidden: false,
            text: Some(letter.to_owned()),
            alternate_text: None,
            button_text: None,
            target_verb: None,
            target_base: None,
            target_mask: 0,
            model_type: 0,
            model_id: -1,
            alternate_model_type: 0,
            alternate_model_id: -1,
            scripts: None,
            script_comparators: None,
            script_operands: None,
            varp_bindings: Vec::new(),
            colour: 0,
            actions: Vec::new(),
            items: Vec::new(),
        }
    }

    /// The lock interface open with these dial values and chat lines.
    fn lock_snapshot(lock: &CombinationLock, values: [i32; DIALS], chat: &[&str]) -> GameSnapshot {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_main_modal(
            lock.interface_id,
            lock.dial_text
                .iter()
                .zip(values)
                .map(|(id, value)| dial_widget(*id, lock.letter(value).unwrap()))
                .collect(),
        );
        snapshot.seed_chat_lines(
            chat.iter()
                .enumerate()
                .map(|(index, text)| ChatLineView {
                    type_: 0,
                    username: None,
                    text: (*text).to_string(),
                    sequence: index as i32 + 1,
                })
                .collect(),
        );
        snapshot
    }

    /// The component ids of the interface buttons sent so far, in order.
    fn presses(ledger: &Option<Box<crate::native::ledger::Ledger>>) -> Vec<i32> {
        ledger
            .as_ref()
            .map(|ledger| {
                ledger
                    .outbox
                    .iter()
                    .filter_map(|action| match &action.effect {
                        HostEffect::Interaction(InteractReq::IfButton { component_id }) => {
                            Some(*component_id)
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Play the lock the way the server does: every observed tick applies the
    /// presses of the earlier tick to the dials, as the content echoes them
    /// (`if_settext` in the cycle that reads the press), then polls once.
    /// Returns the presses and the poll result of the last tick.
    fn play(lock: &Arc<CombinationLock>, start: [i32; DIALS], answer: [i32; DIALS]) -> Vec<i32> {
        let mut values = start;
        let mut ledger = None;
        let handle = with_tick(
            &lock_snapshot(lock, values, &[]),
            &mut ledger,
            1,
            |tick| {
                tick.actions
                    .begin::<Combo>(
                        ComboArgs {
                            lock: Arc::clone(lock),
                            dials: answer,
                        },
                        &mut tick.cx,
                    )
                    .unwrap()
            },
        );
        let mut applied = 0;
        for tick in 2..400 {
            let sent = presses(&ledger);
            for button in &sent[applied..] {
                for (dial, value) in values.iter_mut().enumerate() {
                    if *button == lock.dial_up[dial] {
                        *value = (*value + 1).rem_euclid(lock.wheel());
                    }
                    if *button == lock.dial_down[dial] {
                        *value = (*value - 1).rem_euclid(lock.wheel());
                    }
                }
            }
            applied = sent.len();
            if sent.last() == Some(&lock.confirm) {
                break;
            }
            let _ = with_tick(
                &lock_snapshot(lock, values, &[]),
                &mut ledger,
                tick,
                |tick| tick.actions.poll(&handle, &mut tick.cx),
            );
            accept_latest_interaction(&mut ledger, tick);
        }
        assert_eq!(values, answer, "every dial ends on its value");
        presses(&ledger)
    }

    /// Both locks reach their words by the shorter rotation of each dial, one
    /// press per tick, then press confirm last. The riddle lock's words differ
    /// from the fixed lock's, and both turn dials in both directions.
    #[test]
    fn both_locks_turn_each_dial_the_short_way_and_confirm_last() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (lock, answer) in [
            (arc(riddle_lock()), [12, 8, 13, 3]),
            (arc(fixed_lock([10, 20, 17, 19])), [10, 20, 17, 19]),
            (arc(riddle_lock()), [19, 17, 4, 4]),
        ] {
            let sent = play(&lock, [0; DIALS], answer);
            assert_eq!(sent.last(), Some(&lock.confirm), "confirm is the last press");
            let turns = &sent[..sent.len() - 1];
            let shortest: i32 = answer
                .iter()
                .map(|value| (*value).min(lock.wheel() - *value))
                .sum();
            assert_eq!(
                turns.len() as i32,
                shortest,
                "{answer:?}: no dial takes the long way round"
            );
            for (dial, value) in answer.iter().enumerate() {
                let up = turns.iter().filter(|b| **b == lock.dial_up[dial]).count();
                let down = turns.iter().filter(|b| **b == lock.dial_down[dial]).count();
                if *value <= lock.wheel() / 2 {
                    assert_eq!((up as i32, down), (*value, 0), "dial {dial} turns up");
                } else {
                    assert_eq!((up, down as i32), (0, lock.wheel() - value), "dial {dial} turns down");
                }
            }
        }
    }

    #[test]
    fn a_dial_already_on_its_letter_gets_no_press() {
        if !api::test_support::game_data_available() {
            return;
        }
        let lock = arc(riddle_lock());
        let sent = play(&lock, [12, 8, 13, 3], [12, 8, 13, 3]);
        assert_eq!(sent, vec![lock.confirm]);
    }

    /// One click spends the observed tick's only event. When the snapshot of
    /// that same tick already shows the echoed letter, the next dial's click
    /// has no event left: it waits for the next tick and then goes out, and
    /// the step does not fail with `BudgetExhausted` (totem:4 receipt, the
    /// third dial, after 17 clicks).
    #[test]
    fn dial_click_waits_for_the_next_tick_when_the_event_is_spent() {
        if !api::test_support::game_data_available() {
            return;
        }
        let lock = arc(riddle_lock());
        let before = lock_snapshot(&lock, [0, 0, 0, 0], &[]);
        let echoed = lock_snapshot(&lock, [1, 0, 0, 0], &[]);
        let mut ledger = None;
        let handle = with_tick_snapshots(&before, &echoed, &mut ledger, 1, |tick, echoed| {
            let handle = tick
                .actions
                .begin::<Combo>(
                    ComboArgs {
                        lock: Arc::clone(&lock),
                        dials: [1, 1, 0, 0],
                    },
                    &mut tick.cx,
                )
                .unwrap();
            // The first dial's click is sent.
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
            let evidence_tick = tick.cx.evidence().tick;
            accept_latest_interaction(tick.cx.ledger, evidence_tick);
            assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
            tick.cx.snapshot = api::snapshot::SnapshotView::new(Some(echoed), tick.cx.evidence());
            // The first dial now reads its letter; the second dial's click
            // has no event left in this tick.
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
            assert!(
                tick.actions.poll(&handle, &mut tick.cx).is_pending(),
                "a spent tick event defers the click and does not fail the step"
            );
            assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
            handle
        });
        let result = with_tick(&echoed, &mut ledger, 2, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        });
        accept_latest_interaction(&mut ledger, 2);
        assert!(result.is_pending());
        let sent = presses(&ledger);
        assert_eq!(sent.len(), 2, "the deferred click goes out on the next tick");
        assert_eq!(sent[1], lock.dial_up[1]);
    }

    /// A press whose echo is overdue is repeated; one inside the echo bound is
    /// not (`BUTTON_ECHO_TICKS`).
    #[test]
    fn a_press_is_repeated_only_after_its_echo_is_overdue() {
        if !api::test_support::game_data_available() {
            return;
        }
        let lock = arc(riddle_lock());
        let still = lock_snapshot(&lock, [0, 0, 0, 0], &[]);
        let mut ledger = None;
        let handle = with_tick(&still, &mut ledger, 10, |tick| {
            let handle = tick
                .actions
                .begin::<Combo>(
                    ComboArgs {
                        lock: Arc::clone(&lock),
                        dials: [1, 0, 0, 0],
                    },
                    &mut tick.cx,
                )
                .unwrap();
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
            handle
        });
        assert_eq!(presses(&ledger).len(), 1, "the first press goes out at once");
        accept_latest_interaction(&mut ledger, 10);
        for tick in 11..=10 + BUTTON_ECHO_TICKS {
            let _ = with_tick(&still, &mut ledger, tick, |tick| {
                tick.actions.poll(&handle, &mut tick.cx)
            });
            accept_latest_interaction(&mut ledger, tick);
            assert_eq!(presses(&ledger).len(), 1, "tick {tick}: the echo is not overdue");
        }
        let _ = with_tick(&still, &mut ledger, 11 + BUTTON_ECHO_TICKS, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        });
        accept_latest_interaction(&mut ledger, 11 + BUTTON_ECHO_TICKS);
        assert_eq!(presses(&ledger), vec![lock.dial_up[0]; 2], "the overdue press is sent again");
    }

    /// Confirm ends the step on the content's success message, fails on its
    /// failure message, and fails when neither comes within the echo bound.
    #[test]
    fn confirm_waits_for_the_locks_own_message() {
        if !api::test_support::game_data_available() {
            return;
        }
        let lock = arc(riddle_lock());
        let answer = [0, 0, 0, 0];
        let outcome = |chat: &[&str], ticks_after: u64| {
            let mut ledger = None;
            let open = lock_snapshot(&lock, answer, &[]);
            let handle = with_tick(&open, &mut ledger, 1, |tick| {
                let handle = tick
                    .actions
                    .begin::<Combo>(
                        ComboArgs {
                            lock: Arc::clone(&lock),
                            dials: answer,
                        },
                        &mut tick.cx,
                    )
                    .unwrap();
                // Each dial already shows its value: four decisions, then confirm.
                for _ in 0..=DIALS {
                    assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
                }
                handle
            });
            assert_eq!(presses(&ledger), vec![lock.confirm]);
            accept_latest_interaction(&mut ledger, 1);
            // The script closes the interface, then sends its message.
            let mut after = GameSnapshot::new();
            after.seed_ingame(2);
            after.seed_chat_lines(
                chat.iter()
                    .enumerate()
                    .map(|(index, text)| ChatLineView {
                        type_: 0,
                        username: None,
                        text: (*text).to_string(),
                        sequence: index as i32 + 1,
                    })
                    .collect(),
            );
            let result = with_tick(&after, &mut ledger, 1 + ticks_after, |tick| {
                tick.actions.poll(&handle, &mut tick.cx)
            });
            accept_latest_interaction(&mut ledger, 1 + ticks_after);
            result
        };
        assert!(matches!(outcome(&["You have solved it!"], 1), Poll::Ready(Ok(()))));
        let refused = outcome(&["You have failed."], 1);
        assert!(
            matches!(&refused, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("refused")),
            "unexpected poll result"
        );
        assert!(outcome(&[], 1).is_pending(), "the reply may still be in flight");
        assert!(outcome(&[], BUTTON_ECHO_TICKS).is_pending(), "the bound's own tick still counts");
        assert!(
            matches!(
                outcome(&[], BUTTON_ECHO_TICKS + 1),
                Poll::Ready(Err(ActionError::Failed(why))) if why.contains("did not answer")
            ),
            "no message by the bound fails the step"
        );
    }

    fn riddle_run(lock: &Arc<CombinationLock>) -> Run {
        Run {
            lock: Arc::clone(lock),
            door_id: 1,
            door_name: Arc::from("viking_seers_door1"),
            tile: WorldTile {
                x: 5,
                z: 5,
                level: 0,
            },
            radius: 1,
            approach: reach::ApproachMode::Never,
            walk: None,
            recovery: ApproachRecovery::default(),
            reach: None,
            stage: Stage::Awaiting { deadline: 100 },
            reading: RiddleReading::default(),
            dialogue: None,
            combo: None,
        }
    }

    const PAGE_ROOT: i32 = 2000;
    const CONTINUE: i32 = 2001;

    /// A chat page: a Continue page (`options` empty) or a menu.
    fn chat_snapshot(lines: &[&str], options: &[&str]) -> GameSnapshot {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_main_modal(-1, Vec::new());
        // The client reads the pause button of a Continue page back as its last text line.
        let mut texts: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        if options.is_empty() && !lines.is_empty() {
            texts.push("Click here to continue".to_string());
        }
        snapshot.seed_chat_modal(PAGE_ROOT, texts);
        snapshot.seed_chat_options(
            options
                .iter()
                .enumerate()
                .map(|(index, text)| ChatOptionView {
                    component_id: 2010 + index as i32,
                    text: (*text).to_string(),
                })
                .collect(),
            if options.is_empty() { CONTINUE } else { -1 },
        );
        snapshot
    }

    fn poll_run(
        run: &mut Run,
        snapshot: &GameSnapshot,
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        tick: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let result = with_tick(snapshot, ledger, tick, |native| {
            with_step(native, |cx| run.poll(cx))
        });
        accept_latest_interaction(ledger, tick);
        result
    }

    fn sent(ledger: &Option<Box<crate::native::ledger::Ledger>>) -> Vec<String> {
        ledger
            .as_ref()
            .map(|ledger| {
                ledger
                    .outbox
                    .iter()
                    .filter_map(|action| match &action.effect {
                        HostEffect::Interaction(request) => Some(format!("{request:?}")),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The Seer's door end to end on fixture interface states: the door's
    /// first page and menu, the riddle's two pages, then the open lock. The
    /// machine answers the menu with the riddle option, reads which riddle
    /// the pages show, and sets that riddle's dials.
    #[test]
    fn a_riddle_door_is_read_and_its_dials_follow_the_riddle() {
        if !api::test_support::game_data_available() {
            return;
        }
        // The riddle, the lines of its two pages, and the word its dials must show.
        type Case = (i32, [&'static [&'static str]; 2], [i32; DIALS]);
        let cases: [Case; 2] = [
            (
                0,
                [
                    &["My first is in sun,", "my second is in sea."],
                    &["My whole is warm.", "", "What am I?"],
                ],
                [12, 8, 13, 3],
            ),
            (
                1,
                [
                    &["My first is in moon.", "My second is in lake.", ""],
                    &["My whole is cold.", "What am I?", ""],
                ],
                [19, 17, 4, 4],
            ),
        ];
        for (riddle, pages, answer) in cases {
            let lock = arc(riddle_lock());
            let mut run = riddle_run(&lock);
            let mut ledger = None;
            // The door's own page.
            let intro = chat_snapshot(&["There is a lock on this door.", "Read the plaque."], &[]);
            assert!(poll_run(&mut run, &intro, &mut ledger, 1).is_pending());
            assert_eq!(run.stage, Stage::Reading, "riddle {riddle}");
            // The dialogue driver continues the page, then answers the menu.
            let mut tick = 2;
            while !sent(&ledger).iter().any(|request| request.contains("ContinueDialog")) {
                assert!(poll_run(&mut run, &intro, &mut ledger, tick).is_pending());
                tick += 1;
                assert!(tick < 10, "the intro page is continued");
            }
            let menu = chat_snapshot(
                &["What would you like to do?"],
                &["Read the riddle", "Solve the riddle", "Forget it"],
            );
            while !sent(&ledger).iter().any(|request| request.contains("Answer")) {
                assert!(poll_run(&mut run, &menu, &mut ledger, tick).is_pending());
                tick += 1;
                assert!(tick < 20, "the menu is answered");
            }
            assert!(
                sent(&ledger).last().unwrap().contains("option: 1"),
                "the riddle option is the first menu answer: {:?}",
                sent(&ledger)
            );
            // The two riddle pages.
            for page in pages {
                let snapshot = chat_snapshot(page, &[]);
                for _ in 0..3 {
                    assert!(poll_run(&mut run, &snapshot, &mut ledger, tick).is_pending());
                    tick += 1;
                }
            }
            assert_eq!(run.reading.riddle(), Some(riddle));
            // The lock opens with its dials at A.
            let open = lock_snapshot(&lock, [0; DIALS], &[]);
            assert!(poll_run(&mut run, &open, &mut ledger, tick).is_pending());
            assert_eq!(run.stage, Stage::Dials, "riddle {riddle}");
            tick += 1;
            assert!(poll_run(&mut run, &open, &mut ledger, tick).is_pending());
            let first = *presses(&ledger).first().expect("the first dial press");
            let value = answer[0];
            let expected = if value * 2 <= lock.wheel() {
                lock.dial_up[0]
            } else {
                lock.dial_down[0]
            };
            assert_eq!(first, expected, "riddle {riddle}: dial 1 turns toward {value}");
        }
    }

    /// The door's warning page (leaving by this door fails the trial) is not
    /// the page the door presents before its menu: nothing is clicked.
    #[test]
    fn a_door_page_that_is_not_the_riddle_lock_is_not_clicked() {
        if !api::test_support::game_data_available() {
            return;
        }
        let lock = arc(riddle_lock());
        let mut run = riddle_run(&lock);
        let mut ledger = None;
        let warning = chat_snapshot(
            &["If you leave by this door you will fail this trial.", "Press continue to go through the door anyway."],
            &[],
        );
        let result = poll_run(&mut run, &warning, &mut ledger, 1);
        assert!(
            matches!(&result, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("page other than")),
            "unexpected poll result"
        );
        assert!(sent(&ledger).is_empty(), "no click was sent");
    }

    #[test]
    fn a_lock_that_opens_before_its_riddle_is_read_fails() {
        if !api::test_support::game_data_available() {
            return;
       }
        let lock = arc(riddle_lock());
        let mut run = riddle_run(&lock);
        let mut ledger = None;
        let open = lock_snapshot(&lock, [0; DIALS], &[]);
        let result = poll_run(&mut run, &open, &mut ledger, 1);
        assert!(
            matches!(&result, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("before its riddle")),
            "unexpected poll result"
        );
        assert!(presses(&ledger).is_empty());
    }

    #[test]
    fn riddle_pages_of_two_riddles_fail_the_step() {
        if !api::test_support::game_data_available() {
            return;
       }
        let lock = arc(riddle_lock());
        let mut run = riddle_run(&lock);
        let mut ledger = None;
        run.reading.read(&lock, &["My whole is warm.".to_string()]);
        run.reading.read(&lock, &["My whole is cold.".to_string()]);
        let open = lock_snapshot(&lock, [0; DIALS], &[]);
        let result = poll_run(&mut run, &open, &mut ledger, 1);
        assert!(
            matches!(&result, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("two different")),
            "unexpected poll result"
        );
    }

    /// A fixed lock opens on the door's Open and needs no riddle: it goes
    /// straight to the dials; a dialogue page where the lock should be fails.
    #[test]
    fn a_fixed_lock_goes_straight_to_its_dials() {
        if !api::test_support::game_data_available() {
            return;
       }
        let lock = arc(fixed_lock([2, 0, 0, 0]));
        let mut run = riddle_run(&lock);
        let mut ledger = None;
        let open = lock_snapshot(&lock, [0; DIALS], &[]);
        assert!(poll_run(&mut run, &open, &mut ledger, 1).is_pending());
        assert_eq!(run.stage, Stage::Dials);
        assert!(poll_run(&mut run, &open, &mut ledger, 2).is_pending());
        assert_eq!(presses(&ledger), vec![lock.dial_up[0]]);

        let mut run = riddle_run(&lock);
        let mut ledger = None;
        let page = chat_snapshot(&["Some other talk."], &[]);
        let result = poll_run(&mut run, &page, &mut ledger, 1);
        assert!(
            matches!(&result, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("not its lock")),
            "unexpected poll result"
        );
    }

    #[test]
    fn a_door_that_never_answers_fails_at_its_walk_bound() {
        if !api::test_support::game_data_available() {
            return;
       }
        let lock = arc(riddle_lock());
        let mut run = riddle_run(&lock);
        run.stage = Stage::Awaiting { deadline: 5 };
        let mut ledger = None;
        let quiet = chat_snapshot(&[], &[]);
        let mut quiet = quiet;
        quiet.seed_chat_modal(-1, Vec::new());
        quiet.seed_chat_options(Vec::new(), -1);
        assert!(poll_run(&mut run, &quiet, &mut ledger, 5).is_pending());
        let result = poll_run(&mut run, &quiet, &mut ledger, 6);
        assert!(
            matches!(&result, Poll::Ready(Err(ActionError::Failed(why))) if why.contains("never presented")),
            "unexpected poll result"
        );
    }

    /// The Open reply bound counts the walk to the door from either side of
    /// the anchor, then the dialogue driver's slack.
    #[test]
    fn the_open_bound_grows_with_the_anchor_radius() {
        let lock = arc(riddle_lock());
        let mut run = riddle_run(&lock);
        run.radius = 1;
        assert_eq!(run.open_ticks(), 2 + u64::from(DIALOGUE_APPROACH_SLACK_TICKS));
        run.radius = 6;
        assert_eq!(run.open_ticks(), 12 + u64::from(DIALOGUE_APPROACH_SLACK_TICKS));
    }
}
