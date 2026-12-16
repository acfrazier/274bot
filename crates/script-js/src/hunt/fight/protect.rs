//! Hunt protection: the account's antifire sip tracking and the posted
//! prayer protection picker. A sip is a fresh consume message plus an
//! observed selected-antifire dose decrease; the picker reads the threat
//! set, the projectiles and the prayer schedule, and emits one prayer
//! click behind the shared three-tick schedule.

use super::{hunt_combat_tables, ANTIFIRE};
use crate::hunt::scene::{self, Scene};
use script::combat::policy;
use script::combat::schedule::{elapsed, InputEffect, OpKind, Schedule};
use script::combat::tables::{CombatTables, PotionKind};
use script::combat::threats::ThreatSet;
use script::native::ActionError;
use std::ops::ControlFlow;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct PendingProtect {
    pub(super) varp: Option<i32>,
    pub(super) schedule: Schedule,
}

/// Shared across Hunt Fight/Hold tokens, like the account's potion effect.
/// A fresh consume message plus an observed selected-antifire dose decrease
/// confirms a sip; merely owning, dropping or banking a potion does not.
#[derive(Default)]
pub(super) struct HuntAntifire {
    epoch: u64,
    last_chat: Option<i32>,
    doses: Option<i32>,
    sip: Option<u16>,
}

fn potion_dose_for(tables: &CombatTables, row_id: i32) -> Option<u8> {
    let potion = tables.potion(PotionKind::Antifire)?;
    potion
        .doses
        .iter()
        .flatten()
        .find(|dose| dose.id == row_id)
        .map(|dose| dose.doses)
}

fn sum_antifire_doses(session: &dyn scene::Pages, tables: &CombatTables) -> i32 {
    let mut sum = 0;
    session.for_each_inv(&mut |row| {
        if let Some(doses) = potion_dose_for(tables, row.id) {
            sum += row.count.saturating_mul(i32::from(doses));
        }
        ControlFlow::Continue(())
    });
    sum
}

fn drank_sip_line(last_chat: Option<i32>, line: scene::ChatLineRef<'_>) -> bool {
    let newer = match last_chat {
        None => true,
        Some(seq) => line.seq > seq,
    };
    if !newer {
        return false;
    }
    let text = line.text.as_bytes();
    text.get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"you drink"))
}

fn newer_seq(last_seq: Option<i32>, seq: i32) -> i32 {
    match last_seq {
        None => seq,
        Some(old) => old.max(seq),
    }
}

impl HuntAntifire {
    fn observe(&mut self, scene: &dyn Scene, tables: &CombatTables, tick: u16) -> bool {
        if self.epoch != scene.epoch() || scene.since_login().ingame() != Some(true) {
            *self = Self {
                epoch: scene.epoch(),
                ..Self::default()
            };
        }
        let session = scene.since_login();
        let mut doses: Option<i32> = None;
        if session.has_inv() {
            doses = Some(sum_antifire_doses(session, tables));
        }
        let mut drank = false;
        let mut last_seq: Option<i32> = None;
        session.for_each_chat_line(&mut |line| {
            drank |= drank_sip_line(self.last_chat, line);
            last_seq = Some(newer_seq(last_seq, line.seq));
            ControlFlow::Continue(())
        });
        if let Some(seq) = last_seq {
            self.last_chat = Some(newer_seq(self.last_chat, seq));
        }
        if drank && self.doses.zip(doses).is_some_and(|(old, new)| new < old) {
            self.sip = Some(tick);
        }
        if doses.is_some() {
            self.doses = doses;
        }
        self.sip.is_some_and(|sip| elapsed(tick, sip) < 600)
    }
}

pub(super) fn protect_observed() -> bool {
    scene::with_scene(|scene| session_protect_observed(scene.since_login()))
}

fn session_protect_observed(session: &dyn scene::Pages) -> bool {
    session.self_slot().is_some()
        && session.has_npcs()
        && session.has_projectiles()
        && session.has_varps()
        && session.stats().and_then(|stats| stats.prayer).is_some()
}

/// Whether the posted varp page carries `varp` set to 1.
fn varp_set(session: &dyn scene::Pages, varp: i32) -> bool {
    let mut set = false;
    session.for_each_varp(&mut |row| {
        if row.index == varp && row.value == 1 {
            set = true;
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    set
}

fn expire_or_admit_pending(pending: &mut PendingProtect, session: &dyn scene::Pages, tick: u16) {
    if pending.varp.is_some_and(|varp| varp_set(session, varp)) {
        pending.schedule.settle(OpKind::Prayer);
    } else if pending.schedule.pending(OpKind::Prayer)
        && pending.schedule.ready(OpKind::Prayer, tick)
    {
        pending.schedule.timeout(OpKind::Prayer);
        pending.varp = None;
    }
}

fn equipped_slot(session: &dyn scene::Pages, shield_id: i32) -> bool {
    let mut equipped = false;
    session.for_each_equipment(&mut |row| {
        if row.slot == Some(5) && row.id == shield_id {
            equipped = true;
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    equipped
}

fn shield_equipped(session: &dyn scene::Pages, tables: &CombatTables) -> bool {
    tables
        .selected()
        .item_by_alias("antidragonbreathshield")
        .is_some_and(|shield| equipped_slot(session, shield.id))
}

fn scan_hunt_npcs(session: &dyn scene::Pages, npcs: &mut dyn FnMut((i32, i32, bool, i32, i32))) {
    session.for_each_npc(&mut |npc| {
        npcs((
            npc.index,
            npc.id,
            npc.in_combat,
            npc.target_kind,
            npc.target_index,
        ));
        ControlFlow::Continue(())
    });
}

fn observe_hunt_threats(
    session: &dyn scene::Pages,
    threats: &mut ThreatSet,
    local_slot: i32,
    tables: &CombatTables,
    tick: u16,
) {
    threats.observe_hunt(
        &mut |npcs: &mut dyn FnMut((i32, i32, bool, i32, i32))| {
            scan_hunt_npcs(session, npcs);
        },
        local_slot,
        tables,
        tick,
    );
}

fn scan_hunt_projectiles(
    session: &dyn scene::Pages,
    emit: &mut dyn FnMut((i32, Option<usize>)) -> ControlFlow<()>,
) {
    session.for_each_projectile(&mut |projectile| {
        emit((
            projectile.spotanim,
            projectile.target_player_index.and_then(try_usize),
        ))
    });
}

fn try_usize(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

struct ProtectScan<'a> {
    session: &'a dyn scene::Pages,
    threats: &'a mut ThreatSet,
    local_index: usize,
    tables: &'a CombatTables,
    tick: u16,
    shield: bool,
    antifire: bool,
}

fn wanted_protect<'a>(scan: ProtectScan<'a>) -> Option<&'a api::game_data::PrayerFact> {
    let ProtectScan {
        session,
        threats,
        local_index,
        tables,
        tick,
        shield,
        antifire,
    } = scan;
    policy::wanted_protect_hunt(
        threats,
        local_index,
        &mut |emit: &mut dyn FnMut((i32, Option<usize>)) -> ControlFlow<()>| {
            scan_hunt_projectiles(session, emit);
        },
        tables,
        tick,
        policy::Defences { shield, antifire },
    )
}

fn prayer_ready(
    session: &dyn scene::Pages,
    prayer: &scene::Skill,
    wanted: &api::game_data::PrayerFact,
    pending: &PendingProtect,
    tick: u16,
) -> bool {
    prayer.base >= wanted.level
        && prayer.effective > 0
        && !varp_set(session, wanted.varp)
        && !(pending.varp == Some(wanted.varp) && !pending.schedule.ready(OpKind::Prayer, tick))
}

fn antifire_observed(scene: &dyn Scene, tables: &CombatTables, tick: u16) -> bool {
    ANTIFIRE.with(|state| state.borrow_mut().observe(scene, tables, tick))
}

/// Select protection from the posted scene pages, borrowed: the scans below
/// copy no rows. The shared three-tick prayer schedule suppresses pending
/// re-spam and expires a click that did not take.
pub(super) fn protect_button(
    threats: &mut ThreatSet,
    pending: &mut PendingProtect,
    tables: &CombatTables,
) -> Option<i32> {
    scene::with_scene(|scene| {
        let session = scene.since_login();
        let local_slot = session.self_slot()?;
        if !session.has_npcs() || !session.has_projectiles() || !session.has_varps() {
            return None;
        }
        let tick = scene.session_tick().unwrap_or_default() as u16;
        let prayer = session.stats()?.prayer?;
        expire_or_admit_pending(pending, session, tick);
        let shield = shield_equipped(session, tables);
        let antifire = antifire_observed(scene, tables, tick);
        observe_hunt_threats(session, threats, local_slot, tables, tick);
        let local_index = usize::try_from(local_slot).ok()?;
        let wanted = wanted_protect(ProtectScan {
            session,
            threats,
            local_index,
            tables,
            tick,
            shield,
            antifire,
        })?;
        if !prayer_ready(session, &prayer, wanted, pending, tick) {
            return None;
        }
        pending.varp = Some(wanted.varp);
        pending
            .schedule
            .admitted(OpKind::Prayer, tick, 0, false, InputEffect::PrayerOn);
        Some(wanted.button_com)
    })
}

/// The shared protect click: the antifire observation gate, the cached
/// combat tables and the prayer button pick, so the Fight and Hold
/// runtimes carry one implementation instead of two copies.
pub(super) fn protect_click_for(
    tables: &mut Option<Arc<CombatTables>>,
    threats: &mut ThreatSet,
    pending: &mut PendingProtect,
) -> Result<Option<i32>, ActionError> {
    if !protect_observed() {
        return Ok(None);
    }
    let tables = match tables.as_ref() {
        Some(tables) => tables,
        None => tables.insert(hunt_combat_tables()?),
    };
    Ok(protect_button(threats, pending, tables))
}
