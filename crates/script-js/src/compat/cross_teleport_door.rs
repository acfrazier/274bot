//! Native `crossTeleportDoor` (`api/ai/quests/exec/prompts.ts:163-253`), the
//! `cross-teleport-door` [`crate::machine`] family, with the `driveBoxes`
//! loop (`:101-146`) and `settleScene` (`:30-32`) it calls.
//!
//! JavaScript passes the door and the script's own `isFar`, `log` and
//! `sustain`, and awaits the bool. Rust owns the order of the crossing: the
//! far-side check, the stray box, the stand walk, the door lookup, the click
//! or the key, the prompt drive and the far-side proof, and every wait.
//!
//! "Any game message since the click" is the native `GameMessages` history,
//! which the isolate owns and which keeps game lines only (not other players'
//! chat). Rust takes its mark with [`Cx::game_messages_mark`] and asks
//! `saidSince(mark)`, a read of that history, whether a line came after it.

use crate::compat::dialog::{pick_preferred, CHOICE_TICKS, CONTINUE_TICKS, PAGE_ACK_MS};
use crate::compat::hunt::truthy;
use crate::compat::modals::Close;
use crate::compat::walk::Resilient;
use crate::machine::{Begin, Call, Cx, Ended, Family, Reply, Step, Thrown};
use crate::scene::observed::{self, ItemRow, Scene, SceneRow};
use api::snapshot::WorldTile;
use script::bank::ops::side_observation;
use script::interact::InteractReq;
use script::quester::families::dialogue::PageAcknowledgement;
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};

/// `prompts.ts:185`. `~open_and_close_door` and `~open_and_close_door2`
/// teleport to the loc's tile, `p_delay(1)`, then through, in the click's own
/// script run (289 `content/scripts/doors/scripts/open_and_close_doors.rs2:
/// 20-35,50-59`), so a crossing lands within a couple of ticks or never.
const DOOR_MS: u64 = 3_000;
/// `prompts.ts:187`. The loc's oploc script runs a tick after the click and
/// speaks before it teleports (`areas/area_taverly/dungeon/scripts/
/// jail_doors.rs2:21-35`), so the dialogue check needs a window.
const DIALOG_MS: u64 = 2_000;
/// `prompts.ts:189`: the Brimhaven crossings are reached from Varrock by ferry.
const DOOR_WALK_MS: u64 = 300_000;
/// `prompts.ts:207`: `attempts: 3`.
const DOOR_WALK_ATTEMPTS: u32 = 3;
/// `prompts.ts:206`: `standRadius ?? 1`. A door tested on one axis takes 0:
/// `~check_axis` reads your side off one coordinate (289 `content/scripts/
/// doors/scripts/door_procs.rs2:77-88`).
const STAND_RADIUS: i32 = 1;
/// `prompts.ts:213-214`: the door by id within four tiles, else by name
/// within two.
const ID_REACH: i32 = 4;
const NAME_REACH: i32 = 2;
/// `prompts.ts:246`: a door that narrates its own crossing.
const NARRATED_TICKS: u64 = 2;
/// `settleScene` (`prompts.ts:30-32`).
const SETTLE_TICKS: u64 = 2;

const IS_FAR: usize = 0;
const LOG: usize = 1;
const SUSTAIN: usize = 2;
const SAID_SINCE: usize = 3;

#[derive(Deserialize)]
struct Stand {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CrossArgs {
    id: i32,
    stand: Stand,
    #[serde(default)]
    prefer: Vec<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    use_item: Option<i32>,
    #[serde(default)]
    stand_radius: Option<i32>,
}

impl CrossArgs {
    /// `door.name ?? 'Door'` (`prompts.ts:211`).
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("Door")
    }

    /// `door.op ?? 'Open'` (`prompts.ts:210`).
    fn op(&self) -> &str {
        self.op.as_deref().unwrap_or("Open")
    }

    fn stand(&self) -> WorldTile {
        WorldTile {
            x: self.stand.x,
            z: self.stand.z,
            level: self.stand.level,
        }
    }
}

/// What the machine waits on. Each wait is read first on the tick after it
/// was armed, as a scheduler wait is.
enum Phase {
    /// The caller's turn: `isFar()`, the stray box, the stand walk.
    Start,
    /// `await Modals.close()` on a leftover main box.
    StrayBox(Close),
    /// `await Traversal.walkResilient(stand, …)`.
    Walk(Box<Walking>),
    /// `delayUntil(isFar || talked || said, DIALOG_MS)`.
    Talk,
    /// The top of one `driveBoxes` pass.
    Pass,
    /// A page click went out: the wait for the page to move, then
    /// `afterDialogueAction(advanced, fallback)`.
    Page {
        page: PageAcknowledgement,
        fallback: u64,
    },
    /// `await Modals.close()` inside `driveBoxes`.
    DriveBox(Close),
    /// `await Sustain.run()` inside `driveBoxes`, then its one tick.
    Sustained,
    /// `delayUntil(isFar || said, DOOR_MS)`.
    Cross,
    /// `delayTicks(left)`, then `then`.
    Ticks { left: u64, then: Then },
}

/// Where a tick wait goes next.
#[derive(Clone, Copy)]
enum Then {
    /// The next `driveBoxes` pass.
    Pass,
    /// The far-side verdict.
    Verdict,
    /// The crossing is proven and the scene settled.
    Arrived,
}

/// One decision of `advance`.
enum Flow {
    /// The phase changed and needs no new tick: decide again.
    Next,
    /// This step's answer.
    Out(Step<bool>),
}

/// The posted pages `talked()` and `driveBoxes` read.
struct Facts {
    options: Vec<String>,
    can_continue: bool,
    main_open: bool,
    chat_modal: i32,
    fingerprint: u64,
}

impl Facts {
    fn read() -> Self {
        observed::with(|scene| {
            let view = scene.since_login();
            Self {
                options: view.chat_options().cloned().unwrap_or_default(),
                can_continue: view.chat_continue().unwrap_or(false),
                main_open: view.main_modal_id().unwrap_or(-1) != -1,
                chat_modal: view.chat_modal_id().unwrap_or(-1),
                fingerprint: view.chat_page_fingerprint().unwrap_or(0),
            }
        })
    }

    /// `ChatDialog.isOpen() || ChatDialog.canContinue() || Modals.isOpen()`
    /// (`prompts.ts:238`).
    fn talked(&self) -> bool {
        self.chat_modal != -1 || self.can_continue || self.main_open
    }
}

/// `Traversal.walkResilient` as `walk-resilient` drives it: the ladder passes
/// are each preceded by `await Sustain.run()` (`Traversal.ts:130`).
struct Walking {
    walk: Resilient,
    pumped: bool,
}

/// One tick of [`Walking::step`].
enum Walked {
    /// Run `Sustain.run()` before the ladder pass.
    Pump,
    Wait,
    Done(bool),
}

impl Walking {
    fn step(&mut self, cx: &mut Cx<'_>) -> Result<Walked, Ended> {
        if !self.pumped && cx.has(SUSTAIN) {
            self.pumped = true;
            return Ok(Walked::Pump);
        }
        let done = self.walk.step(cx);
        while let Some(line) = self.walk.pop_log() {
            say(cx, &line)?;
        }
        Ok(match done {
            Some(arrived) => Walked::Done(arrived),
            None => {
                self.pumped = false;
                Walked::Wait
            }
        })
    }
}

/// Frozen `log(line)`: called now, never awaited.
fn say(cx: &mut Cx<'_>, line: &str) -> Result<(), Ended> {
    cx.ask(LOG, &[json!(line)]).map(|_| ())
}

/// `Locs.query().action(op)` over one posted loc: a present op equal to the
/// lower-cased `op`, with the empty and `hidden` slots no ops (`Query.ts:58-64`).
fn offers(loc: &SceneRow, op: &str) -> bool {
    loc.actions
        .iter()
        .any(|have| !have.is_empty() && &**have != "hidden" && have.to_lowercase() == op)
}

/// `Loc.interact(op)` sends only an op the loc itself lists (`Interactable.ts:
/// 21-29`, `opIndex`).
fn lists(loc: &SceneRow, op: &str) -> bool {
    let op = op.to_lowercase();
    loc.actions
        .iter()
        .any(|have| !have.is_empty() && have.to_lowercase() == op)
}

/// `Inventory.items()` (`Inventory.ts:10-12,92-95`): the bank's side pack
/// while the bank is open, whose items cannot start a Use (`:63-66`), else
/// the inventory. `None` while the pages are not posted.
fn pack(scene: &Scene) -> Option<(&[ItemRow], bool)> {
    let view = scene.since_login();
    if view.bank_open()? {
        let side_root = view.side_modal_id().unwrap_or(-1);
        let rows = side_observation(true, side_root, view.bank_side()?)?;
        Some((rows, true))
    } else {
        Some((view.inv()?, false))
    }
}

pub(crate) struct CrossTeleportDoor {
    door: CrossArgs,
    phase: Phase,
    /// `driveBoxes`' `deadline` (`prompts.ts:107`): the loop's own budget,
    /// read at the top of each pass. Set when the loop starts.
    deadline: Instant,
    /// `GameMessages.mark()` before the click (`prompts.ts:220`).
    said: f64,
}

impl CrossTeleportDoor {
    /// `isFar()`.
    fn far(&self, cx: &mut Cx<'_>) -> Result<bool, Ended> {
        Ok(truthy(&cx.ask(IS_FAR, &[])?))
    }

    /// `GameMessages.since(said).length > 0`.
    fn said_since(&self, cx: &mut Cx<'_>) -> Result<bool, Ended> {
        Ok(truthy(&cx.ask(SAID_SINCE, &[json!(self.said)])?))
    }

    /// `delayTicks(ticks)`: the tick that decided counts as none, so the wait
    /// ends on the `ticks`-th step after it.
    fn wait(&mut self, ticks: u64, then: Then) -> Flow {
        self.phase = Phase::Ticks { left: ticks, then };
        Flow::Out(Step::Wait)
    }

    /// `Traversal.walkResilient(stand, { radius, attempts: 3, timeoutMs:
    /// DOOR_WALK_MS, log })` (`prompts.ts:207`).
    fn walk(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        let radius = self.door.stand_radius.unwrap_or(STAND_RADIUS);
        let walk = Resilient::new(
            self.door.stand(),
            radius,
            DOOR_WALK_MS,
            Some(DOOR_WALK_ATTEMPTS),
            false,
        );
        match walk.start(cx) {
            Ok(walk) => {
                self.phase = Phase::Walk(Box::new(Walking {
                    walk,
                    pumped: false,
                }));
                Ok(Flow::Out(Step::Wait))
            }
            Err(false) => Ok(Flow::Out(Step::Done(false))),
            // Already at the stand: the door lookup follows in this turn.
            Err(true) => self.click(cx),
        }
    }

    /// The door, per `prompts.ts:213-214`: the nearest posted loc offering the
    /// op within four tiles with this id, else the nearest within two with
    /// this exact name (`Locs.query()`, which keeps the first of equals).
    fn find_door(&self) -> Option<SceneRow> {
        let op = self.door.op().to_lowercase();
        let name = self.door.name();
        let id = self.door.id;
        observed::with(|scene| {
            let locs = scene.since_login().locs()?;
            let nearest = |reach: i32, keep: &dyn Fn(&SceneRow) -> bool| {
                locs.iter()
                    .filter(|loc| offers(loc, &op) && loc.distance <= reach && keep(loc))
                    .min_by_key(|loc| loc.distance)
            };
            nearest(ID_REACH, &|loc| loc.id == id)
                .or_else(|| nearest(NAME_REACH, &|loc| loc.name.as_deref() == Some(name)))
                .cloned()
        })
    }

    /// The door lookup, the click or the key, and the first wait
    /// (`prompts.ts:210-235`).
    fn click(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        let name = self.door.name().to_lowercase();
        let id = self.door.id;
        let op = self.door.op().to_owned();
        let Some(loc) = self.find_door() else {
            let (x, z) = (self.door.stand.x, self.door.stand.z);
            say(
                cx,
                &format!("no {name} {id} offering '{op}' within four tiles of ({x},{z})"),
            )?;
            return Ok(Flow::Out(Step::Done(false)));
        };
        // Why: a crossing prints nothing, so any game message after the click
        // is a refusal, and the refusal can be the click's immediate answer.
        self.said = cx.game_messages_mark();
        if let Some(item) = self.door.use_item {
            let found = observed::with(|scene| {
                pack(scene).map(|(rows, component_ops)| {
                    (
                        rows.iter().find(|row| row.id == item).cloned(),
                        component_ops,
                    )
                })
            });
            let Some((key, component_ops)) = found else {
                return Ok(Flow::Out(Step::Fail(Thrown::not_implemented(
                    "not impl: crossTeleportDoor reads the posted pack",
                ))));
            };
            let Some(key) = key else {
                say(cx, &format!("no key {item} in the pack for {name} {id}"))?;
                return Ok(Flow::Out(Step::Done(false)));
            };
            if component_ops {
                say(cx, &format!("{name} {id} refused the key"))?;
                return Ok(Flow::Out(Step::Done(false)));
            }
            // The use-item-on-loc `compat/boat_fare.rs` sends, with the door's
            // own id so the host refuses rather than take a co-located loc.
            cx.emit(InteractReq::UseOn {
                name: key.name_or_empty().to_owned(),
                kind: "loc".into(),
                target_name: loc
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                x: loc.x,
                z: loc.z,
                level: loc.level,
                index: None,
                source_item_id: key.slot.map(|_| key.id),
                source_item_slot: key.slot,
                target_item_id: Some(loc.id),
                target_item_slot: None,
            });
        } else if lists(&loc, &op) {
            cx.emit(InteractReq::Loc {
                x: loc.x,
                z: loc.z,
                level: loc.level,
                action: op,
                id: Some(loc.id),
            });
        } else {
            say(cx, &format!("{name} {id} refused the {op} click"))?;
            return Ok(Flow::Out(Step::Done(false)));
        }
        cx.clock().arm(DIALOG_MS);
        self.phase = Phase::Talk;
        Ok(Flow::Out(Step::Wait))
    }

    /// `delayUntil(isFar || said, DOOR_MS)` (`prompts.ts:243`).
    fn cross(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        cx.clock().arm(DOOR_MS);
        self.phase = Phase::Cross;
        Ok(Flow::Out(Step::Wait))
    }

    /// `if (!isFar()) return false; await settleScene(); return true`
    /// (`prompts.ts:248-252`).
    fn verdict(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        if !self.far(cx)? {
            return Ok(Flow::Out(Step::Done(false)));
        }
        Ok(self.wait(SETTLE_TICKS, Then::Arrived))
    }

    /// A page click went out: wait for the page to move.
    fn sent(&mut self, facts: &Facts, fallback: u64, cx: &mut Cx<'_>) -> Flow {
        let page =
            PageAcknowledgement::capture(facts.chat_modal, facts.can_continue, facts.fingerprint);
        cx.clock().arm(PAGE_ACK_MS);
        self.phase = Phase::Page { page, fallback };
        Flow::Out(Step::Wait)
    }

    /// One pass of `driveBoxes` (`prompts.ts:108-141`). Its answer is not
    /// used, so each way out only runs the `expect()` it ends on.
    fn pass(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        if cx.clock().now() >= self.deadline {
            self.far(cx)?;
            return self.cross(cx);
        }
        if self.far(cx)? {
            return self.cross(cx);
        }
        let facts = Facts::read();
        if !facts.options.is_empty() {
            // Why: a list nothing matches can't move, so waiting on it only
            // burns the budget.
            let Some(pick) = pick_preferred(&facts.options, &self.door.prefer) else {
                self.far(cx)?;
                return self.cross(cx);
            };
            cx.emit(InteractReq::Answer {
                option: (pick + 1) as i32,
            });
            return Ok(self.sent(&facts, CHOICE_TICKS, cx));
        }
        if facts.can_continue {
            cx.emit(InteractReq::ContinueDialog { component_id: None });
            return Ok(self.sent(&facts, CONTINUE_TICKS, cx));
        }
        if facts.main_open {
            // Why: a modal root with no close button returns without changing
            // anything, so a bare retry would spin without yielding a tick.
            return Ok(match Close::start(cx) {
                Ok(close) => {
                    self.phase = Phase::DriveBox(close);
                    Flow::Out(Step::Wait)
                }
                Err(true) => Flow::Next,
                Err(false) => self.wait(1, Then::Pass),
            });
        }
        if cx.has(SUSTAIN) {
            self.phase = Phase::Sustained;
            return Ok(Flow::Out(Step::Call(Call {
                hook: SUSTAIN,
                args: Vec::new(),
            })));
        }
        Ok(self.wait(1, Then::Pass))
    }

    /// One decision. A change that needs no new tick returns [`Flow::Next`].
    fn advance(&mut self, cx: &mut Cx<'_>) -> Result<Flow, Ended> {
        match &mut self.phase {
            Phase::Start => {
                if self.far(cx)? {
                    return Ok(Flow::Out(Step::Done(true)));
                }
                // Why: a leftover `~mesbox` from the door's own challenge
                // swallows the next Open click silently.
                if Facts::read().main_open {
                    if let Ok(close) = Close::start(cx) {
                        self.phase = Phase::StrayBox(close);
                        return Ok(Flow::Out(Step::Wait));
                    }
                }
                self.walk(cx)
            }
            Phase::StrayBox(close) => {
                if close.step(cx).is_none() {
                    return Ok(Flow::Out(Step::Wait));
                }
                self.walk(cx)
            }
            Phase::Walk(walking) => match walking.step(cx)? {
                Walked::Pump => Ok(Flow::Out(Step::Call(Call {
                    hook: SUSTAIN,
                    args: Vec::new(),
                }))),
                Walked::Wait => Ok(Flow::Out(Step::Wait)),
                Walked::Done(false) => Ok(Flow::Out(Step::Done(false))),
                Walked::Done(true) => self.click(cx),
            },
            Phase::Talk => {
                if !(self.far(cx)?
                    || Facts::read().talked()
                    || self.said_since(cx)?
                    || cx.clock().bound_reached())
                {
                    return Ok(Flow::Out(Step::Wait));
                }
                if !self.far(cx)? && Facts::read().talked() {
                    self.deadline = cx.clock().now() + Duration::from_millis(DIALOG_MS);
                    self.phase = Phase::Pass;
                    return Ok(Flow::Next);
                }
                self.cross(cx)
            }
            Phase::Pass => self.pass(cx),
            Phase::Page { page, fallback } => {
                let (page, fallback) = (*page, *fallback);
                let now = Facts::read();
                if page.acknowledged(now.chat_modal, now.can_continue, now.fingerprint) {
                    // `afterDialogueAction(true, n)`: a page that offers more
                    // needs no pause (`primitives.ts:190-193`).
                    if now.can_continue || !now.options.is_empty() {
                        self.phase = Phase::Pass;
                        return Ok(Flow::Next);
                    }
                    return Ok(self.wait(fallback, Then::Pass));
                }
                if cx.clock().bound_reached() {
                    return Ok(self.wait(fallback, Then::Pass));
                }
                Ok(Flow::Out(Step::Wait))
            }
            Phase::DriveBox(close) => match close.step(cx) {
                Some(true) => {
                    self.phase = Phase::Pass;
                    Ok(Flow::Next)
                }
                Some(false) => Ok(self.wait(1, Then::Pass)),
                None => Ok(Flow::Out(Step::Wait)),
            },
            Phase::Sustained => Ok(self.wait(1, Then::Pass)),
            Phase::Cross => {
                if !(self.far(cx)? || self.said_since(cx)? || cx.clock().bound_reached()) {
                    return Ok(Flow::Out(Step::Wait));
                }
                // Why: a door that narrates its own crossing would otherwise
                // be abandoned a tick early, and that costs a retry.
                if !self.far(cx)? && self.said_since(cx)? {
                    return Ok(self.wait(NARRATED_TICKS, Then::Verdict));
                }
                self.verdict(cx)
            }
            Phase::Ticks { left, then } => {
                if *left > 1 {
                    *left -= 1;
                    return Ok(Flow::Out(Step::Wait));
                }
                match *then {
                    Then::Pass => {
                        self.phase = Phase::Pass;
                        Ok(Flow::Next)
                    }
                    Then::Verdict => self.verdict(cx),
                    Then::Arrived => Ok(Flow::Out(Step::Done(true))),
                }
            }
        }
    }
}

impl Family for CrossTeleportDoor {
    const NAME: &'static str = "cross-teleport-door";
    const CALLBACKS: &'static [&'static str] = &["isFar", "log", "sustain", "saidSince"];
    /// Frozen `isFar()` and `log(...)` are called, not awaited; `await
    /// Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[IS_FAR, LOG, SAID_SINCE];
    /// The first check, the stray-box close and the first walk go out in the
    /// caller's turn.
    const KICK_ON_START: bool = true;
    type Args = CrossArgs;
    type Output = bool;

    fn begin(door: CrossArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            door,
            phase: Phase::Start,
            deadline: cx.clock().now(),
            said: 0.0,
        })
    }

    /// The host walk the stand walk has armed, stopped when the row ends or is
    /// dropped before the walk does.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Walk(walking) => walking.walk.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            match self.advance(cx) {
                Ok(Flow::Next) => {}
                Ok(Flow::Out(step)) => return step,
                // An ask ended the row: the family returns at once.
                Err(Ended) => return Step::Wait,
            }
        }
    }
}
