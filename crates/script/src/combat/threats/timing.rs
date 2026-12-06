//! Tick and client-cycle arithmetic for attack evidence, and the projectile
//! timing rules that turn a launch into its hit-queue tick.
use super::super::frame::Frame;
use super::super::request::{ActorKind, ActorRef};
use super::super::select;
use super::super::tables::CombatTables;
use super::{ProjectileFamily, StyleObs, THREAT_TTL};
use api::snapshot::{ActorTargetView, NpcView, PlayerView, ProjectileView, WorldTile};

pub(super) fn faces_us(target: Option<ActorTargetView>, local_slot: usize) -> bool {
    target.is_some_and(|target| target.kind == ActorKind::Player && target.index == local_slot)
}

pub(super) fn tile_chebyshev(a: WorldTile, b: WorldTile) -> u32 {
    if a.level != b.level {
        u32::MAX
    } else {
        a.x.abs_diff(b.x).max(a.z.abs_diff(b.z))
    }
}

pub(super) fn npc_launch_distance(npc: &NpcView, src: WorldTile) -> u32 {
    tile_chebyshev(npc.network, src)
}

pub(super) fn npc_main_style(row: &api::game_data::NpcNameRow) -> StyleObs {
    match row.attack_kind {
        Some(api::game_data::NpcAttackKind::Ranged) => StyleObs::Ranged,
        Some(api::game_data::NpcAttackKind::Magic) => StyleObs::Magic,
        Some(api::game_data::NpcAttackKind::Mixed) | None => StyleObs::Melee,
    }
}

pub(super) fn player_style(
    player: &PlayerView,
    tables: &CombatTables,
) -> (StyleObs, u8, ProjectileFamily) {
    let Some(weapon) = player.weapon else {
        return (StyleObs::Melee, 0, ProjectileFamily::Unknown);
    };
    let Some(fact) = tables.weapon_style(weapon) else {
        return (StyleObs::Melee, 0, ProjectileFamily::Unknown);
    };
    let style = select::style_from_mask(super::super::tables::StyleMask(fact.style));
    let family = match (style, fact.category) {
        (StyleObs::Magic, _) => ProjectileFamily::PlayerSpell,
        (StyleObs::Ranged, 1 | 2) => ProjectileFamily::PlayerRanged,
        (StyleObs::Ranged, 3 | 4) => ProjectileFamily::PlayerThrown,
        _ => ProjectileFamily::Unknown,
    };
    (
        if style == StyleObs::Unknown {
            StyleObs::Melee
        } else {
            style
        },
        fact.attackrate,
        family,
    )
}
pub(super) fn projectile_family(
    actor: ActorRef,
    style: StyleObs,
    frame: &Frame<'_>,
    tables: &CombatTables,
) -> ProjectileFamily {
    match (actor.kind, style) {
        (ActorKind::Npc, StyleObs::Ranged) => ProjectileFamily::NpcRanged,
        (ActorKind::Npc, StyleObs::Magic) => ProjectileFamily::NpcSpell,
        (ActorKind::Player, StyleObs::Magic) => ProjectileFamily::PlayerSpell,
        (ActorKind::Player, StyleObs::Ranged) => frame
            .players
            .iter()
            .find(|player| player.index == usize::from(actor.index))
            .map_or(ProjectileFamily::Unknown, |player| {
                player_style(player, tables).2
            }),
        _ => ProjectileFamily::Unknown,
    }
}

/// Recover emission chronology from the family-specific visual start delay.
pub(super) fn projectile_launch_cycle(
    projectile: &ProjectileView,
    family: ProjectileFamily,
) -> Option<i32> {
    projectile
        .t1
        .checked_sub(projectile_launch_delay(family)?)
        .filter(|cycle| *cycle >= 0)
}

pub(super) fn projectile_launch_delay(family: ProjectileFamily) -> Option<i32> {
    match family {
        ProjectileFamily::NpcRanged | ProjectileFamily::PlayerThrown => Some(32),
        ProjectileFamily::PlayerRanged => Some(41),
        ProjectileFamily::NpcSpell | ProjectileFamily::PlayerSpell => Some(51),
        ProjectileFamily::Unknown => None,
    }
}

/// Reconstruct the hit-queue tick independently of projectile visual flight.
pub(super) fn projectile_due_tick(
    projectile: &ProjectileView,
    family: ProjectileFamily,
    tick: u16,
    loop_cycle: i32,
) -> Option<u16> {
    let flight = projectile.t2.checked_sub(projectile.t1)?;
    if flight < 0 {
        return None;
    }
    let launch_delay = projectile_launch_delay(family)?;
    let launch_cycle = projectile_launch_cycle(projectile, family)?;
    let delay = launch_delay.saturating_add(flight);
    let spell_offset = i32::from(family == ProjectileFamily::PlayerSpell);
    let due_after_launch = u16::try_from(delay.div_euclid(30).saturating_add(spell_offset)).ok()?;
    Some(cycle_to_tick(tick, loop_cycle, launch_cycle).wrapping_add(due_after_launch))
}

/// The narrowest launch-relative queue window available when family is unknown.
pub(super) fn projectile_due_window(
    projectile: &ProjectileView,
    tick: u16,
    loop_cycle: i32,
) -> Option<(u16, u16)> {
    let flight = projectile.t2.checked_sub(projectile.t1)?;
    if !(0..=i32::from(THREAT_TTL) * 30).contains(&flight) {
        return None;
    }
    let mut earliest = None;
    let mut latest = None;
    for family in [
        ProjectileFamily::NpcRanged,
        ProjectileFamily::PlayerRanged,
        ProjectileFamily::NpcSpell,
        ProjectileFamily::PlayerSpell,
    ] {
        let Some(due) = projectile_due_tick(projectile, family, tick, loop_cycle) else {
            continue;
        };
        let offset = due.wrapping_sub(tick) as i16;
        if earliest.is_none_or(|first: u16| offset < first.wrapping_sub(tick) as i16) {
            earliest = Some(due);
        }
        if latest.is_none_or(|last: u16| offset > last.wrapping_sub(tick) as i16) {
            latest = Some(due);
        }
    }
    Some((earliest?, latest?))
}

pub(super) fn cycle_recent(now: i32, then: i32) -> bool {
    if then < 0 {
        return false;
    }
    let age = now.wrapping_sub(then);
    (0..=i32::from(THREAT_TTL) * 30).contains(&age) || (0..=30).contains(&then.wrapping_sub(now))
}

pub(super) fn cycle_to_tick(tick: u16, loop_cycle: i32, event_cycle: i32) -> u16 {
    let age = loop_cycle.wrapping_sub(event_cycle).max(0).div_euclid(30);
    tick.wrapping_sub(u16::try_from(age).unwrap_or(u16::MAX))
}

pub(super) fn tick_reached(now: u16, deadline: u16) -> bool {
    now.wrapping_sub(deadline) < 0x8000
}

pub(super) fn clamp_frame(frame: i32) -> i16 {
    i16::try_from(frame).unwrap_or(if frame < 0 { -1 } else { i16::MAX })
}

pub(super) fn tick_age(now: u16, then: u16) -> u16 {
    now.wrapping_sub(then)
}

pub(super) fn tick_until(until: u16, now: u16) -> bool {
    let remaining = until.wrapping_sub(now);
    remaining != 0 && remaining < 0x8000
}

pub(super) fn cycle_newer(now: i32, then: i32) -> bool {
    now.wrapping_sub(then) > 0
}
