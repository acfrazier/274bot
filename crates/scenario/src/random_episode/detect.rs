//! Per-oracle judgement: the two attacker classes (Evade, Fight), the
//! dialogue reward, the Strange Box handoff, and the onset detector.

use api::random::trapped_area;
use serde_json::{json, Value};

use super::frame::Frame;
use super::{
    cheb, outside_chase_range, Attacker, Oracle, RandomEventEpisode, TrapKind, Verdict,
    BUDGET_SLACK_TICKS, DIALOG_ENGAGE_TICKS, HOLD_RISE_TICKS, LAMP_ID, ONSET_TICKS,
    STRANGE_BOX_HANDOFF_TICKS, STRANGE_BOX_ID, STRANGE_BOX_SCRIPT_OWNED_TICKS, WALK_BACK_SLACK,
};

/// The event's first observable sign after the trigger.
pub(super) fn detect_onset(episode: &mut RandomEventEpisode, frame: &Frame) -> Option<Verdict> {
    let sent = episode.send_tick?;
    let baseline = episode.baseline.as_ref()?;
    let present = onset_present(episode, frame, baseline);
    if present {
        episode.onset = Some(frame.tick);
        episode.note(frame, "onset", Value::Null);
        return None;
    }
    let busy = frame
        .chat_after(episode.send_seq)
        .any(|(_, text)| text.contains(super::BUSY_REPLY));
    if !busy && frame.tick.saturating_sub(sent) > ONSET_TICKS {
        return Some(Verdict::Fail(format!(
            "the {} event never appeared within {ONSET_TICKS} game ticks of `{}` (sent at game \
             tick {sent}, {} sends)",
            episode.cell.event,
            episode.cell.trigger.command(),
            episode.sends
        )));
    }
    None
}

/// Whether the event's first observable sign is present this frame.
fn onset_present(episode: &RandomEventEpisode, frame: &Frame, baseline: &Frame) -> bool {
    match episode.cell.oracle {
        Oracle::Evade { .. } | Oracle::Fight { .. } => {
            frame.npcs.iter().any(|npc| npc.targets_local)
        }
        Oracle::Dialog { .. } | Oracle::Pick => dialogue_npc_near(frame),
        Oracle::StrangeBox | Oracle::StrangeBoxHandoff => {
            frame.count(STRANGE_BOX_ID) > baseline.count(STRANGE_BOX_ID)
        }
        Oracle::Trap(trap) => trap_area_is(frame, trap),
        Oracle::LostTool { tool_ids } => !frame.holds_any(tool_ids),
        Oracle::LostGear { gear_id } => frame.count(gear_id) < baseline.count(gear_id),
        // The patched cheat's answer is the onset (no client-visible
        // owner tell for the changed loc / fishing spot).
        Oracle::Endure { .. } => episode.acked,
    }
}

/// A dialogue/Pick event NPC within engagement range of the bot.
fn dialogue_npc_near(frame: &Frame) -> bool {
    let Some((x, z, _)) = frame.tile else {
        return false;
    };
    frame.npcs.iter().any(|npc| cheb((x, z), npc.tile) <= 15)
}

/// Whether the bot stands inside this trap's area.
fn trap_area_is(frame: &Frame, trap: TrapKind) -> bool {
    let Some((x, z, level)) = frame.tile else {
        return false;
    };
    trapped_area(x, z, level) == Some(trap.kind())
}

/// A saved Fight against a listed event (see [`Oracle::Fight`]).
pub(super) fn judge_fight(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    fresh: bool,
    npc: &'static str,
) -> Option<Verdict> {
    latch_attacker(episode, frame);
    let attacker = episode.attacker?;
    let Some(maxrange) = attacker.maxrange else {
        return Some(Verdict::Fail(format!(
            "oracle: no content maxrange for {npc} type {:?}",
            attacker.type_id
        )));
    };
    episode.track_npc(frame, fresh);
    let first = episode.first_target.unwrap_or(frame.tick);
    if episode.hold_rise.is_none() && frame.tick.saturating_sub(first) > HOLD_RISE_TICKS {
        return Some(Verdict::Fail(format!(
            "the Guardian did not take the slot within {HOLD_RISE_TICKS} game ticks of {npc} \
             targeting the bot (first targeted at game tick {first})"
        )));
    }
    let target_is_actor = frame
        .local_target
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(npc));
    if episode.fight_started_tick.is_none() && target_is_actor {
        episode.fight_started_tick = Some(frame.tick);
        episode.note(frame, "fighting", json!(frame.local_target));
    }
    if target_is_actor && fresh {
        episode.fight_target_ticks = episode.fight_target_ticks.saturating_add(1);
    }
    // The event actor's health bar proves damage even when its XP
    // multiplier rounds Hitpoints XP to zero (`combat.rs2:88-117`).
    let health = frame
        .npcs
        .iter()
        .find(|n| n.index == attacker.index)
        .map(|n| n.health);
    if episode.first_damage_tick.is_none()
        && health.is_some_and(|(now, total)| total > 0 && now >= 0 && now < total)
    {
        episode.first_damage_tick = Some(frame.tick);
        episode.note(frame, "first_damage_observed", json!({"health": health}));
    }
    if target_is_actor && fresh {
        record_damage_hit(episode, frame, health);
    }
    if let Some(verdict) = track_fight_distance(episode, frame, npc, attacker, maxrange) {
        return Some(verdict);
    }
    if episode.hold_rise.is_none() || frame.hold {
        return None;
    }
    // The hold is released. Every end the product bounds is accepted: the
    // actor gone (killed or removed), the hand over to Flee after the
    // fight, and the whole-episode failure budget with the actor still
    // standing. Any other release is the Guardian giving the fight up.
    fight_release_verdict(episode, frame, npc, attacker)
}

/// Latch the first hostile event NPC that targets the bot.
fn latch_attacker(episode: &mut RandomEventEpisode, frame: &Frame) {
    if episode.attacker.is_some() {
        return;
    }
    let Some(found) = frame.npcs.iter().find(|n| n.targets_local) else {
        return;
    };
    let maxrange = episode.maxrange(found.type_id);
    episode.attacker = Some(Attacker {
        index: found.index,
        type_id: found.type_id,
        start: found.tile,
        maxrange,
    });
    episode.first_target = Some(frame.tick);
    let start = found.tile;
    episode.note(
        frame,
        "attacker",
        json!({"index": found.index, "type": found.type_id, "start": [start.0, start.1], "maxrange": maxrange}),
    );
}

/// One observed hit on the exact event actor: fresh ticks with it targeted
/// and its health bar falling below the last sample.
fn record_damage_hit(episode: &mut RandomEventEpisode, frame: &Frame, health: Option<(i32, i32)>) {
    let Some((now, total)) = health.filter(|(now, total)| *total > 0 && *now >= 0) else {
        return;
    };
    if let Some(previous) = episode.last_attacker_health {
        if now < previous {
            let hitpoints = (previous - now) as u32;
            episode.damage_event_count = episode.damage_event_count.saturating_add(1);
            episode.damage_hitpoints = episode.damage_hitpoints.saturating_add(hitpoints);
            episode.note(
                frame,
                "damage",
                json!({"hitpoints": hitpoints, "health": [now, total]}),
            );
        }
    }
    episode.last_attacker_health = Some(now);
}

/// Chase-distance tracking for the Fight class: the escape latch and the
/// flee-before-fight failure.
fn track_fight_distance(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    npc: &'static str,
    attacker: Attacker,
    maxrange: i32,
) -> Option<Verdict> {
    let (x, z, _) = frame.tile?;
    let distance = cheb((x, z), attacker.start);
    episode.max_distance = episode.max_distance.max(distance);
    if episode.escape.is_some()
        || episode.npc_gone.is_some()
        || !outside_chase_range((x, z), attacker.start, maxrange)
    {
        return None;
    }
    episode.escape = Some((frame.tick, distance));
    episode.note(
        frame,
        "escaped",
        json!({"distance": distance, "maxrange": maxrange}),
    );
    // The hand over to Flee is a bound the product has, but only
    // after the fight: an escape with no attack and no damage is
    // the Flee the Guardian had before it could fight.
    if episode.fight_started_tick.is_none() || episode.first_damage_tick.is_none() {
        return Some(Verdict::Fail(format!(
            "the Guardian fled from {} at game tick {} ({distance} tiles from its \
             start {:?}, maxrange {maxrange}) before it fought it: a saved Fight \
             targets the exact actor and observes damage first (fight tick {:?}, \
             first damage tick {:?})",
            npc, frame.tick, attacker.start, episode.fight_started_tick, episode.first_damage_tick
        )));
    }
    None
}

/// The released-hold verdict for the Fight class.
fn fight_release_verdict(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    npc: &'static str,
    attacker: Attacker,
) -> Option<Verdict> {
    let budget = budget_spent(episode, frame);
    let present = frame.npcs.iter().any(|n| n.index == attacker.index);
    let targeting = frame
        .npcs
        .iter()
        .any(|n| n.index == attacker.index && n.targets_local);
    if present && episode.npc_gone.is_none() && episode.escape.is_none() && !budget {
        return Some(Verdict::Fail(format!(
            "the Guardian released the hold at game tick {} while {npc} still stood: the fight \
             did not run to an end the product bounds (fight tick {:?}, first damage tick {:?})",
            frame.tick, episode.fight_started_tick, episode.first_damage_tick
        )));
    }
    let ended = episode.npc_gone.is_some() || budget || (episode.escape.is_some() && !targeting);
    if ended {
        if episode.fight_started_tick.is_none() || episode.first_damage_tick.is_none() {
            return Some(Verdict::Fail(format!(
                "{npc} is gone and the hold is released, but the bot never fought it \
                 (fight tick {:?}, first damage tick {:?})",
                episode.fight_started_tick, episode.first_damage_tick
            )));
        }
        episode.resolve_when(frame, true);
    }
    None
}

/// The Guardian's whole-episode failure budget has run out: its clock
/// counts fresh observations from the actor's detection, which is the
/// actor's first targeting of the bot, and it lets go of the actor after
/// [`api::random::EVADE_EPISODE_TICKS`] of them.
fn budget_spent(episode: &RandomEventEpisode, frame: &Frame) -> bool {
    episode.first_target.is_some_and(|first| {
        frame.tick.saturating_sub(first) + BUDGET_SLACK_TICKS
            >= u32::from(api::random::EVADE_EPISODE_TICKS)
    })
}

pub(super) fn judge_evade(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    fresh: bool,
    npc: &'static str,
) -> Option<Verdict> {
    latch_attacker(episode, frame);
    let attacker = episode.attacker?;
    let Some(maxrange) = attacker.maxrange else {
        return Some(Verdict::Fail(format!(
            "oracle: no content maxrange for {npc} type {:?}",
            attacker.type_id
        )));
    };
    episode.track_npc(frame, fresh);
    let targeting = frame
        .npcs
        .iter()
        .any(|n| n.index == attacker.index && n.targets_local);
    if targeting && fresh {
        retarget_latch(episode, frame);
    }
    let first = episode.first_target.unwrap_or(frame.tick);
    if episode.hold_rise.is_none() && frame.tick.saturating_sub(first) > HOLD_RISE_TICKS {
        return Some(Verdict::Fail(format!(
            "the Guardian did not take the slot within {HOLD_RISE_TICKS} game ticks of {npc} \
             targeting the bot (first targeted at game tick {first}, start {:?})",
            attacker.start
        )));
    }
    let (x, z, _) = frame.tile?;
    let distance = cheb((x, z), attacker.start);
    escape_latch(episode, frame, (x, z), attacker.start, maxrange, distance);
    if episode.hold_rise.is_some() {
        if let Some(verdict) = evade_hold_verdict(
            episode,
            frame,
            EvadeAttacker { npc, attacker },
            maxrange,
            distance,
            targeting,
        ) {
            return Some(verdict);
        }
    }
    returned_observation(episode, frame, (x, z), attacker, maxrange, targeting);
    // After the Guardian let go, the same attacker must not be hitting
    // the bot: a hit while it targets the bot means the evade ended
    // before the attacker gave up (the bot is left to fight it).
    if let Some(verdict) = evade_post_release_hit(
        episode,
        frame,
        npc,
        attacker,
        EvadeHitSpot { x, z, distance },
        targeting,
    ) {
        return Some(verdict);
    }
    let disengaged = episode.npc_gone.is_some() || !targeting;
    episode.resolve_when(
        frame,
        episode.escape.is_some() && !frame.hold && episode.hold_rise.is_some() && disengaged,
    );
    None
}

/// The fresh-frame retarget latch: a second targeting phase after a release.
fn retarget_latch(episode: &mut RandomEventEpisode, frame: &Frame) {
    episode.targeted_ticks += 1;
    if episode.hold_fall.is_some() && !episode.retargeted {
        episode.retargeted = true;
        let hold = frame.hold;
        episode.note(frame, "retargeted_after_release", json!({"hold": hold}));
    }
}

/// The escape latch: the first time the bot leaves the chase range.
fn escape_latch(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    here: (i32, i32),
    start: (i32, i32),
    maxrange: i32,
    distance: i32,
) {
    if episode.escape.is_some() || !outside_chase_range(here, start, maxrange) {
        return;
    }
    episode.escape = Some((frame.tick, distance));
    episode.note(
        frame,
        "escaped",
        json!({"distance": distance, "maxrange": maxrange}),
    );
}

/// Observation only: the bot coming back inside the chase range after
/// the escape, and whether the attacker was still there.
fn returned_observation(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    here: (i32, i32),
    attacker: Attacker,
    maxrange: i32,
    targeting: bool,
) {
    if !(episode.escape.is_some()
        && episode.returned.is_none()
        && !outside_chase_range(here, attacker.start, maxrange))
    {
        return;
    }
    episode.returned = Some(frame.tick);
    let present = frame.npcs.iter().any(|n| n.index == attacker.index);
    episode.note(
        frame,
        "returned_inside_range",
        json!({"attacker_present": present, "attacker_targeting": targeting}),
    );
}

/// The Evade attacker: its event name and the latch recorded at onset.
#[derive(Clone, Copy)]
struct EvadeAttacker {
    npc: &'static str,
    attacker: Attacker,
}

/// The Evade hold-phase verdicts: walking back toward the attacker, or a
/// release while it still targets the bot inside its chase range.
fn evade_hold_verdict(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    who: EvadeAttacker,
    maxrange: i32,
    distance: i32,
    targeting: bool,
) -> Option<Verdict> {
    let EvadeAttacker { npc, attacker } = who;
    let (x, z, _) = frame.tile?;
    if targeting && distance + WALK_BACK_SLACK < episode.max_distance {
        return Some(Verdict::Fail(format!(
            "walked back toward {npc} while it still targeted the bot: game tick {} at \
             ({x},{z}) is {distance} tiles from its start {:?}, after reaching {} \
             (hold {})",
            frame.tick, attacker.start, episode.max_distance, frame.hold
        )));
    }
    episode.max_distance = episode.max_distance.max(distance);
    if !frame.hold && episode.escape.is_none() && targeting {
        return Some(Verdict::Fail(format!(
            "the Guardian released the hold at game tick {} while {npc} still targeted the \
             bot inside its chase range ({distance} tiles from start {:?}, maxrange \
             {maxrange}): the flee gave up",
            frame.tick, attacker.start
        )));
    }
    None
}

/// The bot's tile and distance from the attacker's start: what the
/// post-release hit message reports.
#[derive(Clone, Copy)]
struct EvadeHitSpot {
    x: i32,
    z: i32,
    distance: i32,
}

/// A hit landed while the attacker still targeted the bot after the
/// Guardian released the hold: the evade ended before the attacker gave up.
fn evade_post_release_hit(
    episode: &RandomEventEpisode,
    frame: &Frame,
    npc: &'static str,
    attacker: Attacker,
    spot: EvadeHitSpot,
    targeting: bool,
) -> Option<Verdict> {
    let EvadeHitSpot { x, z, distance } = spot;
    if !(episode.hold_fall.is_some() && !frame.hold && targeting) {
        return None;
    }
    let last_hp = episode.last.as_ref().and_then(|last| last.hp)?;
    if frame.hp.is_some_and(|hp| hp < last_hp) {
        return Some(Verdict::Fail(format!(
            "{npc} hit the bot at game tick {} ({last_hp} -> {:?} HP, at ({x},{z}), {distance} \
             tiles from its start {:?}) after the Guardian released the hold at game \
             tick {:?}: the attacker was still targeting the bot",
            frame.tick, frame.hp, attacker.start, episode.hold_fall
        )));
    }
    None
}

pub(super) fn judge_dialog(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    fresh: bool,
    onset: u32,
    npc: &'static str,
    reward: super::Reward,
) -> Option<Verdict> {
    episode.track_npc(frame, fresh);
    if episode.hold_rise.is_none() && frame.tick.saturating_sub(onset) > DIALOG_ENGAGE_TICKS {
        return Some(Verdict::Fail(format!(
            "the Guardian never engaged the {npc} within {DIALOG_ENGAGE_TICKS} game ticks of it \
             appearing (onset game tick {onset})"
        )));
    }
    let baseline = episode.baseline.clone()?;
    let got = dialogue_reward_received(episode, frame, &baseline, reward);
    if got && episode.reward.is_none() {
        episode.reward = Some(frame.tick);
        episode.note(frame, "reward", Value::Null);
    }
    episode.resolve_when(
        frame,
        episode.reward.is_some() && episode.npc_gone.is_some() && !frame.hold,
    );
    None
}

/// Whether the dialogue event's content reward arrived.
fn dialogue_reward_received(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    baseline: &Frame,
    reward: super::Reward,
) -> bool {
    match reward {
        super::Reward::Lamp => {
            if frame.count(LAMP_ID) > 0 && episode.item_seen.is_none() {
                episode.item_seen = Some(frame.tick);
                episode.note(frame, "lamp", Value::Null);
            }
            episode.item_seen.is_some()
                && frame.count(LAMP_ID) == 0
                && frame.strength_xp > baseline.strength_xp
        }
        super::Reward::AnyOf(ids) => ids.iter().any(|id| frame.count(*id) > baseline.count(*id)),
        super::Reward::NewItem => frame
            .held
            .iter()
            .any(|(id, count)| *count > baseline.count(*id) && *id != LAMP_ID),
    }
}

pub(super) fn judge_strange_box_handoff(
    episode: &mut RandomEventEpisode,
    frame: &Frame,
    onset: u32,
) -> Option<Verdict> {
    let count = frame.count(STRANGE_BOX_ID);
    if episode.hold_rise.is_none() {
        return handoff_before_claim(frame, count, onset);
    }
    let hold_rise = episode.hold_rise.unwrap_or(onset);
    let owned_ticks = episode
        .script_owned
        .map_or(0, |tick| tick.saturating_sub(onset));
    if owned_ticks < STRANGE_BOX_SCRIPT_OWNED_TICKS {
        return Some(Verdict::Fail(format!(
            "native Guardian claimed before the Load script retained the Strange box for \
             {STRANGE_BOX_SCRIPT_OWNED_TICKS} observed game ticks (hold at {hold_rise}, \
             onset at {onset})"
        )));
    }
    if episode.box_at_hold != Some(true) {
        return Some(Verdict::Fail(
            "the seeded Strange box was not present when native Guardian claimed it".into(),
        ));
    }
    if count == 0 && episode.item_cleared.is_none() {
        episode.item_cleared = Some(frame.tick);
        episode.note(frame, "box_consumed", Value::Null);
    }
    if !frame.hold {
        return handoff_release(episode, frame);
    }
    if frame.tick.saturating_sub(onset) > STRANGE_BOX_HANDOFF_TICKS {
        return Some(Verdict::Fail(format!(
            "native Guardian did not consume and release the seeded Strange box within \
             {STRANGE_BOX_HANDOFF_TICKS} game ticks"
        )));
    }
    None
}

/// The seeded box before native Guardian claims it: present, within the
/// handoff deadline.
fn handoff_before_claim(frame: &Frame, count: i32, onset: u32) -> Option<Verdict> {
    if count == 0 {
        return Some(Verdict::Fail(
            "the seeded Strange box disappeared before native Guardian claimed it".into(),
        ));
    }
    if frame.tick.saturating_sub(onset) > STRANGE_BOX_HANDOFF_TICKS {
        return Some(Verdict::Fail(format!(
            "native Guardian did not claim the seeded Strange box within \
             {STRANGE_BOX_HANDOFF_TICKS} game ticks"
        )));
    }
    None
}

/// The seeded box after native Guardian released the hold: consumed, then
/// the activity's fresh XP resolves the episode.
fn handoff_release(episode: &mut RandomEventEpisode, frame: &Frame) -> Option<Verdict> {
    if episode.item_cleared.is_none() {
        return Some(Verdict::Fail(
            "native Guardian released the seeded Strange box before solving it".into(),
        ));
    }
    if episode.resolved.is_none() {
        if let Some(xp) = frame.skill_xp {
            episode.resolved = Some((frame.tick, xp));
        }
        episode.note(frame, "resolved", json!(frame.skill_xp));
    }
    Some(Verdict::Pass)
}
