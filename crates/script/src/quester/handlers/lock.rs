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
use crate::quester::families::dialogue::{
    self, Dialogue, DialogueArgs, DialogueOptions, DialogueTarget, DIALOGUE_APPROACH_SLACK_TICKS,
};
use crate::quester::families::{
    begin_approach_walk, reach, settle_approach_walk, ApproachRecovery,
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
    fn open_dials(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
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
    fn poll_door(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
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
        if !here.is_some_and(|obs| reach::within(obs.value, self.tile, self.radius))
            && !approach_loc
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
            let deadline =
                receipt_tick.expect("settled interaction has a receipt") + BUTTON_ECHO_TICKS;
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
