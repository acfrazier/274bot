use super::super::NavBot;
use super::*;
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::combat::guard::GUARD_PRAYER_WINDOW_TICKS;
use script::combat::schedule::elapsed;
use script::combat::GuardOp;
use std::sync::Arc;

impl WalkGuardOff {
    pub(crate) fn blocks_nav(&self, tick: u16) -> bool {
        elapsed(tick, self.nav_defer_tick) < GUARD_PRAYER_WINDOW_TICKS
    }
}

pub(in super::super) fn owe_walk_guard_off(bot: &mut NavBot) {
    bot.manual_guard_generation = None;
    if let Some(guard) = bot.walk_guard.take() {
        let awaiting_on = guard.pending_protect().is_some();
        let admitted_tick = guard.pending_protect_tick().unwrap_or_default();
        let (end, fallback_component) = guard.end();
        if let GuardOp::IfButton { component } = end {
            if component > 0 && bot.walk_guard_off.is_none() {
                bot.walk_guard_off = Some(WalkGuardOff {
                    component,
                    fallback_component,
                    admitted_tick,
                    nav_defer_tick: admitted_tick,
                    start_at_first_pump: !awaiting_on,
                    awaiting_on,
                    off_tick: None,
                    retried: false,
                });
            }
        }
    }
}

pub(crate) fn owe_combat_prayers_off(
    bot: &mut NavBot,
    owned: script::combat::RaisedPrayers,
    tick: u16,
) {
    if owned.is_empty() {
        return;
    }
    if let Some(debt) = bot.combat_prayer_off.as_mut() {
        debt.owned.merge(owned);
        debt.awaiting_on.merge(owned);
    } else {
        bot.combat_prayer_off = Some(CombatPrayerOff {
            owned,
            awaiting_on: owned,
            admitted_tick: tick,
            current: None,
        });
    }
}

pub(crate) fn finish_combat_prayers(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    account: Option<&str>,
) {
    if bot.combat_prayer_off.is_none() {
        return;
    }
    if snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == 3 && stat.effective == 0)
    {
        bot.combat_prayer_off = None;
        return;
    }
    let Some(debt) = bot.combat_prayer_off.as_mut() else {
        return;
    };
    let Some(data) = prayer_cleanup_data(driver.revision()) else {
        return;
    };
    observe_owed_prayers(debt, snapshot, &data);
    if current_prayer_retired(debt, &data) {
        debt.current = None;
    }
    if debt.current.is_none() {
        let Some(fact) = data
            .prayers()
            .iter()
            .find(|fact| debt.owned.contains(fact.varp))
        else {
            bot.combat_prayer_off = None;
            return;
        };
        debt.current = Some(WalkGuardOff {
            component: fact.button_com,
            admitted_tick: debt.admitted_tick,
            nav_defer_tick: debt.admitted_tick,
            awaiting_on: debt.awaiting_on.contains(fact.varp),
            off_tick: None,
            fallback_component: None,
            start_at_first_pump: false,
            retried: false,
        });
    }
    let off = debt.current.as_mut().expect("selected owed prayer");
    if !finish_prayer_off(driver, snapshot, off, account) {
        if let Some(fact) = data
            .prayers()
            .iter()
            .find(|fact| fact.button_com == off.component)
        {
            debt.owned.remove(fact.varp);
        }
        debt.current = None;
        if debt.owned.is_empty() {
            bot.combat_prayer_off = None;
        }
    }
}

/// Observes the owed prayer mask. Observe the whole mask while clicks are
/// serialized. Once an accepted raise was seen on, its first off row
/// relinquishes ownership immediately.
fn observe_owed_prayers(
    debt: &mut CombatPrayerOff,
    snapshot: &GameSnapshot,
    data: &api::game_data::SelectedGameData,
) {
    let age = elapsed(snapshot.tick() as u16, debt.admitted_tick);
    for fact in data.prayers() {
        if !debt.owned.contains(fact.varp) {
            continue;
        }
        let mut value = None;
        if snapshot.ingame() && snapshot.scene_state() == 2 {
            value = snapshot
                .varps()
                .iter()
                .find(|row| row.index == fact.varp)
                .map(|row| row.value);
        }
        if debt.awaiting_on.contains(fact.varp) {
            if age > GUARD_PRAYER_WINDOW_TICKS
                || (age == GUARD_PRAYER_WINDOW_TICKS && value != Some(1))
            {
                debt.owned.remove(fact.varp);
            } else if value == Some(1) {
                debt.awaiting_on.remove(fact.varp);
            }
        } else if value == Some(0) {
            debt.owned.remove(fact.varp);
        }
    }
}

/// Whether the current prayer's button row no longer matches an owed prayer.
fn current_prayer_retired(debt: &CombatPrayerOff, data: &api::game_data::SelectedGameData) -> bool {
    let Some(off) = debt.current.as_ref() else {
        return false;
    };
    data.prayers()
        .iter()
        .any(|fact| fact.button_com == off.component && !debt.owned.contains(fact.varp))
}

pub(crate) fn finish_walk_guard<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    account: Option<&str>,
) {
    if let Some(off) = bot.walk_guard_off.as_mut() {
        if !finish_prayer_off(driver, snapshot, off, account) {
            bot.walk_guard_off = None;
        }
    }
}

pub(super) fn prayer_cleanup_data(
    revision: api::selected::ClientRevision,
) -> Option<Arc<api::game_data::SelectedGameData>> {
    // Preserve legacy cleanup for 274/289 drivers and recording stubs.
    api::game_data::for_revision(if revision.is_377() {
        revision
    } else {
        api::selected::ClientRevision::R289
    })
    .ok()
}

pub(super) fn prayer_varp_value(
    snapshot: &GameSnapshot,
    component: i32,
    revision: api::selected::ClientRevision,
) -> Option<i32> {
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return None;
    }
    let data = prayer_cleanup_data(revision)?;
    let fact = data
        .prayers()
        .iter()
        .find(|fact| fact.button_com == component)?;
    snapshot
        .varps()
        .iter()
        .find(|row| row.index == fact.varp)
        .map(|row| row.value)
}

pub(super) fn log_prayer_off_drop(off: &WalkGuardOff, account: Option<&str>, reason: &'static str) {
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Warn,
        slot = account.unwrap_or(""),
        "prayer cleanup drops protect debt component={} awaiting_on={} retry={} reason={}",
        off.component,
        off.awaiting_on,
        off.retried,
        reason
    );
}

pub(super) fn finish_prayer_off(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    off: &mut WalkGuardOff,
    account: Option<&str>,
) -> bool {
    let tick = snapshot.tick() as u16;
    // Death deactivates all prayers on the server, and a disconnected session
    // cannot admit a click. Session reset discards its temporary-varp debt.
    if player_dead(snapshot) {
        return false;
    }
    if off.start_at_first_pump {
        off.admitted_tick = tick;
        off.nav_defer_tick = tick;
        off.start_at_first_pump = false;
    }
    let Some((age, value)) = prayer_off_window(driver, snapshot, off, account, tick) else {
        return false;
    };
    if value != Some(1) {
        return unobserved_prayer_off(off, account, age);
    }
    off.awaiting_on = false;
    off.fallback_component = None;
    if !off_click_admitted(off, tick) {
        return true;
    }
    if apply_guard_op(
        driver,
        snapshot,
        &GuardOp::IfButton {
            component: off.component,
        },
        account,
    ) {
        off.off_tick.get_or_insert(tick);
    } else if off.off_tick.is_none() && age >= GUARD_PRAYER_WINDOW_TICKS {
        log_prayer_off_drop(off, account, "off click refused within cleanup window");
        return false;
    }
    true
}

/// Whether the player is dead: death deactivates all prayers on the server.
pub(super) fn player_dead(snapshot: &GameSnapshot) -> bool {
    snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == 3 && stat.effective == 0)
}

/// The age and observed value of a protect switch that still needs its
/// cleanup click, or `None` when the cleanup is done or its window dropped.
fn prayer_off_window(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    off: &mut WalkGuardOff,
    account: Option<&str>,
    tick: u16,
) -> Option<(u16, Option<i32>)> {
    let mut age = elapsed(tick, off.admitted_tick);
    let mut value = prayer_varp_value(snapshot, off.component, driver.revision());
    if value == Some(0) && !off.awaiting_on {
        return None;
    }
    // An enable first seen after its admission window cannot safely be
    // attributed to this walk: a user may have raised it in the meantime.
    let expired_enable = off.awaiting_on
        && (age > GUARD_PRAYER_WINDOW_TICKS
            || (age == GUARD_PRAYER_WINDOW_TICKS && value != Some(1)));
    if expired_enable {
        if !retire_expired_enable(driver, snapshot, off, account, tick, value) {
            return None;
        }
        age = 0;
        value = Some(1);
    }
    let off_age = off.off_tick.map(|sent| elapsed(tick, sent));
    let expired_off = off_age.is_some_and(|age| {
        age >= GUARD_PRAYER_WINDOW_TICKS * 2
            || (age >= GUARD_PRAYER_WINDOW_TICKS && value.is_none())
    });
    if expired_off {
        log_prayer_off_drop(off, account, "off not observed within bounded retry window");
        return None;
    }
    Some((age, value))
}

/// Retires an enable that was not observed in its window: the owned fallback
/// component takes over when it is observed on. Returns whether it did.
fn retire_expired_enable(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    off: &mut WalkGuardOff,
    account: Option<&str>,
    tick: u16,
    value: Option<i32>,
) -> bool {
    let Some(fallback_component) = off.fallback_component.filter(|_| value != Some(1)) else {
        log_prayer_off_drop(off, account, "enable not observed within 3 ticks");
        return false;
    };
    if prayer_varp_value(snapshot, fallback_component, driver.revision()) != Some(1) {
        log_prayer_off_drop(
            off,
            account,
            "enable not observed within 3 ticks; owned fallback not observed on",
        );
        return false;
    }
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Warn,
        slot = account.unwrap_or(""),
        "walk guard retires owned fallback component={} after dropped switch component={}",
        fallback_component,
        off.component
    );
    off.component = fallback_component;
    off.fallback_component = None;
    off.admitted_tick = tick;
    off.start_at_first_pump = false;
    off.awaiting_on = false;
    off.off_tick = None;
    off.retried = false;
    true
}

/// A switch observed off without its cleanup click: dropped once its
/// admission window has run out. Returns whether the cleanup stays owed.
fn unobserved_prayer_off(off: &WalkGuardOff, account: Option<&str>, age: u16) -> bool {
    if !off.awaiting_on && off.off_tick.is_none() && age >= GUARD_PRAYER_WINDOW_TICKS {
        log_prayer_off_drop(
            off,
            account,
            "owned protect varp unavailable within cleanup window",
        );
        return false;
    }
    true
}

/// Whether the cleanup click may be sent now: a click already sent waits out
/// its window, and one bounded retry is spent on the first resend.
fn off_click_admitted(off: &mut WalkGuardOff, tick: u16) -> bool {
    let Some(age) = off.off_tick.map(|sent| elapsed(tick, sent)) else {
        return true;
    };
    if age < GUARD_PRAYER_WINDOW_TICKS || off.retried {
        return false;
    }
    // One bounded retry, only while this exact protect is still observed
    // on. A refusal also spends the retry, never an unbounded send loop.
    off.retried = true;
    true
}
