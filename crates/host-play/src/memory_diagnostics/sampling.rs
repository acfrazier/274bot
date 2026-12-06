use super::geometry::{build_gatherer_geometry, sample_position, SampledPosition};
use super::*;

/// The facts one frame contributes to a bot's evidence.
struct FrameObservation {
    tick: u64,
    new_tick: bool,
    xp: Option<i32>,
    combat: Option<i32>,
    tile: Option<WorldTile>,
    budget_ticks: u32,
}

pub(crate) fn gatherer_frame(c: &client::client::Client, name: &str, run_state: Option<RunState>) {
    if !GATHERER_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let tick = c.gens.player_info;
    let xp = c.stat_xp.get(GATHERER_WOODCUTTING_STAT).copied();
    let combat = c.local_player.as_ref().map(|player| player.combat_level);
    let tile = current_tile(c);
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(fleet) = all.as_mut() else { return };
    let Some(bot) = fleet.bots.get(name) else {
        return;
    };
    let budget_ticks = fleet.budget_ticks;
    let new_tick = bot.last_tick != Some(tick);
    let should_sample = new_tick && bot.start_tick.is_some_and(|start| tick > start);
    let combat = combat.filter(|level| *level > 0);
    let anchor = bot.anchor;
    ensure_geometry(fleet, c, anchor, combat);
    let geometry = combat.and_then(|level| fleet.geometries.get(&level));
    let sampled = should_sample.then(|| sample_position(geometry, tick, tile));
    let Some(bot) = fleet.bots.get_mut(name) else {
        return;
    };
    let observation = FrameObservation {
        tick,
        new_tick,
        xp,
        combat,
        tile,
        budget_ticks,
    };
    record_frame(bot, &observation);
    if let Some(sampled) = sampled {
        record_sampled(bot, &observation, c, run_state, sampled, geometry);
    }
}

/// The bookkeeping every frame contributes, sampled or not.
fn record_frame(bot: &mut GathererBot, observation: &FrameObservation) {
    let FrameObservation {
        tick,
        new_tick,
        xp,
        combat,
        tile,
        budget_ticks,
    } = *observation;
    if new_tick {
        bot.last_tick = Some(tick);
    }
    bot.latest_tile = tile;
    if let Some(xp) = xp {
        bot.latest_xp = Some(xp);
        if bot
            .start_tick
            .is_some_and(|start| tick == start.saturating_add(u64::from(budget_ticks)))
        {
            bot.window_end_tick = Some(tick);
            bot.window_end_xp = Some(xp);
        }
    }
    if let Some(combat) = combat {
        bot.combat_level = Some(combat);
    }
}

/// Apply one sampled position to the bot's position evidence.
fn record_sampled(
    bot: &mut GathererBot,
    observation: &FrameObservation,
    c: &client::client::Client,
    run_state: Option<RunState>,
    sampled: SampledPosition,
    geometry: Option<&Result<Arc<GathererGeometry>, String>>,
) {
    let tick = observation.tick;
    match sampled {
        SampledPosition::Missing(reason) => {
            bot.record_missing_position(tick, reason, c, run_state);
        }
        SampledPosition::Allowed => {
            bot.sampled_positions = bot.sampled_positions.saturating_add(1);
            if let (Some(Ok(geometry)), Some(tile)) = (geometry, observation.tile) {
                record_safe_stands(bot, tick, geometry, tile);
            }
        }
        SampledPosition::Denied(denied) => {
            bot.sampled_positions = bot.sampled_positions.saturating_add(1);
            bot.denied_samples = bot.denied_samples.saturating_add(1);
            bot.first_denied.get_or_insert(denied);
        }
    }
}

/// Build the eligible-tree geometry for this combat level once, when the
/// anchor, world and catalog are all known.
fn ensure_geometry(
    fleet: &mut GathererFleet,
    c: &client::client::Client,
    anchor: Option<WorldTile>,
    combat: Option<i32>,
) {
    if let (Some(anchor), Some(combat), Some(world), Some(catalog)) =
        (anchor, combat, fleet.world.as_ref(), fleet.catalog.as_ref())
    {
        fleet.geometries.entry(combat).or_insert_with(|| {
            build_gatherer_geometry(c, world, catalog, anchor, combat, fleet.radius)
        });
    }
}

/// Record each eligible tree whose safe stand this sampled tile is, once per tree.
fn record_safe_stands(
    bot: &mut GathererBot,
    tick: u64,
    geometry: &GathererGeometry,
    tile: WorldTile,
) {
    for tree in &geometry.trees {
        let already_seen = bot
            .safe_stand_trees
            .iter()
            .any(|receipt| receipt.id == tree.id && receipt.origin == tree.origin);
        if tree.safe_stands.contains(&tile) && !already_seen {
            bot.safe_stand_trees.push(SafeStandReceipt {
                tick,
                id: tree.id,
                origin: tree.origin,
                tile,
            });
        }
    }
}

fn pending_chop(reqs: &[script::interact::InteractReq], tick: u64) -> Option<PendingChop> {
    let [script::interact::InteractReq::Loc {
        id: Some(id),
        x,
        z,
        level,
        action,
    }] = reqs
    else {
        return None;
    };
    if action.as_str() != "Chop down" {
        return None;
    }
    Some(PendingChop {
        tick,
        id: *id,
        target: WorldTile {
            x: *x,
            z: *z,
            level: *level,
        },
    })
}

fn record_chop_dispatch(
    bot: &mut GathererBot,
    pending: Option<PendingChop>,
    wrote: bool,
    budget_ticks: u32,
) {
    let Some(pending) = pending else { return };
    if !wrote {
        bot.failed_chop_dispatches = bot.failed_chop_dispatches.saturating_add(1);
        return;
    }
    bot.successful_chop_dispatches = bot.successful_chop_dispatches.saturating_add(1);
    if !in_gatherer_window(bot.start_tick, pending.tick, budget_ticks) {
        return;
    }
    bot.window_chop_dispatches = bot.window_chop_dispatches.saturating_add(1);
    if bot.chop_receipts.len() < MAX_GATHERER_CHOP_RECEIPTS {
        bot.chop_receipts.push(ChopReceipt {
            tick: pending.tick,
            id: pending.id,
            target: pending.target,
        });
    }
}

pub(crate) fn gatherer_requests(name: &str, reqs: &[script::interact::InteractReq]) {
    if !GATHERER_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(fleet) = all.as_mut() else { return };
    let Some(bot) = fleet.bots.get_mut(name) else {
        return;
    };
    bot.pending_chop = bot.last_tick.and_then(|tick| pending_chop(reqs, tick));
}

pub(crate) fn gatherer_sent(name: &str, wrote: bool) {
    if !GATHERER_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let mut all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    let Some(fleet) = all.as_mut() else { return };
    let budget_ticks = fleet.budget_ticks;
    let Some(bot) = fleet.bots.get_mut(name) else {
        return;
    };
    let pending = bot.pending_chop.take();
    record_chop_dispatch(bot, pending, wrote, budget_ticks);
}
