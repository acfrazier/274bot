use super::super::arbiter;
use super::super::frame::Frame;
use super::super::request::{ActorKind, ActorRef};
use super::super::tables::{CombatStat, CombatTables, PotionKind, StyleMask};
use super::super::threats::{ProjectileFamily, StyleObs, ThreatSet};
use api::condition::PoisonState;
use api::snapshot::{ItemView, QuestListStatus, QuestStatusView, StatView, VarpView, WorldTile};

mod capture;
mod equipment;
mod flags;
mod inventory;
mod live;

/// The session debt facts a risk capture reads from its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskDebt {
    pub poison: PoisonState,
    pub off_debt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Survivable,
    Unsurvivable,
    Unknown(UnknownWhy),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UnknownWhy {
    /// An engaged zone's kind is outside the bounded risk model, for this class.
    #[error("unsupported risk kind: {0:?}")]
    Kind(super::UnknownKind),
    #[error("already-engaged threat is unsupported")]
    AlreadyEngaged,
    #[error("zone facts are unavailable")]
    NoZoneTable,
    #[error("required combat facts are unavailable")]
    MissingFacts,
    #[error("mixed survival food is not supported by the current sizing model")]
    MixedFood,
    #[error("carried survival food has unsupported eating timing")]
    UnsupportedFood,
    #[error("player input is locked")]
    InputLock,
    #[error("selected poison facts are missing or invalid")]
    Poison,
    #[error("risk model bounds were exceeded")]
    Overflow,
    /// The route, plan, zone key or exemption belongs to another nav pack,
    /// or names a row this pack does not have (`nav_planner::contract` refused it).
    #[error("navigation identities do not match")]
    NavIdentity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Melee,
    Ranged,
    Unknown,
}

impl From<Style> for super::super::threats::StyleObs {
    fn from(style: Style) -> Self {
        match style {
            Style::Melee => Self::Melee,
            Style::Ranged => Self::Ranged,
            Style::Unknown => Self::Unknown,
        }
    }
}

/// A copied live threat row. `u16::MAX` means there is no attributed pending
/// impact; `due()` keeps the sentinel out of callers' tick arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveRow {
    pub actor: ActorRef,
    pub ident: i32,
    pub max_hit: u8,
    pub rate: u8,
    pub due_tick: u16,
}

impl LiveRow {
    const EMPTY: Self = Self {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 0,
        },
        ident: -1,
        max_hit: 0,
        rate: 0,
        due_tick: u16::MAX,
    };

    #[inline]
    pub const fn due(self) -> Option<u16> {
        if self.due_tick == u16::MAX {
            None
        } else {
            Some(self.due_tick)
        }
    }
}

/// The fixed, copied inputs to one route estimate. No view rows or references
/// escape the capture call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskInput {
    pub pos: WorldTile,
    pub live: [LiveRow; 4],
    pub food_ids: [i32; 6],
    pub food_counts: [u8; 6],
    pub poison: PoisonState,
    pub tick: u16,
    /// Food-only run prefix covered by the observed energy and carried weight.
    pub run_ticks: u16,
    pub hp: u8,
    pub hp_max: u8,
    pub prayer: u8,
    pub prayer_base: u8,
    pub combat: Option<u8>,
    pub doses_prayer: u8,
    pub live_len: u8,
    pub food_len: u8,
    pub free_slots: u8,
    pub defence: u8,
    pub worn_defence: [i16; 4],
    pub style_def: u8,
    pub active_protect: Style,
    flags: u16,
}

const MAP_MEMBERS: u16 = 1 << 0;
const RUN: u16 = 1 << 1;
const OTHER_PRAYERS_ON: u16 = 1 << 2;
const OFF_DEBT: u16 = 1 << 3;
const WORN_SHIELD: u16 = 1 << 4;
const MORE_FOOD: u16 = 1 << 5;
const MISSING_FACTS: u16 = 1 << 6;
const UNATTRIBUTED: u16 = 1 << 7;
const INPUT_LOCKED: u16 = 1 << 8;
const OVERFLOW: u16 = 1 << 9;
const WORN_RECOIL_RING: u16 = 1 << 10;
/// No damage this account started earlier can still be pending (see
/// [`OwnActivity`]). Unset means unproved: the single-way cluster bound is
/// then not used.
const OWN_DAMAGE_CLEAR: u16 = 1 << 11;

impl Default for RiskInput {
    fn default() -> Self {
        Self {
            pos: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            live: [LiveRow::EMPTY; 4],
            food_ids: [0; 6],
            food_counts: [0; 6],
            poison: PoisonState::Unknown { since: 0 },
            tick: 0,
            run_ticks: 0,
            hp: 0,
            hp_max: 0,
            prayer: 0,
            prayer_base: 0,
            combat: None,
            doses_prayer: 0,
            live_len: 0,
            food_len: 0,
            free_slots: 0,
            defence: 0,
            worn_defence: [0; 4],
            style_def: 0,
            active_protect: Style::Unknown,
            flags: MISSING_FACTS | UNATTRIBUTED | INPUT_LOCKED | OVERFLOW,
        }
    }
}

/// What the caller observed about damage this account may have started
/// earlier. The single-way cluster bound assumes that no NPC dies from such
/// damage during the walk: an NPC's death clears the aggressive player's
/// `%lastcombat` (`npc_death.rs2:15-20`), which breaks the attack spacing the
/// cluster relies on. The assumption holds only when all three parts are
/// proved:
///
/// * No cannon is placed: `twpart1` refuses to set one up before the Dwarf
///   Cannon quest is complete (`cannon_setup.rs2:55-58`, `%mcannon <
///   ^mcannon_complete`) and nothing else writes `%ownedmcannon`
///   (`cannon_setup.rs2:124`), so a quest-list row that is not complete
///   proves it. A cannon fires on its own and may kill an NPC that holds the
///   account as its aggressive player (`cannon_fire.rs2:107-124`).
/// * No hit is queued. Every damaging hit raises the account's combat XP
///   (`give_combat_experience`, `combat.rs2:88-166`; the cannon and chompy
///   scripts use it too), and a queued hit lands, kills and runs the death
///   script within [`super::consts::OWN_DAMAGE_QUEUE_TICKS`] (10) ticks
///   (`projectile.rs2:7-11`, `player_ranged.rs2:68-70`, `npc_death.rs2:16`).
///   So no hit is queued when combat XP has not changed for that many ticks
///   of this session (the first observed frame is the floor), or attack,
///   defence, strength, ranged and magic XP are all zero (the account never
///   hit).
/// * No poison runs. Equipment can prove this only when every NPC-poison
///   source in the selected content has an item-parameter proof. A missing
///   proof or non-item source (for example, a spell) prevents this clearance.
///   Otherwise the selected call sites identify poison-capable weapons and
///   ammunition ([`api::game_data::SelectedGameData::poison_item`]), and poison
///   lasts at most `severity * 30` ticks (`npc_poison.rs2:3-40`, severity at most 30),
///   plus queue ticks: [`super::consts::OWN_POISON_WINDOW`] (910). The slot's
///   condition observer records the last combat XP change at which such an
///   item was worn (`BotCondition::poison_armed_at`), and the session's first
///   frame when one is worn or carried (poison from an earlier session).
///   Poison is absent when no such event is inside the window and, if a
///   poison-capable item is worn now, combat XP has not changed for the whole
///   window. An account that never wore one is clear after the queue ticks.
///
/// The default value proves nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnActivity {
    cannon_free: bool,
    quiet_ticks: Option<u32>,
    poison_ticks: Option<u32>,
}

impl OwnActivity {
    /// The cannon quest's identity row in the selected quest facts.
    const CANNON_QUEST: &'static str = "mcannon";

    /// Read the quest list and observer clocks. `quiet_ticks` is the time
    /// since the last combat XP change; `poison_ticks` is time since the
    /// observer's last poison event, or `None` when this session had none.
    pub fn observe(
        tables: &CombatTables,
        quests: &[QuestStatusView],
        quiet_ticks: Option<u32>,
        poison_ticks: Option<u32>,
    ) -> Self {
        Self {
            cannon_free: cannon_free(tables, quests, Self::CANNON_QUEST),
            quiet_ticks,
            poison_ticks,
        }
    }

    /// Whether all parts are proved, given total combat XP and whether the
    /// current frame wears a poison-capable item (`None`: not known).
    pub fn clear(self, combat_xp: Option<i32>, poison_worn: Option<bool>) -> bool {
        if !self.cannon_free {
            return false;
        }
        if combat_xp == Some(0) {
            return true;
        }
        let Some(quiet) = self.quiet_ticks else {
            return false;
        };
        let window = super::consts::OWN_POISON_WINDOW;
        let poison_clear = match poison_worn {
            Some(worn) => {
                self.poison_ticks.is_none_or(|ticks| ticks >= window) && (!worn || quiet >= window)
            }
            None => false,
        };
        quiet >= super::consts::OWN_DAMAGE_QUEUE_TICKS && poison_clear
    }
}

/// Whether any item is a weapon or ammunition whose use can poison an NPC in
/// the selected content; `None` when the selected data carries no poison facts.
/// Slots without an item (`count <= 0`) never count.
pub fn holds_poison_item(tables: &CombatTables, items: &[ItemView]) -> Option<bool> {
    let selected = tables.selected();
    selected.poison_item_ids()?;
    Some(
        items
            .iter()
            .filter(|item| item.count > 0)
            .any(|item| selected.poison_item(item.def.id) == Some(true)),
    )
}

/// A unique, authoritative quest row for the cannon quest that is observed
/// and not complete. Missing identity, row or colour is unproved.
fn cannon_free(tables: &CombatTables, quests: &[QuestStatusView], id: &str) -> bool {
    let Some(facts) = tables.selected().quest_identity() else {
        return false;
    };
    let Some(row) = facts.rows.iter().find(|row| row.id == id) else {
        return false;
    };
    if !row.colour_authoritative {
        return false;
    }
    let mut named = quests
        .iter()
        .filter(|quest| quest.name.eq_ignore_ascii_case(&row.display));
    match (named.next(), named.next()) {
        (Some(quest), None) => matches!(
            quest.status(),
            QuestListStatus::NotStarted | QuestListStatus::InProgress
        ),
        _ => false,
    }
}

/// The summed raw XP of the five skills a damaging hit always raises
/// (attack, defence, strength, ranged, magic), or `None` when a row is missing,
/// repeated, or the sum does not fit.
pub fn combat_xp_total(stats: &[StatView]) -> Option<i32> {
    [
        CombatStat::Attack,
        CombatStat::Defence,
        CombatStat::Strength,
        CombatStat::Ranged,
        CombatStat::Magic,
    ]
    .into_iter()
    .try_fold(0i32, |sum, stat| {
        let row = unique_stat(stats, stat.index() as i32)?;
        sum.checked_add(row.xp)
    })
}

const _: () = assert!(std::mem::size_of::<RiskInput>() <= 128);

fn unique_stat(stats: &[StatView], index: i32) -> Option<&StatView> {
    let mut matches = stats.iter().filter(|row| row.index == index);
    let row = matches.next()?;
    matches.next().is_none().then_some(row)
}

fn unique_varp(varps: &[VarpView], index: i32) -> Option<i32> {
    let mut matches = varps.iter().filter(|row| row.index == index);
    let value = matches.next()?.value;
    matches.next().is_none().then_some(value)
}

fn compact_u8(value: i32, input: &mut RiskInput) -> u8 {
    match u8::try_from(value) {
        Ok(value) => value,
        Err(_) if value > i32::from(u8::MAX) => {
            input.set_missing_facts(true);
            input.set_overflow(true);
            u8::MAX
        }
        Err(_) => {
            input.set_missing_facts(true);
            0
        }
    }
}
