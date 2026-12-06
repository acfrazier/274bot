//! `crossTeleportDoor` (`api/ai/quests/exec/prompts.ts:163-253`), with the
//! `driveBoxes` loop (`:101-146`) and `settleScene` (`:30-32`) it calls.
//!
//! The caller passes the door and its own `isFar`, `log` and `sustain`, and
//! awaits the bool. This core owns the order of the crossing: the far-side
//! check, the stray box, the stand walk, the door lookup, the click or the
//! key, the prompt drive and the far-side proof, and every wait.
//!
//! "Any game message since the click" is the script's game-message history,
//! which keeps game lines only (not other players' chat). The core takes its
//! mark with [`Host::game_messages_mark`] and asks `saidSince(mark)`, a read
//! of that history, whether a line came after it.

use super::dialog::{pick_preferred, CHOICE_TICKS, CONTINUE_TICKS, PAGE_ACK_MS};
use super::{loc_offers, Children, Host, ResilientWalk, SceneView, Start, Tick, Ticked};
use crate::bank::compat::truthy;
use crate::bank::ops::{side_observation, BankRow, LocRow, OpLabels};
use crate::interact::InteractReq;
use crate::quester::families::dialogue::PageAcknowledgement;
use api::snapshot::WorldTile;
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

/// The callbacks: `isFar`, `log` and `saidSince` are called, `sustain` is
/// awaited.
pub const CALLBACKS: &[&str] = &["isFar", "log", "sustain", "saidSince"];
const IS_FAR: usize = 0;
const LOG: usize = 1;
const SUSTAIN: usize = 2;
const SAID_SINCE: usize = 3;
/// [`CALLBACKS`] called without `await`.
pub const SYNC_HOOKS: &[usize] = &[IS_FAR, LOG, SAID_SINCE];

#[derive(Deserialize)]
struct Stand {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossArgs {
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
#[derive(Clone, Copy)]
enum Phase {
    /// The caller's turn: `isFar()`, the stray box, the stand walk.
    Start,
    /// `await Modals.close()` on a leftover main box.
    StrayBox,
    /// `await Traversal.walkResilient(stand, …)`; `pumped` once this ladder
    /// pass ran `await Sustain.run()` (`Traversal.ts:130`).
    Walk { pumped: bool },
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
    DriveBox,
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
enum Flow<X> {
    /// The phase changed and needs no new tick: decide again.
    Next,
    /// This step's answer.
    Out(Tick<bool, X>),
}

type Flowed<H> = Result<Flow<<H as Host>::Thrown>, <H as Host>::Halt>;

/// The posted pages `talked()` and `driveBoxes` read.
struct Facts {
    options: Vec<String>,
    can_continue: bool,
    main_open: bool,
    chat_modal: i32,
    fingerprint: u64,
}

impl Facts {
    fn read<H: Host>(host: &H) -> Self {
        host.observe(|scene| Self {
            options: scene
                .chat_options()
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
            can_continue: scene.chat_continue().unwrap_or(false),
            main_open: scene.main_modal_id().unwrap_or(-1) != -1,
            chat_modal: scene.chat_modal_id().unwrap_or(-1),
            fingerprint: scene.chat_page_fingerprint().unwrap_or(0),
        })
    }

    /// `ChatDialog.isOpen() || ChatDialog.canContinue() || Modals.isOpen()`
    /// (`prompts.ts:238`).
    fn talked(&self) -> bool {
        self.chat_modal != -1 || self.can_continue || self.main_open
    }
}

/// `Loc.interact(op)` sends only an op the loc itself lists (`Interactable.ts:
/// 21-29`, `opIndex`).
fn lists<L: OpLabels>(loc: &L, op: &str) -> bool {
    let op = op.to_lowercase();
    (1..=loc.op_len()).any(|slot| offers_op(loc, slot, &op))
}

/// Whether slot `slot` of `loc` is a non-empty label equal to the lowered `op`.
fn offers_op<L: OpLabels>(loc: &L, slot: i32, op: &str) -> bool {
    loc.op_label(slot)
        .is_some_and(|have| !have.is_empty() && have.to_lowercase() == op)
}

/// `Inventory.items()` (`Inventory.ts:10-12,92-95`): the bank's side pack
/// while the bank is open, whose items cannot start a Use (`:63-66`), else
/// the inventory. `None` while the pages are not posted.
fn pack<S: SceneView>(scene: &S) -> Option<(&[S::Item], bool)> {
    if scene.bank_open()? {
        let side_root = scene.side_modal_id().unwrap_or(-1);
        let rows = side_observation(true, side_root, scene.bank_side()?)?;
        Some((rows, true))
    } else {
        Some((scene.inv()?, false))
    }
}

/// The door among the posted locs: the nearest with this id within
/// `ID_REACH`, else the nearest with this exact name within `NAME_REACH`.
fn door_loc<S: SceneView>(scene: &S, op: &str, id: i32, name: &str) -> Option<S::Loc> {
    let locs = scene.locs()?;
    if let Some(loc) = nearest_door(locs, op, ID_REACH, &|loc| loc.id() == id) {
        return Some(loc.clone());
    }
    nearest_door(locs, op, NAME_REACH, &|loc| loc.name() == Some(name)).cloned()
}

/// The nearest loc within `reach` that offers `op` and passes `keep`; the
/// first of equals.
fn nearest_door<'a, L: LocRow>(
    locs: &'a [L],
    op: &str,
    reach: i32,
    keep: &dyn Fn(&L) -> bool,
) -> Option<&'a L> {
    locs.iter()
        .filter(|loc| loc_offers(*loc, op) && loc.distance() <= reach && keep(loc))
        .min_by_key(|loc| loc.distance())
}

/// The key the posted pack holds as `item`, and whether the pack is the bank's
/// side pack (whose items cannot start a Use).
fn posted_key<S: SceneView>(scene: &S, item: i32) -> Option<(Option<Key>, bool)> {
    let (rows, component_ops) = pack(scene)?;
    let key = rows.iter().find(|row| row.id() == item).map(|row| Key {
        name: row.name().unwrap_or_default().to_owned(),
        id: row.id(),
        slot: row.slot(),
    });
    Some((key, component_ops))
}

/// The key a `use_item` crossing uses.
struct Key {
    name: String,
    id: i32,
    slot: Option<i32>,
}

pub struct CrossTeleportDoor {
    door: CrossArgs,
    phase: Phase,
    /// `driveBoxes`' `deadline` (`prompts.ts:107`): the loop's own budget,
    /// read at the top of each pass. Set when the loop starts.
    deadline: Instant,
    /// `GameMessages.mark()` before the click (`prompts.ts:220`).
    said: f64,
}

impl CrossTeleportDoor {
    pub fn begin<H: Host>(door: CrossArgs, host: &H) -> Start<Self, bool> {
        Start::Run(Self {
            door,
            phase: Phase::Start,
            deadline: host.now(),
            said: 0.0,
        })
    }

    /// Whether the stand walk is in flight: the surface stops it when the
    /// run ends first.
    pub fn walking(&self) -> bool {
        matches!(self.phase, Phase::Walk { .. })
    }

    pub fn step<H: Host, C: Children<H>>(&mut self, host: &mut H, kids: &mut C) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        loop {
            match self.advance(host, kids)? {
                Flow::Next => {}
                Flow::Out(tick) => return Ok(tick),
            }
        }
    }

    /// `isFar()`.
    fn far<H: Host>(&self, host: &mut H) -> Result<bool, H::Halt> {
        Ok(truthy(&host.ask(IS_FAR, &[])?))
    }

    /// `GameMessages.since(said).length > 0`.
    fn said_since<H: Host>(&self, host: &mut H) -> Result<bool, H::Halt> {
        Ok(truthy(&host.ask(SAID_SINCE, &[json!(self.said)])?))
    }

    /// Frozen `log(line)`: called now, never awaited.
    fn say<H: Host>(host: &mut H, line: &str) -> Result<(), H::Halt> {
        host.ask(LOG, &[json!(line)]).map(|_| ())
    }

    /// `delayTicks(ticks)`: the tick that decided counts as none, so the wait
    /// ends on the `ticks`-th step after it.
    fn wait<X>(&mut self, ticks: u64, then: Then) -> Flow<X> {
        self.phase = Phase::Ticks { left: ticks, then };
        Flow::Out(Tick::Wait)
    }

    /// `Traversal.walkResilient(stand, { radius, attempts: 3, timeoutMs:
    /// DOOR_WALK_MS, log })` (`prompts.ts:207`).
    fn walk<H: Host, C: Children<H>>(&mut self, host: &mut H, kids: &mut C) -> Flowed<H> {
        let walk = ResilientWalk {
            to: self.door.stand(),
            radius: self.door.stand_radius.unwrap_or(STAND_RADIUS),
            timeout_ms: DOOR_WALK_MS,
            attempts: Some(DOOR_WALK_ATTEMPTS),
            allow_teleports: false,
        };
        match kids.start_walk(host, walk) {
            Ok(()) => {
                self.phase = Phase::Walk { pumped: false };
                Ok(Flow::Out(Tick::Wait))
            }
            Err(false) => Ok(Flow::Out(Tick::Done(false))),
            // Already at the stand: the door lookup follows in this turn.
            Err(true) => self.click(host),
        }
    }

    /// The door, per `prompts.ts:213-214`: the nearest posted loc offering the
    /// op within four tiles with this id, else the nearest within two with
    /// this exact name (`Locs.query()`, which keeps the first of equals).
    fn find_door<H: Host>(&self, host: &H) -> Option<<H::Scene as SceneView>::Loc> {
        let op = self.door.op().to_lowercase();
        let name = self.door.name();
        let id = self.door.id;
        host.observe(|scene| door_loc(scene, &op, id, name))
    }

    /// The door lookup, the click or the key, and the first wait
    /// (`prompts.ts:210-235`).
    fn click<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        let Some(loc) = self.find_door(host) else {
            return self.no_door(host);
        };
        // Why: a crossing prints nothing, so any game message after the click
        // is a refusal, and the refusal can be the click's immediate answer.
        self.said = host.game_messages_mark();
        let tile = loc.tile();
        if let Some(item) = self.door.use_item {
            return self.use_key(host, &loc, item);
        }
        let op = self.door.op().to_owned();
        if !lists(&loc, &op) {
            let (name, id) = (self.door.name().to_lowercase(), self.door.id);
            Self::say(host, &format!("{name} {id} refused the {op} click"))?;
            return Ok(Flow::Out(Tick::Done(false)));
        }
        host.emit(InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: op,
            id: Some(loc.id()),
        });
        Ok(self.arm_talk(host))
    }

    /// The door is not posted within reach of the stand: say so and end the crossing.
    fn no_door<H: Host>(&self, host: &mut H) -> Flowed<H> {
        let name = self.door.name().to_lowercase();
        let id = self.door.id;
        let op = self.door.op();
        let (x, z) = (self.door.stand.x, self.door.stand.z);
        Self::say(
            host,
            &format!("no {name} {id} offering '{op}' within four tiles of ({x},{z})"),
        )?;
        Ok(Flow::Out(Tick::Done(false)))
    }

    /// The use-item click on the door: the posted pack's key goes onto the
    /// door, unless the pack holds no key or the door refuses one.
    fn use_key<H: Host>(
        &mut self,
        host: &mut H,
        loc: &<H::Scene as SceneView>::Loc,
        item: i32,
    ) -> Flowed<H> {
        let name = self.door.name().to_lowercase();
        let id = self.door.id;
        let tile = loc.tile();
        let Some((key, component_ops)) = host.observe(|scene| posted_key(scene, item)) else {
            return Ok(Flow::Out(Tick::not_implemented(
                "not impl: crossTeleportDoor reads the posted pack",
            )));
        };
        let Some(key) = key else {
            Self::say(host, &format!("no key {item} in the pack for {name} {id}"))?;
            return Ok(Flow::Out(Tick::Done(false)));
        };
        if component_ops {
            Self::say(host, &format!("{name} {id} refused the key"))?;
            return Ok(Flow::Out(Tick::Done(false)));
        }
        // The use-item-on-loc the boat fare sends, with the door's own id
        // so the host refuses rather than take a co-located loc.
        host.emit(InteractReq::UseOn {
            name: key.name,
            kind: "loc".into(),
            target_name: loc
                .name()
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            x: tile.x,
            z: tile.z,
            level: tile.level,
            index: None,
            source_item_id: key.slot.map(|_| key.id),
            source_item_slot: key.slot,
            target_item_id: Some(loc.id()),
            target_item_slot: None,
        });
        Ok(self.arm_talk(host))
    }

    /// Arm the dialogue window after a click went out, and wait on it.
    fn arm_talk<H: Host>(&mut self, host: &mut H) -> Flow<H::Thrown> {
        host.arm(DIALOG_MS);
        self.phase = Phase::Talk;
        Flow::Out(Tick::Wait)
    }

    /// `delayUntil(isFar || said, DOOR_MS)` (`prompts.ts:243`).
    fn cross<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        host.arm(DOOR_MS);
        self.phase = Phase::Cross;
        Ok(Flow::Out(Tick::Wait))
    }

    /// `if (!isFar()) return false; await settleScene(); return true`
    /// (`prompts.ts:248-252`).
    fn verdict<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        if !self.far(host)? {
            return Ok(Flow::Out(Tick::Done(false)));
        }
        Ok(self.wait(SETTLE_TICKS, Then::Arrived))
    }

    /// A page click went out: wait for the page to move.
    fn sent<H: Host>(&mut self, facts: &Facts, fallback: u64, host: &mut H) -> Flow<H::Thrown> {
        let page =
            PageAcknowledgement::capture(facts.chat_modal, facts.can_continue, facts.fingerprint);
        host.arm(PAGE_ACK_MS);
        self.phase = Phase::Page { page, fallback };
        Flow::Out(Tick::Wait)
    }

    /// One pass of `driveBoxes` (`prompts.ts:108-141`). Its answer is not
    /// used, so each way out only runs the `expect()` it ends on.
    fn pass<H: Host, C: Children<H>>(&mut self, host: &mut H, kids: &mut C) -> Flowed<H> {
        let late = host.now() >= self.deadline;
        if self.far(host)? || late {
            return self.cross(host);
        }
        let facts = Facts::read(host);
        if let Some(flowed) = self.answer_page(host, &facts) {
            return flowed;
        }
        if facts.main_open {
            return Ok(self.close_box(host, kids));
        }
        if host.has(SUSTAIN) {
            self.phase = Phase::Sustained;
            return Ok(Flow::Out(Tick::call(SUSTAIN, Vec::new())));
        }
        Ok(self.wait(1, Then::Pass))
    }

    /// Answer a posted choice list or a continue prompt. A list nothing matches
    /// ends the crossing; `None` when no dialogue is posted.
    fn answer_page<H: Host>(&mut self, host: &mut H, facts: &Facts) -> Option<Flowed<H>> {
        if !facts.options.is_empty() {
            // Why: a list nothing matches can't move, so waiting on it only
            // burns the budget.
            let Some(pick) = pick_preferred(&facts.options, &self.door.prefer) else {
                return Some(self.far_then_cross(host));
            };
            host.emit(InteractReq::Answer {
                option: (pick + 1) as i32,
            });
            return Some(Ok(self.sent(facts, CHOICE_TICKS, host)));
        }
        if facts.can_continue {
            host.emit(InteractReq::ContinueDialog { component_id: None });
            return Some(Ok(self.sent(facts, CONTINUE_TICKS, host)));
        }
        None
    }

    /// Ask `isFar()` once more and cross from here.
    fn far_then_cross<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        self.far(host)?;
        self.cross(host)
    }

    /// Close a leftover main box inside the drive loop. A modal root with no
    /// close button returns without changing anything, so a bare retry would
    /// spin without yielding a tick.
    fn close_box<H: Host, C: Children<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
    ) -> Flow<H::Thrown> {
        // Why: a modal root with no close button returns without changing
        // anything, so a bare retry would spin without yielding a tick.
        match kids.start_close(host) {
            Ok(()) => {
                self.phase = Phase::DriveBox;
                Flow::Out(Tick::Wait)
            }
            Err(true) => Flow::Next,
            Err(false) => self.wait(1, Then::Pass),
        }
    }

    /// One decision. A change that needs no new tick returns [`Flow::Next`].
    fn advance<H: Host, C: Children<H>>(&mut self, host: &mut H, kids: &mut C) -> Flowed<H> {
        match self.phase {
            Phase::Start => self.advance_start(host, kids),
            Phase::StrayBox => self.advance_stray_box(host, kids),
            Phase::Walk { pumped } => self.advance_walk(host, kids, pumped),
            Phase::Talk => self.advance_talk(host),
            Phase::Pass => self.pass(host, kids),
            Phase::Page { page, fallback } => self.advance_page(host, page, fallback),
            Phase::DriveBox => self.advance_drive_box(host, kids),
            Phase::Sustained => Ok(self.wait(1, Then::Pass)),
            Phase::Cross => self.advance_cross(host),
            Phase::Ticks { left, then } => self.advance_ticks(host, left, then),
        }
    }

    /// The leftover main box is closing: once it is gone, walk to the stand.
    fn advance_stray_box<H: Host, C: Children<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
    ) -> Flowed<H> {
        if kids.step_close(host).is_none() {
            return Ok(Flow::Out(Tick::Wait));
        }
        self.walk(host, kids)
    }

    /// `await Modals.close()` inside `driveBoxes`: a closed box starts the next pass.
    fn advance_drive_box<H: Host, C: Children<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
    ) -> Flowed<H> {
        match kids.step_close(host) {
            Some(true) => {
                self.phase = Phase::Pass;
                Ok(Flow::Next)
            }
            Some(false) => Ok(self.wait(1, Then::Pass)),
            None => Ok(Flow::Out(Tick::Wait)),
        }
    }

    /// The caller's turn: the far-side check, then a leftover main box, then the stand walk.
    fn advance_start<H: Host, C: Children<H>>(&mut self, host: &mut H, kids: &mut C) -> Flowed<H> {
        if self.far(host)? {
            return Ok(Flow::Out(Tick::Done(true)));
        }
        // Why: a leftover `~mesbox` from the door's own challenge
        // swallows the next Open click silently.
        if Facts::read(host).main_open && kids.start_close(host).is_ok() {
            self.phase = Phase::StrayBox;
            return Ok(Flow::Out(Tick::Wait));
        }
        self.walk(host, kids)
    }

    /// `await Sustain.run()` once per ladder pass, then the walk's own steps
    /// and the click when the walk reports arrival.
    fn advance_walk<H: Host, C: Children<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
        pumped: bool,
    ) -> Flowed<H> {
        if !pumped && host.has(SUSTAIN) {
            self.phase = Phase::Walk { pumped: true };
            return Ok(Flow::Out(Tick::call(SUSTAIN, Vec::new())));
        }
        let done = kids.step_walk(host);
        while let Some(line) = kids.walk_log() {
            Self::say(host, &line)?;
        }
        match done {
            None => {
                self.phase = Phase::Walk { pumped: false };
                Ok(Flow::Out(Tick::Wait))
            }
            Some(false) => Ok(Flow::Out(Tick::Done(false))),
            Some(true) => self.click(host),
        }
    }

    /// The talk wait: it ends at the far side, a talked-to page, or the bound.
    fn advance_talk<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        if !(self.far(host)?
            || Facts::read(host).talked()
            || self.said_since(host)?
            || host.bound_reached())
        {
            return Ok(Flow::Out(Tick::Wait));
        }
        if !self.far(host)? && Facts::read(host).talked() {
            self.deadline = host.now() + Duration::from_millis(DIALOG_MS);
            self.phase = Phase::Pass;
            return Ok(Flow::Next);
        }
        self.cross(host)
    }

    /// The page wait after a click: the page moved, or the bound ran out.
    fn advance_page<H: Host>(
        &mut self,
        host: &mut H,
        page: PageAcknowledgement,
        fallback: u64,
    ) -> Flowed<H> {
        let now = Facts::read(host);
        if page.acknowledged(now.chat_modal, now.can_continue, now.fingerprint) {
            // `afterDialogueAction(true, n)`: a page that offers more
            // needs no pause (`primitives.ts:190-193`).
            if now.can_continue || !now.options.is_empty() {
                self.phase = Phase::Pass;
                return Ok(Flow::Next);
            }
            return Ok(self.wait(fallback, Then::Pass));
        }
        if host.bound_reached() {
            return Ok(self.wait(fallback, Then::Pass));
        }
        Ok(Flow::Out(Tick::Wait))
    }

    /// The crossing wait: the far side, a narrated crossing, or the bound.
    fn advance_cross<H: Host>(&mut self, host: &mut H) -> Flowed<H> {
        if !(self.far(host)? || self.said_since(host)? || host.bound_reached()) {
            return Ok(Flow::Out(Tick::Wait));
        }
        // Why: a door that narrates its own crossing would otherwise
        // be abandoned a tick early, and that costs a retry.
        if !self.far(host)? && self.said_since(host)? {
            return Ok(self.wait(NARRATED_TICKS, Then::Verdict));
        }
        self.verdict(host)
    }

    /// `delayTicks(left)`: count down, then take the wait's `then` step.
    fn advance_ticks<H: Host>(&mut self, host: &mut H, left: u64, then: Then) -> Flowed<H> {
        if left > 1 {
            self.phase = Phase::Ticks {
                left: left - 1,
                then,
            };
            return Ok(Flow::Out(Tick::Wait));
        }
        match then {
            Then::Pass => {
                self.phase = Phase::Pass;
                Ok(Flow::Next)
            }
            Then::Verdict => self.verdict(host),
            Then::Arrived => Ok(Flow::Out(Tick::Done(true))),
        }
    }
}
