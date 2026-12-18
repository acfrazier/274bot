//! Live oracle for the random-event Guardian cells (`guardian_event_*`,
//! `guardian_skill_*`).
//!
//! A cell starts a real activity, then summons one random event through the
//! engine's own random-event machinery: the content's `::macro_event` debug
//! cheat for the general events, or the `::skill_macro_event` test cheat
//! (engine patch [`SKILL_EVENT_PATCH`]) that calls the content's own skill
//! spawn procs. The event is therefore a real event owned by the player.
//!
//! The fixture sends only that trigger. Everything after it is observed: the
//! host Guardian's hold (fed by the live pump), the player's tile, HP and
//! chat, the event NPC, and the activity's skill XP. Each cell names one
//! [`Oracle`]: the Guardian's documented behaviour for that event class
//! (`crates/host/src/random.rs`, `crates/host/src/random/guardian.rs` and the
//! Unreleased CHANGELOG "Random-event guardian" entry). Every cell also
//! requires no death, no failed-event teleport, a released hold and fresh
//! activity XP after the event resolved (the run continues).
//!
//! The judgement is a pure function of per-game-tick [`Frame`]s, so the oracle is
//! unit-tested in both directions without a client.

use api::random::{RandomEventIds, RandomKind};

mod detect;
mod episode;
mod frame;
mod judgement;

pub use episode::RandomEventEpisode;
pub(crate) use frame::Frame;

/// The engine test patch the skill-event cells need (repo-relative).
pub const SKILL_EVENT_PATCH: &str =
    "tools/engine-patches/289/0002-content-skill-macro-event-cheat.patch";

/// The content's busy reply to a debug cheat (`_test/scripts/engine/debug.rs2`
/// `[label,please_finish]`): the cheat did not run; send it again.
const BUSY_REPLY: &str = "Please finish what you are doing first.";
/// `player/scripts/death.rs2:27`.
pub(crate) const DEATH_MESSAGE: &str = "Oh dear you are dead!";
/// Genie lamp (`macro_genilamp`), the Guardian's `LAMP_OBJ`.
const LAMP_ID: i32 = RandomEventIds::DEFAULT.lamp_obj;
/// Strange box (`macro_cube`), the Guardian's `STRANGE_BOX_OBJ`.
const STRANGE_BOX_ID: i32 = RandomEventIds::DEFAULT.strange_box_obj;
/// The vault's default lamp skill (`vault` `default_lamp_skill`).
const STRENGTH_STAT: i32 = 2;
const HITPOINTS_STAT: i32 = 3;

/// Game ticks an installed `::skill_macro_event` takes to answer. The
/// debugproc answers on the game tick it runs (a busy player gets the busy reply
/// instead); silence means the engine has no such debugproc
/// (`ClientCheatHandler.ts` returns without a reply).
const ACK_TICKS: u32 = 10;
/// Game ticks from an accepted send to the event's first observable sign.
/// The general spawner adds the NPC on the same game tick
/// (`macro_events.rs2` `~macro_event_general_spawn`); the old man's trap
/// events teleport after `p_delay(1)`; the strange box arrives after two game ticks.
const ONSET_TICKS: u32 = 20;
/// Busy replies tolerated before the fixture gives up.
const MAX_SENDS: u32 = 20;
/// Game ticks the Guardian has to raise its hold once it can see the event:
/// it acts on the first fresh game tick that detects it (`guardian.rs`
/// `tick_with_live_policies`). Five allows for the NPC packet landing a game tick
/// after the targeting update.
const HOLD_RISE_TICKS: u32 = 5;
/// A dialogue event must be engaged (Talk-to, or the walk to range that
/// precedes it) within this many game ticks of the NPC appearing.
const DIALOG_ENGAGE_TICKS: u32 = 15;
/// The Load script must own the seeded box for this many observed game ticks
/// before native Guardian may claim it.
const STRANGE_BOX_SCRIPT_OWNED_TICKS: u32 = 5;
/// Game-tick deadline for the seeded box to be claimed, consumed and released.
const STRANGE_BOX_HANDOFF_TICKS: u32 = 80;
/// Tiles of path slack before a move toward the attacker's start counts as
/// walking back: a flee route around an obstacle may bend briefly.
const WALK_BACK_SLACK: i32 = 2;
/// Consecutive game ticks an event NPC must be absent before it counts as gone
/// (a view-edge flicker is not a despawn).
const GONE_TICKS: u32 = 3;
/// Game ticks from the end of a saved-Fight episode to the activity's next
/// fresh XP: the bound the Swarm cell uses for the flee's return and first
/// catch (`guardian_events.rs`).
pub(crate) const RESUME_TICKS: u32 = 120;
/// The longest a saved-Fight episode can run, in observed game ticks: the
/// onset window, the Guardian's whole-episode failure budget (an actor that
/// outlasts it is let go) and the activity's resumption after it.
pub(crate) const FIGHT_EPISODE_TICKS: u32 =
    ONSET_TICKS + api::random::EVADE_EPISODE_TICKS as u32 + RESUME_TICKS;
/// Game ticks of slack between the actor's first targeting and the start of
/// the Guardian's whole-episode clock, plus the ticks its hold takes to rise.
const BUDGET_SLACK_TICKS: u32 = HOLD_RISE_TICKS + 2;
/// A tile jump larger than this between two observed game ticks is a teleport.
/// The content's failed-event punishment (`[queue,macro_event_fail_teleport]`)
/// moves the player to a far random location.
const TELEPORT_TILES: i32 = 40;
/// Endure events: game ticks after the onset before the event counts as
/// survived, enough for the gas rock's four rolls and explosion
/// (`macro_event_gas.rs2`) and five whirlpool re-clicks.
const ENDURE_TICKS: u32 = 30;
/// Bounded trace of key events in the receipt.
const MAX_TRACE: usize = 160;

/// How the event appears in the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// `::macro_event <id>` (content `_test` cheat; ids from
    /// `macro_events.constant`: 1 swarm .. 8 maze).
    General(i32),
    /// `::skill_macro_event <id>` (engine patch [`SKILL_EVENT_PATCH`]).
    Skill(i32),
    /// The event item is seeded into the account before the Load script starts.
    Seeded,
}

impl Trigger {
    /// The chat command or seed description for this cell.
    pub fn command(self) -> String {
        match self {
            Self::General(id) => format!("~macro_event {id}"),
            Self::Skill(id) => format!("~skill_macro_event {id}"),
            Self::Seeded => "pre-seeded account state".to_string(),
        }
    }

    /// The patched cheat's answer prefix; `None` for built-in or seeded cases.
    fn ack_prefix(self) -> Option<String> {
        match self {
            Self::General(_) | Self::Seeded => None,
            Self::Skill(id) => Some(format!("skill_macro_event {id}:")),
        }
    }
}

/// What the Guardian is documented to do for the event's class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Oracle {
    /// Hostile event NPC (`EVADE_NAMES`): the hold rises, the bot flees past
    /// the NPC's content `maxrange + 1` from its start tile, never walks back
    /// toward it while it still targets the bot (hits or misses), and the
    /// hold is released only after the escape (`guardian.rs`
    /// `refresh_evade` / `step_evade`).
    Evade { npc: &'static str },
    /// Hostile event NPC under a saved Fight (one of the six listed events).
    /// The cell never gates on a chance outcome: it requires proof that the
    /// player targeted the exact actor and dealt damage (the actor's health
    /// bar falls), then accepts every end the product bounds, as long as the
    /// Guardian releases the hold and the activity resumes: the actor gone
    /// (killed or removed), the hand over to Flee after the fight (the bot
    /// leaves the chase range), or the Guardian's whole-episode failure
    /// budget with the actor still standing. Leaving the chase range before
    /// any attack means the Guardian fled instead of fighting.
    Fight { npc: &'static str },
    /// Talking event (`DIALOG_NAMES`): the Guardian walks to and talks to
    /// the NPC, drains the dialogue, the NPC leaves, the reward arrives.
    Dialog { npc: &'static str, reward: Reward },
    /// Strange plant: probe/Pick until the fruit is held.
    Pick,
    /// Strange box: open and answer the cube until the box is consumed.
    StrangeBox,
    /// The Load script owns the seeded box for an observed window, then
    /// native Guardian claims and solves that same box.
    StrangeBoxHandoff,
    /// Mime or Maze: solve the trap and come back.
    Trap(TrapKind),
    /// Lost pickaxe / axe head: take the head, reattach, re-wield.
    LostTool { tool_ids: &'static [i32] },
    /// Big fish knocks the fishing tool to the ground: take it back.
    LostGear { gear_id: i32 },
    /// No Guardian act is documented for this event (whirlpool, gas rock,
    /// ent): the bot must survive it, keep its tool and keep working.
    Endure { tool_ids: &'static [i32] },
}

/// The dialogue event's content reward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reward {
    /// Genie: a lamp, then the Guardian's lamp auto rubs it (vault default
    /// on, skill Strength).
    Lamp,
    /// Any of these item ids arrives (drunken dwarf: kebab or beer).
    AnyOf(&'static [i32]),
    /// Some new item arrives (mysterious old man's random present).
    NewItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapKind {
    Mime,
    Maze,
}

impl TrapKind {
    fn kind(self) -> RandomKind {
        match self {
            Self::Mime => RandomKind::Mime,
            Self::Maze => RandomKind::Maze,
        }
    }
}

/// One live cell's event definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandomEventCell {
    /// Display name of the event.
    pub event: &'static str,
    pub trigger: Trigger,
    pub oracle: Oracle,
    /// The activity's stat: fresh XP after the event proves the run goes on.
    pub skill: i32,
}

/// The oracle's answer for one observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pending,
    Pass,
    Fail(String),
    /// The engine lacks the test patch the trigger needs.
    Unavailable(String),
}

/// The NPC name an oracle tracks, if it tracks one.
fn event_npc_name(oracle: Oracle) -> Option<&'static str> {
    match oracle {
        Oracle::Evade { npc } | Oracle::Fight { npc } | Oracle::Dialog { npc, .. } => Some(npc),
        Oracle::Pick => Some("Strange plant"),
        _ => None,
    }
}

fn cheb(a: (i32, i32), b: (i32, i32)) -> i32 {
    (a.0 - b.0).abs().max((a.1 - b.1).abs())
}

/// The engine's chase stop for an op-trigger NPC: Chebyshev distance from
/// the NPC's start past `maxrange + 1`, or the corner exactly at
/// `maxrange + 1` (`engine/src/engine/entity/Npc.ts:661-670`).
fn outside_chase_range(player: (i32, i32), start: (i32, i32), maxrange: i32) -> bool {
    let dx = (player.0 - start.0).abs();
    let dz = (player.1 - start.1).abs();
    let stop = maxrange + 1;
    dx.max(dz) > stop || (dx == stop && dz == stop)
}

/// The latched hostile NPC.
#[derive(Debug, Clone, Copy)]
struct Attacker {
    index: usize,
    type_id: Option<usize>,
    start: (i32, i32),
    maxrange: Option<i32>,
}
