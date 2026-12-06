//! The guarded-encounter and key-keeper arms: the two clue fights, handed to
//! the shared combat driver through one delegation each.

use super::*;
use crate::combat::{
    AbortReason, Allowances, CombatEnd, CombatReport, CombatRequest, Fallback, IntruderPolicy,
    Pick, PrayerMode, PrepReadiness, Style, StyleKits, SwitchPolicy, Tactic, Target, Unprotected,
};
use crate::native::ActionError;
use api::WorldTile;
use std::sync::Arc;

/// The selected key-keeper step an identified membership row owns: the
/// `talk_key.keys` row whose own id is the row's, or `None` when the row is not
/// a key-hunt membership.
///
/// A sibling of `talk_step` and never a fold into it: the two families publish
/// different ids, so a talk step is never hunted and a keeper is never
/// Talked-to. The held clue stays the riddle the landed identify returned — the
/// key is not membership — and the row's own `key_id`, `keeper` and `spawn` are
/// what the arm reads.
pub(super) fn key_step(selected: Option<&SelectedGameData>, id: i32) -> Option<&TalkKeyKeyRow> {
    selected?.talk_key()?.keys.iter().find(|key| key.id == id)
}

/// The packed npc type one key-keeper row names: that keeper's own id and the
/// display name the posted npc page carries beside it, and nothing else.
///
/// Only a `type` matcher is one npc. A `category` or a bare `name` keeper
/// matches many and carries no packed id, so those rows have no type here and
/// stay idle rather than hunting the nearest anything. The matcher's own script
/// alias is never part of this identity — the posted page carries no alias at
/// all — and it is never substituted for the display name the verb carries.
pub(super) fn keeper_type(keeper: &TalkKeyKeeper) -> Option<(i32, &str)> {
    let id = keeper.id?;
    let name = keeper.name.as_deref().filter(|name| !name.is_empty())?;
    (keeper.kind == KEEPER_TYPE).then_some((id, name))
}

/// Verb `encounter`: guardian (wizard) or keeper (key NPC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encounter {
    Guardian,
    Keeper,
}

/// One combat hand-off. The only reader of the verb's fields, and the only
/// place the guardian/keeper radii live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub(crate) id: u32,
    pub(crate) npc_type: i32,
    stand: Tile,
    encounter: Encounter,
}

impl Delegation {
    pub const fn id(&self) -> u32 {
        self.id
    }

    pub const fn npc_type(&self) -> i32 {
        self.npc_type
    }

    pub fn parse(verb: &Value) -> Option<Self> {
        if verb.get("kind").and_then(Value::as_str) != Some("combat") {
            return None;
        }
        let id = verb
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok())?;
        if id == 0 {
            return None;
        }
        let npc_type = posted_i32(verb, "npc_type")?;
        let stand = verb.get("stand")?;
        let stand = Tile {
            x: posted_i32(stand, "x")?,
            z: posted_i32(stand, "z")?,
            level: posted_i32(stand, "level")?,
        };
        let encounter = match verb.get("encounter").and_then(Value::as_str)? {
            "guardian" => Encounter::Guardian,
            "keeper" => Encounter::Keeper,
            _ => return None,
        };
        Some(Self {
            id,
            npc_type,
            stand,
            encounter,
        })
    }

    pub fn request(&self) -> CombatRequest {
        let (engage_radius, lost_radius) = match self.encounter {
            Encounter::Guardian => (GUARDIAN_RADIUS as u8, GUARDIAN_RADIUS as u8),
            Encounter::Keeper => (ARRIVE_RADIUS as u8, GUARDIAN_RADIUS as u8),
        };
        CombatRequest {
            target: Target::Npc {
                types: Arc::from([self.npc_type]),
                pick: Pick::Nearest,
                not_targeting_others: true,
            },
            tactic: Tactic::Open,
            style: Style::Melee,
            melee_mode: None,
            ranged_style: Default::default(),
            kits: StyleKits::default(),
            switch: SwitchPolicy::default(),
            spells: None,
            fallback_spells: false,
            stand: Some(WorldTile {
                x: self.stand.x,
                z: self.stand.z,
                level: self.stand.level,
            }),
            search_bounds: None,
            cross: None,
            engage_radius,
            lost_radius,
            budget_ticks: 500,
            allow: Allowances::default(),
            fallback: Fallback::Abort,
            intruder: IntruderPolicy::default(),
            retaliate: true,
            prayer_mode: PrayerMode::Hold,
            until_ticks: 0,
            pvp: false,
            escape_reserve: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum OutcomeEnd {
    Killed = 0,
    TargetGone = 1,
    NoTarget = 2,
    Died = 3,
    Budget = 4,
    Aborted = 5,
    Cancelled = 6,
    UserInput = 7,
    Failed = 8,
}

const REASON_NONE: u8 = 0;
const REASON_NO_FOOD: u8 = 1;
const REASON_DRAGONFIRE: u8 = 2;
const REASON_NO_AMMO: u8 = 3;
const REASON_NO_RUNES: u8 = 4;
const REASON_UNATTACKABLE: u8 = 5;
const REASON_PREP_FAILED: u8 = 6;
const REASON_UNRESPONSIVE: u8 = 7;
const REASON_RETREATED: u8 = 8;
const REASON_RETREAT_FAILED: u8 = 9;
const REASON_SAFESPOT_BROKEN: u8 = 10;
const REASON_PREP_COMBAT_ROOT_MISSING: u8 = 11;
const REASON_PREP_COMBAT_ROOT_WRONG: u8 = 12;
const REASON_PREP_STYLE_ECHO_MISSING: u8 = 13;

/// Compact combat report for one delegation. Built by the driver's host from
/// `Poll::Ready`; the machine only reads the typed fields, never a JSON page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    id: u32,
    engaged_type: i32,
    ticks: u16,
    end: OutcomeEnd,
    reason: u8,
}

const _: () = assert!(std::mem::size_of::<Outcome>() <= 24);

impl Outcome {
    pub fn from_poll(id: u32, result: Result<CombatReport, ActionError>) -> Self {
        match result {
            Ok(report) => Self::from_report(id, report),
            Err(ActionError::Cancelled | ActionError::Stale) => Self::cancelled(id),
            Err(ActionError::UserInput) => Self::user_input(id),
            Err(_) => Self::failed(id),
        }
    }

    pub(crate) fn from_report(id: u32, report: CombatReport) -> Self {
        let (end, reason) = match report.end {
            CombatEnd::Killed => (OutcomeEnd::Killed, REASON_NONE),
            CombatEnd::TargetGone => (OutcomeEnd::TargetGone, REASON_NONE),
            CombatEnd::NoTarget => (OutcomeEnd::NoTarget, REASON_NONE),
            CombatEnd::Died => (OutcomeEnd::Died, REASON_NONE),
            CombatEnd::Budget => (OutcomeEnd::Budget, REASON_NONE),
            CombatEnd::Aborted(reason) => (OutcomeEnd::Aborted, abort_reason(reason)),
        };
        Self {
            id,
            engaged_type: report.engaged_npc_type,
            ticks: report.ticks,
            end,
            reason,
        }
    }

    pub fn cancelled(id: u32) -> Self {
        Self {
            id,
            engaged_type: -1,
            ticks: 0,
            end: OutcomeEnd::Cancelled,
            reason: REASON_NONE,
        }
    }

    pub(crate) fn user_input(id: u32) -> Self {
        Self {
            id,
            engaged_type: -1,
            ticks: 0,
            end: OutcomeEnd::UserInput,
            reason: REASON_NONE,
        }
    }

    pub fn failed(id: u32) -> Self {
        Self {
            id,
            engaged_type: -1,
            ticks: 0,
            end: OutcomeEnd::Failed,
            reason: REASON_NONE,
        }
    }

    fn end_str(self) -> &'static str {
        match self.end {
            OutcomeEnd::Killed => "killed",
            OutcomeEnd::TargetGone => "target_gone",
            OutcomeEnd::NoTarget => "no_target",
            OutcomeEnd::Died => "died",
            OutcomeEnd::Budget => "budget",
            OutcomeEnd::Aborted => "aborted",
            OutcomeEnd::Cancelled => "cancelled",
            OutcomeEnd::UserInput => "user_input",
            OutcomeEnd::Failed => "failed",
        }
    }

    fn reason_str(self) -> Option<&'static str> {
        REASON_LABELS
            .iter()
            .find(|(code, _)| *code == self.reason)
            .map(|(_, label)| *label)
    }
}

/// The label the driver report carries for each abort reason code.
const REASON_LABELS: [(u8, &str); 13] = [
    (REASON_NO_FOOD, "no_food"),
    (REASON_DRAGONFIRE, "dragonfire"),
    (REASON_NO_AMMO, "no_ammo"),
    (REASON_NO_RUNES, "no_runes"),
    (REASON_UNATTACKABLE, "unattackable"),
    (REASON_PREP_FAILED, "prep_failed"),
    (
        REASON_PREP_COMBAT_ROOT_MISSING,
        "prep-readiness:combat-root-missing",
    ),
    (
        REASON_PREP_COMBAT_ROOT_WRONG,
        "prep-readiness:combat-root-wrong",
    ),
    (
        REASON_PREP_STYLE_ECHO_MISSING,
        "prep-readiness:style-echo-missing",
    ),
    (REASON_UNRESPONSIVE, "unresponsive"),
    (REASON_RETREATED, "retreated"),
    (REASON_RETREAT_FAILED, "retreat_failed"),
    (REASON_SAFESPOT_BROKEN, "safespot_broken"),
];

fn abort_reason(reason: AbortReason) -> u8 {
    match reason {
        AbortReason::Unprotected(unprotected) => unprotected_reason(unprotected),
        // A player intruder that stops being attackable, or an NPC that
        // single-way combat will not let the bot attack, ends the fight like
        // any target that cannot be attacked.
        AbortReason::Unattackable | AbortReason::PvpRefused(_) | AbortReason::SingleWayBlocked => {
            REASON_UNATTACKABLE
        }
        AbortReason::PrepFailed(_) => REASON_PREP_FAILED,
        AbortReason::PrepReadiness(readiness) => prep_readiness_reason(readiness),
        AbortReason::Unresponsive => REASON_UNRESPONSIVE,
        AbortReason::Retreated => REASON_RETREATED,
        AbortReason::RetreatFailed => REASON_RETREAT_FAILED,
        AbortReason::SafespotBroken => REASON_SAFESPOT_BROKEN,
    }
}

fn unprotected_reason(reason: Unprotected) -> u8 {
    match reason {
        Unprotected::NoFood => REASON_NO_FOOD,
        Unprotected::Dragonfire => REASON_DRAGONFIRE,
        Unprotected::NoAmmo => REASON_NO_AMMO,
        Unprotected::NoRunes => REASON_NO_RUNES,
    }
}

fn prep_readiness_reason(readiness: PrepReadiness) -> u8 {
    match readiness {
        PrepReadiness::CombatRootMissing => REASON_PREP_COMBAT_ROOT_MISSING,
        PrepReadiness::CombatRootWrong => REASON_PREP_COMBAT_ROOT_WRONG,
        PrepReadiness::StyleEchoMissing => REASON_PREP_STYLE_ECHO_MISSING,
    }
}

/// The driver's own report for this token's live delegation, when this pass
/// carried one.
fn combat_report(combat: Option<&Outcome>, id: u32) -> Option<&Outcome> {
    combat.filter(|report| report.id == id)
}

/// The `combat-…` abort reason a driver report carries, the same string the
/// failed verb path always named.
fn aborted_combat(report: &Outcome) -> String {
    format!("combat-{}", report.reason_str().unwrap_or("failed"))
}

/// The npc id the selected npc table gives the named config, when it lists one.
fn named_npc_id(selected: Option<&SelectedGameData>, config: &str) -> Option<i32> {
    let facts = selected?.npc_names()?;
    facts
        .rows
        .iter()
        .find(|npc| npc.config == config)
        .map(|npc| npc.id)
}

impl ClueRuntime {
    /// One helper, read by both delegating arms before anything moves.
    fn driver_gate(&mut self, input: &Value) -> Option<Value> {
        if input.get("combat_driver").and_then(Value::as_bool) == Some(true) {
            None
        } else {
            Some(self.abandoned())
        }
    }

    fn alloc_delegation(&mut self) -> u32 {
        self.next_delegation = self.next_delegation.saturating_add(1);
        if self.next_delegation == 0 {
            self.next_delegation = 1;
        }
        self.next_delegation
    }

    fn guardian_id(
        &mut self,
        row: &TrailMembershipRow,
        selected: Option<&SelectedGameData>,
    ) -> Option<i32> {
        let alias = row
            .params
            .iter()
            .find(|param| param.key == "trail_guardian")
            .map(|param| param.value.as_str())?;
        let slot = match alias {
            "trail_hard" => &mut self.hard_guardian,
            "trail_hard2" => &mut self.hard2_guardian,
            _ => return None,
        };
        if *slot == 0 {
            *slot = named_npc_id(selected, alias).unwrap_or(-1);
        }
        (*slot > 0).then_some(*slot)
    }

    fn combat_verb(&self, id: u32, npc_type: i32, stand: Tile, encounter: Encounter) -> Value {
        json!({
            "kind": "combat",
            "token": self.token,
            "id": id,
            "npc_type": npc_type,
            "stand": { "x": stand.x, "z": stand.z, "level": stand.level },
            "encounter": match encounter {
                Encounter::Guardian => "guardian",
                Encounter::Keeper => "keeper",
            },
        })
    }

    /// `Steady` on an identified guarded row: the first Dig, the fight, or the
    /// post-kill redig.
    pub(super) fn guarded(
        &mut self,
        row: &TrailMembershipRow,
        tile: Tile,
        input: &Value,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        if let Some(abandon) = self.driver_gate(input) {
            return abandon;
        }
        if self.guardian.is_none() {
            return self.spawn(tile, pages);
        }
        if self.guardian.as_ref().is_some_and(|g| g.post_kill) {
            return self.dig(tile, pages);
        }
        self.fight(row, tile, pages, selected, combat)
    }

    /// The guarded row's first Dig: the landed walk-then-Dig of the sibling
    /// unguarded arm, and the verb that spawns the wizard.
    pub(super) fn spawn(&mut self, tile: Tile, pages: &dyn Pages) -> Value {
        match arrival(tile, pages) {
            Arrival::Unknown => self.emit("wait"),
            Arrival::Walking => self.walk(tile, None),
            Arrival::Arrived if !spade_posted(pages) => self.emit(SUPPLIES_NEEDED),
            Arrival::Arrived => {
                self.guardian = Some(Guardian {
                    delegation: None,
                    post_kill: false,
                    lost_since: None,
                });
                self.dig_verb()
            }
        }
    }

    /// Observe the spawn and hand the fight to the driver, or resume from a
    /// combat report. The machine never emits `npc` Attack or `if-button`.
    fn fight(
        &mut self,
        row: &TrailMembershipRow,
        tile: Tile,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        if let Some(id) = self.guardian.as_ref().and_then(|g| g.delegation) {
            if let Some(report) = combat_report(combat, id) {
                return self.apply_guardian_report(report, tile, pages, selected, row);
            }
            return self.emit("wait");
        }
        self.observe_guardian(row, tile, pages, selected)
    }

    fn apply_guardian_report(
        &mut self,
        report: &Outcome,
        tile: Tile,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        row: &TrailMembershipRow,
    ) -> Value {
        match report.end_str() {
            "killed" => {
                self.kill();
                self.dig(tile, pages)
            }
            "died" => self.dead(),
            "target_gone" | "no_target" => self.ended(GUARDIAN_LOST),
            "budget" => self.aborted("combat-budget"),
            "aborted" => self.aborted(&aborted_combat(report)),
            "failed" => self.aborted("combat-failed"),
            "cancelled" | "user_input" => {
                if let Some(guardian) = self.guardian.as_mut() {
                    guardian.delegation = None;
                    if guardian.lost_since.is_none() {
                        guardian.lost_since = Some(self.clock.now());
                    }
                }
                self.observe_guardian(row, tile, pages, selected)
            }
            _ => self.emit("wait"),
        }
    }
    fn observe_guardian(
        &mut self,
        row: &TrailMembershipRow,
        tile: Tile,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
    ) -> Value {
        let Some(npc_type) = self.guardian_id(row, selected) else {
            return self.emit("wait");
        };
        if !pages.has_npcs() {
            return self.guardian_missing();
        }
        if pick_npc(
            Some(npc_type),
            guardian_names(row),
            pages,
            pages.self_slot(),
            pages.here(),
        )
        .is_none()
        {
            return self.guardian_missing();
        }
        let id = self.alloc_delegation();
        if let Some(guardian) = self.guardian.as_mut() {
            guardian.delegation = Some(id);
            guardian.lost_since = None;
        }
        self.combat_verb(id, npc_type, tile, Encounter::Guardian)
    }

    fn guardian_missing(&mut self) -> Value {
        let now = self.clock.now();
        let expired = self
            .guardian
            .as_ref()
            .and_then(|g| g.lost_since)
            .is_some_and(|since| {
                now.saturating_duration_since(since) >= Duration::from_millis(KILL_GRACE_MS)
            });
        if expired {
            self.ended(GUARDIAN_LOST)
        } else {
            self.emit("wait")
        }
    }

    /// The kill was reported: drop the delegation and redig.
    pub(super) fn kill(&mut self) {
        if let Some(guardian) = self.guardian.as_mut() {
            guardian.delegation = None;
            guardian.post_kill = true;
            guardian.lost_since = None;
        }
    }

    /// The key row this call walks to, with its tile and its keeper's type. A
    /// held key, an unpublished spawn or a keeper with no type waits.
    fn keeper_walk<'a>(
        selected: Option<&'a SelectedGameData>,
        row: &TrailMembershipRow,
        pages: &dyn Pages,
    ) -> Option<(&'a TalkKeyKeyRow, Tile, i32, &'a str)> {
        let key = key_step(selected, row.id)?;
        if holds(pages, key.key_id) {
            return None;
        }
        let spawn = key.spawn.as_ref()?;
        let (keeper_id, keeper_name) = keeper_type(&key.keeper)?;
        let tile = Tile {
            x: spawn.x,
            z: spawn.z,
            level: spawn.plane,
        };
        Some((key, tile, keeper_id, keeper_name))
    }

    /// `Steady` on an identified key-keeper row: walk, delegate the fight,
    /// then Take the key.
    pub(super) fn keys(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        let Some((key, tile, keeper_id, keeper_name)) = Self::keeper_walk(selected, row, pages)
        else {
            return self.emit("wait");
        };
        if let Some(abandon) = self.driver_gate(input) {
            return abandon;
        }
        if let Some(id) = self.keeper.as_ref().and_then(|keeper| keeper.delegation) {
            if let Some(early) = self.keeper_delegation(combat, id) {
                return early;
            }
        }
        let after_kill = self.keeper.as_ref().is_some_and(|keeper| keeper.post_kill);
        match arrival(tile, pages) {
            Arrival::Unknown => self.emit("wait"),
            Arrival::Walking => self.walk(tile, None),
            Arrival::Arrived if after_kill => self.take_key(pages, key.key_id, tile),
            Arrival::Arrived => self.delegate_keeper(pages, keeper_id, keeper_name, tile),
        }
    }

    /// The keeper's live delegation, read from this pass's driver report. `None`
    /// is the killed report: the fight is over and the walk carries on.
    fn keeper_delegation(&mut self, combat: Option<&Outcome>, id: u32) -> Option<Value> {
        let Some(report) = combat_report(combat, id) else {
            return Some(self.emit("wait"));
        };
        match report.end_str() {
            "killed" => {
                if let Some(keeper) = self.keeper.as_mut() {
                    keeper.delegation = None;
                    keeper.post_kill = true;
                }
                None
            }
            "died" => Some(self.dead()),
            "target_gone" | "no_target" | "cancelled" | "user_input" => {
                if let Some(keeper) = self.keeper.as_mut() {
                    keeper.delegation = None;
                }
                Some(self.emit("wait"))
            }
            "budget" => Some(self.aborted("combat-budget")),
            "aborted" => Some(self.aborted(&aborted_combat(report))),
            "failed" => Some(self.aborted("combat-failed")),
            _ => Some(self.emit("wait")),
        }
    }

    /// The keeper is dead and dropped its key: take the key once the pack has room.
    fn take_key(&self, pages: &dyn Pages, key_id: i32, tile: Tile) -> Value {
        match pick_key(pages, key_id, tile) {
            Some(drop) => {
                let Some(size) = pages.inv_size() else {
                    return self.emit("wait");
                };
                if occupied(pages) >= i64::from(size) {
                    return self.emit("wait");
                }
                json!({
                    "kind": "obj",
                    "token": self.token,
                    "x": drop.tile.x,
                    "z": drop.tile.z,
                    "level": drop.tile.level,
                    "id": drop.id,
                    "name": drop.name,
                    "action": TAKE,
                })
            }
            None => self.emit("wait"),
        }
    }

    /// The keeper stands on its tile with no kill yet: delegate the fight to the driver.
    fn delegate_keeper(
        &mut self,
        pages: &dyn Pages,
        keeper_id: i32,
        keeper_name: &str,
        tile: Tile,
    ) -> Value {
        if !pages.has_npcs() {
            return self.emit("wait");
        }
        match pick_keeper(keeper_id, keeper_name, pages, tile, pages.here()) {
            Some(_) => {
                let id = self.alloc_delegation();
                self.keeper = Some(Keeper {
                    delegation: Some(id),
                    post_kill: false,
                });
                self.combat_verb(id, keeper_id, tile, Encounter::Keeper)
            }
            None => self.emit("wait"),
        }
    }
}
