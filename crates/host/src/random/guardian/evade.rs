//! The hostile macro-event track: spawn sightings, the chase/escape clock,
use super::fight::FightDesk;
/// the give-up budget, the flee walk and the saved-Fight policy hold.
use super::*;

use api::hostlog::{Category, Level};

/// Hostile cleanup runs every 20 NPC ticks. NPC processing precedes player
/// movement, and the angry plant's death script delays deletion one tick:
/// allow those two phases when an escaped NPC is outside the client view
/// (`antimacro.npc:130,1009`; `World.ts:340-408`;
/// `macro_event_triffid.rs2:51-55`).
const EVADE_CLEANUP_TICKS: u8 = 22;
/// Final failure budget: `api::random::EVADE_EPISODE_TICKS`, the normal
/// hostile spawn's 1000-tick lifetime plus two observation ticks. Engaged
/// actors inside chase range have a shorter no-distance-progress budget.
pub(super) const EVADE_GIVE_UP_TICKS: u16 = api::random::EVADE_EPISODE_TICKS;
/// A thieving stun blocks every walk at the server. The fail script applies
/// the stun for the pickpocket row's `stun_ticks` (Man 8:
/// `pickpocket.dbrow:10`; the largest row is 10: `pickpocket.dbrow:145`) and
/// arms the `stunned` walktrigger (`thieving.rs2:48-51`). Each movement
/// attempt inside that window receives the second message and walks the
/// player onto its own tile (`movecheck.rs2:1-6`). A flee tick the server
/// blocked this way is not distance-progress evidence.
const STUNNED_MARKERS: &[&str] = &["You've been stunned!", "You're stunned!"];
/// NPC packets use the preferred 15-tile radius (`info.ts:310`, `build.ts:57`).
const NPC_VIEW_RADIUS: i32 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EvadeSighting {
    index: usize,
    npc_type: Option<usize>,
    tile: (i32, i32),
}

/// The detector's history of one hostile macro-event actor: its identity,
/// the content facts of its chase, its spawn anchor and its escape clock. It
/// outlives an episode and holds no command authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EvadeTrack {
    pub(super) index: usize,
    pub(super) npc_type: Option<usize>,
    pub(super) name: String,
    /// Selected content's NPC `maxrange`, not a guessed flee ring.
    pub(super) maxrange: Option<i32>,
    /// Clear both chase (`maxrange+1`) and wandering cleanup (`range>3`).
    pub(super) flee_distance: i32,
    /// Earliest scene sighting, before the delayed spawn acquires its target.
    pub(super) start_tile: (i32, i32),
    /// Latest actor position distinguishes view-edge removal from despawn.
    pub(super) last_tile: (i32, i32),
    /// Outside-range targeted ticks; one NPC phase can trail player movement.
    pub(super) outside_ticks: u8,
    /// Consecutive stationary ticks outside chase range with no actor in view.
    pub(super) missing_ticks: u8,
    /// Fresh observations since the sighting; never reset by view flicker.
    pub(super) elapsed_ticks: u16,
    /// Greatest observed distance from the spawn anchor.
    pub(super) furthest_distance: i32,
    /// Consecutive fresh ticks without a new maximum while engaged in range.
    pub(super) no_progress_ticks: u16,
    /// Detect-only after the give-up limit, until this actor is removed.
    pub(super) gave_up: bool,
    /// A flee walk was accepted: a later removal beyond view is not despawn
    /// evidence.
    pub(super) has_fled: bool,
    pub(super) policy_logged: bool,
}

/// The snapshot facts one upkeep decision reads.
#[derive(Clone, Copy)]
struct EvadeView<'a> {
    actor: Option<&'a api::snapshot::NpcView>,
    same_actor: bool,
    engaged: bool,
    outside: bool,
    moving: bool,
    beyond_view: bool,
    other_event: bool,
    player: Option<(i32, i32)>,
    counted: bool,
}

/// The retain decision of one upkeep tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvadeRetain {
    /// The actor's cleanup finished: the event left (or another owns it).
    Cleaned,
    /// The track survives this tick.
    Kept,
    /// Observed removal: the track is gone.
    Gone,
}

impl Guardian {
    pub(super) fn evade_run(&self) -> EvadeRun {
        match self.family() {
            Family::Evade(run) => *run,
            _ => EvadeRun::default(),
        }
    }

    pub(super) fn evade_run_mut(&mut self) -> &mut EvadeRun {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::Evade(_)) {
            *family = Family::Evade(EvadeRun::default());
        }
        let Family::Evade(run) = family else {
            unreachable!("the family was just made an evade run")
        };
        run
    }

    /// Remember hostile spawn sightings even before they target this player.
    /// Dryads delay one tick between `npc_add` and `opplayer2`
    /// (`macro_event_dryad.rs2:10-18`); the engine's immutable chase anchor is
    /// constructor `startX/startZ`, not the later targeting tile
    /// (`Npc.ts:77-85,661-670`). A late sighting is only a route estimate.
    pub(super) fn observe_evade_starts(&mut self, snap: &GameSnapshot, active: bool) {
        if !active {
            self.evade_starts.clear();
            return;
        }
        self.evade_starts
            .retain(|seen| evade_sighting_seen(snap, seen));
        for npc in snap.npcs().iter().filter(|npc| is_evade_npc(npc)) {
            let known = self
                .evade_starts
                .iter()
                .any(|seen| seen.index == npc.index && seen.npc_type == npc.r#type);
            if !known {
                self.evade_starts.push(EvadeSighting {
                    index: npc.index,
                    npc_type: npc.r#type,
                    tile: (npc.network.x, npc.network.z),
                });
            }
        }
    }

    /// Retain the exact macro-event actor through its cleanup interval.
    /// Missing beyond view keeps fleeing and counts stationary outside-chase
    /// ticks, even short of the full flee ring. Give up sooner if an engaged
    /// actor can still hit a bot that makes no outward distance progress.
    pub(super) fn refresh_evade(
        &mut self,
        snap: &GameSnapshot,
        ev: &mut Option<DetectedRandom>,
        game_data: Option<&SelectedGameData>,
        fresh: bool,
    ) {
        if self.upkeep_evade(snap, ev, fresh) {
            return;
        }
        self.acquire_evade(snap, ev, game_data);
    }

    /// The upkeep half of [`Guardian::refresh_evade`]. `true` handled the
    /// event this tick (the actor's cleanup finished or its event was
    /// rewritten); `false` leaves the acquisition half to run.
    fn upkeep_evade(
        &mut self,
        snap: &GameSnapshot,
        ev: &mut Option<DetectedRandom>,
        fresh: bool,
    ) -> bool {
        let Some(mut state) = self.evade.take() else {
            return false;
        };
        let counted = !(self.in_combat() || self.lock_blocked(snap.tick()));
        let view = evade_view(snap, &state, ev, counted);
        match self.retain_evade_track(&mut state, &view, fresh) {
            EvadeRetain::Cleaned => {
                if !view.other_event {
                    *ev = None;
                }
                return true;
            }
            EvadeRetain::Gone => return false,
            EvadeRetain::Kept => {}
        }
        self.age_evade_track(snap, &mut state, &view, fresh);
        self.check_evade_give_up(&mut state);
        self.rewrite_evade_event(state, &view, ev)
    }

    /// The retain decision: a same actor keeps the track, a fled actor beyond
    /// view keeps fleeing through its cleanup interval, any other observed
    /// change removes it.
    fn retain_evade_track(
        &mut self,
        state: &mut EvadeTrack,
        view: &EvadeView<'_>,
        fresh: bool,
    ) -> EvadeRetain {
        if view.same_actor {
            state.last_tile = view
                .actor
                .map(|npc| (npc.network.x, npc.network.z))
                .expect("same actor is visible");
            state.missing_ticks = 0;
            if fresh {
                state.outside_ticks = if view.outside && view.engaged {
                    state.outside_ticks.saturating_add(1)
                } else {
                    0
                };
            }
            return EvadeRetain::Kept;
        }
        if view.actor.is_none() && state.has_fled && view.beyond_view {
            if fresh {
                state.missing_ticks = if view.outside && !view.moving {
                    state.missing_ticks.saturating_add(1)
                } else {
                    0
                };
            }
            if state.missing_ticks >= EVADE_CLEANUP_TICKS {
                return EvadeRetain::Cleaned;
            }
            return EvadeRetain::Kept;
        }
        EvadeRetain::Gone
    }

    /// The fresh-tick clock: elapsed ticks, the greatest distance and the
    /// no-progress budget. A stunned tick neither increments nor resets: the
    /// server cancelled the walk, so the route had no chance to progress.
    fn age_evade_track(
        &mut self,
        snap: &GameSnapshot,
        state: &mut EvadeTrack,
        view: &EvadeView<'_>,
        fresh: bool,
    ) {
        if !fresh {
            return;
        }
        state.elapsed_ticks = state.elapsed_ticks.saturating_add(1);
        if let Some(distance) = view
            .player
            .map(|tile| cheb(tile, state.start_tile))
            .filter(|_| view.counted)
        {
            if distance > state.furthest_distance {
                state.furthest_distance = distance;
                state.no_progress_ticks = 0;
            } else if view.same_actor && view.engaged && !view.outside && state.maxrange.is_some() {
                if !fresh_chat_has(self.chat_seen, snap, STUNNED_MARKERS) {
                    state.no_progress_ticks = state.no_progress_ticks.saturating_add(1);
                }
            } else {
                state.no_progress_ticks = 0;
            }
        } else if view.counted {
            state.no_progress_ticks = 0;
        }
    }

    /// An outward route advances 1-2 tiles per tick
    /// (PathingEntity.ts:135-152). Allow every fallback ring one fresh try
    /// plus two movement observations, but never count accepted walks that
    /// leave the bot on its own tile as progress.
    fn check_evade_give_up(&mut self, state: &mut EvadeTrack) {
        let stalled = i32::from(state.no_progress_ticks) >= state.flee_distance.saturating_add(2);
        if (stalled || state.elapsed_ticks >= EVADE_GIVE_UP_TICKS) && !state.gave_up {
            state.gave_up = true;
            if self.acting_kind() == Some(RandomKind::Evade) {
                self.end_solver();
                self.end_family(RandomKind::Evade);
            }
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "evade: {} reached the escape attempt limit; returning control to the script",
                state.name
            );
        }
    }

    /// A retained former attacker must not replace a newly detected box, trap
    /// or dialog: keep its original deadline, or hand the event to the new
    /// one. `true` handled the event; `false` lets the acquisition run.
    fn rewrite_evade_event(
        &mut self,
        state: EvadeTrack,
        view: &EvadeView<'_>,
        ev: &mut Option<DetectedRandom>,
    ) -> bool {
        if view.other_event {
            if ev
                .as_ref()
                .is_some_and(|event| event.kind != RandomKind::Evade)
            {
                self.evade = Some(state);
                return true;
            }
            return false;
        }
        *ev = Some(DetectedRandom {
            kind: RandomKind::Evade,
            name: state.name.clone(),
            ours: state.maxrange.is_some() && !state.gave_up,
            npc_index: Some(state.index),
        });
        self.evade = Some(state);
        true
    }

    /// The acquisition half: bind the detected Evade event to its live actor
    /// and open the track with the content's chase facts.
    fn acquire_evade(
        &mut self,
        snap: &GameSnapshot,
        ev: &mut Option<DetectedRandom>,
        game_data: Option<&SelectedGameData>,
    ) {
        let Some(event) = ev.as_ref().filter(|event| event.kind == RandomKind::Evade) else {
            return;
        };
        let Some(index) = event.npc_index else {
            return;
        };
        let Some(npc) = snap.npcs().iter().find(|npc| npc.index == index) else {
            return;
        };
        if !event_npc_targets_player(npc, snap.self_slot()) {
            return;
        }
        let (maxrange, flee_distance) = evade_chase_facts(npc, game_data);
        let start_tile = self
            .evade_starts
            .iter()
            .find(|seen| seen.index == index && seen.npc_type == npc.r#type)
            .map(|seen| seen.tile)
            .unwrap_or((npc.network.x, npc.network.z));
        let state = EvadeTrack {
            index,
            npc_type: npc.r#type,
            name: event.name.clone(),
            maxrange,
            flee_distance,
            start_tile,
            last_tile: (npc.network.x, npc.network.z),
            outside_ticks: 0,
            missing_ticks: 0,
            elapsed_ticks: 0,
            furthest_distance: snap.tile().map_or(0, |(x, z, _)| cheb((x, z), start_tile)),
            no_progress_ticks: 0,
            gave_up: false,
            has_fled: false,
            policy_logged: false,
        };
        if state.maxrange.is_none() {
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "evade: no selected content range for {}; not fleeing",
                state.name
            );
            if let Some(event) = ev.as_mut() {
                event.ours = false;
            }
        }
        self.evade = Some(state);
    }

    /// One flee decision of the flee in flight, with the fight hand-off and
    /// the admitted-lock guard in front of it.
    pub(super) fn step_evade<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        _ev: &DetectedRandom,
        settings: &ProfileSettings,
        desk: &mut FightDesk<'_, '_, '_>,
    ) {
        let Some((npc_type, facts)) = self.evade_facts() else {
            self.end_solver();
            return;
        };
        let mut run = self.prepare_flee_run(desk, facts, npc_type);
        if run.response.in_combat() {
            *self.evade_run_mut() = run;
            return;
        }
        if self.offer_or_stage_fight(&mut run, desk, settings, facts) {
            return;
        }
        if self.flee_walk_step(&mut run, snap) {
            return;
        }
        let fled = flee_step(driver, snap, &mut run, facts);
        *self.evade_run_mut() = run;
        if fled {
            if let Some(state) = self.evade.as_mut() {
                state.has_fled = true;
            }
        }
    }

    /// The tracked actor and the facts one flee decision reads.
    fn evade_facts(&self) -> Option<(Option<usize>, FleeFacts)> {
        let state = self.evade.as_ref()?;
        Some((
            state.npc_type,
            FleeFacts {
                index: state.index,
                maxrange: state.maxrange,
                flee_distance: state.flee_distance,
                start_tile: state.start_tile,
                outside_ticks: state.outside_ticks,
            },
        ))
    }

    /// The flee in flight belongs to this actor. A successor actor keeps
    /// the walk-back tile and starts its own walks; a fight of the old
    /// actor ends with it.
    fn prepare_flee_run(
        &mut self,
        desk: &mut FightDesk<'_, '_, '_>,
        facts: FleeFacts,
        npc_type: Option<usize>,
    ) -> EvadeRun {
        let mut run = self.evade_run();
        if run.actor != Some((facts.index, npc_type)) {
            if let (Some(token), Some(source)) = (
                run.response.token().or(run.escape),
                desk.port.as_deref_mut(),
            ) {
                source.fight_revoke(token, FightCancel::Replaced);
                source.fight_release(token);
                self.fight_open = None;
            }
            run = EvadeRun {
                actor: Some((facts.index, npc_type)),
                flee_from: run.flee_from,
                ..EvadeRun::default()
            };
        }
        run
    }

    /// Offer the Fight once, before this actor's first escape step, and route
    /// the walk out of a fight that handed over through the child's upkeep
    /// guard. `true` when the fight or the staged walk holds this pass.
    fn offer_or_stage_fight(
        &mut self,
        run: &mut EvadeRun,
        desk: &mut FightDesk<'_, '_, '_>,
        settings: &ProfileSettings,
        facts: FleeFacts,
    ) -> bool {
        if !run.from_fight && run.escape.is_none() {
            *self.evade_run_mut() = *run;
            if self.fight_begin(desk.port, desk.context, settings) {
                return true;
            }
            *run = self.evade_run();
            return false;
        }
        if run.escape.is_some() {
            *self.evade_run_mut() = *run;
            if self.fight_stage_escape(desk.port, facts, *run) {
                return true;
            }
            *run = self.evade_run();
            return false;
        }
        false
    }

    /// An admitted lock still blocks every click, raw or routed. `true` when
    /// the lock holds this pass.
    fn flee_walk_step(&mut self, run: &mut EvadeRun, snap: &GameSnapshot) -> bool {
        let Some(until) = run.lock_until else {
            return false;
        };
        if fight::lock_blocks(snap.tick(), until) {
            *self.evade_run_mut() = *run;
            return true;
        }
        run.lock_until = None;
        false
    }
}

fn evade_sighting_seen(snap: &GameSnapshot, seen: &EvadeSighting) -> bool {
    snap.npcs()
        .iter()
        .any(|npc| npc.index == seen.index && npc.r#type == seen.npc_type)
}

fn evade_view<'a>(
    snap: &'a GameSnapshot,
    state: &EvadeTrack,
    ev: &Option<DetectedRandom>,
    counted: bool,
) -> EvadeView<'a> {
    let actor = snap.npcs().iter().find(|npc| npc.index == state.index);
    let same_actor = actor.is_some_and(|npc| npc.r#type == state.npc_type && is_evade_npc(npc));
    let engaged = actor.is_some_and(|npc| {
        event_npc_targets_player(npc, snap.self_slot()) || (npc.target.is_none() && npc.in_combat)
    });
    let player = snap.tile().map(|(x, z, _)| (x, z));
    let beyond_view =
        player.is_some_and(|player| cheb(player, state.last_tile) > NPC_VIEW_RADIUS - 2);
    let outside = is_outside_view(player, state);
    let moving = snap
        .local_player()
        .is_some_and(|local| local.player.actor.moving);
    let other_event = ev.as_ref().is_some_and(|event| {
        event.kind != RandomKind::Evade
            || event.npc_index != Some(state.index)
            || !event.name.eq_ignore_ascii_case(&state.name)
    });
    EvadeView {
        actor,
        same_actor,
        engaged,
        outside,
        moving,
        beyond_view,
        other_event,
        player,
        counted,
    }
}

fn evade_chase_facts(
    npc: &api::snapshot::NpcView,
    game_data: Option<&SelectedGameData>,
) -> (Option<i32>, i32) {
    let content = npc
        .r#type
        .and_then(|id| i32::try_from(id).ok())
        .and_then(|id| game_data?.npc_name(id));
    let maxrange = content.map(|row| row.maxrange);
    let flee_distance = content
        .map(|row| {
            row.maxrange
                .max(0)
                .saturating_add(2)
                .max(row.wanderrange.max(0).saturating_add(4))
        })
        .unwrap_or(0);
    (maxrange, flee_distance)
}

fn is_outside_view(player: Option<(i32, i32)>, state: &EvadeTrack) -> bool {
    let Some(player) = player else {
        return false;
    };
    let Some(range) = state.maxrange else {
        return false;
    };
    outside_chase_range(player, state.start_tile, range)
}

/// One flee decision of the flee in flight `run`. Returns whether a flee walk
/// was accepted.
pub(super) fn flee_step<D: Driver + ?Sized>(
    driver: &mut D,
    snap: &GameSnapshot,
    run: &mut EvadeRun,
    facts: FleeFacts,
) -> bool {
    if run.fallback_exhausted {
        return false;
    }
    let Some((px, pz, level)) = snap.tile() else {
        return false;
    };
    let player = (px, pz);
    let player_tile = api::snapshot::WorldTile {
        x: px,
        z: pz,
        level,
    };
    if flee_scene(snap, facts, player, player_tile).is_none() {
        return false;
    }
    let moving = snap
        .local_player()
        .is_some_and(|local| local.player.actor.moving);
    if !resume_flee_target(run, moving) {
        return false;
    }
    flee_walk(driver, run, facts, player)
}

/// The scene guard of one flee decision: `None` when no walk should go out
/// (no content range, no observed tile, an engaged actor holding the ring,
/// or a lost actor back in view).
fn flee_scene(
    snap: &GameSnapshot,
    facts: FleeFacts,
    player: (i32, i32),
    player_tile: api::snapshot::WorldTile,
) -> Option<()> {
    let FleeFacts {
        index,
        maxrange,
        flee_distance,
        start_tile,
        outside_ticks,
    } = facts;
    let maxrange = maxrange?;
    let npc = npc_by_index(snap.npcs(), index);
    let engaged = npc.is_some_and(|npc| {
        event_npc_targets_player(npc, snap.self_slot()) || (npc.target.is_none() && npc.in_combat)
    });
    let reached_flee = cheb(player, start_tile) >= flee_distance;
    if engaged
        && outside_chase_range(player, start_tile, maxrange)
        && reached_flee
        && outside_ticks < 2
    {
        return None;
    }
    let far = npc.map_or(reached_flee, |npc| {
        api::query::chebyshev_to(player_tile, npc.network) > 3
    });
    if !engaged && far {
        return None;
    }
    Some(())
}

/// A flee target in flight holds the walk while the player moves; clearing
/// it resumes fresh walks. `false` when the moving player holds.
fn resume_flee_target(run: &mut EvadeRun, moving: bool) -> bool {
    if run.flee_target.is_none() {
        return true;
    }
    if moving {
        return false;
    }
    run.flee_target = None;
    run.fallback_distance = None;
    run.fallback_exhausted = false;
    true
}

/// The escape walks of one flee decision: the first accepted candidate, then
/// the shrinking fallback ring. `false` exhausts the ring.
fn flee_walk<D: Driver + ?Sized>(
    driver: &mut D,
    run: &mut EvadeRun,
    facts: FleeFacts,
    player: (i32, i32),
) -> bool {
    let FleeFacts {
        flee_distance,
        start_tile,
        ..
    } = facts;
    if run.fallback_distance.is_none() {
        let distance = api::random::escape_distance(start_tile, flee_distance, player);
        if let Some(target) =
            api::random::first_escape_target(start_tile, player, distance, |(x, z)| {
                walk(driver, x, z)
            })
        {
            run.flee_target = Some(target);
            return true;
        }
        run.fallback_distance = Some(distance);
    }
    let fallback_distance = run.fallback_distance.expect("fallback ring is set");
    if let Some(target) =
        api::random::first_escape_target(start_tile, player, fallback_distance, |(x, z)| {
            walk_nearest(driver, x, z)
        })
    {
        run.flee_target = Some(target);
        run.fallback_distance = None;
        return true;
    }
    if fallback_distance > 1 {
        run.fallback_distance = Some(fallback_distance - 1);
    } else {
        run.fallback_distance = None;
        run.fallback_exhausted = true;
    }
    false
}
