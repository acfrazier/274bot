//! One threat row: an actor's identity, its style history, its timing and its
//! pending projectile due, packed into the row's metadata word.
use super::super::request::{ActorKind, ActorRef};
use super::{
    decode_family, decode_style, tick_age, ProjectileFamily, StyleObs, FALLBACK_MASK,
    FALLBACK_SHIFT, FAMILY_MASK, FAMILY_SHIFT, HISTORY_MASK, HISTORY_SHIFT, PRIORITY_MASK,
    PRIORITY_SHIFT, THREAT_FACT_LIVE, THREAT_HAS_DUE, THREAT_TTL, THREAT_VALID,
};

/// One threat row. Four rows plus the shared onset consumer fit in 176 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Threat {
    pub actor: ActorRef,
    /// NPC type id, or FNV-1a of the observed player name.
    pub ident: i32,
    pub(super) last_cycle: i32,
    pub(super) animation_seen: i32,
    pub(super) recent: u32,
    pub last_seen: u16,
    pub last_decision: u16,
    pub(super) fallback_since: u16,
    /// The launcher's main-family hit-queue tick, retained after visual expiry.
    pub due_tick: u16,
    pub(super) max_hit: i16,
    pub(super) animation_frame: i16,
    pub rate: u8,
    pub style: StyleObs,
    pub(super) meta: u16,
}

impl Threat {
    pub(super) const EMPTY: Self = Self {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 0,
        },
        ident: 0,
        last_cycle: -1,
        animation_seen: -1,
        recent: 0,
        last_seen: 0,
        last_decision: 0,
        fallback_since: u16::MAX,
        due_tick: 0,
        max_hit: -1,
        animation_frame: -1,
        rate: 0,
        style: StyleObs::Unknown,
        meta: 0,
    };

    pub(super) fn new(
        actor: ActorRef,
        ident: i32,
        style: StyleObs,
        rate: u8,
        max_hit: Option<u8>,
        tick: u16,
    ) -> Self {
        let mut row = Self {
            actor,
            ident,
            style,
            rate,
            max_hit: max_hit.map_or(-1, i16::from),
            last_seen: tick,
            last_decision: tick,
            ..Self::EMPTY
        };
        row.meta = THREAT_VALID;
        row.set_fallback_style(StyleObs::Melee);
        row
    }

    #[inline]
    pub fn is_live(&self, tick: u16) -> bool {
        self.valid() && (self.fact_live() || tick_age(tick, self.last_seen) <= THREAT_TTL)
    }

    #[inline]
    pub fn next_decision(&self) -> u16 {
        self.last_decision.wrapping_add(u16::from(self.rate))
    }
    #[inline]
    pub fn max_hit_est(&self) -> Option<u8> {
        u8::try_from(self.max_hit).ok()
    }

    #[inline]
    pub fn fallback_style(&self) -> StyleObs {
        decode_style((self.meta & FALLBACK_MASK) >> FALLBACK_SHIFT)
    }

    pub fn projectile_family(&self) -> ProjectileFamily {
        decode_family((self.meta & FAMILY_MASK) >> FAMILY_SHIFT)
    }

    #[inline]
    pub fn has_event(&self) -> bool {
        self.priority() != 0
    }

    #[inline]
    pub fn recent_count(&self, style: StyleObs) -> u8 {
        let wanted = style as u32;
        let len = self.history_len();
        (0..len)
            .filter(|slot| ((self.recent >> (u32::from(*slot) * 3)) & 0b111) == wanted)
            .count() as u8
    }
    #[inline]
    pub fn recent_position(&self, style: StyleObs) -> Option<u8> {
        let wanted = style as u32;
        (0..self.history_len())
            .find(|slot| ((self.recent >> (u32::from(*slot) * 3)) & 0b111) == wanted)
    }

    #[inline]
    pub(super) fn has_due(&self) -> bool {
        self.meta & THREAT_HAS_DUE != 0
    }
    #[inline]
    pub fn history_len(&self) -> u8 {
        ((self.meta & HISTORY_MASK) >> HISTORY_SHIFT) as u8
    }

    #[inline]
    pub(super) fn valid(&self) -> bool {
        self.meta & THREAT_VALID != 0
    }

    #[inline]
    pub(super) fn fact_live(&self) -> bool {
        self.meta & THREAT_FACT_LIVE != 0
    }

    #[inline]
    pub(super) fn priority(&self) -> u8 {
        ((self.meta & PRIORITY_MASK) >> PRIORITY_SHIFT) as u8
    }
    pub(super) fn set_priority(&mut self, value: u8) {
        self.meta = (self.meta & !PRIORITY_MASK) | (u16::from(value.min(7)) << PRIORITY_SHIFT);
    }

    pub(super) fn set_fallback_style(&mut self, style: StyleObs) {
        self.meta = (self.meta & !FALLBACK_MASK) | ((style as u16) << FALLBACK_SHIFT);
    }

    pub(super) fn set_projectile_family(&mut self, family: ProjectileFamily) {
        self.meta = (self.meta & !FAMILY_MASK) | ((family as u16) << FAMILY_SHIFT);
    }

    pub(super) fn set_fact_live(&mut self, live: bool) {
        if live {
            self.meta |= THREAT_FACT_LIVE;
        } else {
            self.meta &= !THREAT_FACT_LIVE;
        }
    }

    pub(super) fn mark_event(&mut self) {
        self.set_fact_live(false);
    }

    pub(super) fn add_style_event(&mut self, style: StyleObs) {
        let len = self.history_len();
        self.recent = ((self.recent << 3) | u32::from(style as u8)) & 0x00ff_ffff;
        self.meta = (self.meta & !HISTORY_MASK)
            | (u16::from(len.saturating_add(1).min(8)) << HISTORY_SHIFT);
    }
    pub(super) fn refine_latest_style(&mut self, style: StyleObs) {
        if self.history_len() == 0 {
            self.add_style_event(style);
        } else {
            self.recent = (self.recent & !0b111) | u32::from(style as u8);
        }
    }
    pub(super) fn add_due(&mut self, tick: u16, family: ProjectileFamily) {
        self.due_tick = tick;
        self.set_projectile_family(family);
        self.meta |= THREAT_HAS_DUE;
    }
    pub(super) fn clear_due(&mut self) {
        self.meta &= !THREAT_HAS_DUE;
        self.due_tick = 0;
        self.set_projectile_family(ProjectileFamily::Unknown);
    }

    pub(super) fn set_max_hit(&mut self, hit: Option<u8>) {
        if let Some(hit) = hit {
            self.max_hit = self.max_hit.max(i16::from(hit));
        }
    }

    pub(super) fn weight(&self) -> u16 {
        self.max_hit_est().map_or(u16::MAX, u16::from)
    }
}
