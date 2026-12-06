//! Compact actor-aware attack evidence and residual danger.
use super::frame::Frame;
use super::request::{ActorKind, ActorRef};
use super::select;
use super::tables::{CombatTables, StyleWhere};
use api::snapshot::{
    ActorTargetView, ActorView, HitmarksView, NpcView, PlayerView, ProjectileView,
};

mod hits;
mod observe;
mod row;
mod timing;
pub use row::Threat;
use timing::*;
mod danger;
pub use hits::{HitOnset, HitOnsets};

/// A borrowed scan of the posted npc rows: the callback receives each
/// row's `(npc index, ident, in combat, target kind, target index)` facts.
pub type HuntNpcScan<'a> = &'a mut dyn FnMut(&mut dyn FnMut((i32, i32, bool, i32, i32)));

pub const THREAT_TTL: u16 = 10;
pub const HITMARK_BLOCK: i32 = 0;
pub const HITMARK_DAMAGE: i32 = 1;
pub const HITMARK_POISON: i32 = 2;
/// Actor-local evidence for an attack on the local player. Health-bar state is
/// intentionally not part of this decision.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalAttackEvidence {
    pub targets_local: bool,
    pub attack_animation: bool,
    pub attack_spot: bool,
    pub local_hitmark_recent: bool,
}

impl LocalAttackEvidence {
    pub const fn is_live(self) -> bool {
        targets_local_with_attack_evidence(
            self.targets_local,
            self.attack_animation,
            self.attack_spot,
            self.local_hitmark_recent,
        )
    }
}

/// Shared pure threat predicate for product and offline proof evaluation.
#[inline]
pub const fn targets_local_with_attack_evidence(
    targets_local: bool,
    attack_animation: bool,
    attack_spot: bool,
    local_hitmark_recent: bool,
) -> bool {
    targets_local && (attack_animation || attack_spot || local_hitmark_recent)
}

/// Derive the exact health-bar-independent attack evidence for one NPC.
pub fn npc_local_attack_evidence(
    npc: &NpcView,
    local_player_index: usize,
    hitmarks: Option<&HitmarksView>,
    tables: &CombatTables,
) -> LocalAttackEvidence {
    local_attack_evidence(
        AttackSource {
            target: npc.target,
            animation: npc.animation,
            spot_animation: npc.spot_animation,
            spot_animation_stamp: npc.spot_animation_stamp,
        },
        local_player_index,
        hitmarks,
        tables,
    )
}

/// Derive health-bar-independent attack evidence for any actor view.
pub fn actor_local_attack_evidence(
    actor: &ActorView,
    local_player_index: usize,
    hitmarks: Option<&HitmarksView>,
    tables: &CombatTables,
) -> LocalAttackEvidence {
    local_attack_evidence(
        AttackSource {
            target: actor.target,
            animation: actor.animation,
            spot_animation: actor.spot_animation,
            spot_animation_stamp: actor.spot_animation_stamp,
        },
        local_player_index,
        hitmarks,
        tables,
    )
}

/// The posted animation, spot animation and target of one actor.
struct AttackSource {
    target: Option<ActorTargetView>,
    animation: i32,
    spot_animation: i32,
    spot_animation_stamp: i32,
}

fn local_attack_evidence(
    source: AttackSource,
    local_player_index: usize,
    hitmarks: Option<&HitmarksView>,
    tables: &CombatTables,
) -> LocalAttackEvidence {
    let targets_local = faces_us(source.target, local_player_index);
    let attack_animation = source.animation >= 0
        && tables
            .style_seq(source.animation)
            .is_some_and(|mask| mask.bits() != 0);
    let attack_spot = targets_local
        && match hitmarks {
            Some(marks) => {
                cycle_recent(marks.loop_cycle, source.spot_animation_stamp)
                    && tables
                        .style_spotanim(source.spot_animation)
                        .is_some_and(|row| row.where_ == StyleWhere::Attacker)
            }
            None => false,
        };
    let local_hitmark_recent = match hitmarks {
        Some(marks) => marks.marks.iter().any(|mark| {
            mark.cycle > 0
                && cycle_recent(marks.loop_cycle, mark.cycle)
                && matches!(mark.kind, HITMARK_BLOCK | HITMARK_DAMAGE)
        }),
        None => false,
    };
    LocalAttackEvidence {
        targets_local,
        attack_animation,
        attack_spot,
        local_hitmark_recent,
    }
}

const THREAT_VALID: u16 = 1;
const THREAT_FACT_LIVE: u16 = 1 << 1;
const PRIORITY_SHIFT: u16 = 2;
const PRIORITY_MASK: u16 = 0b111 << PRIORITY_SHIFT;
const HISTORY_SHIFT: u16 = 5;
const HISTORY_MASK: u16 = 0b1111 << HISTORY_SHIFT;
const THREAT_HAS_DUE: u16 = 1 << 9;
const FALLBACK_SHIFT: u16 = 10;
const FALLBACK_MASK: u16 = 0b111 << FALLBACK_SHIFT;
const FAMILY_SHIFT: u16 = 13;
const FAMILY_MASK: u16 = 0b111 << FAMILY_SHIFT;
const GLOBAL_OVERFLOW: u8 = 1;
const GLOBAL_UNKNOWN: u8 = 2;
const PRIORITY_IMPACT: u8 = 1;
const PRIORITY_ANIMATION: u8 = 2;
const PRIORITY_SPOT: u8 = 3;
const PRIORITY_PROJECTILE: u8 = 4;

/// Resolved incoming-projectile family. The due slot is deliberately just
/// evidence state; S3a does not add ranged/magic planner branches.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectileFamily {
    #[default]
    Unknown,
    NpcRanged,
    NpcSpell,
    PlayerRanged,
    PlayerThrown,
    PlayerSpell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum StyleObs {
    #[default]
    Unknown = 0,
    Melee = 1,
    Ranged = 2,
    Magic = 3,
    Dragonfire = 4,
}
#[inline]
fn decode_style(bits: u16) -> StyleObs {
    match bits {
        1 => StyleObs::Melee,
        2 => StyleObs::Ranged,
        3 => StyleObs::Magic,
        4 => StyleObs::Dragonfire,
        _ => StyleObs::Unknown,
    }
}

#[inline]
fn decode_family(bits: u16) -> ProjectileFamily {
    match bits {
        1 => ProjectileFamily::NpcRanged,
        2 => ProjectileFamily::NpcSpell,
        3 => ProjectileFamily::PlayerRanged,
        4 => ProjectileFamily::PlayerThrown,
        5 => ProjectileFamily::PlayerSpell,
        _ => ProjectileFamily::Unknown,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThreatEvents {
    pub damage: u16,
    pub positive_protected: u8,
}

/// Fixed-size attack evidence. No actor names or view rows are copied into it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DueAttribution {
    None,
    Unique(ActorRef),
    Ambiguous,
}
#[derive(Debug, Clone, Copy)]
pub struct ThreatSet {
    rows: [Threat; 4],
    hit_onset: HitOnset,
    impact_seen: i32,
    overflow_until: u16,
    unknown_tick: u16,
    unknown_until: u16,
    flags: u8,
}

impl Default for ThreatSet {
    fn default() -> Self {
        Self {
            rows: [Threat::EMPTY; 4],
            hit_onset: HitOnset::new(),
            impact_seen: -1,
            overflow_until: 0,
            unknown_tick: 0,
            unknown_until: 0,
            flags: 0,
        }
    }
}

const _: () = assert!(std::mem::size_of::<Threat>() <= 40);
const _: () = assert!(std::mem::size_of::<ThreatSet>() <= 176);

impl ThreatSet {
    /// Consume all newly observed attack evidence in a single allocation-free pass.
    pub fn observe(&mut self, frame: &Frame<'_>, tables: &CombatTables, tick: u16) -> ThreatEvents {
        self.begin_observation(tick);

        self.observe_attackers(frame, tables, tick);

        let active_protect = select::active_protect(frame, tables);
        self.update_unknown_fallbacks(tables, tick, active_protect);
        let live_before_hits = self.iter(tick).count();
        let facing = sole_facing(frame);
        let onsets = self.hit_onset.observe(&frame.hitmarks, frame.loop_cycle);
        let mut events = ThreatEvents::default();
        for (_, value, kind) in onsets {
            let source = self.onset_source(tick, facing);
            let Some(source) = source else {
                self.mark_unknown(tick);
                continue;
            };
            let Some(index) = self.ensure_actor(source, frame, tables, tick) else {
                self.mark_unknown(tick);
                continue;
            };
            let row = &mut self.rows[index];
            Self::record_impact(row, tick);
            if kind == HITMARK_DAMAGE && value > 0 {
                events.damage = events
                    .damage
                    .saturating_add(u16::try_from(value).unwrap_or(u16::MAX));
                if active_protect.is_some() {
                    events.positive_protected = events.positive_protected.saturating_add(1);
                }
                if source.kind == ActorKind::Player && live_before_hits == 1 {
                    let protected = active_protect == Some(row.style);
                    row.set_max_hit(select::facts::player_max_hit_floor(value, protected));
                }
                self.advance_fallback(index, tick, active_protect, live_before_hits);
            }
        }
        self.clear_due_rows(tick);
        self.retire_expired(tick);
        events
    }

    /// Expire what the previous observation left behind, before reading this one.
    fn begin_observation(&mut self, tick: u16) {
        self.expire_unknown(tick);
        self.expire_rows(tick);
        self.clear_npc_hints();
    }

    /// The actor an onset is attributed to: the retained due's unique actor, or
    /// the one facing actor when nothing unattributed is pending.
    fn onset_source(&self, tick: u16, facing: Option<ActorRef>) -> Option<ActorRef> {
        match self.due_source(tick) {
            DueAttribution::Unique(actor) => Some(actor),
            DueAttribution::Ambiguous => None,
            DueAttribution::None if !self.has_unattributed_event(tick) => facing,
            DueAttribution::None => None,
        }
    }

    /// Retire the due marks that fall due on this tick.
    fn clear_due_rows(&mut self, tick: u16) {
        for row in &mut self.rows {
            if row.has_due() && row.due_tick == tick {
                row.clear_due();
            }
        }
    }
    /// Hunt's isolate publishes the same actor identity, target, and
    /// in-combat facts in compact scene rows. Retain native fact-backed
    /// threat hints without reconstructing `NpcView` or a `Frame`. The
    /// rows arrive as a scan callback `(npc index, ident, in combat,
    /// target kind, target index)` so the caller streams them from a
    /// borrowed scene page without copying.
    pub fn observe_hunt(
        &mut self,
        npcs: HuntNpcScan<'_>,
        local_player_slot: i32,
        tables: &CombatTables,
        tick: u16,
    ) {
        self.expire_unknown(tick);
        self.expire_rows(tick);
        self.clear_npc_hints();
        npcs(
            &mut |(npc_index, ident, in_combat, target_kind, target_index)| {
                if !in_combat || target_kind != 2 || target_index != local_player_slot {
                    return;
                }
                let Ok(index) = u16::try_from(npc_index) else {
                    return;
                };
                let actor = ActorRef {
                    kind: ActorKind::Npc,
                    index,
                };
                self.forget_reused_slot(actor, ident);
                let Some(row_index) = self.ensure_npc(actor, ident, tables, tick) else {
                    return;
                };
                self.rows[row_index].set_fact_live(true);
            },
        );
        self.retire_expired(tick);
    }

    /// Live rows, including an NPC's current in-combat hint and recent event rows.
    pub fn iter(&self, tick: u16) -> impl Iterator<Item = &Threat> {
        self.rows.iter().filter(move |row| row.is_live(tick))
    }

    pub fn has_overflow(&self, tick: u16) -> bool {
        self.flags & GLOBAL_OVERFLOW != 0 && tick_until(self.overflow_until, tick)
    }

    pub fn has_unattributed_event(&self, tick: u16) -> bool {
        self.flags & GLOBAL_UNKNOWN != 0
            && tick_reached(tick, self.unknown_tick)
            && (tick == self.unknown_until || tick_until(self.unknown_until, tick))
    }

    fn has_unknown(&self, tick: u16) -> bool {
        self.has_overflow(tick) || self.has_unattributed_event(tick)
    }

    fn mark_unknown(&mut self, tick: u16) {
        self.mark_unknown_window(tick, tick, tick);
    }

    fn mark_unknown_window(&mut self, now: u16, start: u16, until: u16) {
        let pending = self.flags & GLOBAL_UNKNOWN != 0
            && (self.unknown_until == now || tick_until(self.unknown_until, now));
        if pending {
            let old_start = if tick_reached(now, self.unknown_tick) {
                0
            } else {
                self.unknown_tick.wrapping_sub(now)
            };
            let new_start = if tick_reached(now, start) {
                0
            } else {
                start.wrapping_sub(now)
            };
            let old_end = self.unknown_until.wrapping_sub(now);
            let new_end = until.wrapping_sub(now);
            self.unknown_tick = now.wrapping_add(old_start.min(new_start));
            self.unknown_until = now.wrapping_add(old_end.max(new_end));
        } else {
            self.unknown_tick = start;
            self.unknown_until = until;
        }
        self.flags |= GLOBAL_UNKNOWN;
    }

    fn expire_unknown(&mut self, tick: u16) {
        if self.flags & GLOBAL_UNKNOWN != 0
            && tick != self.unknown_until
            && tick_reached(tick, self.unknown_until)
        {
            self.flags &= !GLOBAL_UNKNOWN;
        }
    }
    fn mark_projectile_unknown(&mut self, projectile: &ProjectileView, tick: u16, loop_cycle: i32) {
        match projectile_due_window(projectile, tick, loop_cycle) {
            Some((start, until)) if until == tick || tick_until(until, tick) => {
                self.mark_unknown_window(tick, start, until);
            }
            Some(_) => {}
            None => self.mark_unknown(tick),
        }
    }
    fn mark_overflow(&mut self, tick: u16) {
        self.flags |= GLOBAL_OVERFLOW;
        self.overflow_until = tick.wrapping_add(THREAT_TTL);
    }

    fn expire_rows(&mut self, tick: u16) {
        for row in &mut self.rows {
            if row.valid() && !row.is_live(tick) {
                *row = Threat::EMPTY;
            }
        }
        for row in &mut self.rows {
            if row.has_due() && row.due_tick != tick && tick_reached(tick, row.due_tick) {
                row.clear_due();
            }
        }
        if self.flags & GLOBAL_OVERFLOW != 0 && !tick_until(self.overflow_until, tick) {
            self.flags &= !GLOBAL_OVERFLOW;
        }
    }

    fn retire_expired(&mut self, tick: u16) {
        for row in &mut self.rows {
            if row.valid() && !row.is_live(tick) {
                *row = Threat::EMPTY;
            }
        }
    }

    fn update_unknown_fallbacks(
        &mut self,
        tables: &CombatTables,
        tick: u16,
        active_protect: Option<StyleObs>,
    ) {
        for row in &mut self.rows {
            if !row.is_live(tick)
                || row.actor.kind != ActorKind::Npc
                || row.style != StyleObs::Unknown
            {
                continue;
            }
            let is_dragon = tables
                .npc(row.ident)
                .is_some_and(|fact| fact.dragonfire.is_some());
            if is_dragon {
                row.fallback_since = u16::MAX;
                continue;
            }
            if active_protect == Some(row.fallback_style()) {
                if row.fallback_since == u16::MAX {
                    row.fallback_since = tick;
                }
            } else {
                row.fallback_since = u16::MAX;
            }
        }
    }

    fn advance_fallback(
        &mut self,
        row_index: usize,
        tick: u16,
        protect: Option<StyleObs>,
        live: usize,
    ) {
        if live != 1 {
            return;
        }
        let row = &mut self.rows[row_index];
        let fallback = row.fallback_style();
        if row.actor.kind != ActorKind::Npc
            || row.style != StyleObs::Unknown
            || row.fallback_since == u16::MAX
            || protect != Some(fallback)
            || tick_age(tick, row.fallback_since) < 2
        {
            return;
        }
        let next = match fallback {
            StyleObs::Melee => StyleObs::Ranged,
            StyleObs::Ranged => StyleObs::Magic,
            StyleObs::Magic | StyleObs::Dragonfire | StyleObs::Unknown => StyleObs::Melee,
        };
        row.set_fallback_style(next);
        row.fallback_since = tick;
    }

    fn ensure_actor(
        &mut self,
        actor: ActorRef,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
    ) -> Option<usize> {
        match actor.kind {
            ActorKind::Npc => {
                let npc = frame
                    .npcs
                    .iter()
                    .find(|npc| npc.index == usize::from(actor.index))?;
                let ident = npc
                    .r#type
                    .and_then(|id| i32::try_from(id).ok())
                    .unwrap_or(-1);
                self.forget_reused_slot(actor, ident);
                self.ensure_npc(actor, ident, tables, tick)
            }
            ActorKind::Player => {
                let player = frame
                    .players
                    .iter()
                    .find(|player| player.index == usize::from(actor.index))?;
                let ident = player
                    .actor
                    .name
                    .as_deref()
                    .map(select::ident::fnv1a)
                    .unwrap_or(0);
                self.forget_reused_slot(actor, ident);
                self.ensure_player(player, actor, ident, tables, tick)
            }
        }
    }

    fn ensure_npc(
        &mut self,
        actor: ActorRef,
        ident: i32,
        tables: &CombatTables,
        tick: u16,
    ) -> Option<usize> {
        if let Some(index) = self.find_identity(actor, ident) {
            return Some(index);
        }
        let fact = tables.npc(ident);
        let style = fact.map_or(StyleObs::Unknown, npc_main_style);
        let rate = fact.map_or(0, |row| tables.npc_rate(row));
        let maximum = fact.and_then(select::facts::npc_max_hit);
        let row = Threat::new(actor, ident, style, rate, maximum, tick);
        self.insert_row(row, tick)
    }

    fn ensure_player(
        &mut self,
        player: &PlayerView,
        actor: ActorRef,
        ident: i32,
        tables: &CombatTables,
        tick: u16,
    ) -> Option<usize> {
        if let Some(index) = self.find_identity(actor, ident) {
            return Some(index);
        }
        let (style, rate, family) = player_style(player, tables);
        let mut row = Threat::new(actor, ident, style, rate, None, tick);
        row.animation_seen = -1;
        row.animation_frame = -1;
        row.set_projectile_family(family);
        self.insert_row(row, tick)
    }

    fn find_identity(&self, actor: ActorRef, ident: i32) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.valid() && row.actor == actor && row.ident == ident)
    }

    fn clear_npc_hints(&mut self) {
        for row in &mut self.rows {
            if row.actor.kind == ActorKind::Npc {
                row.set_fact_live(false);
            }
        }
    }

    fn forget_reused_slot(&mut self, actor: ActorRef, ident: i32) {
        for row in &mut self.rows {
            if row.valid()
                && row.actor.kind == actor.kind
                && row.actor.index == actor.index
                && row.ident != ident
            {
                *row = Threat::EMPTY;
            }
        }
    }

    fn insert_row(&mut self, row: Threat, tick: u16) -> Option<usize> {
        if let Some(index) = self.rows.iter().position(|old| !old.valid()) {
            self.rows[index] = row;
            return Some(index);
        }
        let (weakest, weight) = self
            .rows
            .iter()
            .enumerate()
            .min_by_key(|(_, old)| old.weight())
            .map(|(i, old)| (i, old.weight()))?;
        self.mark_overflow(tick);
        if row.weight() > weight {
            self.rows[weakest] = row;
            Some(weakest)
        } else {
            None
        }
    }

    fn record_event(
        row: &mut Threat,
        style: StyleObs,
        priority: u8,
        tick: u16,
        cycle: i32,
        decision_tick: Option<u16>,
    ) {
        let same_event = row.has_event() && tick_age(tick, row.last_seen) <= 2;
        if !same_event {
            row.style = style;
            row.last_seen = tick;
            row.mark_event();
            row.set_priority(priority);
            row.add_style_event(style);
            row.last_cycle = cycle;
        } else {
            let prior_priority = row.priority();
            if priority > prior_priority {
                row.style = style;
                row.set_priority(priority);
                if prior_priority == PRIORITY_IMPACT {
                    row.add_style_event(style);
                } else {
                    row.refine_latest_style(style);
                }
            }
            if cycle_newer(cycle, row.last_cycle) {
                row.last_cycle = cycle;
            }
        }
        if let Some(decision_tick) = decision_tick {
            if tick_until(decision_tick, row.last_decision) {
                row.last_decision = decision_tick;
            }
        }
    }

    fn record_unknown_onset(row: &mut Threat, tick: u16, cycle: i32) {
        if !row.has_event() || tick_age(tick, row.last_seen) > 2 {
            row.last_seen = tick;
            row.mark_event();
            row.set_priority(PRIORITY_IMPACT);
        }
        if tick_until(tick, row.last_decision) {
            row.last_decision = tick;
        }
        if cycle_newer(cycle, row.last_cycle) {
            row.last_cycle = cycle;
        }
    }

    fn record_impact(row: &mut Threat, tick: u16) {
        if !row.has_event() || tick_age(tick, row.last_seen) > 2 {
            row.last_seen = tick;
            row.mark_event();
            row.set_priority(PRIORITY_IMPACT);
        }
    }

    fn due_source(&self, tick: u16) -> DueAttribution {
        if self.has_unattributed_event(tick) {
            return DueAttribution::Ambiguous;
        }
        let mut found = None;
        for row in self.rows.iter().filter(|row| {
            row.is_live(tick)
                && row.has_due()
                && (row.due_tick == tick
                    || (row.projectile_family() == ProjectileFamily::Unknown
                        && tick_until(row.due_tick, tick)))
        }) {
            if row.projectile_family() == ProjectileFamily::Unknown
                || found.replace(row.actor).is_some()
            {
                return DueAttribution::Ambiguous;
            }
        }
        found.map_or(DueAttribution::None, DueAttribution::Unique)
    }
}

/// The sole actor currently facing the local player, regardless of attackability.
pub fn sole_facing(frame: &Frame<'_>) -> Option<ActorRef> {
    let me = frame.me();
    let mut found = None;
    for npc in frame.npcs.iter().filter(|row| faces_us(row.target, me)) {
        if found.is_some() {
            return None;
        }
        found = Some(ActorRef {
            kind: ActorKind::Npc,
            index: u16::try_from(npc.index).ok()?,
        });
    }
    for player in frame
        .players
        .iter()
        .filter(|row| faces_us(row.actor.target, me))
    {
        if found.is_some() {
            return None;
        }
        found = Some(ActorRef {
            kind: ActorKind::Player,
            index: u16::try_from(player.index).ok()?,
        });
    }
    found
}
