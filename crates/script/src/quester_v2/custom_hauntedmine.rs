//! `hauntedmine_points` and `hauntedmine_cart_wait` for revision 289.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_nearest_loc};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::{chat_page_matches, SnapshotView, WidgetRoot};
use api::WorldTile;

const PANEL: i32 = 11485;
const START: i32 = 11708;
const ARRIVAL: &str = "I wonder if that cart is anywhere useful now?";

/// Observation allowance for points UI & cart arrival after scripted delays.
const UI_WINDOW: u64 = 32;
/// hauntedmine_points.rs2:33–50,100–127: p_delay(0,2,0,0,4), each inclusive.
const CART_TICKS: u64 = 11;

#[derive(Clone, Copy)]
struct Site {
    id: i32,
    tile: WorldTile,
}

const fn site(id: i32, x: i32, z: i32) -> Site {
    Site {
        id,
        tile: WorldTile { x, z, level: 0 },
    }
}

const CHECK: Site = site(4949, 2769, 4522);

/// hauntedmine_points.rs2:6–30,130–148. Each pair is (required, opposite), not (zero, one).
const POINTS: [(i32, i32, i32, Site); 5] = [
    (11695, 4912, 4914, site(4950, 2785, 4517)),
    (11696, 4912, 4914, site(4951, 2784, 4517)),
    (11697, 4915, 4913, site(4952, 2786, 4517)),
    (11698, 4914, 4912, site(4953, 2786, 4515)),
    (11701, 4915, 4913, site(4956, 2769, 4533)),
];

fn mismatches(models: [Option<i32>; 5]) -> Result<u8, ActionError> {
    let mut mask = 0;
    for (i, (component, wanted, opposite, _)) in POINTS.iter().copied().enumerate() {
        match models[i] {
            Some(id) if id == wanted => (),
            Some(id) if id == opposite => mask |= 1 << i,
            value => {
                return Err(ActionError::Blocked(
                    format!("Haunted Mine: unexpected model {value:?} on component {component}")
                        .into(),
                ))
            }
        }
    }
    Ok(mask)
}

fn board(snapshot: &SnapshotView<'_>) -> Result<u8, ActionError> {
    let widgets = snapshot
        .widgets()
        .ok_or_else(|| blocked("Points widgets unavailable"))?;
    let rows = widgets.value.iter().filter(|row| {
        row.root == WidgetRoot::Main && row.root_component_id == PANEL && !row.hidden
    });
    let mut models = [None; POINTS.len()];
    for row in rows {
        if let Some(i) = POINTS.iter().position(|p| p.0 == row.component_id) {
            models[i] = Some(row.model_id);
        }
    }
    mismatches(models)
}

pub(super) fn blocked(message: &'static str) -> ActionError {
    ActionError::Blocked(message.into())
}

pub(super) fn page(snapshot: &SnapshotView<'_>, text: &str) -> bool {
    snapshot
        .chat_modal()
        .is_some_and(|chat| chat.value.root >= 0 && chat_page_matches(chat.value.texts, text))
}

pub(super) fn message(snapshot: &SnapshotView<'_>, since: i32, text: &str) -> bool {
    let Some(lines) = snapshot.chat_lines(since) else {
        return false;
    };
    let mut recent = lines.value.iter();
    recent.any(|line| line.text.contains(text))
}

pub(super) fn drain(
    drive: &mut DialogueDrive,
    tick: &mut NativeTick<'_>,
) -> Result<StepPoll, ActionError> {
    match drive.poll(tick.actions, &mut tick.cx) {
        DialoguePoll::Working => Ok(idle()),
        DialoguePoll::Done => Ok(StepPoll::Done),
        DialoguePoll::TimedOut => Err(blocked("Haunted Mine dialogue did not finish")),
    }
}

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Inspect,
    Reset,
    Read,
    Closing,
    Pull,
    ConfirmPull,
    Verify,
    Arrival,
    Reopened,
    Finish,
}

#[derive(Default)]
pub struct HauntedMinePointsExec {
    phase: Phase,
    approach: ApproachState,
    emit: PendingEmit,
    remaining: u8,
    since: i32,
    deadline: Option<u64>,
}

impl HauntedMinePointsExec {
    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            if self.emit.poll(tick.actions, &mut tick.cx) == Some(false) {
                return Err(blocked("Haunted Mine points interaction rejected"));
            }
            return Ok(idle());
        }
        if self
            .deadline
            .is_some_and(|end| tick.cx.evidence().tick > end)
        {
            return Err(blocked(
                "Haunted Mine points: expected server response did not arrive",
            ));
        }
        self.advance(tick, opts)
    }

    fn advance(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        match self.phase {
            Phase::Inspect => self.inspect(tick, opts),
            Phase::Read | Phase::Verify => self.read(tick),
            Phase::Reset | Phase::Closing | Phase::Finish => self.closed(tick),
            Phase::Pull => self.pull(tick, opts),
            Phase::ConfirmPull => self.confirm_pull(tick),
            Phase::Arrival => self.arrival(tick),
            Phase::Reopened => self.reopened(tick),
        }
    }

    fn send(
        &mut self,
        tick: &mut NativeTick<'_>,
        req: InteractReq,
        next: Phase,
    ) -> Result<StepPoll, ActionError> {
        if !self.emit.send(tick.actions, &mut tick.cx, req) {
            return Err(blocked("Could not dispatch Haunted Mine interaction"));
        }
        self.phase = next;
        let delay = if matches!(next, Phase::Arrival) {
            CART_TICKS
        } else {
            0
        };
        self.deadline = Some(tick.cx.evidence().tick + delay + UI_WINDOW);
        Ok(idle())
    }

    fn inspect(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        match tick.cx.snapshot().main_modal().map(|m| m.value.root) {
            Some(PANEL) => self.send(tick, InteractReq::CloseModal, Phase::Reset),
            Some(-1) => self.click(tick, opts, CHECK, Phase::Read),
            None => Ok(idle()),
            _ => Err(blocked("Another interface obscures the points controls")),
        }
    }

    fn click(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
        target: Site,
        next: Phase,
    ) -> Result<StepPoll, ActionError> {
        let goal = ApproachGoal {
            tile: Some(target.tile),
            radius: 1,
            require_reach: true,
            loc_id: Some(target.id),
        };
        if !poll_approach(&mut self.approach, goal, tick.actions, &mut tick.cx, opts)? {
            return Ok(idle());
        }
        let action = if target.id == CHECK.id {
            "Check"
        } else {
            "Pull"
        };
        let snap = tick.cx.snapshot();
        let loc = find_nearest_loc(
            &snap,
            None,
            Some(target.id),
            None,
            Some(action),
            Some(target.tile),
        );
        if loc.is_none_or(|row| row.tile != target.tile) {
            return Err(blocked("Expected Haunted Mine control is not present"));
        }
        self.since = latest_chat_seq(&snap);
        self.approach.reset();
        let req = InteractReq::Loc {
            id: Some(target.id),
            x: target.tile.x,
            z: target.tile.z,
            level: target.tile.level,
            action: action.to_owned(),
        };
        self.send(tick, req, next)
    }

    fn read(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        if snap.main_modal().is_none_or(|m| m.value.root != PANEL) {
            return Ok(idle());
        }
        let mask = board(&snap)?;
        if matches!(self.phase, Phase::Read) {
            self.remaining = mask;
            return self.send(tick, InteractReq::CloseModal, Phase::Closing);
        }
        if mask != 0 {
            return Err(blocked(
                "Points changed during verification; cart not started",
            ));
        }
        self.since = latest_chat_seq(&snap);
        self.send(
            tick,
            InteractReq::IfButton {
                component_id: START,
            },
            Phase::Arrival,
        )
    }

    fn closed(&mut self, tick: &NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if tick
            .cx
            .snapshot()
            .main_modal()
            .is_none_or(|m| m.value.root != -1)
        {
            return Ok(idle());
        }
        if matches!(self.phase, Phase::Finish) {
            return Ok(StepPoll::Done);
        }
        self.deadline = None;
        self.phase = if matches!(self.phase, Phase::Reset) {
            Phase::Inspect
        } else {
            Phase::Pull
        };
        Ok(idle())
    }

    fn pull(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.remaining == 0 {
            return self.click(tick, opts, CHECK, Phase::Verify);
        }
        let target = POINTS[self.remaining.trailing_zeros() as usize].3;
        self.click(tick, opts, target, Phase::ConfirmPull)
    }

    fn confirm_pull(&mut self, tick: &NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if message(
            &tick.cx.snapshot(),
            self.since,
            "The old points creak into place",
        ) {
            self.remaining &= self.remaining - 1;
            self.deadline = None;
            self.phase = Phase::Pull;
        }
        Ok(idle())
    }

    fn arrival(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        if message(&snap, self.since, "mine cart seems to have sunk") {
            return Err(blocked("Cart sank; reload the glowing fungus"));
        }
        if message(&snap, self.since, "come right back to where it started") {
            return Err(blocked("Loaded cart returned to the sender"));
        }
        if !page(&snap, ARRIVAL) {
            return Ok(idle());
        }
        let component_id = snap.chat_continue().map(|c| c.value).filter(|id| *id >= 0);
        match component_id {
            Some(_) => self.send(
                tick,
                InteractReq::ContinueDialog { component_id },
                Phase::Reopened,
            ),
            None => Ok(idle()),
        }
    }

    fn reopened(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        if chat_is_open(&snap) || snap.main_modal().is_none_or(|m| m.value.root != PANEL) {
            return Ok(idle());
        }
        self.send(tick, InteractReq::CloseModal, Phase::Finish)
    }
}

#[derive(Default)]
pub struct HauntedMineCartWaitExec {
    wait_north: bool,
    prev_z: Option<i32>,
    start_tick: Option<u64>,
}

fn find_mine_cart_z(snap: &SnapshotView<'_>) -> Option<i32> {
    snap.npcs()?
        .value
        .iter()
        .find(|npc| {
            npc.tile.level == 0
                && npc.tile.x == 2727
                && (4490..=4510).contains(&npc.tile.z)
                && npc.name.as_deref() == Some("Mine cart")
        })
        .map(|npc| npc.tile.z)
}

impl HauntedMineCartWaitExec {
    pub fn from_args(args: &serde_json::Value) -> Self {
        let wait_north = args.get("dir").and_then(|v| v.as_str()) == Some("north");
        Self {
            wait_north,
            prev_z: None,
            start_tick: None,
        }
    }

    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(now);
        if now.saturating_sub(start) >= 90 {
            return Ok(StepPoll::Done);
        }
        let snap = tick.cx.snapshot();
        if let Some(z) = find_mine_cart_z(&snap) {
            let ready = if self.wait_north {
                self.prev_z.is_some_and(|prev| z > prev) && z >= 4498
            } else {
                self.prev_z.is_some_and(|prev| z < prev) && z <= 4501
            };
            self.prev_z = Some(z);
            if ready {
                return Ok(StepPoll::Done);
            }
        }
        Ok(idle())
    }
}
