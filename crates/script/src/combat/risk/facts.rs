//! Compact, selected-revision NPC and curated-hazard risk facts.
//!
//! NPC hit maxima and attack intervals deliberately reuse the shared combat
//! helpers. Unsupported or incomplete facts retain an explicit class instead
//! of acquiring a guessed zero-risk interpretation.

use std::future::Future;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::{AtomicUsize, Ordering};

use api::game_data::{NpcAttackKind, NpcCombatTransform, NpcNameRow};
use nav_planner::contract::ZoneKindView;

use super::super::select::facts::npc_max_hit;
use super::super::tables::CombatTables;
use super::{Style, UnknownWhy};

/// Why a kind is not supported by the bounded risk model.
///
/// `Known` is the compact known sentinel. Poison is a numeric fact, not an
/// unsupported kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UnknownKind {
    Known = 0,
    Bespoke,
    Magic,
    Mixed,
    Dragonfire,
    CounterProtect,
    MissingStat,
    ZeroRate,
    FlightRate,
    HazardDamage,
    MissingFacts,
    Overflow,
}

/// All steady facts for one zone kind. This representation is at most 12 bytes.
///
/// `max_hit` is the shared one-event maximum (including a forced multi-roll
/// total); `rate` is ticks between NPC attacks. For a hazard, `rate == 1` is a
/// nonzero N/A sentinel: geometry/replay use `hazard()` and charge its damage
/// exactly once at acquisition, never as a repeated attack. When `unknown` is
/// not `Known`/world-applicable, numeric fields are inert placeholders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct KindRisk {
    pub max_hit: u8,
    pub rate: u8,
    /// The pursuit envelope radius: `maxrange + max(1, attackrange)`.
    pub r: u8,
    /// The live reach term: `(ap ? attackrange : 1) + size - 1`.
    pub reach: u8,
    pub style: Style,
    pub unknown: UnknownKind,
    /// Poison damage per 30-tick pulse: `ceil(poison_severity / 5)`.
    pub poison: u8,
    flags: u8,
    /// Checked `(stat + 9) * (bonus + 64)` from selected combat facts.
    pub attack_roll: u32,
}

const _: () = assert!(std::mem::size_of::<KindRisk>() <= 12);

/// Every field [`KindRisk::new`] packs into one compact fact.
#[derive(Debug, Clone, Copy)]
pub struct KindRiskSpec {
    pub max_hit: u8,
    pub rate: u8,
    pub r: u8,
    pub reach: u8,
    pub style: Style,
    pub unknown: UnknownKind,
    pub poison: u8,
    pub attack_roll: u32,
    pub shared_attack: bool,
    pub forcemulti: bool,
    pub ap: bool,
    pub hazard: bool,
}

impl KindRisk {
    const SHARED_ATTACK: u8 = 1;
    const FORCEMULTI: u8 = 1 << 1;
    const AP: u8 = 1 << 2;
    const HAZARD: u8 = 1 << 3;
    const ON_HIT_ONLY: u8 = 1 << 4;

    /// Build a compact fact for synthetic fixtures and focused callers.
    pub const fn new(spec: KindRiskSpec) -> Self {
        let KindRiskSpec {
            max_hit,
            rate,
            r,
            reach,
            style,
            unknown,
            poison,
            attack_roll,
            shared_attack,
            forcemulti,
            ap,
            hazard,
        } = spec;
        Self {
            max_hit,
            rate,
            r,
            reach,
            style,
            unknown,
            poison,
            attack_roll,
            flags: (shared_attack as u8)
                | ((forcemulti as u8) << 1)
                | ((ap as u8) << 2)
                | ((hazard as u8) << 3),
        }
    }

    /// Derive one NPC's facts using the shared maximum-hit and attack-rate rules.
    pub fn from_npc(row: &NpcNameRow, combat: &CombatTables) -> Self {
        let max_hit = npc_max_hit(row);
        let rate = combat.npc_rate(row);
        let range = compact_ranges(row);
        let poison = poison_pulse(row.poison_severity);
        let style = npc_style(row);
        let attack_roll = npc_attack_roll(row);

        let unknown = structural_unknown(row, max_hit, range, attack_roll, poison)
            .or_else(|| attack_form_unknown(row))
            .or_else(|| max_hit_unknown(row, max_hit))
            .or_else(|| rate_unknown(row, rate))
            .unwrap_or(UnknownKind::Known);

        let (r, reach) = range.unwrap_or((0, 0));
        Self::new(KindRiskSpec {
            max_hit: max_hit.unwrap_or(0),
            rate,
            r,
            reach,
            style,
            unknown,
            poison: poison.unwrap_or(u8::MAX),
            attack_roll: attack_roll.unwrap_or(0),
            shared_attack: !row.bespoke && row.forced_max_hit.is_none(),
            forcemulti: row.forcemulti,
            ap: row.ap_attack,
            hazard: false,
        })
        .with_on_hit_only(row.combat_vars_on_hit)
    }

    /// Static unsupported classes apply in either world. Poison pulses remain
    /// available as numeric facts in both world modes.
    pub const fn unknown_for(self) -> Option<UnknownKind> {
        match self.unknown {
            UnknownKind::Known => None,
            unknown => Some(unknown),
        }
    }

    pub const fn shared_attack(self) -> bool {
        self.flags & Self::SHARED_ATTACK != 0
    }

    pub const fn forcemulti(self) -> bool {
        self.flags & Self::FORCEMULTI != 0
    }

    pub const fn ap(self) -> bool {
        self.flags & Self::AP != 0
    }

    pub const fn hazard(self) -> bool {
        self.flags & Self::HAZARD != 0
    }

    /// The attack records combat variables only on a hit, so single-way
    /// combat does not stop a second attacker after the first one misses.
    pub const fn on_hit_only(self) -> bool {
        self.flags & Self::ON_HIT_ONLY != 0
    }

    /// The same fact with the on-hit-only flag set.
    pub const fn with_on_hit_only(mut self, on_hit_only: bool) -> Self {
        if on_hit_only {
            self.flags |= Self::ON_HIT_ONLY;
        } else {
            self.flags &= !Self::ON_HIT_ONLY;
        }
        self
    }

    fn missing_facts() -> Self {
        Self::new(KindRiskSpec {
            max_hit: 0,
            rate: 0,
            r: 0,
            reach: 0,
            style: Style::Unknown,
            unknown: UnknownKind::MissingFacts,
            poison: 0,
            attack_roll: 0,
            shared_attack: false,
            forcemulti: false,
            ap: false,
            hazard: false,
        })
    }

    fn from_hazard(damage: Option<u8>) -> Self {
        let (max_hit, unknown) = match damage {
            Some(damage) => (damage, UnknownKind::Known),
            None => (0, UnknownKind::HazardDamage),
        };
        Self::new(KindRiskSpec {
            max_hit,
            rate: 1,
            r: 0,
            reach: 0,
            style: Style::Unknown,
            unknown,
            poison: 0,
            attack_roll: 0,
            shared_attack: false,
            forcemulti: false,
            ap: false,
            hazard: true,
        })
    }
}

/// Missing or unrepresentable numeric facts, checked before any content form.
fn structural_unknown(
    row: &NpcNameRow,
    max_hit: Option<u8>,
    range: Option<(u8, u8)>,
    attack_roll: Option<u32>,
    poison: Option<u8>,
) -> Option<UnknownKind> {
    if row.poison_severity.is_none() {
        return Some(UnknownKind::MissingFacts);
    }
    if range.is_none()
        || attack_roll.is_none()
        || poison.is_none()
        || max_hit.is_none() && row.forced_max_hit.is_some()
    {
        return Some(UnknownKind::Overflow);
    }
    None
}

/// Attack forms that the content model does not reproduce.
fn attack_form_unknown(row: &NpcNameRow) -> Option<UnknownKind> {
    if row.dragonfire.is_some() {
        Some(UnknownKind::Dragonfire)
    } else if row.counter_protect {
        Some(UnknownKind::CounterProtect)
    } else if row.attack_kind == Some(NpcAttackKind::Magic) {
        Some(UnknownKind::Magic)
    } else if row.attack_kind == Some(NpcAttackKind::Mixed) {
        Some(UnknownKind::Mixed)
    } else {
        None
    }
}

/// Hit-size facts that a bespoke or underspecified NPC does not supply.
fn max_hit_unknown(row: &NpcNameRow, max_hit: Option<u8>) -> Option<UnknownKind> {
    if max_hit.is_some() {
        None
    } else if row.bespoke {
        Some(UnknownKind::Bespoke)
    } else if missing_main_stat(row) {
        Some(UnknownKind::MissingStat)
    } else {
        Some(UnknownKind::Overflow)
    }
}

/// A zero attack rate, or a ranged NPC whose projectile flight outlasts its rate.
fn rate_unknown(row: &NpcNameRow, rate: u8) -> Option<UnknownKind> {
    if rate == 0 {
        Some(UnknownKind::ZeroRate)
    } else if row.attack_kind == Some(NpcAttackKind::Ranged)
        && flight_ticks(row.attackrange)
            .is_none_or(|flight| i32::from(flight) > super::consts::PROJ_LAG || rate <= flight)
    {
        Some(UnknownKind::FlightRate)
    } else {
        None
    }
}

/// Checked NPC combat roll from `npc_combat_melee.rs2:12-17` and
/// `npc_combat_ranged.rs2:1-5`. A negative bonus factor or overflow has no roll.
pub const fn combat_roll(stat: u16, bonus: i16) -> Option<u32> {
    let factor = bonus as i32 + 64;
    if factor < 0 {
        return None;
    }
    (stat as u32 + 9).checked_mul(factor as u32)
}

/// Player defence rolls for stab, slash, crush and ranged damage.
///
/// `equip.rs2:275-279` sums signed worn bonuses. `combat.rs2:51-61`
/// supplies the style bonus. Prayer and boosts receive no credit.
pub fn defence_rolls(defence: u8, style_def: u8, worn: [i16; 4]) -> Result<[u32; 4], UnknownWhy> {
    let effective = u32::from(defence)
        .checked_add(8)
        .and_then(|stat| stat.checked_add(u32::from(style_def)))
        .ok_or(UnknownWhy::MissingFacts)?;
    let mut rolls = [0; 4];
    for (roll, bonus) in rolls.iter_mut().zip(worn) {
        let factor = u32::try_from(i32::from(bonus) + 64).map_err(|_| UnknownWhy::MissingFacts)?;
        *roll = effective
            .checked_mul(factor)
            .ok_or(UnknownWhy::MissingFacts)?;
    }
    Ok(rolls)
}

fn npc_attack_roll(row: &NpcNameRow) -> Option<u32> {
    let (stat, bonus) = match row.attack_kind {
        Some(NpcAttackKind::Ranged) => (row.ranged?, row.rangeattack),
        Some(NpcAttackKind::Magic) => (row.magic, row.magicattack),
        Some(NpcAttackKind::Mixed) | None => (row.attack, row.attackbonus),
    };
    combat_roll(u16::try_from(stat).ok()?, i16::try_from(bonus).ok()?)
}

fn npc_style(row: &NpcNameRow) -> Style {
    if row.dragonfire.is_some() {
        return Style::Unknown;
    }
    match row.attack_kind {
        Some(NpcAttackKind::Ranged) => Style::Ranged,
        Some(NpcAttackKind::Magic | NpcAttackKind::Mixed) => Style::Unknown,
        None => Style::Melee,
    }
}

fn missing_main_stat(row: &NpcNameRow) -> bool {
    match row.attack_kind {
        Some(NpcAttackKind::Ranged) => row.ranged.is_none(),
        Some(NpcAttackKind::Magic | NpcAttackKind::Mixed) => false,
        None => row.strength.is_none(),
    }
}

pub(super) fn npc_envelope_radius(row: &NpcNameRow) -> Option<u8> {
    if row.maxrange < 0 || row.attackrange < 0 {
        return None;
    }
    let radius = i64::from(row.maxrange).checked_add(i64::from(row.attackrange).max(1))?;
    u8::try_from(radius).ok()
}

fn compact_ranges(row: &NpcNameRow) -> Option<(u8, u8)> {
    if row.maxrange < 0 || row.attackrange < 0 || row.size <= 0 {
        return None;
    }
    let attackrange = i64::from(row.attackrange);
    let radius = npc_envelope_radius(row)?;
    let reach = (if row.ap_attack { attackrange } else { 1 })
        .checked_add(i64::from(row.size))?
        .checked_sub(1)?;
    Some((radius, u8::try_from(reach).ok()?))
}

fn flight_ticks(attackrange: i32) -> Option<u8> {
    if attackrange < 0 {
        return None;
    }
    let duration = i64::from(attackrange).checked_mul(5)?.checked_add(32)?;
    u8::try_from((duration + 29) / 30).ok()
}

/// Convert an engine poison severity to its per-fire pulse.
///
/// The engine subtracts one severity per poison fire and deals
/// `ceil(severity / 5)` damage.
pub fn poison_pulse(severity: Option<i32>) -> Option<u8> {
    match severity {
        None => None,
        Some(value) if value >= 0 => u8::try_from((i64::from(value) + 4) / 5).ok(),
        Some(_) => None,
    }
}

/// Immutable risk facts keyed by the selected NPC identity. Source-proven
/// awakening chains provide their final target's combat facts while preserving
/// the original identity used by navigation zones.
#[derive(Debug)]
pub struct RiskTables {
    /// `(NPC id, effective combat facts)` in selected rows' ascending id order.
    npcs: Box<[(i32, KindRisk)]>,
    /// Maximum poison pulse from every raw selected NPC row.
    pub poison_unknown_v: u8,
}

#[cfg(any(test, feature = "test-hooks"))]
static RISK_TABLE_BUILD_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn build_count_for_test() -> usize {
    RISK_TABLE_BUILD_COUNT.load(Ordering::Relaxed)
}

fn resolve_awake_npc(rows: &[NpcNameRow], id: i32) -> Option<&NpcNameRow> {
    let mut current = rows
        .binary_search_by_key(&id, |row| row.id)
        .ok()
        .and_then(|index| rows.get(index))?;
    let mut transforms = 0;
    loop {
        match current.combat_transform {
            None => return Some(current),
            Some(NpcCombatTransform::Unknown) => return None,
            Some(NpcCombatTransform::Known { npc_id }) => {
                if transforms >= rows.len() {
                    return None;
                }
                transforms += 1;
                let index = rows.binary_search_by_key(&npc_id, |row| row.id).ok()?;
                current = rows.get(index)?;
            }
        }
    }
}

fn npc_risk_for_row(row: &NpcNameRow, rows: &[NpcNameRow], combat: &CombatTables) -> KindRisk {
    if row.combat_transform.is_none() {
        return KindRisk::from_npc(row, combat);
    }
    resolve_awake_npc(rows, row.id)
        .map(|target| KindRisk::from_npc(target, combat))
        .unwrap_or_else(KindRisk::missing_facts)
}

/// The effective selected NPC row, resolving content-proven awakenings.
pub(super) fn effective_npc_row(id: i32, combat: &CombatTables) -> Option<&NpcNameRow> {
    let rows = combat
        .selected()
        .npc_names()
        .map_or(&[][..], |names| &names.rows);
    resolve_awake_npc(rows, id)
}

impl RiskTables {
    /// Build once from the full selected NPC extract.
    pub fn build(combat: &CombatTables) -> Self {
        let mut yield_unit = || std::future::ready(());
        super::drive_synchronously(Self::build_cooperative(combat, &mut yield_unit))
            .expect("risk table allocation")
    }

    /// Build selected NPC facts with one borrowed checkpoint per NPC row.
    ///
    /// Awakening targets are resolved without per-row storage. The async state
    /// contains only the input borrow, scalar indexes, and the one output
    /// vector. Callers account for its future layout, the vector/boxed-slice
    /// conversion overlap, and the returned table.
    pub async fn build_cooperative<F, U>(
        combat: &CombatTables,
        yield_unit: &mut F,
    ) -> Result<Self, std::collections::TryReserveError>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        #[cfg(any(test, feature = "test-hooks"))]
        RISK_TABLE_BUILD_COUNT.fetch_add(1, Ordering::Relaxed);

        let rows = combat
            .selected()
            .npc_names()
            .map_or(&[][..], |names| &names.rows);
        let mut npcs = Vec::new();
        npcs.try_reserve_exact(rows.len())?;
        for row in rows {
            npcs.push((row.id, npc_risk_for_row(row, rows, combat)));
            yield_unit().await;
        }
        let poison_unknown_v = combat.unknown_poison_pulse();
        Ok(Self {
            npcs: npcs.into_boxed_slice(),
            poison_unknown_v,
        })
    }

    /// Facts of one selected NPC, or `None` when the selection lacks it.
    pub fn npc(&self, id: i32) -> Option<&KindRisk> {
        self.npcs
            .binary_search_by_key(&id, |(npc, _)| *npc)
            .ok()
            .map(|index| &self.npcs[index].1)
    }

    /// Facts of the kind a facade zone names: its NPC's, its curated hazard
    /// damage, or missing facts for an NPC the selection lacks. This is the
    /// one zone-kind path; a hazard's curated damage is read only for a
    /// hazard kind.
    pub fn zone_kind(&self, kind: ZoneKindView<'_>) -> KindRisk {
        match kind.npc_id() {
            None => KindRisk::from_hazard(kind.hazard_damage()),
            Some(id) => self.npc_or_missing(id),
        }
    }

    fn npc_or_missing(&self, id: i32) -> KindRisk {
        if id < 0 {
            return KindRisk::missing_facts();
        }
        self.npc(id)
            .copied()
            .unwrap_or_else(KindRisk::missing_facts)
    }
}

/// Maximum poison pulse across all selected NPC rows, independent of whether
/// a row's combat facts resolve through an awakening.
pub(crate) fn poison_unknown_v_rows(rows: &[NpcNameRow]) -> u8 {
    if rows.is_empty() {
        return u8::MAX;
    }

    let mut maximum = 0;
    for row in rows {
        let Some(severity) = row.poison_severity else {
            return u8::MAX;
        };
        let Some(per_tick) = poison_pulse(Some(severity)) else {
            return u8::MAX;
        };
        maximum = maximum.max(per_tick);
    }
    maximum
}
