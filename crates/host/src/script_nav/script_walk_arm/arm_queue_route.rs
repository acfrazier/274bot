use super::*;
use crate::walk_permissions::DangerDecision;
use api::quest_progress::EvidenceStamp;
use api::snapshot::GameSnapshot;

/// A route's wire identity: the destination, radius and the walk options
/// that key its coalescing.
type RouteKey = (WorldTile, i32, bool, bool, bool, ZoneExempt);

/// A same-owner retransmission's frozen route basis and its exclusions.
type FrozenBasis = (
    Arc<crate::admission::RouteBasis>,
    Option<Arc<ScriptRouteExclusions>>,
);

/// The refusal identity of one queued route request.
#[derive(Clone, Copy)]
struct RouteRefusal {
    to: WorldTile,
    radius: i32,
    allow_teleports: bool,
    request_id: u64,
}

/// A request's resolved endpoints: the player's tile and the nav world it
/// routes on.
struct RouteEnds {
    from: WorldTile,
    world: Arc<NavWorld>,
}

/// The options, exclusions and state a route is queued with.
struct PlannedRoute {
    opts: FindOptions,
    exclusions: Option<Arc<ScriptRouteExclusions>>,
    state: Option<Arc<WorldState>>,
}

/// One route request that passed the arm's refusal gates, with the values
/// its bot record and its pending demand take.
struct WalkDraft {
    to: WorldTile,
    from: WorldTile,
    radius: i32,
    key: RouteKey,
    retarget: bool,
    request_id: u64,
    authority: Option<script::native::HostAuthority>,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    compat_tile_intent: bool,
    danger: DangerDecision,
    request_admission: Option<crate::admission::Admission>,
    candidate_goals: Option<script::native::WalkGoals>,
    bypass_quest: Option<api::selected::QuestBypass>,
    exclusions: Option<Arc<ScriptRouteExclusions>>,
    opts: FindOptions,
    state: Option<Arc<WorldState>>,
    world: Arc<NavWorld>,
    completion: RouteCompletion,
    captured_input: Option<crate::admission::RiskInput>,
    live_geometry: Option<LocGeometryCapture>,
    loc_geometry: (bool, bool),
}

/// What a walk admission hands back to `queue_route_impl`.
type Admitted = (u64, Option<Box<RouteDemand>>, Option<RouteDemandKind>);

impl ScriptWalkArm {
    /// Queue one walk toward `(x, z, level)` with `opts`; search runs through
    /// the shared route-work service over [`NavWorld`]. With `allow_bank_fetch`,
    /// a strict find that fails only for missing item or worn requirements
    /// latches a [`PendingBankFetch`] session. Refused synchronously only when
    /// there is no player tile, no nav world, or a route/session is queued.
    /// Returns whether the request was queued, not whether a path exists.
    pub(crate) fn queue_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        radius: i32,
        retarget: bool,
        request_id: u64,
    ) -> bool {
        let (opts, danger) = crate::script_runtime::walk_permissions::compiled_options(
            &self.navs,
            &self.name,
            opts,
            ZoneExempt::NONE,
        );
        self.queue_route_impl(
            RouteAsk {
                radius,
                retarget,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// Queue a walk with the request's frozen avoid rectangles and zone names.
    /// `opts` and `danger` come from [`crate::script_runtime::walk_permissions::compiled_options`].
    pub(crate) fn queue_fixed_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        request_id: u64,
        exclusions: ScriptRouteExclusions,
        danger: DangerDecision,
    ) -> bool {
        self.queue_route_impl(
            RouteAsk {
                exclusions,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// [`Self::queue_route_in_snapshot`] for a walk with request exclusions.
    /// `opts` and `danger` come from [`crate::script_runtime::walk_permissions::compiled_options`].
    pub(crate) fn queue_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    /// Queue one route request over the arm's captured [`WorldState`], so it
    /// keeps the facts of the frame that armed it. `danger` is the walk's one
    /// danger decision; a walk with no request-built admission is admitted
    /// from it.
    pub(super) fn queue_route_impl(
        &mut self,
        mut ask: RouteAsk,
        snapshot: Option<&GameSnapshot>,
        completion: RouteCompletion,
    ) -> bool {
        if ask.authority.as_ref().is_some_and(|owner| !owner.live()) {
            return false;
        }
        let Some(mut walk) = self.draft_walk(&mut ask, snapshot, completion) else {
            return false;
        };
        if let Some(result) = self.gate_walk_now(&walk) {
            return result;
        }
        walk.captured_input = self.captured_route_input(&walk, snapshot);
        walk.live_geometry = route_live_geometry(snapshot, walk.loc_id, walk.to, walk.radius);
        walk.loc_geometry =
            route_loc_geometry(snapshot, walk.loc_id, walk.from, walk.to, walk.radius);
        let log = AdmittedLog::of(&walk);
        let (generation, displaced, displaced_kind) = match self.admit_walk(walk) {
            Ok(admitted) => admitted,
            Err(result) => return result,
        };
        if let Some(displaced) = displaced {
            (*displaced).signal_completion();
        }
        if let Some(RouteDemandKind::Advisory {
            authority,
            evidence,
        }) = displaced_kind
        {
            self.supersede_advisory(authority, evidence);
        }
        log.emit(&self.name, generation);
        true
    }

    /// Refuses one route request: a native walk through its authority, a
    /// compiled walk through the bot's failure record.
    fn refuse_route(
        &self,
        refusal: RouteRefusal,
        native: Option<&script::native::HostAuthority>,
        detail: Option<Arc<str>>,
    ) {
        self.refuse(
            refusal.to,
            refusal.radius,
            refusal.allow_teleports,
            refusal.request_id,
            native,
            detail,
        );
    }

    /// Resolves a request into its drafted walk: the planned options and
    /// exclusions, the quest-attached state and the walk's identity. Every
    /// refusal on the way is published here and yields `None`.
    fn draft_walk(
        &mut self,
        ask: &mut RouteAsk,
        snapshot: Option<&GameSnapshot>,
        completion: RouteCompletion,
    ) -> Option<WalkDraft> {
        ask.opts.bank_preferences = self.bank_preferences();
        let to = WorldTile {
            x: ask.x,
            z: ask.z,
            level: ask.level,
        };
        let refusal = RouteRefusal {
            to,
            radius: ask.radius,
            allow_teleports: ask.opts.allow_teleports,
            request_id: ask.request_id,
        };
        let ends = self.route_ends(ask, refusal)?;
        let frozen = self.frozen_route_basis(ask, route_key(to, ask.radius, &ask.opts));
        let state = self.state.take();
        let state = match self.captured_quest_state(state, snapshot) {
            Ok(state) => state,
            Err(_) => {
                self.refuse_route(refusal, ask.authority.as_ref(), None);
                return None;
            }
        };
        let planned = self.plan_route(ask, &ends, refusal, frozen, state)?;
        let PlannedRoute {
            opts,
            exclusions,
            mut state,
        } = planned;
        if let Some(owner) = ask.authority.as_ref() {
            state = match reserve_route_coins(state, owner) {
                Ok(state) => state,
                Err(_) => {
                    self.refuse_native(owner.clone());
                    return None;
                }
            };
        }
        if let Some(snapshot) = snapshot {
            state = observe_route_world_state(&ends.world, snapshot, state);
        }
        Some(WalkDraft {
            to,
            from: ends.from,
            radius: ask.radius,
            key: route_key(to, ask.radius, &opts),
            retarget: ask.retarget,
            request_id: ask.request_id,
            authority: ask.authority.take(),
            loc_id: ask.loc_id,
            arrival: ask.arrival,
            compat_tile_intent: ask.compat_tile_intent,
            danger: ask.danger,
            request_admission: ask.request_admission,
            candidate_goals: ask.candidate_goals.take(),
            bypass_quest: ask.bypass_quest.take(),
            exclusions,
            opts,
            state,
            world: ends.world,
            completion,
            captured_input: None,
            live_geometry: None,
            loc_geometry: (false, false),
        })
    }

    /// The player's tile and the nav world a route runs on. A missing tile or
    /// world refuses the request and yields `None`.
    fn route_ends(&self, ask: &RouteAsk, refusal: RouteRefusal) -> Option<RouteEnds> {
        let (to, radius, request_id) = (refusal.to, refusal.radius, refusal.request_id);
        let Some((hx, hz, hl)) = self.here else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-here dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse_route(
                refusal,
                ask.authority.as_ref(),
                ask.authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no player tile for {:?} arrival to {to:?}, radius {radius}",
                        ask.arrival
                    ))
                }),
            );
            return None;
        };
        let Some(world) = self.world.clone() else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-world dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse_route(
                refusal,
                ask.authority.as_ref(),
                ask.authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no navigation world for {:?} arrival to {to:?}, radius {radius}",
                        ask.arrival
                    ))
                }),
            );
            return None;
        };
        Some(RouteEnds {
            from: WorldTile {
                x: hx,
                z: hz,
                level: hl,
            },
            world,
        })
    }

    /// The frozen basis a same-owner retransmission resumes from, if the bot
    /// still holds one for this request's wire identity.
    fn frozen_route_basis(&self, ask: &RouteAsk, key: RouteKey) -> Option<FrozenBasis> {
        let navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.get(&self.name)?;
        let same_owner = bot
            .native_walk
            .as_ref()
            .zip(ask.authority.as_ref())
            .is_some_and(|(old, new)| {
                old.run() == new.run() && old.request_id() == new.request_id()
            })
            || (ask.authority.is_none()
                && bot.native_walk.is_none()
                && bot.walk_request_id == ask.request_id
                && bot.requested_route == Some(key));
        if !same_owner {
            return None;
        }
        bot.route_basis
            .as_ref()
            .map(|basis| (Arc::clone(basis), bot.requested_exclusions.clone()))
    }

    /// Attaches the snapshot's quest evidence to `state` when the arm has a
    /// quest context and no evidence is attached yet.
    fn captured_quest_state(
        &self,
        state: Option<Arc<WorldState>>,
        snapshot: Option<&GameSnapshot>,
    ) -> Result<Option<Arc<WorldState>>, RouteJobError> {
        let needs_evidence = state
            .as_ref()
            .is_none_or(|state| state.quest_evidence.is_none());
        let Some(snapshot) = snapshot.filter(|_| needs_evidence) else {
            return Ok(state);
        };
        let context = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let Some(context) = context.as_ref() else {
            return Ok(state);
        };
        let base_state = state.unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)));
        let evidence = captured_route_quests(Some(context), snapshot, None, context.stamp);
        patch_route_quest_evidence(base_state, evidence).map(Some)
    }

    /// The options, exclusions and state of a route: the frozen basis of a
    /// same-owner retransmission, or the request's own resolved exclusions.
    fn plan_route(
        &self,
        ask: &mut RouteAsk,
        ends: &RouteEnds,
        refusal: RouteRefusal,
        frozen: Option<FrozenBasis>,
        state: Option<Arc<WorldState>>,
    ) -> Option<PlannedRoute> {
        if let Some((basis, exclusions)) = frozen {
            let base_state = state.unwrap_or_else(|| Arc::new(WorldState::empty()));
            let state = match patch_route_quest_evidence(base_state, basis.quest_evidence.clone()) {
                Ok(state) => Some(state),
                Err(_) => {
                    self.refuse_route(refusal, ask.authority.as_ref(), None);
                    return None;
                }
            };
            return Some(PlannedRoute {
                opts: basis.options,
                exclusions,
                state,
            });
        }
        let exclusions = std::mem::take(&mut ask.exclusions);
        let empty = WorldState::empty();
        let route_state = state.as_deref().unwrap_or(&empty);
        match resolve_route_exclusions(&ends.world, ends.from, refusal.to, route_state, exclusions)
        {
            Ok(exclusions) => Some(PlannedRoute {
                opts: FindOptions {
                    zones: ask.danger.zones(),
                    ..ask.opts
                },
                exclusions: (!exclusions.is_empty()).then(|| Arc::new(exclusions)),
                state,
            }),
            Err(reason) => {
                log_walk_arm(&self.name, || {
                    format!(
                        "queue_route refused {reason} dest={:?} request_id={}",
                        refusal.to, refusal.request_id
                    )
                });
                self.refuse_route(
                    refusal,
                    ask.authority.as_ref(),
                    Some(Arc::from(reason.as_str())),
                );
                None
            }
        }
    }

    /// The gate a queued request must clear before any capture or search.
    fn gate_walk_now(&self, walk: &WalkDraft) -> Option<bool> {
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.entry(self.name.clone()).or_default();
        self.gate_walk(bot, walk)
    }

    /// Runs [`Self::gate_route`] for one drafted walk.
    fn gate_walk(&self, bot: &mut NavBot, walk: &WalkDraft) -> Option<bool> {
        self.gate_route(
            bot,
            RouteGate {
                to: walk.to,
                radius: walk.radius,
                key: walk.key,
                exclusions: &walk.exclusions,
                retarget: walk.retarget,
                request_id: walk.request_id,
                native: walk.authority.as_ref(),
                loc_id: walk.loc_id,
                arrival: walk.arrival,
                compat_tile_intent: walk.compat_tile_intent,
            },
        )
    }

    /// The input a walk's admission captures: its request's own input, or a
    /// fresh capture of the snapshot when the request carries none.
    fn captured_route_input(
        &self,
        walk: &WalkDraft,
        snapshot: Option<&GameSnapshot>,
    ) -> Option<crate::admission::RiskInput> {
        if let Some(admission) = walk.request_admission {
            return Some(admission.input);
        }
        let snapshot = snapshot?;
        let condition = self
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(&self.name)
            .and_then(|bot| bot.guard.condition.current().copied());
        Some(crate::admission::capture_excluding(
            snapshot,
            crate::admission::CaptureFlags {
                map_members: walk.state.as_ref().is_some_and(|state| state.map_members),
                off_debt: false,
            },
            condition.as_ref(),
            Some(walk.world.as_ref()),
            walk.authority
                .as_ref()
                .and_then(|owner| owner.protected_items())
                .unwrap_or(&[]),
        ))
    }

    /// Records an admitted walk on its bot and parks its pending route demand.
    /// `Err` carries the bool a gate refusal returns to the caller.
    fn admit_walk(&self, walk: WalkDraft) -> Result<Admitted, bool> {
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.entry(self.name.clone()).or_default();
        if let Some(result) = self.gate_walk(bot, &walk) {
            return Err(result);
        }
        let same_owner = walk_same_owner(bot, &walk);
        let opts = walk_options(bot, walk.opts);
        let mut admission = walk_admission(bot, &walk, same_owner);
        if !same_owner {
            supersede_bot_route(bot);
        }
        reset_superseded_walk_work(bot);
        let displaced = bot.pending_route.take();
        let displaced_kind = displaced.as_ref().and_then(|demand| demand.kind());
        stamp_admission(bot, &mut admission, opts.zones);
        if walk.authority.is_none() {
            retarget_compat_walk(bot, walk.request_id);
        }
        record_walk_request(bot, &walk);
        let request = ScriptRouteRequest {
            candidate_goals: walk.candidate_goals,
            generation: bot.route_generation,
            request_id: walk.request_id,
            world: walk.world,
            from: walk.from,
            to: walk.to,
            radius: walk.radius,
            loc_id: walk.loc_id,
            arrival: walk.arrival,
            opts,
            admission,
            state: walk.state,
            prereq_catalog: bot
                .quest_context
                .as_ref()
                .and_then(|context| context.prereq_catalog.clone()),
            compat_tile_intent: walk.compat_tile_intent,
            bypass_quest: walk.bypass_quest,
            bank_origin: self.bank.origin,
            bank: self.bank.rows.clone(),
            live_geometry: walk.live_geometry,
            exclusions: walk.exclusions,
            completion: walk.completion,
        };
        bot.pending_route = Some(Box::new(RouteDemand::Pending {
            request: Box::new(request),
            kind: RouteDemandKind::Walk {
                authority: walk.authority,
            },
        }));
        Ok((bot.route_generation, displaced, displaced_kind))
    }

    /// A superseded advisory assessment publishes its refusal, when it still
    /// owns the bot's assess slot.
    fn supersede_advisory(
        &self,
        authority: script::native::HostAuthority,
        evidence: EvidenceStamp,
    ) {
        if !authority.live() {
            return;
        }
        let mut navs = self
            .navs
            .lock()
            .expect("navigation state mutex is not poisoned");
        if let Some(bot) = navs.get_mut(&self.name) {
            if bot.advisory_request_id == authority.request_id().get() {
                bot.assess_result = Some(Box::new((
                    authority.clone(),
                    advisory_refusal(
                        &authority,
                        evidence,
                        "Advisory route was superseded by a walk",
                    ),
                )));
            }
        }
    }
}

/// The fields of an admitted walk the `queue_route admitted` log line names.
struct AdmittedLog {
    to: WorldTile,
    from: WorldTile,
    radius: i32,
    request_id: u64,
    allowed: (bool, bool, bool),
    legacy_grid: bool,
}

impl AdmittedLog {
    fn of(walk: &WalkDraft) -> Self {
        Self {
            to: walk.to,
            from: walk.from,
            radius: walk.radius,
            request_id: walk.request_id,
            allowed: (
                walk.opts.allow_teleports,
                walk.opts.allow_wilderness,
                walk.opts.allow_bank_fetch,
            ),
            legacy_grid: walk.world.graph.zones.is_none(),
        }
    }

    fn emit(&self, name: &str, generation: u64) {
        let (allow_teleports, allow_wilderness, allow_bank_fetch) = self.allowed;
        let (to, from, radius, request_id) = (self.to, self.from, self.radius, self.request_id);
        log_walk_arm(name, || {
            format!(
                "queue_route admitted dest={to:?} r={radius} request_id={request_id} \
                 generation={generation} from={from:?} allow_teleports={} \
                 allow_wilderness={} allow_bank_fetch={}{}",
                allow_teleports,
                allow_wilderness,
                allow_bank_fetch,
                if self.legacy_grid {
                    " zones: unavailable (legacy grid pack)"
                } else {
                    ""
                }
            )
        });
    }
}

/// The wire key a route is coalesced on.
fn route_key(to: WorldTile, radius: i32, opts: &FindOptions) -> RouteKey {
    (
        to,
        radius,
        opts.allow_teleports,
        opts.allow_wilderness,
        opts.allow_bank_fetch,
        opts.zones,
    )
}

/// The coin reserve a route keeps out of its planning state.
fn reserve_route_coins(
    state: Option<Arc<WorldState>>,
    authority: &script::native::HostAuthority,
) -> Result<Option<Arc<WorldState>>, RouteJobError> {
    state
        .map(|captured| patch_route_coin_reserve(captured, authority.route_coin_reserve()))
        .transpose()
}

/// The live-scene footprint of a loc-keyed route with a radius.
fn route_live_geometry(
    snapshot: Option<&GameSnapshot>,
    loc_id: Option<i32>,
    to: WorldTile,
    radius: i32,
) -> Option<LocGeometryCapture> {
    if radius <= 0 {
        return None;
    }
    let (snapshot, id) = (snapshot?, loc_id?);
    capture_loc_geometry(snapshot, to, radius, id)
}

/// Whether a loc-keyed route's destination is in the scene, and whether the
/// player has already arrived at its loc.
fn route_loc_geometry(
    snapshot: Option<&GameSnapshot>,
    loc_id: Option<i32>,
    from: WorldTile,
    to: WorldTile,
    radius: i32,
) -> (bool, bool) {
    let (Some(snapshot), Some(id)) = (snapshot, loc_id) else {
        return (false, false);
    };
    (
        api::query::SceneQuery::new(snapshot.scene(), None).contains(to),
        api::query::loc_approach::arrived_at(snapshot, from, to, radius, id).is_some(),
    )
}

/// Whether the bot's current walk belongs to the same owner as this request:
/// the same native run and request id, or a compiled walk with the same id
/// and route.
fn walk_same_owner(bot: &NavBot, walk: &WalkDraft) -> bool {
    bot.native_walk
        .as_ref()
        .zip(walk.authority.as_ref())
        .is_some_and(|(old, new)| old.run() == new.run() && old.request_id() == new.request_id())
        || (walk.authority.is_none()
            && bot.native_walk.is_none()
            && bot.walk_request_id == walk.request_id
            && bot.requested_route == Some(walk.key))
}

/// Drops the previous walk's follow state when a different owner takes the bot.
fn supersede_bot_route(bot: &mut NavBot) {
    bot.door_crossing = None;
    bot.track_door_crossing = false;
    bot.crossing_tracker = Default::default();
    bot.end_native_walk(script::native::WalkEnd::Cancelled);
    bot.route_basis = None;
    bot.assessment = None;
    bot.risk_refusal = None;
    bot.admission_pending = false;
}

/// The options an admitted walk runs with: the bot's traveller essence.
fn walk_options(bot: &NavBot, mut opts: FindOptions) -> FindOptions {
    if let Some(ess) = bot.traveller.essence() {
        opts.essence = Some(ess);
    }
    opts
}

/// The admission an admitted walk carries. A walk with no request-built
/// admission (compat, compiled and watchdog walks) inherits the owner's
/// admission or is admitted from its own danger decision.
fn walk_admission(bot: &NavBot, walk: &WalkDraft, same_owner: bool) -> crate::admission::Admission {
    let inherited = if same_owner {
        bot.admission.as_deref().copied()
    } else {
        None
    };
    let mut admission = walk.request_admission.or(inherited).unwrap_or_else(|| {
        crate::admission::Admission::from_decision(
            walk.danger,
            script::native::WalkAllow {
                prayer: !bot.compat_v1,
                food: !bot.compat_v1,
            },
            Default::default(),
            0,
            bot.compat_v1,
        )
    });
    if let Some(input) = walk.captured_input {
        admission.input = input;
    }
    admission
}

/// Clears the bot's bank pick and walk-route ticket that a new walk replaces.
fn reset_superseded_walk_work(bot: &mut NavBot) {
    if bot.aux.bank_pick.walking(bot.route_generation) {
        bot.aux.bank_pick.reset();
    }
    if bot
        .route_ticket
        .as_ref()
        .is_some_and(|owner| matches!(&owner.kind, RouteDemandKind::Walk { .. }))
    {
        bot.supersede_walk_route_work();
    }
}

/// Stamps the admission with the bot's off-debt, the zone grant and the next
/// route generation, then stores it as the bot's admission.
fn stamp_admission(
    bot: &mut NavBot,
    admission: &mut crate::admission::Admission,
    zones: ZoneExempt,
) {
    admission
        .input
        .set_off_debt(bot.guard.walk_guard_off.is_some());
    admission.grants = zones;
    admission.generation = bot.route_generation.wrapping_add(1);
    match bot.admission.as_deref_mut() {
        Some(pending) => *pending = *admission,
        None => bot.admission = Some(Box::new(*admission)),
    }
    if bot.aux.bank_pick.walking(bot.route_generation) {
        bot.aux.bank_pick.reset_for_route_replacement();
    }
    bot.route_generation = admission.generation;
}

/// A compat walk with the same request id follows the new generation.
fn retarget_compat_walk(bot: &mut NavBot, request_id: u64) {
    let generation = bot.route_generation;
    if let Some(walk) = bot
        .compat_walk
        .as_mut()
        .filter(|walk| walk.request_id == request_id && walk.outer.is_some())
    {
        walk.generation = generation;
    }
}

/// Records the request's identity and its exclusions and owner on the bot.
fn record_walk_request(bot: &mut NavBot, walk: &WalkDraft) {
    bot.outcome.manual_cancelled_detail = false;
    bot.walk_request_id = walk.request_id;
    bot.native_walk_blocked = None;
    bot.walk_outcome_detail = None;
    bot.requested_route = Some(walk.key);
    bot.requested_danger_zones = false;
    bot.route_loc_id = walk.loc_id;
    bot.route_arrival = walk.arrival;
    bot.route_loc_geometry = walk.loc_geometry;
    bot.requested_exclusions.clone_from(&walk.exclusions);
    bot.native_walk.clone_from(&walk.authority);
    bot.walk_protected_items = walk
        .authority
        .as_ref()
        .and_then(|owner| owner.clone_protected_items());
    bot.native_walk_failure = None;
    bot.route_compat_tile_intent = walk.compat_tile_intent;
}
