//! Residual danger and burst of the threat set: what the live attackers can
//! still land on the local player under a protection, and how much a bite
//! sent now must cover.
use super::super::frame::Frame;
use super::super::policy::{self, Defences};
use super::super::request::ActorRef;
use super::super::select;
use super::super::tables::CombatTables;
use super::{tick_reached, StyleObs, Threat, ThreatSet, GLOBAL_UNKNOWN};

impl ThreatSet {
    /// A launched impact is still charged at its raw maximum. Toggling
    /// protection now cannot change a hit the server has already queued.
    pub(crate) fn pending_raw_damage(&self, tick: u16) -> Option<i32> {
        if self.has_overflow(tick)
            || (self.flags & GLOBAL_UNKNOWN != 0 && !tick_reached(tick, self.unknown_tick))
            || self.has_unattributed_event(tick)
        {
            return None;
        }
        self.rows
            .iter()
            .filter(|row| row.has_due())
            .try_fold(0i32, |sum, row| {
                Some(sum.saturating_add(i32::from(row.max_hit_est()?)))
            })
    }

    /// Sum one attack event's residual damage. `None` is explicitly Unknown.
    pub fn danger(
        &self,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
        shield: bool,
        antifire: bool,
    ) -> Option<i32> {
        self.danger_with(
            tables,
            tick,
            Defences { shield, antifire },
            select::active_protect(frame, tables),
        )
    }

    /// The input phase installs a planned protection before NPC decisions.
    pub(crate) fn danger_with(
        &self,
        tables: &CombatTables,
        tick: u16,
        defences: Defences,
        protect: Option<StyleObs>,
    ) -> Option<i32> {
        self.danger_except(tables, tick, defences, protect, None)
    }

    /// A confirmed corpse can retain an event row until its threat TTL expires.
    pub(crate) fn danger_except(
        &self,
        tables: &CombatTables,
        tick: u16,
        defences: Defences,
        protect: Option<StyleObs>,
        corpse: Option<ActorRef>,
    ) -> Option<i32> {
        self.total_except(tables, tick, defences, protect, corpse, |_| 1)
    }

    /// The most damage that can land before a bite sent now takes effect:
    /// each live attacker's residual hit once per attack it can make inside
    /// the bite delay ([`policy::hits_before_bite`]). It is never below
    /// [`Self::danger`] and is `None` when the danger is unknown.
    pub fn burst(
        &self,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
        shield: bool,
        antifire: bool,
    ) -> Option<i32> {
        self.burst_with(
            tables,
            tick,
            Defences { shield, antifire },
            select::active_protect(frame, tables),
        )
    }

    /// [`Self::burst`] under a planned protection.
    pub(crate) fn burst_with(
        &self,
        tables: &CombatTables,
        tick: u16,
        defences: Defences,
        protect: Option<StyleObs>,
    ) -> Option<i32> {
        self.total_except(tables, tick, defences, protect, None, |threat| {
            policy::hits_before_bite(threat.rate)
        })
    }

    fn total_except(
        &self,
        tables: &CombatTables,
        tick: u16,
        defences: Defences,
        protect: Option<StyleObs>,
        corpse: Option<ActorRef>,
        hits: impl Fn(&Threat) -> i32,
    ) -> Option<i32> {
        if self.has_unknown(tick) {
            return None;
        }
        let mut total = 0i32;
        for threat in self
            .iter(tick)
            .filter(|threat| Some(threat.actor) != corpse)
        {
            let style = if threat.style == StyleObs::Unknown {
                threat.fallback_style()
            } else {
                threat.style
            };
            let residual = select::residual(threat, style, protect, tables, defences)?;
            total = total.saturating_add(residual.saturating_mul(hits(threat)));
        }
        Some(total)
    }
}
