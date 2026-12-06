use super::*;

/// The eligible tree a bot's successful chop receipt hit inside the window.
fn qualifying_chop<'a>(
    geometry: &'a GathererGeometry,
    bot: &GathererBot,
    start_tick: u64,
    end_tick: u64,
) -> Option<&'a EligibleTree> {
    bot.chop_receipts
        .iter()
        .find_map(|receipt| chop_tree_for(geometry, bot, receipt, start_tick, end_tick))
}

/// The tree a chop receipt hit, when the receipt and a safe stand on that tree
/// both fall inside the window.
fn chop_tree_for<'a>(
    geometry: &'a GathererGeometry,
    bot: &GathererBot,
    receipt: &ChopReceipt,
    start_tick: u64,
    end_tick: u64,
) -> Option<&'a EligibleTree> {
    if receipt.tick <= start_tick || receipt.tick > end_tick {
        return None;
    }
    geometry.trees.iter().find(|tree| {
        tree.id == receipt.id
            && tree.origin == receipt.target
            && stood_on_tree(bot, tree, start_tick, end_tick)
    })
}

/// Whether the bot stood on a safe tile of `tree` inside the window.
fn stood_on_tree(bot: &GathererBot, tree: &EligibleTree, start_tick: u64, end_tick: u64) -> bool {
    bot.safe_stand_trees.iter().any(|stand| {
        stand.tick > start_tick
            && stand.tick <= end_tick
            && stand.id == tree.id
            && stand.origin == tree.origin
            && tree.safe_stands.contains(&stand.tile)
    })
}

fn gatherer_verdict(fleet: &GathererFleet) -> GathererVerdict {
    gatherer_verdict_at_boundary(fleet, false)
}

/// The fleet-wide checks that decide the verdict before any bot is read.
fn fleet_precheck(fleet: &GathererFleet) -> Option<GathererVerdict> {
    if let Some(error) = &fleet.anchor_error {
        return Some(GathererVerdict::Fail(error.clone()));
    }
    if fleet.names.len() < 2 {
        return Some(GathererVerdict::Fail(
            "gatherer_fleet_requires_multiple_bots".to_owned(),
        ));
    }
    if fleet.names.len() != GATHERER_RESTART_MEASURED_N
        && fleet.bots.values().any(|bot| bot.planned_restart.is_some())
    {
        return Some(GathererVerdict::Fail(format!(
            "restart_bound_unmeasured:n={}:measured_n={GATHERER_RESTART_MEASURED_N}",
            fleet.names.len()
        )));
    }
    None
}

/// What one bot contributes to the fleet verdict once its window is complete.
struct BotDelta {
    xp_delta: i64,
    restarting: bool,
}

fn gatherer_verdict_at_boundary(fleet: &GathererFleet, observation_ended: bool) -> GathererVerdict {
    if let Some(verdict) = fleet_precheck(fleet) {
        return verdict;
    }
    let (Some(anchor), Some(anchor_owner)) = (fleet.anchor, fleet.anchor_owner.as_deref()) else {
        return GathererVerdict::Pending;
    };
    let mut xp_delta = 0i64;
    let mut restarting = false;
    for name in &fleet.names {
        let Some(bot) = fleet.bots.get(name) else {
            return GathererVerdict::Fail(format!("gatherer_bot_missing:{name}"));
        };
        match check_bot(fleet, name, bot, anchor) {
            Ok(delta) => {
                xp_delta = xp_delta.saturating_add(delta.xp_delta);
                restarting |= delta.restarting;
            }
            Err(verdict) => return verdict,
        }
    }
    let settled = !restarting
        || (observation_ended
            && fleet
                .names
                .iter()
                .all(|name| fleet.bots[name].planned_restart == Some(GathererRestart::Stopped)));
    if xp_delta <= 0 {
        GathererVerdict::Fail(format!(
            "gatherer_fleet_zero_xp:anchor_owner={anchor_owner}:delta={xp_delta}"
        ))
    } else if !settled {
        GathererVerdict::Pending
    } else {
        GathererVerdict::Pass {
            fleet_xp_delta: xp_delta,
        }
    }
}

/// One bot's checks over its completed window. `Err` carries the verdict the
/// fleet must return (pending while the window is still open).
fn check_bot(
    fleet: &GathererFleet,
    name: &str,
    bot: &GathererBot,
    anchor: WorldTile,
) -> Result<BotDelta, GathererVerdict> {
    let (Some(start_tick), Some(start_xp)) = (bot.start_tick, bot.start_xp) else {
        return Err(GathererVerdict::Pending);
    };
    let end_tick = start_tick.saturating_add(u64::from(fleet.budget_ticks));
    if bot.last_tick.is_none_or(|tick| tick < end_tick)
        || bot.native_status_tick.is_none_or(|tick| tick < end_tick)
    {
        return Err(GathererVerdict::Pending);
    }
    let end_xp = window_end_xp(name, bot, end_tick)?;
    check_evidence(name, bot, anchor)?;
    let restarting = restart_state(name, bot)?;
    let delta = i64::from(end_xp) - i64::from(start_xp);
    if delta < 0 {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_negative_xp_delta:{name}:{delta}"
        )));
    }
    check_geometry(fleet, name, bot, anchor, start_tick, end_tick)?;
    if delta == 0 && bot.resource_wait_samples == 0 {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_zero_xp_without_resource_wait:{name}:wait_samples={}",
            bot.resource_wait_samples
        )));
    }
    Ok(BotDelta {
        xp_delta: delta,
        restarting,
    })
}

/// The window-end sample and its XP, which must exist at the expected tick.
fn window_end_xp(name: &str, bot: &GathererBot, end_tick: u64) -> Result<i32, GathererVerdict> {
    if bot.window_end_tick != Some(end_tick) {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_window_end_sample_missing:{name}:expected_tick={end_tick}:observed={:?}",
            bot.window_end_tick
        )));
    }
    bot.window_end_xp.ok_or_else(|| {
        GathererVerdict::Fail(format!(
            "gatherer_window_xp_missing:{name}:expected_tick={end_tick}"
        ))
    })
}

/// The bot's anchor and position evidence over its window.
fn check_evidence(name: &str, bot: &GathererBot, anchor: WorldTile) -> Result<(), GathererVerdict> {
    if bot.anchor != Some(anchor) {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_bot_anchor_missing:{name}"
        )));
    }
    if let Some(denied) = bot.first_denied {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_denied_position:{name}:tick={}:tile={},{},{}:zone={}",
            denied.tick, denied.tile.x, denied.tile.z, denied.tile.level, denied.zone
        )));
    }
    if bot.missing_position_samples != 0 || bot.sampled_positions == 0 {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_position_evidence_missing:{name}:sampled={}:missing={}",
            bot.sampled_positions, bot.missing_position_samples
        )));
    }
    check_death_and_native(name, bot)
}

/// The bot's death, native-failure and blocked-phase evidence.
fn check_death_and_native(name: &str, bot: &GathererBot) -> Result<(), GathererVerdict> {
    if !bot.deaths_seen {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_death_status_missing:{name}"
        )));
    }
    if bot.deaths != 0 {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_death:{name}:{}",
            bot.deaths
        )));
    }
    if let Some(failure) = &bot.native_failure {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_native_failure:{name}:{failure}"
        )));
    }
    if bot.final_phase == Some(NativePhase::Blocked) {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_final_blocked:{name}"
        )));
    }
    Ok(())
}

/// Whether the bot's planned restart is still allowed (`Ok(true)` restarting),
/// or it has failed to restart in time.
fn restart_state(name: &str, bot: &GathererBot) -> Result<bool, GathererVerdict> {
    match bot.planned_restart {
        Some(GathererRestart::Stopped)
            if matches!(
                bot.final_run_state,
                Some(RunState::Running | RunState::Stopping | RunState::Idle)
            ) =>
        {
            Ok(true)
        }
        Some(GathererRestart::Starting { tick }) => {
            if bot
                .last_tick
                .is_none_or(|now| now.saturating_sub(tick) > GATHERER_RESTART_TICKS)
            {
                return Err(GathererVerdict::Fail(format!(
                    "gatherer_restart_timeout:{name}:start_tick={tick}:last_tick={:?}:budget={GATHERER_RESTART_TICKS}",
                    bot.last_tick
                )));
            }
            if !matches!(
                bot.final_run_state,
                Some(RunState::Starting | RunState::Running)
            ) {
                return Err(GathererVerdict::Fail(format!(
                    "gatherer_not_running:{name}:{:?}",
                    bot.final_run_state
                )));
            }
            Ok(true)
        }
        _ if bot.final_run_state != Some(RunState::Running) => Err(GathererVerdict::Fail(format!(
            "gatherer_not_running:{name}:{:?}",
            bot.final_run_state
        ))),
        _ => Ok(false),
    }
}

/// The geometry and chop checks for one bot's window.
fn check_geometry(
    fleet: &GathererFleet,
    name: &str,
    bot: &GathererBot,
    anchor: WorldTile,
    start_tick: u64,
    end_tick: u64,
) -> Result<(), GathererVerdict> {
    let Some(combat) = bot.combat_level else {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_combat_level_missing:{name}"
        )));
    };
    let Some(Ok(geometry)) = geometry_for_combat(fleet, Some(combat)) else {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_geometry_missing:{name}"
        )));
    };
    if geometry.trees.is_empty() {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_no_eligible_safe_tree:{name}:anchor={},{},{}:combat={combat}",
            anchor.x, anchor.z, anchor.level
        )));
    }
    if qualifying_chop(geometry, bot, start_tick, end_tick).is_none() {
        return Err(GathererVerdict::Fail(format!(
            "gatherer_no_successful_safe_chop:{name}"
        )));
    }
    Ok(())
}

pub(crate) fn gatherer_verdict_current() -> Option<GathererVerdict> {
    let all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    all.as_ref().map(gatherer_verdict)
}

pub(crate) fn gatherer_verdict_json(observation_ended: bool) -> Option<(GathererVerdict, Value)> {
    let all = GATHERER_FLEET
        .lock()
        .expect("GATHERER_FLEET mutex poisoned");
    all.as_ref()
        .map(|fleet| gatherer_summary(fleet, observation_ended))
}

fn gatherer_summary(fleet: &GathererFleet, observation_ended: bool) -> (GathererVerdict, Value) {
    let verdict = gatherer_verdict_at_boundary(fleet, observation_ended);
    let bots: Vec<Value> = fleet
        .names
        .iter()
        .filter_map(|name| bot_summary(fleet, name))
        .collect();
    let summary = json!({
        "kind": "gatherer_fleet_qualification",
        "geometry_authority": "NavWorld collision + LocApproach::can_operate + ZoneFilter::blocking_at",
        "anchor": fleet.anchor.map(|tile| [tile.x, tile.z, tile.level]),
        "anchor_owner": fleet.anchor_owner.as_deref(),
        "anchor_error": fleet.anchor_error.as_deref(),
        "lifecycle_state": lifecycle_state(fleet),
        "work_area_radius": fleet.radius,
        "tick_budget": fleet.budget_ticks,
        "fleet_xp_delta": match &verdict {
            GathererVerdict::Pass { fleet_xp_delta } => Some(*fleet_xp_delta),
            _ => None,
        },
        "verdict": match &verdict {
            GathererVerdict::Pending => json!("pending"),
            GathererVerdict::Pass { .. } => json!("pass"),
            GathererVerdict::Fail(error) => json!({"fail": error}),
        },
        "bots": bots,
    });
    (verdict, summary)
}

/// `planned_stop` once every bot has a planned stop, otherwise `None`.
fn lifecycle_state(fleet: &GathererFleet) -> Option<&'static str> {
    if fleet
        .names
        .iter()
        .all(|name| bot_planned_stopped(fleet, name))
    {
        Some("planned_stop")
    } else {
        None
    }
}

fn bot_planned_stopped(fleet: &GathererFleet, name: &str) -> bool {
    fleet
        .bots
        .get(name)
        .is_some_and(|bot| bot.planned_restart == Some(GathererRestart::Stopped))
}

/// One bot's qualification row, or `None` for a name with no bot state.
fn bot_summary(fleet: &GathererFleet, name: &str) -> Option<Value> {
    let bot = fleet.bots.get(name)?;
    let geometry = geometry_for_combat(fleet, bot.combat_level);
    let (tree_count, candidate_placements, excluded_placements, geometry_error) = match geometry {
        Some(Ok(geometry)) => (
            geometry.trees.len(),
            geometry.candidate_placements,
            geometry.excluded_placements,
            Value::Null,
        ),
        Some(Err(error)) => (0, 0, 0, json!(error)),
        None => (0, 0, 0, Value::Null),
    };
    let first_denied = bot.first_denied.map(|denied| {
        json!({
            "tick": denied.tick,
            "tile": [denied.tile.x, denied.tile.z, denied.tile.level],
            "zone_id": denied.zone,
        })
    });
    let safe_stands: Vec<Value> = bot
        .safe_stand_trees
        .iter()
        .map(|stand| {
            json!({
                "tick": stand.tick,
                "loc_id": stand.id,
                "origin": [stand.origin.x, stand.origin.z, stand.origin.level],
                "tile": [stand.tile.x, stand.tile.z, stand.tile.level],
            })
        })
        .collect();
    let successful_chops: Vec<Value> = bot
        .chop_receipts
        .iter()
        .map(|receipt| {
            json!({
                "tick": receipt.tick,
                "loc_id": receipt.id,
                "target": [receipt.target.x, receipt.target.z, receipt.target.level],
            })
        })
        .collect();
    Some(json!({
        "name": name,
        "anchor": bot.anchor.map(|tile| [tile.x, tile.z, tile.level]),
        "start_tick": bot.start_tick,
        "window_start_tick": bot.start_tick.map(|tick| tick.saturating_add(1)),
        "window_end_tick": bot.window_end_tick,
        "last_tick": bot.last_tick,
        "tick_budget": fleet.budget_ticks,
        "combat_level": bot.combat_level,
        "xp_start": bot.start_xp,
        "xp_end": bot.window_end_xp,
        "xp_latest": bot.latest_xp,
        "xp_delta": bot.start_xp.zip(bot.window_end_xp).map(|(start, end)| i64::from(end) - i64::from(start)),
        "sampled_engine_ticks": bot.sampled_positions,
        "missing_position_samples": bot.missing_position_samples,
        "first_missing_position": bot.first_missing_position.map(|sample| json!({
            "tick": sample.tick,
            "reason": sample.reason,
            "run_state": sample.run_state.map(|state| format!("{state:?}")),
            "ingame": sample.ingame,
            "scene_state": sample.scene_state,
            "raw_tile": sample.raw_tile,
            "planned_restart": sample.planned_restart.map(|restart| format!("{restart:?}")),
        })),
        "denied_positions": bot.denied_samples,
        "first_denied_position": first_denied,
        "deaths": bot.deaths,
        "deaths_seen": bot.deaths_seen,
        "native_failure": bot.native_failure.as_deref(),
        "run_state": bot.final_run_state.map(|state| format!("{state:?}")),
        "native_phase": bot.final_phase.map(|phase| format!("{phase:?}")),
        "native_phase_label": bot.final_phase_label.as_deref(),
        "last_event": bot.final_event.as_deref(),
        "native_status_tick": bot.native_status_tick,
        "resource_wait_samples": bot.resource_wait_samples,
        "successful_chop_dispatches": bot.successful_chop_dispatches,
        "failed_chop_dispatches": bot.failed_chop_dispatches,
        "window_chop_dispatches": bot.window_chop_dispatches,
        "safe_stand_receipts": safe_stands,
        "safe_stand_tree_count": bot.safe_stand_trees.len(),
        "successful_chops": successful_chops,
        "eligible_safe_tree_count": tree_count,
        "candidate_tree_placements": candidate_placements,
        "excluded_placements": excluded_placements,
        "geometry_error": geometry_error,
    }))
}
