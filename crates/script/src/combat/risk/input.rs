use super::super::arbiter;
use super::super::frame::Frame;
use super::super::request::{ActorKind, ActorRef};
use super::super::tables::{CombatStat, CombatTables, PotionKind, StyleMask};
use super::super::threats::{ProjectileFamily, StyleObs, ThreatSet};
use api::condition::PoisonState;
use api::snapshot::{ItemView, QuestListStatus, QuestStatusView, StatView, VarpView, WorldTile};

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

impl RiskInput {
    #[inline]
    pub const fn map_members(&self) -> bool {
        self.flags & MAP_MEMBERS != 0
    }
    #[inline]
    pub fn set_map_members(&mut self, value: bool) {
        self.set_flag(MAP_MEMBERS, value);
    }
    #[inline]
    pub const fn run(&self) -> bool {
        self.flags & RUN != 0
    }
    #[inline]
    pub fn set_run(&mut self, value: bool) {
        self.set_flag(RUN, value);
    }

    /// Player.processMovement drains floor(67 + 67 * min(kg, 64) / 64)
    /// units per run tick (Player.ts:701-722). Energy packets truncate to
    /// percent (UpdateRunEnergyEncoder.ts:9-10). Weight packets truncate kg,
    /// so use the next whole kg as an upper bound. Do not credit recovery.
    pub fn available_run_ticks(energy_percent: i32, weight_kg: i32) -> u16 {
        let kg = weight_kg.saturating_add(1).clamp(0, 64);
        let drain = 67 + 67 * kg / 64;
        u16::try_from(energy_percent.clamp(0, 100) * 100 / drain)
            .expect("at most 10000 energy units divided by at least 67")
    }

    pub fn observed_run_ticks(frame: &Frame<'_>) -> u16 {
        if unique_varp(frame.varps, 173) == Some(1) {
            Self::available_run_ticks(frame.local.energy, frame.local.weight)
        } else {
            0
        }
    }
    #[inline]
    pub const fn other_prayers_on(&self) -> bool {
        self.flags & OTHER_PRAYERS_ON != 0
    }
    #[inline]
    pub fn set_other_prayers_on(&mut self, value: bool) {
        self.set_flag(OTHER_PRAYERS_ON, value);
    }
    #[inline]
    pub const fn off_debt(&self) -> bool {
        self.flags & OFF_DEBT != 0
    }
    #[inline]
    pub fn set_off_debt(&mut self, value: bool) {
        self.set_flag(OFF_DEBT, value);
    }
    #[inline]
    pub const fn worn_shield(&self) -> bool {
        self.flags & WORN_SHIELD != 0
    }
    #[inline]
    pub fn set_worn_shield(&mut self, value: bool) {
        self.set_flag(WORN_SHIELD, value);
    }
    /// A ring of recoil is worn (or its item is unknown): content
    /// `npc_combat.rs2:347-352` reflects damage to the attacking NPC, which
    /// can kill it during a walk.
    #[inline]
    pub const fn worn_recoil_ring(&self) -> bool {
        self.flags & WORN_RECOIL_RING != 0
    }
    #[inline]
    pub fn set_worn_recoil_ring(&mut self, value: bool) {
        self.set_flag(WORN_RECOIL_RING, value);
    }
    /// The enforced precondition of the single-way cluster bound: this
    /// account has no placed cannon and started no hit that can still be
    /// pending, from the observations in [`OwnActivity`]. Unset when any
    /// part is unknown, so a default input never uses the cluster bound.
    #[inline]
    pub const fn own_damage_clear(&self) -> bool {
        self.flags & OWN_DAMAGE_CLEAR != 0
    }
    #[inline]
    pub fn set_own_damage_clear(&mut self, value: bool) {
        self.set_flag(OWN_DAMAGE_CLEAR, value);
    }
    #[inline]
    pub const fn more_food(&self) -> bool {
        self.flags & MORE_FOOD != 0
    }
    #[inline]
    pub fn set_more_food(&mut self, value: bool) {
        self.set_flag(MORE_FOOD, value);
    }
    #[inline]
    pub const fn missing_facts(&self) -> bool {
        self.flags & MISSING_FACTS != 0
    }
    #[inline]
    pub fn set_missing_facts(&mut self, value: bool) {
        self.set_flag(MISSING_FACTS, value);
    }
    #[inline]
    pub const fn unattributed(&self) -> bool {
        self.flags & UNATTRIBUTED != 0
    }
    #[inline]
    pub fn set_unattributed(&mut self, value: bool) {
        self.set_flag(UNATTRIBUTED, value);
    }
    #[inline]
    pub const fn input_locked(&self) -> bool {
        self.flags & INPUT_LOCKED != 0
    }
    #[inline]
    pub fn set_input_locked(&mut self, value: bool) {
        self.set_flag(INPUT_LOCKED, value);
    }
    #[inline]
    pub const fn overflow(&self) -> bool {
        self.flags & OVERFLOW != 0
    }
    #[inline]
    pub fn set_overflow(&mut self, value: bool) {
        self.set_flag(OVERFLOW, value);
    }
    #[inline]
    fn set_flag(&mut self, flag: u16, value: bool) {
        self.flags = if value {
            self.flags | flag
        } else {
            self.flags & !flag
        };
    }

    /// Copy the facts needed for one assessment from a complete combat frame.
    /// The caller overlays any slot-owned input-lock state after capture.
    pub fn capture(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        poison: PoisonState,
        off_debt: bool,
    ) -> Self {
        Self::capture_excluding(frame, tables, threats, poison, off_debt, &[])
    }

    /// Reserve declared Path quantities before food validation and selection.
    /// Reserved units still occupy pack slots but cannot supply healing.
    pub fn capture_excluding(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        poison: PoisonState,
        off_debt: bool,
        protected_food: &[super::super::FoodReserve],
    ) -> Self {
        Self::capture_excluding_with_own(
            frame,
            tables,
            threats,
            poison,
            off_debt,
            OwnActivity::default(),
            protected_food,
        )
    }

    /// Capture the same frame and reserved food with the caller's observed
    /// own-damage evidence.
    pub fn capture_excluding_with_own(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        poison: PoisonState,
        off_debt: bool,
        own: OwnActivity,
        protected_food: &[super::super::FoodReserve],
    ) -> Self {
        let mut input = Self {
            pos: frame.here,
            tick: frame.tick,
            poison,
            flags: 0,
            ..Self::default()
        };
        input.set_map_members(frame.world.members);
        input.set_off_debt(off_debt);
        input.set_input_locked(false);
        input.set_missing_facts(false);
        input.set_unattributed(threats.has_unattributed_event(frame.tick));
        input.set_overflow(threats.has_overflow(frame.tick));

        if let Some(hp) = unique_stat(frame.stats, CombatStat::Hitpoints.index() as i32) {
            input.hp = compact_u8(hp.effective, &mut input);
            input.hp_max = compact_u8(hp.base, &mut input);
            if input.hp == 0 || input.hp_max == 0 {
                input.set_missing_facts(true);
            }
        } else {
            input.set_missing_facts(true);
        }

        if let Some(defence) = unique_stat(frame.stats, CombatStat::Defence.index() as i32) {
            let effective = compact_u8(defence.effective, &mut input);
            let base = compact_u8(defence.base, &mut input);
            input.defence = effective.min(base);
        } else {
            input.set_missing_facts(true);
        }

        if let Some(prayer) = unique_stat(frame.stats, CombatStat::Prayer.index() as i32) {
            input.prayer = compact_u8(prayer.effective, &mut input);
            input.prayer_base = compact_u8(prayer.base, &mut input);
            if input.prayer_base == 0 {
                input.set_missing_facts(true);
            }
        } else {
            input.set_missing_facts(true);
        }

        input.combat = match u8::try_from(frame.local.player.combat_level) {
            Ok(level) if level > 0 => Some(level),
            Ok(_) => {
                input.set_missing_facts(true);
                None
            }
            Err(_) if frame.local.player.combat_level > i32::from(u8::MAX) => {
                input.set_missing_facts(true);
                input.set_overflow(true);
                None
            }
            Err(_) => {
                input.set_missing_facts(true);
                None
            }
        };

        let run = match unique_varp(frame.varps, 173) {
            Some(0) => false,
            Some(1) => true,
            Some(_) | None => {
                input.set_missing_facts(true);
                false
            }
        };
        input.set_run(run);
        input.run_ticks = Self::observed_run_ticks(frame);
        input.set_other_prayers_on(frame.prayers.iter().any(|active| *active));

        match tables.selected().item_by_alias("antidragonbreathshield") {
            Some(shield) => input.set_worn_shield(
                frame
                    .equipment
                    .iter()
                    .any(|item| item.slot == 5 && item.def.id == shield.id),
            ),
            None => input.set_missing_facts(true),
        }
        // An unknown ring item counts as worn: the walk may then see deaths.
        input.set_worn_recoil_ring(match tables.selected().item_by_alias("ring_of_recoil") {
            Some(ring) => frame.equipment.iter().any(|item| item.def.id == ring.id),
            None => true,
        });

        capture_worn_defence(frame, tables, &mut input);
        input.set_own_damage_clear(own.clear(
            combat_xp_total(frame.stats),
            holds_poison_item(tables, frame.equipment),
        ));
        input.style_def = capture_style_def(frame, tables);
        input.active_protect = match super::super::select::active_protect(frame, tables) {
            Some(StyleObs::Melee) => Style::Melee,
            Some(StyleObs::Ranged) => Style::Ranged,
            Some(StyleObs::Magic | StyleObs::Dragonfire | StyleObs::Unknown) | None => {
                Style::Unknown
            }
        };

        if tables.potion(PotionKind::Prayer).is_some() {
            let doses = arbiter::doses(frame, tables, PotionKind::Prayer);
            if doses < 0 {
                input.set_missing_facts(true);
            } else if doses > i16::from(u8::MAX) {
                input.doses_prayer = u8::MAX;
                input.set_overflow(true);
            } else {
                input.doses_prayer = u8::try_from(doses).unwrap_or(u8::MAX);
            }
        } else {
            input.set_missing_facts(true);
        }

        capture_inventory(frame, tables, &mut input, protected_food);
        capture_live(frame, threats, &mut input);
        input
    }

    /// Iterate the retained food kinds and their actual copied counts.
    #[inline]
    pub fn food_iter(&self) -> impl Iterator<Item = (i32, u8)> + '_ {
        self.food_ids
            .iter()
            .copied()
            .zip(self.food_counts.iter().copied())
            .take(usize::from(self.food_len.min(6)))
            .filter(|(_, count)| *count != 0)
    }

    #[inline]
    pub fn live_iter(&self) -> impl Iterator<Item = &LiveRow> {
        self.live.iter().take(usize::from(self.live_len.min(4)))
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
    let Some(row) = tables
        .selected()
        .quest_identity()
        .and_then(|facts| facts.rows.iter().find(|row| row.id == id))
    else {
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
        unique_stat(stats, stat.index() as i32).and_then(|row| sum.checked_add(row.xp))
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

fn capture_worn_defence(frame: &Frame<'_>, tables: &CombatTables, input: &mut RiskInput) {
    let selected = tables.selected();
    for item in frame.equipment {
        let Some(bonus) = selected.item_combat_bonus(item.def.id) else {
            input.set_missing_facts(true);
            continue;
        };
        checked_add_worn_defence(input, 0, bonus.stabdefence);
        checked_add_worn_defence(input, 1, bonus.slashdefence);
        checked_add_worn_defence(input, 2, bonus.crushdefence);
        checked_add_worn_defence(input, 3, bonus.rangedefence);
    }
}

fn checked_add_worn_defence(input: &mut RiskInput, index: usize, bonus: i16) {
    match input.worn_defence[index].checked_add(bonus) {
        Some(total) => input.worn_defence[index] = total,
        None => {
            input.set_missing_facts(true);
            input.set_overflow(true);
        }
    }
}

fn capture_style_def(frame: &Frame<'_>, tables: &CombatTables) -> u8 {
    let Some(weapon) = frame.equipment.iter().find(|item| item.slot == 3) else {
        return 0;
    };
    let selected = tables.selected();
    let Some(style) = tables.weapon_style(weapon.def.id) else {
        return 0;
    };
    let ranged = style.style & StyleMask::RANGED.bits() != 0;
    let varp = if ranged {
        selected.ranged_mode_varp()
    } else {
        tables.melee_mode_varp()
    };
    let Some(varp) = varp else {
        return 0;
    };
    let Some(slot) = unique_varp(frame.varps, varp).and_then(|value| u8::try_from(value).ok())
    else {
        return 0;
    };
    let Some(tab) = style.tab else {
        return 0;
    };
    let Some(style_fact) = tables.weapon_style_slot(weapon.def.id, slot) else {
        return 0;
    };
    let tab = tab.code();
    let mode_available = if ranged {
        selected
            .ranged_modes()
            .iter()
            .any(|row| row.tab == tab && row.slot == slot)
    } else {
        selected
            .melee_modes()
            .iter()
            .any(|row| row.tab == tab && row.slot == slot)
    };
    if mode_available {
        style_fact.style_bonus.2
    } else {
        0
    }
}

#[derive(Clone, Copy)]
struct FoodCandidate {
    id: i32,
    count: u8,
    heal: i32,
}

impl FoodCandidate {
    const EMPTY: Self = Self {
        id: 0,
        count: 0,
        heal: i32::MIN,
    };
}

fn capture_inventory(
    frame: &Frame<'_>,
    tables: &CombatTables,
    input: &mut RiskInput,
    protected_food: &[super::super::FoodReserve],
) {
    const INVENTORY_SLOTS: usize = 28;
    let mut occupied = [false; INVENTORY_SLOTS];
    for item in frame.inventory {
        if item.count < 0 {
            input.set_missing_facts(true);
            continue;
        }
        if item.count == 0 {
            continue;
        }
        let Ok(slot) = usize::try_from(item.slot) else {
            input.set_missing_facts(true);
            input.set_overflow(true);
            continue;
        };
        let Some(used) = occupied.get_mut(slot) else {
            input.set_missing_facts(true);
            input.set_overflow(true);
            continue;
        };
        if *used {
            input.set_missing_facts(true);
            input.set_overflow(true);
        }
        *used = true;
    }
    let occupied_count = occupied.iter().filter(|used| **used).count();
    input.free_slots = u8::try_from(INVENTORY_SLOTS - occupied_count).unwrap_or(0);

    let mut foods = [FoodCandidate::EMPTY; 6];
    let mut len = 0usize;
    let mut more_food = false;
    for (index, item) in frame.inventory.iter().enumerate() {
        if item.count <= 0 {
            continue;
        }
        if frame.inventory[..index]
            .iter()
            .any(|previous| previous.def.id == item.def.id && previous.count > 0)
        {
            continue;
        }
        let total = frame
            .inventory
            .iter()
            .filter(|row| row.def.id == item.def.id)
            .try_fold(0u32, |sum, row| {
                let count = u32::try_from(row.count.max(0)).ok()?;
                sum.checked_add(count)
            });
        let reserved = u32::try_from(super::super::FoodReserve::reserved(
            protected_food,
            item.def.id,
        ))
        .unwrap_or(u32::MAX);
        let total = total.map(|total| total.saturating_sub(reserved));
        if total == Some(0) {
            continue;
        }
        let Some(food) = tables.food(item.def.id) else {
            if item
                .actions
                .iter()
                .flatten()
                .any(|action| action.eq_ignore_ascii_case("eat"))
            {
                input.set_missing_facts(true);
            }
            continue;
        };
        if food.heal < 0 {
            input.set_missing_facts(true);
            continue;
        }
        let count = match total {
            Some(total) if total <= u32::from(u8::MAX) => u8::try_from(total).unwrap_or(u8::MAX),
            Some(_) | None => {
                input.set_overflow(true);
                u8::MAX
            }
        };
        let candidate = FoodCandidate {
            id: item.def.id,
            count,
            heal: food.heal,
        };
        retain_food(&mut foods, &mut len, &mut more_food, candidate);
    }
    input.food_len = u8::try_from(len).unwrap_or(6);
    input.set_more_food(more_food);
    for (index, food) in foods[..len].iter().enumerate() {
        input.food_ids[index] = food.id;
        input.food_counts[index] = food.count;
    }
}

#[inline]
fn food_before(left: FoodCandidate, right: FoodCandidate) -> bool {
    left.heal > right.heal || (left.heal == right.heal && left.id < right.id)
}

fn retain_food(
    foods: &mut [FoodCandidate; 6],
    len: &mut usize,
    more_food: &mut bool,
    candidate: FoodCandidate,
) {
    let insertion = foods[..*len]
        .iter()
        .position(|held| food_before(candidate, *held))
        .unwrap_or(*len);
    if *len < foods.len() {
        for slot in (insertion..*len).rev() {
            foods[slot + 1] = foods[slot];
        }
        foods[insertion] = candidate;
        *len += 1;
    } else {
        *more_food = true;
        if insertion < foods.len() {
            for slot in (insertion..foods.len() - 1).rev() {
                foods[slot + 1] = foods[slot];
            }
            foods[insertion] = candidate;
        }
    }
}

fn capture_live(frame: &Frame<'_>, threats: &ThreatSet, input: &mut RiskInput) {
    for threat in threats.iter(frame.tick) {
        let index = usize::from(input.live_len);
        if index >= input.live.len() {
            input.set_overflow(true);
            break;
        }
        let max_hit = match threat.max_hit_est() {
            Some(value) => value,
            None => {
                input.set_missing_facts(true);
                0
            }
        };
        if threat.rate == 0 {
            input.set_missing_facts(true);
        }
        let family = threat.projectile_family();
        let has_due = family != ProjectileFamily::Unknown || threat.due_tick != 0;
        let due_tick = if has_due {
            if threat.due_tick == u16::MAX {
                input.set_overflow(true);
                u16::MAX
            } else {
                threat.due_tick
            }
        } else {
            if frame.tick >= u16::MAX - 3 {
                // `Threat` uses zero for both no impact and a wrapped impact
                // without exposing its private due bit; do not silently omit it.
                input.set_overflow(true);
            }
            u16::MAX
        };
        input.live[index] = LiveRow {
            actor: threat.actor,
            ident: threat.ident,
            max_hit,
            rate: threat.rate,
            due_tick,
        };
        input.live_len += 1;
    }
}
