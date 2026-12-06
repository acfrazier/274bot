//! The per-tick pass phases split out of `Guardian::tick_with_live_policies`.
/// Each phase is a free function over `&mut Guardian` plus the snapshot,
/// profile and live context, so the pass itself stays a thin orchestrator and
/// every phase stays inside the statement, branch and call budgets.
use super::*;

use api::hostlog::{Category, Level};

use super::super::ent::EntPass;
use super::act::ActInputs;
use super::fight::FightDesk;
use super::strange_box::BoxPhase;

/// The immutable inputs shared by every phase of one pass.
pub(super) struct Ctx<'a, 'b, 'c, 'd> {
    pub(super) snap: &'a GameSnapshot,
    pub(super) settings: &'b ProfileSettings,
    pub(super) context: &'c GuardianLiveContext<'d>,
    pub(super) now_ms: u64,
    pub(super) fresh: bool,
    pub(super) active: bool,
}

/// Re-run the detector over the current cooldown, ignored-plant and gear state.
pub(super) fn redetect(g: &Guardian, snap: &GameSnapshot, now_ms: u64) -> Option<DetectedRandom> {
    detect_ignoring_plants(
        snap,
        now_ms,
        &g.cooldown,
        &g.plant_ignored,
        Some(&g.gear_loss),
    )
}

/// Keep the plant probe and its ignore list aligned with the scene.
pub(super) fn plant_upkeep(g: &mut Guardian, snap: &GameSnapshot, active: bool) {
    if active {
        g.refresh_ignored_plants(snap);
        g.revalidate_plant(snap);
    } else {
        g.clear_plant();
        g.plant_ignored.clear();
    }
}

/// The suppression and release gates the act and publication steps need.
#[derive(Debug, Clone, Copy)]
pub(super) struct Gates {
    pub(super) inert_lamp: bool,
    pub(super) inert_tool: bool,
    pub(super) released: bool,
}

impl Gates {
    /// The publication suppression gates.
    pub(super) fn family_gates(&self) -> FamilyGates {
        FamilyGates {
            inert_lamp: self.inert_lamp,
            inert_tool: self.inert_tool,
        }
    }
}

/// The opening host work before fight folding: plant upkeep, gear loss and
/// the fresh evade starts.
pub(super) fn open_phase(g: &mut Guardian, ctx: &Ctx<'_, '_, '_, '_>) {
    plant_upkeep(g, ctx.snap, ctx.active);
    g.gear_loss.observe(ctx.snap, ctx.now_ms);
    if ctx.fresh {
        g.observe_evade_starts(ctx.snap, ctx.active);
    }
}

/// The pass detection: re-detect, pin the plant event, refresh evade, and
/// clear fight-spend when no evade is active.
pub(super) fn detect_phase(g: &mut Guardian, ctx: &Ctx<'_, '_, '_, '_>) -> Option<DetectedRandom> {
    let mut ev = redetect(g, ctx.snap, ctx.now_ms);
    g.pin_plant_event(ctx.snap, &mut ev);
    g.refresh_evade(ctx.snap, &mut ev, ctx.context.game_data, ctx.fresh);
    if g.evade.is_none() {
        g.fight_spent = None;
    }
    ev
}

/// The lost-tool, Box, Lamp, Maze and Mime family phases plus the released
/// gate, in the order the pass decides them.
pub(super) fn family_gates(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
    tick: u64,
) -> Gates {
    let inert_tool = lost_tool_phase(g, ctx, ev);
    box_phase(g, ctx, ev, tick);
    let inert_lamp = lamp_phase(g, ctx, ev);
    maze_mime_phase(g, ev);
    let released = g.family().released();
    Gates {
        inert_lamp,
        inert_tool,
        released,
    }
}

/// Consume fresh server chat: wrong-talk cooldowns, the plant ownership
/// responses, the cube-replicated reset, the dialog drain and the plant-change
/// re-detect.
pub(super) fn fresh_chat_responses(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
) -> PlantProbe {
    let head = ctx
        .snap
        .chat_lines()
        .first()
        .map(|l| l.sequence)
        .unwrap_or(g.chat_seen);
    let signals = ChatSignals {
        wrong_talk: fresh_chat_has(g.chat_seen, ctx.snap, WRONG_TALK_MARKERS),
        plant_growing: fresh_chat_has(g.chat_seen, ctx.snap, &[PLANT_GROWING_MARKER]),
        plant_rejected: fresh_chat_has(g.chat_seen, ctx.snap, &[PLANT_REJECTION_MARKER]),
    };
    let plant_before_chat = g.plant().clone();
    chat_ownership_response(g, ctx, ev, signals);
    cube_replicated_reset(g, ctx);
    g.chat_seen = head;
    plant_before_chat
}

/// The fresh server-chat ownership signals for one pass.
#[derive(Debug, Clone, Copy)]
struct ChatSignals {
    wrong_talk: bool,
    plant_growing: bool,
    plant_rejected: bool,
}

/// One wrong-talk / plant-ownership response to the fresh server chat.
fn chat_ownership_response(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
    signals: ChatSignals,
) {
    if let Some(handle) = g.dialog().filter(|_| signals.wrong_talk) {
        g.cooldown.insert(
            usize::from(handle.index),
            ctx.now_ms + WRONG_TALK_COOLDOWN_MS,
        );
        g.clear_handle();
        return;
    }
    if !matches!(g.plant(), PlantProbe::Idle) && signals.plant_rejected {
        g.ignore_current_plant();
        return;
    }
    if matches!(g.plant(), PlantProbe::AwaitingResponse { .. }) && signals.plant_growing {
        g.authenticate_plant(ctx.now_ms);
        return;
    }
    if matches!(g.plant(), PlantProbe::Authenticated { .. }) && signals.plant_growing {
        g.note_plant_growing(ctx.now_ms);
        return;
    }
    if g.acting_kind() == Some(RandomKind::Pick) && signals.plant_rejected {
        if let Some(index) = ev.and_then(|e| e.npc_index) {
            g.cooldown
                .insert(index, ctx.now_ms + WRONG_TALK_COOLDOWN_MS);
        }
        g.end_solver();
    }
}

/// Reset a stalled cube to Retry when the server says it replicated.
fn cube_replicated_reset(g: &mut Guardian, ctx: &Ctx<'_, '_, '_, '_>) {
    if g.box_solve().phase == BoxPhase::Stalled
        && server_chat_has_after(ctx.snap, g.chat_seen, |text| {
            text == "Oh dear, you have taken so long that the cube has replicated."
        })
    {
        let solve = g.box_mut();
        solve.failures = 0;
        solve.phase = BoxPhase::Retry;
    }
}

/// Drain a finished dialog, re-detect when the chat changed the plant and
/// re-host a claim whose script runtime went away.
pub(super) fn fresh_chat_dialog(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    port: &mut Option<&mut dyn RandomClaimSource>,
    ev: &mut Option<DetectedRandom>,
    plant_before_chat: PlantProbe,
) {
    if g.in_flight() && g.dialog_done(ctx.snap) {
        g.clear_handle();
    }
    if *g.plant() != plant_before_chat {
        *ev = redetect(g, ctx.snap, ctx.now_ms);
    }
    g.pin_plant_event(ctx.snap, ev);
    if let (Some(claimed), Some(source)) = (g.claim_runtime(), port.as_mut()) {
        if source.runtime() != claimed {
            g.set_claim(RandomClaim::Host, None);
        }
    }
}

/// On a signature edge, bump the episode generation, re-host the active event
/// and knock the new event at the claim source.
pub(super) fn fresh_chat_sig(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    port: &mut Option<&mut dyn RandomClaimSource>,
    ev: &mut Option<DetectedRandom>,
) {
    let sig = ev.as_ref().map(|e| format!("{:?}:{}", e.kind, e.name));
    if sig == g.sig {
        return;
    }
    g.sig = sig;
    g.episode = EpisodeKey {
        session: g.episode.session,
        kind: ev.as_ref().map(|event| event.kind),
        generation: g.episode.generation.wrapping_add(1),
    };
    if let Some(active) = g.active.as_mut() {
        active.owner = Owner::Host;
    }
    g.episode_fight = ev.as_ref().is_some_and(|event| {
        event.kind == RandomKind::Evade
            && Guardian::saved_policy(ctx.context, &event.name) == RandomEventPolicy::Fight
    });
    let (claim, runtime) = match (&ev, port.as_mut()) {
        (Some(ev), Some(source)) if !(ev.kind == RandomKind::Lamp && !ctx.settings.lamp_auto) => {
            let claim = source.on_random(ev);
            let runtime = (claim == RandomClaim::Handle)
                .then(|| source.runtime())
                .flatten();
            (claim, runtime)
        }
        _ => (RandomClaim::Host, None),
    };
    g.set_claim(claim, runtime);
}

/// Fold the claim source's current claim for the detected event, or hand the
/// event back to the Host when no source is attached.
pub(super) fn fresh_chat_claim(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    port: &mut Option<&mut dyn RandomClaimSource>,
    ev: &Option<DetectedRandom>,
) {
    let fight_host = g.episode_fight
        && ev
            .as_ref()
            .is_some_and(|event| event.kind == RandomKind::Evade);
    match (ev, port.as_mut()) {
        (Some(ev), Some(source)) => {
            if !(ev.kind == RandomKind::Lamp && !ctx.settings.lamp_auto) && !fight_host {
                match source.current_claim(ev) {
                    Some(RandomClaim::Handle) => {
                        let runtime = source.runtime();
                        g.set_claim(RandomClaim::Handle, runtime);
                    }
                    Some(RandomClaim::Host) => g.set_claim(RandomClaim::Host, None),
                    None => {}
                }
            }
        }
        (_, None) => g.set_claim(RandomClaim::Host, None),
        (None, Some(_)) => {}
    }
}

/// The complete fresh-chat pass: ownership responses, the dialog drain, the
/// signature edge and the claim re-home.
pub(super) fn fresh_chat_all(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    port: &mut Option<&mut dyn RandomClaimSource>,
    ev: &mut Option<DetectedRandom>,
) {
    let plant_before = fresh_chat_responses(g, ctx, ev.as_ref());
    fresh_chat_dialog(g, ctx, port, ev, plant_before);
    fresh_chat_sig(g, ctx, port, ev);
    fresh_chat_claim(g, ctx, port, ev);
}

/// A saved Fight that content excludes is handled as Flee: re-host the event
/// and log the policy downgrade once per evade state.
pub(super) fn episode_fight_enforce(g: &mut Guardian, ev: Option<&DetectedRandom>) {
    if !g.episode_fight || !ev.is_some_and(|event| event.kind == RandomKind::Evade) {
        return;
    }
    g.set_claim(RandomClaim::Host, None);
    let Some(event) = ev.filter(|event| {
        matches!(
            api::random::fight_eligibility(&event.name),
            Some(api::random::FightEligibility::Excluded(_)) | None
        )
    }) else {
        return;
    };
    let Some(state) = g
        .evade
        .as_mut()
        .filter(|state| Some(state.index) == event.npc_index)
    else {
        return;
    };
    if !state.policy_logged {
        api::host_log!(
            Category::RandomEvent,
            Level::Info,
            "evade: Fight does not apply to {}; handling it as Flee",
            event.name
        );
        state.policy_logged = true;
    }
}

/// The lost-tool window: onset grace, baseline watching, the stalled-recovery
/// restart and the tool suppression gate. Returns whether the tool is inert.
pub(super) fn lost_tool_phase(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
) -> bool {
    if ctx.fresh {
        lost_tool_fresh(g, ctx, ev);
    }
    if !has_lost_tool(ctx.snap) {
        if let Some(Family::LostTool(run)) = g.active.as_mut().map(|active| &mut active.family) {
            run.recovery = None;
            run.refit_after_sequence = None;
        }
        g.settle();
        g.tool_stalled = false;
    } else if !ctx.settings.random_events {
        g.tool_stalled = false;
    } else if g.tool_stalled && tool_recovery_ready(g, ctx) {
        g.tool_stalled = false;
        g.begin_solver(RandomKind::LostTool);
    }
    g.tool_stalled && ev.is_some_and(|event| event.kind == RandomKind::LostTool)
}

/// Whether a stalled lost-tool recovery can restart: the target is still
/// missing and its head is back in the inventory.
fn tool_recovery_ready(g: &Guardian, ctx: &Ctx<'_, '_, '_, '_>) -> bool {
    let Some(recovery) = g.tool_recovery() else {
        return false;
    };
    let Some(target) = recovery.target.as_ref() else {
        return false;
    };
    if target.missing_since_tick.is_none() {
        return false;
    }
    ctx.snap
        .inventory()
        .iter()
        .any(|item| item.count > 0 && item.def.id == target.id)
}

/// The fresh-tick lost-tool observations: refit rejection, onset grace expiry,
/// onset watching and baseline re-arming.
fn lost_tool_fresh(g: &mut Guardian, ctx: &Ctx<'_, '_, '_, '_>, ev: Option<&DetectedRandom>) {
    g.observe_lost_tool_refit_rejection(ctx.snap);
    if !has_lost_tool(ctx.snap)
        && g.tool_onset.is_some_and(|onset| {
            ctx.snap.tick().wrapping_sub(onset.tick) > LOST_TOOL_SPAWN_GRACE_TICKS
        })
    {
        g.tool_onset = None;
    }
    if ctx.active && g.tool_recovery().is_none() {
        g.observe_lost_tool_onset(ctx.snap);
    }
    if !ev.is_some_and(|event| event.kind == RandomKind::LostTool) && g.tool_onset.is_none() {
        g.observe_lost_tool_baseline(ctx.snap, ctx.context.game_data);
    }
}

/// The Box family: end it when the event is gone or events are off, and carry
/// a paused opening/answering tick across the gap.
pub(super) fn box_phase(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
    tick: u64,
) {
    let on_box = ev.is_some_and(|event| event.kind == RandomKind::Box);
    if !on_box || !ctx.settings.random_events {
        g.end_family(RandomKind::Box);
    }
    if ctx.fresh && g.claim() != RandomClaim::Host {
        let paused = (tick as u32).wrapping_sub(g.last_tick as u32);
        if let Some(Family::Box(solve)) = g.active.as_mut().map(|active| &mut active.family) {
            match &mut solve.phase {
                BoxPhase::Opening { tick } | BoxPhase::Answering { tick, .. } => {
                    *tick = tick.wrapping_add(paused);
                }
                _ => {}
            }
        }
    }
}

/// The Lamp family: park countdown, stall/park clearing and the lamp
/// suppression gate. Returns whether the lamp is inert.
pub(super) fn lamp_phase(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    ev: Option<&DetectedRandom>,
) -> bool {
    if ctx.fresh {
        g.lamp.park = g.lamp.park.saturating_sub(1);
    }
    if (g.lamp.stalled || g.lamp.park > 0) && (!lamp_held(ctx.snap) || !ctx.settings.lamp_auto) {
        g.clear_lamp();
    }
    let inert_lamp = ev.is_some_and(|e| e.kind == RandomKind::Lamp)
        && (!ctx.settings.lamp_auto || g.lamp_inert());
    if inert_lamp {
        g.end_solver();
    }
    inert_lamp
}

/// End the Maze and Mime families when their event is no longer detected.
pub(super) fn maze_mime_phase(g: &mut Guardian, ev: Option<&DetectedRandom>) {
    if !ev.is_some_and(|e| e.kind == RandomKind::Maze) {
        g.end_family(RandomKind::Maze);
    }
    if !ev.is_some_and(|e| e.kind == RandomKind::Mime) {
        g.end_family(RandomKind::Mime);
    }
}

/// The Ent guard: take the latched slot, run the guard and store it back.
/// Returns whether the guard holds the slot this pass.
pub(super) fn ent_phase<D: Driver>(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    driver: &mut D,
) -> bool {
    let mut ent_latch = g.active.as_mut().and_then(|active| active.ent.take());
    let ent_hold = g.ent.tick(
        EntPass {
            latch: &mut ent_latch,
            snap: ctx.snap,
            game_data: ctx.context.game_data,
            enabled: ctx.active && ctx.settings.random_events && g.claim() == RandomClaim::Host,
            fresh: ctx.fresh,
        },
        driver,
    );
    g.set_ent(ent_latch, ent_hold);
    ent_hold
}

/// The mutable act inputs bundled for one act pass.
pub(super) struct Act<'p, 'c, 'e> {
    pub(super) port: &'p mut Option<&'c mut dyn RandomClaimSource>,
    pub(super) ev: &'e mut Option<DetectedRandom>,
    pub(super) gates: Gates,
    pub(super) ent_hold: bool,
}

/// One act per pass when the Host owns a live, non-inert event: run the act
/// machine and re-detect when the act changed the plant state.
pub(super) fn act_phase<D: Driver>(
    g: &mut Guardian,
    ctx: &Ctx<'_, '_, '_, '_>,
    driver: &mut D,
    act: Act<'_, '_, '_>,
) {
    if !(ctx.fresh
        && ctx.active
        && ctx.settings.random_events
        && g.claim() == RandomClaim::Host
        && !act.gates.inert_lamp
        && !act.gates.released
        && !act.gates.inert_tool
        && !act.ent_hold)
    {
        return;
    }
    let plant_before_act = g.plant().clone();
    let ignored_before_act = g.plant_ignored.len();
    g.act(
        driver,
        ActInputs {
            snap: ctx.snap,
            ev: act.ev.as_ref(),
            settings: ctx.settings,
            now_ms: ctx.now_ms,
        },
        &mut FightDesk {
            context: ctx.context,
            port: &mut *act.port,
        },
    );
    if *g.plant() != plant_before_act || g.plant_ignored.len() != ignored_before_act {
        *act.ev = redetect(g, ctx.snap, ctx.now_ms);
    }
}
