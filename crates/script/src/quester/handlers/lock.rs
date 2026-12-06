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
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::families::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use crate::quester::families::dialogue::{
    self, Dialogue, DialogueArgs, DialogueOptions, DialogueTarget, DIALOGUE_APPROACH_SLACK_TICKS,
};
use crate::quester::prereq::{reach::PrereqReach, walk::PrereqWalk};
use api::combination_lock::{CombinationLock, RiddleReading};
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

mod combo;
use combo::{Combo, ComboArgs};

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

    /// Whether the chat on screen is the door's own page: its intro, or the
    /// page that offers the riddle's option.
    fn shows_door_page(&self, cx: &StepContext<'_, '_>, option: &str) -> bool {
        let Some(chat) = cx.tick.cx.snapshot().chat_modal() else {
            return false;
        };
        let chat = chat.value;
        self.lock.is_intro_page(chat.texts)
            || chat
                .options
                .iter()
                .any(|choice| choice.text.trim().eq_ignore_ascii_case(option.trim()))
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
        if !self.shows_door_page(cx, &option) {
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
        if let Some(outcome) = self.poll_walk(cx) {
            return outcome;
        }
        // The riddle pages are read wherever they pass, before the dialogue
        // driver clicks Continue on them.
        self.read_riddle_page(&cx.tick.cx);
        let ui_open = lock_ui_open(&cx.tick.cx, &self.lock);
        match self.stage {
            Stage::Door | Stage::Awaiting { .. } if ui_open => self.open_dials(cx),
            Stage::Door => self.poll_door(cx),
            Stage::Awaiting { deadline } => self.poll_awaiting(cx, deadline),
            Stage::Reading => self.poll_reading(cx, ui_open),
            Stage::Dials => self.poll_dials(cx),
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
    /// Settles the approach walk in flight. `Some` ends this tick's poll with
    /// that result; `None` means no walk is in flight, or it has settled.
    fn poll_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let walk = self.walk.as_mut()?;
        match walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => {
                self.walk = None;
                match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
                    Poll::Pending => Some(Poll::Pending),
                    Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
                    Poll::Ready(Ok(_)) => None,
                }
            }
        }
    }

    fn poll_awaiting(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        deadline: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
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

    fn poll_reading(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        ui_open: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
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

    fn poll_dials(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        match cx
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
        }
    }

    /// Walk into the anchor area, then click Open on the door.
    fn poll_door(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if !self.door_in_reach(cx) {
            return self.walk_to_door(cx);
        }
        self.recovery.reset();
        if self.reach.is_none() {
            return self.begin_reach(cx);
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

    /// The door can be opened from here: the player stands in its anchor area,
    /// or a loc to open it is reachable.
    fn door_in_reach(&self, cx: &mut StepContext<'_, '_>) -> bool {
        let here = cx.tick.cx.snapshot().here();
        let approach_loc = if self.approach == reach::ApproachMode::Never {
            false
        } else {
            let none = reach::Avoid::default();
            reach::choose_loc(
                &cx.tick.cx,
                reach::LocQuery {
                    id: Some(self.door_id),
                    name: Some(&self.door_name),
                    op: Some("Open"),
                    target_tile: None,
                },
                reach::loc_area(Some(self.tile), self.radius, None, self.approach),
                &none,
            )
            .any()
            .is_some()
        };
        here.is_some_and(|obs| reach::within(obs.value, self.tile, self.radius)) || approach_loc
    }

    /// Starts the walk into the anchor area: the door is not in reach yet.
    fn walk_to_door(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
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
        Poll::Pending
    }

    fn begin_reach(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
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
        Poll::Pending
    }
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

