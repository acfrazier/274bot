//! Protection choices: the prayer that answers an attack style, the damage a
//! threat can still land under it, and which protection is active.
use super::super::frame::Frame;
use super::super::policy::Defences;
use super::super::request::ActorKind;
use super::super::tables::{CombatTables, PrayerRole, StyleMask};
use super::super::threats::{StyleObs, Threat};
use super::facts;
use api::game_data::{NpcNameRow, PrayerFact};

/// Candidate protect prayer for an attack style. Prayer tiers are generated
/// in level order: Magic, Missiles, Melee.
pub(crate) fn protect_fact(tables: &CombatTables, style: StyleObs) -> Option<&PrayerFact> {
    let tier = match style {
        StyleObs::Magic | StyleObs::Dragonfire => 0,
        StyleObs::Ranged => 1,
        StyleObs::Melee | StyleObs::Unknown => 2,
    };
    tables.prayer(PrayerRole::Protect, tier)
}

#[inline]
pub(crate) fn style_from_mask(mask: StyleMask) -> StyleObs {
    match mask.bits() {
        1 => StyleObs::Melee,
        2 => StyleObs::Ranged,
        4 => StyleObs::Magic,
        8 => StyleObs::Dragonfire,
        _ => StyleObs::Unknown,
    }
}

/// The first style, in Melee, Ranged, Magic order, whose protection is on.
pub(crate) fn active_protect(frame: &Frame<'_>, tables: &CombatTables) -> Option<StyleObs> {
    [StyleObs::Melee, StyleObs::Ranged, StyleObs::Magic]
        .into_iter()
        .find(|style| protect_on(frame, tables, *style))
}

/// Whether the protection prayer for `style` is switched on.
fn protect_on(frame: &Frame<'_>, tables: &CombatTables, style: StyleObs) -> bool {
    protect_fact(tables, style).is_some_and(|row| prayer_on(frame, row.varp))
}

#[inline]
pub(crate) fn prayer_on(frame: &Frame<'_>, varp: i32) -> bool {
    varp.checked_sub(83)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| frame.prayers.get(index))
        .copied()
        .unwrap_or(false)
}

/// Maximum incoming damage of one threat under its current/selected style.
pub(crate) fn residual(
    threat: &Threat,
    style: StyleObs,
    protect: Option<StyleObs>,
    tables: &CombatTables,
    defences: Defences,
) -> Option<i32> {
    match threat.actor.kind {
        ActorKind::Player => {
            let maximum = i32::from(threat.max_hit_est()?);
            if protect == Some(style) {
                Some(maximum.saturating_mul(6) / 10)
            } else {
                Some(maximum)
            }
        }
        ActorKind::Npc => {
            let row = tables.npc(threat.ident)?;
            if style == StyleObs::Dragonfire {
                return row.dragonfire.and_then(|kind| {
                    facts::dragonfire_residual(
                        kind,
                        facts::BreathDefence {
                            shield: defences.shield,
                            antifire: defences.antifire,
                            protect_magic: protect == Some(StyleObs::Magic),
                        },
                    )
                });
            }
            let maximum = facts::npc_style_max_hit(row, style)?;
            if protect == Some(style) {
                Some(0)
            } else {
                Some(maximum)
            }
        }
    }
}

/// Whether any active NPC threat is overwhelmingly melee-dominant and should
/// prefer Protect from Melee over secondary ranged/magic probes.
pub(crate) fn threats_melee_dominant(
    threats: &super::super::threats::ThreatSet,
    tables: &CombatTables,
    tick: u16,
) -> bool {
    threats.iter(tick).any(|threat| {
        threat.actor.kind == ActorKind::Npc
            && tables.npc(threat.ident).is_some_and(npc_row_melee_dominant)
    })
}

fn npc_row_melee_dominant(row: &NpcNameRow) -> bool {
    let str_lvl = row.strength.unwrap_or(0).max(0);
    let melee = str_lvl.saturating_add(row.strengthbonus.unwrap_or(0).max(0));
    let ranged = row
        .ranged
        .unwrap_or(0)
        .max(0)
        .saturating_add(row.rangebonus.unwrap_or(0).max(0));
    let magic = row.magic.max(0).saturating_add(row.magicattack.max(0));
    row.bespoke
        && !row.ap_attack
        && row.dragonfire.is_none()
        && row.attack_kind.is_none()
        && str_lvl >= 100
        && melee >= ranged.saturating_mul(2)
        && melee >= magic.saturating_mul(2)
}
