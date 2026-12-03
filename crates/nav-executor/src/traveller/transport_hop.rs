use super::*;

/// The live target of a transport hop: the edge's loc view (doors, ladders,
/// stairs, agility shortcuts, spirit trees) or, for the shared NPC-backed
/// Boat/Npc/Glider path, the edge's NPC view.
pub(super) enum TransportTarget<'s> {
    Loc(&'s LocView),
    Npc(&'s NpcView),
}

impl<'s> TransportTarget<'s> {
    pub(super) fn footprint(&self) -> Option<(WorldTile, i32, i32)> {
        match self {
            Self::Loc(loc) => Some((
                loc.tile,
                loc.footprint_width.max(1),
                loc.footprint_length.max(1),
            )),
            Self::Npc(_) => None,
        }
    }

    pub(super) fn name(&self) -> Option<&'s str> {
        match self {
            Self::Loc(loc) => loc.name.as_deref(),
            Self::Npc(_) => None,
        }
    }
}

/// The snapshot target for a loc-backed transport edge.
pub(super) fn find_transport_target<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
) -> Option<TransportTarget<'s>> {
    find_transport_loc(snapshot, edge).map(TransportTarget::Loc)
}

/// Re-find the current NPC slot by identity and type. Before interaction,
/// recovery may explicitly select a reachable same-type replacement.
pub(super) fn find_transport_target_instance<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
    npc_index: Option<usize>,
) -> Option<TransportTarget<'s>> {
    if !npc_backed(edge) {
        return find_transport_target(snapshot, edge);
    }
    let index = npc_index?;
    snapshot
        .npcs()
        .iter()
        .find(|npc| {
            npc.index == index
                && npc.r#type == Some(edge.loc_id as usize)
                && npc.network.level == edge.at.level
        })
        .map(TransportTarget::Npc)
}

/// Send the transport hop's interact for the edge's target kind: an
/// `op_loc` for loc edges or an `op_npc` for NPC-backed edges, both with the
/// edge's `option`. `option` 0 on a loc hop uses the first `item_req` obj on
/// the loc (`oplocu` — unequippable knife on a web).
pub(super) fn interact_transport<'t, 'o>(
    snapshot: &'t GameSnapshot,
    ix: &mut Interactions<'t>,
    target: TransportTarget<'t>,
    edge: &TransportEdge,
    on_event: &mut Option<Box<dyn FnMut(TravelEvent) + 'o>>,
) -> SendResult<'t> {
    let (actual_id, tile) = match &target {
        TransportTarget::Loc(l) => (l.id, l.tile),
        TransportTarget::Npc(n) => (n.r#type.map(|id| id as i32).unwrap_or(-1), n.network),
    };
    let result = match target {
        TransportTarget::Loc(loc) if uses_held_on_loc(edge) => {
            let id = edge.item_req[0].0;
            match snapshot.inventory().iter().find(|it| it.def.id == id) {
                Some(item) => ix.use_item_on(item, OpTarget::Loc(loc)),
                None => SendResult::Refused {
                    tick: snapshot.tick() as u64,
                    reason: SendReason::StaleTarget,
                },
            }
        }
        TransportTarget::Loc(loc) if edge.kind == TransportKind::Door => {
            return interact_door(snapshot, ix, loc, edge.loc_id, edge.option, on_event);
        }
        TransportTarget::Loc(loc) => {
            ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(edge.option))
        }
        TransportTarget::Npc(npc) => {
            ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(edge.option))
        }
    };
    if let Some(cb) = on_event.as_mut() {
        let refusal = match &result {
            SendResult::Sent { .. } => None,
            SendResult::Refused { reason, .. } => Some(*reason),
        };
        cb(TravelEvent::TransportAttempt {
            tick: snapshot.tick(),
            kind: edge.kind,
            expected_id: edge.loc_id,
            actual_id,
            target: tile,
            option: edge.option,
            refusal,
        });
    }
    result
}

/// Door crossings and leaf closes share the same live operation and event
/// evidence.
fn interact_door<'t, 'o>(
    snapshot: &'t GameSnapshot,
    ix: &mut Interactions<'t>,
    loc: &'t LocView,
    expected_id: i32,
    option: i32,
    on_event: &mut Option<Box<dyn FnMut(TravelEvent) + 'o>>,
) -> SendResult<'t> {
    let result = ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(option));
    if let Some(cb) = on_event.as_mut() {
        cb(TravelEvent::TransportAttempt {
            tick: snapshot.tick(),
            kind: TransportKind::Door,
            expected_id,
            actual_id: loc.id,
            target: loc.tile,
            option,
            refusal: match &result {
                SendResult::Sent { .. } => None,
                SendResult::Refused { reason, .. } => Some(*reason),
            },
        });
    }
    result
}

/// Knife-on-web: `option` 0 + an `item_req` means `oplocu`, not `oploc1`.
pub(super) fn uses_held_on_loc(edge: &TransportEdge) -> bool {
    edge.option == 0 && !edge.item_req.is_empty()
}

/// Whether this transport kind resolves its target through an NPC.
pub(super) fn is_npc_backed_kind(kind: TransportKind) -> bool {
    matches!(
        kind,
        TransportKind::Npc | TransportKind::Boat | TransportKind::Glider
    )
}

/// Dock sailors / cart drivers: `loc_id` is the npc.pack type. Boat was
/// packed as `TransportKind::Boat` with that id; looking it up as a loc
/// (Port Sarim seaman 378) is why live Follow died on the pier.
pub(super) fn npc_backed(edge: &TransportEdge) -> bool {
    is_npc_backed_kind(edge.kind)
}

/// The edge's closed loc or packed open leaf within chebyshev 3 of
/// `edge.at` (live Catherby open 1531 sits a tile off the derived `at`).
/// With no `open_loc_id`, only the closed `loc_id` belongs to this family;
/// a displaced temporary leaf is never mistaken for an open loc.
pub(super) fn find_door_loc<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
) -> Option<&'s LocView> {
    find_transport_loc(snapshot, edge)
}

/// Close only the live straight swing leaf on this exact blocked departure
/// step. The content swaps it back immediately; the walk hop's budget and
/// one-close latch bound recovery if the step remains blocked.
pub(super) fn close_blocking_door_step<D: Driver>(
    d: &mut D,
    snapshot: &GameSnapshot,
    here: WorldTile,
    next: WorldTile,
    closed_leaf: &mut Option<(i32, WorldTile)>,
    options: &mut TravelOptions<'_>,
) -> Result<(), SendReason> {
    if here.level != next.level
        || here.x.abs_diff(next.x) + here.z.abs_diff(next.z) != 1
        || closed_leaf.is_some()
        || SceneQuery::new(snapshot.scene(), None).can_step(here, next)
    {
        return Ok(());
    }
    let Some((loc, option)) = snapshot.locs().iter().find_map(|loc| {
        if loc.tile != here
            || loc.layer != api::snapshot::LocLayer::Wall
            || loc.shape != 0
            || !loc.block_walk
        {
            return None;
        }
        let (dx, dz) = match loc.angle {
            0 => (-1, 0),
            1 => (0, 1),
            2 => (1, 0),
            3 => (0, -1),
            _ => return None,
        };
        if (here.x + dx, here.z + dz) != (next.x, next.z) {
            return None;
        }
        loc.actions
            .iter()
            .position(|action| {
                action
                    .as_deref()
                    .is_some_and(|action| api::query::door_is_open([action]))
            })
            .map(|index| (loc, index as i32 + 1))
    }) else {
        return Ok(());
    };
    *closed_leaf = Some((loc.id, loc.tile));
    let mut ix = Interactions::new(snapshot, d);
    let result = interact_door(
        snapshot,
        &mut ix,
        loc,
        loc.id,
        option,
        &mut options.on_event,
    );
    match &result {
        SendResult::Sent { .. } => api::host_log!(
            Category::NavEvent,
            Level::Info,
            "door leaf close at={here:?} next={next:?} loc_id={} loc_tile={:?} result=sent",
            loc.id,
            loc.tile
        ),
        SendResult::Refused { reason, .. } => api::host_log!(
            Category::NavEvent,
            Level::Info,
            "door leaf close at={here:?} next={next:?} loc_id={} loc_tile={:?} result=refused reason={reason:?}",
            loc.id,
            loc.tile
        ),
    }
    match result {
        SendResult::Sent { .. } => Ok(()),
        SendResult::Refused { reason, .. } => Err(reason),
    }
}

/// Whether this transport kind drives chat itself: NPC-backed, jewellery,
/// spirit-tree and dialogue-door pages, plus authored quest-gate refusals.
fn kind_drives_hop_dialogs(edge: &TransportEdge) -> bool {
    npc_backed(edge)
        || edge.kind == TransportKind::SpiritTree
        || (edge.kind == TransportKind::Teleport && edge.loc_id > 0)
        || (edge.kind == TransportKind::Door && is_dialogue_door_loc(edge.loc_id))
}

/// The content dialogue a loc operation plays instead of crossing. Do not
/// reinterpret pages owned by another transport-dialogue flow.
pub(super) fn crossing_dialogue<'a>(
    edge: &TransportEdge,
    options: &'a TravelOptions<'_>,
) -> Option<&'a api::crossing_dialogue::CrossingDialogue> {
    if kind_drives_hop_dialogs(edge) || has_refusal_texts(edge, options) {
        return None;
    }
    options
        .crossing_dialogues
        .as_deref()?
        .iter()
        .find(|row| row.is_for(edge.loc_id, edge.option))
}

/// The active leg's bounded crossing-dialogue progress.
#[derive(Debug, Default)]
pub(super) struct DialogueRun {
    finished: bool,
    clicks: u8,
}

/// Whether this transport hop drives chat itself: established dialog flows,
/// authored quest-gate refusal pages, and content-derived crossing dialogues.
pub(super) fn drives_hop_dialogs(edge: &TransportEdge, options: &TravelOptions<'_>) -> bool {
    kind_drives_hop_dialogs(edge)
        || has_refusal_texts(edge, options)
        || crossing_dialogue(edge, options).is_some()
}

fn guidor_gate_search_page(edge: &TransportEdge, snapshot: &GameSnapshot) -> bool {
    const SOUTH_LEAF: WorldTile = WorldTile {
        x: 3264,
        z: 3405,
        level: 0,
    };
    edge.kind == TransportKind::Ladder
        && edge.loc_id == 2050
        && edge.option == 1
        && edge.at == SOUTH_LEAF
        && edge.to == SOUTH_LEAF
        && edge.takeoff
            == Some(WorldTile {
                x: 3263,
                ..SOUTH_LEAF
            })
        && snapshot.chat_continue_component_id() != -1
        // east_gate.rs2:15,34 and chat.rs2:321-333. These pages pause the
        // crossing but never ask the player to select a choice.
        && [
            "Halt. I need to conduct a search on you.",
            "You may now pass.",
        ]
        .iter()
        .any(|text| api::snapshot::chat_page_matches(snapshot.chat_modal_texts(), text))
}

fn has_refusal_texts(edge: &TransportEdge, options: &TravelOptions<'_>) -> bool {
    let Some(crossing) = edge.quest_gates.as_ref().and_then(|_| edge.crossing_id()) else {
        return false;
    };
    options.refusal_texts.iter().any(|(id, _)| *id == crossing)
}

fn crossing_pass<'a>(
    edge: &TransportEdge,
    options: &'a TravelOptions<'_>,
) -> Option<&'a CrossingPass> {
    let crossing = edge.quest_gates.as_ref().and_then(|_| edge.crossing_id())?;
    options
        .crossing_passes
        .iter()
        .find(|pass| pass.crossing == crossing)
}

pub(super) fn has_authored_crossing_metadata(
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> bool {
    has_refusal_texts(edge, options) || crossing_pass(edge, options).is_some()
}

/// Whether the live loc family already reads **open**. Packed closed/open
/// ids are resolved by [`find_door_loc`] within chebyshev 3 of `at` (the
/// Catherby open leaf at (2816,3439) while `at` is (2816,3438)). When
/// that misses, an unpacked swing door with no `open_loc_id` may still
/// read open if a loc **on `edge.at`** offers Close — never a nearby
/// displaced or unrelated Close loc (sealed `dir=None` stand hops such as
/// ranging 2514 sit a tile off the door loc).
pub(super) fn edge_loc_open(snapshot: &GameSnapshot, edge: &TransportEdge) -> bool {
    if let Some(loc) = find_door_loc(snapshot, edge) {
        return loc.id != edge.loc_id;
    }
    snapshot.locs().iter().any(|loc| {
        loc.tile == edge.at
            && api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str))
    })
}

/// The chat ring's latest sequence. NPC-backed hops refresh this watermark
/// when the interaction is actually sent, so the reachability watch cannot
/// attribute an older line to a delayed or re-armed interaction.
pub(super) fn chat_seq(snapshot: &GameSnapshot) -> i32 {
    Query::new(snapshot.chat_lines()).latest_sequence()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChatModalKey {
    root: i32,
    continue_component_id: i32,
    fingerprint: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GateRefusalWatch {
    crossing: api::prereq_steps::CrossingId,
    acknowledged_page: ChatModalKey,
    matched: Option<RefusalMatch>,
    wait_since: u32,
    wait_ticks: TickCount,
    logged_page: Option<ChatModalKey>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GatePassWatch {
    crossing: api::prereq_steps::CrossingId,
    since: u32,
    ticks: TickCount,
    bound: u32,
}

const PREREQ_DIALOGUE_WAIT_BOUND: u32 = 3;

fn gate_pass_bound(delay_ticks: u16) -> u32 {
    1 + u32::from(delay_ticks) + 2
}

pub(super) fn gate_pass_watch(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> Option<GatePassWatch> {
    let pass = crossing_pass(edge, options)?;
    let since = snapshot.tick();
    Some(GatePassWatch {
        crossing: pass.crossing,
        since,
        ticks: TickCount::sent_at(since),
        bound: gate_pass_bound(pass.delay_ticks),
    })
}

/// Structured log fields emitted while waiting on a prerequisite transport hop.
struct PrereqHopWaitLog {
    wait: &'static str,
    crossing: api::prereq_steps::CrossingId,
    since: u32,
    at: u32,
    count: u32,
    bound: u32,
    end: &'static str,
    hop_budget: u32,
}

impl PrereqHopWaitLog {
    fn emit(self) {
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "prereq hop-wait={} crossing={:?} since={} at={} count={} bound={} end={} hop_budget={}",
            self.wait,
            self.crossing,
            self.since,
            self.at,
            self.count,
            self.bound,
            self.end,
            self.hop_budget
        );
    }
}

fn log_prereq_hop_timeout(snapshot: &GameSnapshot, hop: &mut TransportHop, hop_budget: u32) {
    let refusal_matched = hop
        .refusal_watch
        .as_ref()
        .is_some_and(|watch| watch.matched.is_some());
    let pass_watch = if refusal_matched {
        None
    } else {
        hop.pass_watch.take()
    };
    if let Some(mut watch) = pass_watch {
        let count = watch.ticks.observe(snapshot.tick());
        PrereqHopWaitLog {
            wait: "pass",
            crossing: watch.crossing,
            since: watch.since,
            at: snapshot.tick(),
            count,
            bound: watch.bound,
            end: "timeout",
            hop_budget,
        }
        .emit();
    }
    if let Some(watch) = hop.refusal_watch.as_mut() {
        let wait = if watch.matched.is_some() {
            "refusal-close"
        } else {
            "refusal-page"
        };
        let count = watch.wait_ticks.observe(snapshot.tick());
        PrereqHopWaitLog {
            wait,
            crossing: watch.crossing,
            since: watch.wait_since,
            at: snapshot.tick(),
            count,
            bound: PREREQ_DIALOGUE_WAIT_BOUND,
            end: "timeout",
            hop_budget,
        }
        .emit();
    }
}

fn chat_modal_key(snapshot: &GameSnapshot) -> ChatModalKey {
    ChatModalKey {
        root: snapshot.modals().chat,
        continue_component_id: snapshot.chat_continue_component_id(),
        fingerprint: api::snapshot::chat_page_fingerprint(
            snapshot.chat_modal_texts(),
            snapshot
                .chat_options()
                .iter()
                .map(|option| (option.component_id, option.text.as_str())),
        ),
    }
}

pub(super) fn gate_refusal_watch(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> Option<GateRefusalWatch> {
    let crossing = edge.quest_gates.as_ref().and_then(|_| edge.crossing_id())?;
    has_refusal_texts(edge, options).then(|| {
        let wait_since = snapshot.tick();
        GateRefusalWatch {
            crossing,
            acknowledged_page: chat_modal_key(snapshot),
            matched: None,
            wait_since,
            wait_ticks: TickCount::sent_at(wait_since),
            logged_page: None,
        }
    })
}

fn fresh_refusal_match(
    snapshot: &GameSnapshot,
    after: i32,
    crossing: api::prereq_steps::CrossingId,
    options: &TravelOptions<'_>,
) -> Option<RefusalMatch> {
    let latest_sequence = chat_seq(snapshot);
    for (ordinal, (_, text)) in options
        .refusal_texts
        .iter()
        .filter(|(id, _)| *id == crossing)
        .enumerate()
    {
        let page_matches =
            api::snapshot::chat_page_matches(snapshot.chat_modal_texts(), text.as_ref());
        let matching_line = snapshot
            .chat_lines()
            .iter()
            .find(|line| line.sequence > after && line.text.contains(text.as_ref()));
        let sequence = match matching_line {
            Some(line) if page_matches || line.sequence == latest_sequence => line.sequence,
            Some(_) => continue,
            // The caller already rejected the acknowledged page. NPC pages
            // need not also append an ordinary chat-ring message.
            None if page_matches => latest_sequence,
            None => continue,
        };
        return Some(RefusalMatch {
            text: u8::try_from(ordinal).ok()?,
            tick: u64::from(snapshot.tick()),
            sequence: u64::try_from(sequence).ok()?,
        });
    }
    None
}

fn poll_gate_refusal_dialog<D: Driver>(
    d: &mut D,
    snapshot: &GameSnapshot,
    hop: &mut TransportHop,
    options: &TravelOptions<'_>,
    hop_budget: u32,
) -> Option<RefusalMatch> {
    let page = chat_modal_key(snapshot);
    let watch = hop.refusal_watch.as_mut()?;
    if page.root == -1 {
        if let Some(matched) = watch.matched {
            let count = watch.wait_ticks.observe(snapshot.tick());
            PrereqHopWaitLog {
                wait: "refusal-close",
                crossing: watch.crossing,
                since: watch.wait_since,
                at: snapshot.tick(),
                count,
                bound: PREREQ_DIALOGUE_WAIT_BOUND,
                end: "closed",
                hop_budget,
            }
            .emit();
            return Some(matched);
        }
        return None;
    }
    if page == watch.acknowledged_page || page.continue_component_id == -1 {
        return None;
    }
    let count = watch.wait_ticks.observe(snapshot.tick());
    if watch.logged_page != Some(page) {
        PrereqHopWaitLog {
            wait: "refusal-page",
            crossing: watch.crossing,
            since: watch.wait_since,
            at: snapshot.tick(),
            count,
            bound: PREREQ_DIALOGUE_WAIT_BOUND,
            end: "page",
            hop_budget,
        }
        .emit();
        watch.logged_page = Some(page);
    }
    let matched = watch
        .matched
        .or_else(|| fresh_refusal_match(snapshot, hop.chat_seq, watch.crossing, options));
    let mut ix = Interactions::new(snapshot, d);
    if matches!(ix.continue_dialog(None), SendResult::Sent { .. }) {
        watch.acknowledged_page = page;
        watch.matched = matched;
        watch.wait_since = snapshot.tick();
        watch.wait_ticks = TickCount::sent_at(snapshot.tick());
        watch.logged_page = None;
    }
    None
}

/// Build the positional/evidence predicate that proves a transport hop arrived.
fn build_arrived_arm(
    snapshot: &GameSnapshot,
    hop: &TransportHop,
    edge: Box<TransportEdge>,
    close_enough: i32,
    options: &TravelOptions<'_>,
) -> Evidence<'static> {
    if let Some(pass) = crossing_pass(&edge, options) {
        let landing = pass.landing;
        let message = pass.message.clone();
        let pass_message_seen = snapshot
            .chat_lines()
            .iter()
            .any(|line| line.sequence > hop.chat_seq && line.text.contains(message.as_ref()));
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            pass_message_seen && now.world_tile() == Some(landing)
        });
    }
    if edge.takeoff.is_some() {
        return arrived(edge.to, 0);
    }
    if edge.kind == TransportKind::Door && edge.dir.is_some() {
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            let Some(here) = now.world_tile() else {
                return false;
            };
            here.level == edge.to.level
                && door_crossed(&edge, here)
                && (here.x - edge.to.x).abs().max((here.z - edge.to.z).abs()) <= close_enough
        });
    }
    if edge.kind == TransportKind::Door && edge.dir.is_none() {
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            now.world_tile()
                .is_some_and(|here| door_dir_none_arrived(&edge, here, close_enough))
        });
    }
    if is_essence_entry_edge(&edge) {
        // The entry teleport lands at a random `essence_mine_teleports` coord
        // — never the pad exactly — so any tile inside the enclosed mine
        // completes the hop (and latches the session).
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            now.world_tile().is_some_and(in_essence_mine)
        });
    }
    if edge.kind == TransportKind::EssenceExit {
        // The exit portal teleports to `map_findsquare(anchor, 0, 2, lineofwalk)`:
        // a random standable tile within chebyshev 2 of the wizard's anchor,
        // never the anchor exactly.
        let to = edge.to;
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            now.world_tile().is_some_and(|t| {
                t.level == to.level
                    && (t.x - to.x).abs().max((t.z - to.z).abs()) <= ESSENCE_MINE_EXIT_ARRIVE_RADIUS
            })
        });
    }
    if edge.kind == TransportKind::Teleport {
        // `player_teleport_normal` lands at `map_findsquare(to, 0, 2, lineofwalk)`:
        // a random standable tile within chebyshev 2 of the packed landing,
        // never the tile exactly — so the hop accepts that radius regardless
        // of the runner's exact `close_enough`.
        return arrived(edge.to, TELEPORT_ARRIVE_RADIUS);
    }
    if edge.kind == TransportKind::Glider {
        return arrived(edge.to, GLIDER_ARRIVE_RADIUS);
    }
    if edge.player_delta.is_some() {
        // The content displaces the player's actual takeoff stand. A route's
        // planned landing is not proof if live admission used a different
        // stand, and an unchanged tile cannot prove a crossing.
        let landing = hop
            .sent_tile
            .and_then(|sent| edge.landing_from(sent).map(|to| (sent, to)));
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            landing.is_some_and(|(sent, to)| {
                now.world_tile().is_some_and(|here| {
                    here != sent
                        && here.level == to.level
                        && (here.x - to.x).abs().max((here.z - to.z).abs()) <= close_enough
                })
            })
        });
    }
    if matches!(edge.kind, TransportKind::Ladder | TransportKind::Stairs)
        && edge.at.level != edge.to.level
        && edge.at.x == edge.to.x
        && edge.at.z == edge.to.z
    {
        // Vertical moves preserve the player's stand adjacent to any side of
        // the live loc, not only adjacent to its south-west origin.
        let (origin, width, length) = hop.arrival_footprint.unwrap_or((edge.at, 1, 1));
        let radius = VERTICAL_ARRIVE_RADIUS.max(close_enough);
        let dest_level = edge.to.level;
        return Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            now.world_tile().is_some_and(|here| {
                here.level == dest_level
                    && (origin.x - radius..=origin.x + width - 1 + radius).contains(&here.x)
                    && (origin.z - radius..=origin.z + length - 1 + radius).contains(&here.z)
            })
        });
    }
    if let Some(radius) = edge.far_landing_arrival_radius() {
        return arrived(edge.to, radius);
    }
    if (edge.to.z - edge.at.z).abs() == CELLAR_SHIFT && edge.to.level == edge.at.level {
        // `movecoord(coord(), 0, 0, ±6400)` lands on the player's tile, one
        // Chebyshev off the loc-baked dest when the hop is taken from an
        // adjacent stand. Host WalkNear uses close_enough 0.
        return arrived(edge.to, CELLAR_ARRIVE_RADIUS.max(close_enough));
    }
    arrived(edge.to, close_enough)
}

const WEB_CUT_FAILURE_MESSAGE: &str = "You fail to cut through it.";

/// A cut failure authorizes exactly one retry; the watermark advances on
/// the next successful send so the same chat line cannot arm another.
fn observed_web_cut_failure(snapshot: &GameSnapshot, after: i32) -> bool {
    snapshot
        .chat_lines()
        .iter()
        .any(|line| line.sequence > after && line.text == WEB_CUT_FAILURE_MESSAGE)
}

/// Observed game ticks, one per `PLAYER_INFO` packet. The snapshot clock
/// (`snapshot.tick()`) advances by the number of packets one rebuild
/// observed, so a follower that polls less often than the game ticks still
/// counts every tick, and polls that read one snapshot again count none.
/// Transport clocks use it as the walk's stall idle count does
/// ([`WALK_STALL_RECOVER_IDLE_TICKS`]): a burst of polls inside one game
/// tick cannot lapse a hop budget.
#[derive(Clone, Copy, Debug, Default)]
pub struct TickCount {
    count: u32,
    last: Option<u32>,
}

impl TickCount {
    /// A count that starts after `tick`, the tick an interaction was sent on.
    pub fn sent_at(tick: u32) -> Self {
        clock_started();
        Self {
            count: 0,
            last: Some(tick),
        }
    }

    /// Credit the packets observed since the last read and return the
    /// ticks counted so far. The first read credits one tick, as does a
    /// tick that moved backwards (a replaced snapshot), so the count
    /// always advances.
    pub fn observe(&mut self, tick: u32) -> u32 {
        let credit = self.last.map_or(1, |last| Self::credit_since(last, tick));
        self.last = Some(tick);
        self.count = self.count.saturating_add(credit);
        self.count
    }

    pub fn get(self) -> u32 {
        self.count
    }

    /// Observed ticks since `last`. Repeated reads credit none. A replaced
    /// snapshot that moves backwards credits one, as [`Self::observe`] does.
    pub fn credit_since(last: u32, tick: u32) -> u32 {
        let ahead = tick.wrapping_sub(last);
        if ahead < (1u32 << 31) {
            ahead
        } else {
            1
        }
    }
}

/// A content line that refuses a crossing because another player holds the
/// obstacle, and how long the content keeps it held.
struct OccupiedMessage {
    text: &'static str,
    /// Observed ticks after the refusal by which the hold has lapsed, so
    /// an interaction sent then reaches a free obstacle.
    hold: u32,
    /// The line is a `~mesbox` page (chat modal text), not a chat line.
    boxed: bool,
}

/// The "in use" refusals on the transports the router takes (`AgilityShortcut`
/// edges in the reference pack: loc 2303 and locs 2322 to 2324). Both
/// scripts refuse while a shared varp is `>= map_clock`, so an obstacle
/// refusing at tick `T` was reserved at some tick `t0 <= T` to a value
/// `<= t0 + span`, and a crossing processed from tick `T + span + 1` is accepted.
const OCCUPIED_MESSAGES: [OccupiedMessage; 2] = [
    // `agility_dungeon.rs2:53-57,75`: `%yanille_ledge_used` is `map_clock + 5`
    // on accept and `map_clock + 4` after the first forced steps. Those steps
    // take 3 ticks from the north stand and 4 from the south stand
    // (`agility.rs2:18-43`: one tick per tile, `p_delay(0)` = 1 tick), so the
    // reservation ends at most 8 ticks after accept.
    OccupiedMessage {
        text: "The ledge is being used",
        hold: 9,
        boxed: false,
    },
    // `shortcuts.rs2:130-135`: `~set_island_rope_var(map_clock + 4)` on
    // accept, never refreshed; the refusal is a `~mesbox` page.
    OccupiedMessage {
        text: "The rope swing is being used",
        hold: 5,
        boxed: true,
    },
];

/// The index in [`OCCUPIED_MESSAGES`] of the refusal text newer than
/// `after` (chat line) or shown now (mesbox page).
fn observed_occupied_refusal(snapshot: &GameSnapshot, after: i32) -> Option<usize> {
    OCCUPIED_MESSAGES.iter().position(|message| {
        if message.boxed {
            snapshot
                .chat_modal_texts()
                .iter()
                .any(|text| text == message.text)
        } else {
            snapshot
                .chat_lines()
                .iter()
                .any(|line| line.sequence > after && line.text == message.text)
        }
    })
}

/// The latest refusal an agility crossing met, kept small: the busy
/// text is an index into [`OCCUPIED_MESSAGES`].
#[derive(Clone, Copy, Debug)]
enum LastRefusal {
    Busy(u8),
    NotStarted,
}

/// Recovery state for an agility crossing the server refused because another
/// player holds the obstacle (see [`FollowRun::recover_occupied`]).
#[derive(Debug, Default)]
pub(super) struct OccupiedRetry {
    /// The hop clock's reading when the latest send, or the landing delay,
    /// began. The clock itself runs from the hop's first send and is never
    /// restarted by a retry, so refused attempts, holds, the accepted
    /// attempt and the landing delay all draw on one hop budget and the
    /// retries are finite.
    mark: u32,
    /// The tick from which the interaction may be sent again, while a hold
    /// is being waited out.
    resume_tick: Option<u32>,
    /// The latest refusal, reported by the terminal outcome.
    last: Option<LastRefusal>,
}

impl OccupiedRetry {
    /// The latest refusal as the terminal outcome reports it.
    pub(super) fn last_refusal(&self) -> Option<TransportRefusal> {
        match self.last? {
            LastRefusal::NotStarted => Some(TransportRefusal::NotStarted),
            LastRefusal::Busy(index) => OCCUPIED_MESSAGES
                .get(usize::from(index))
                .map(|message| TransportRefusal::Busy(message.text)),
        }
    }
}

/// Re-evaluate both packed web actions against the snapshot at the moment
/// the interaction is sent. The route may have been planned with a different
/// loadout while its approach walk was in progress.
pub(super) fn current_web_action<'a>(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    edges: Option<GraphView<'a>>,
    quest_evidence: Option<&nav_planner::quest_gates::QuestEvidence>,
) -> Result<TransportEdge, WebCutFailure> {
    let edges = edges.ok_or(WebCutFailure::PackedTransportEdgesUnavailable)?;
    let mut state = nav_planner::world_state::WorldState::from_snapshot(snapshot);
    state.quest_evidence = quest_evidence.cloned();
    nav_planner::executor_adapter::select_web_action(edges.iter(), edge, |candidate| {
        state.allows(candidate)
    })
    .map(|edge| edge.to_owned())
    .ok_or(WebCutFailure::NoQualifyingSlashTool)
}

pub(super) fn web_action_failure(
    at: WorldTile,
    leg: usize,
    edge: &TransportEdge,
    reason: WebCutFailure,
) -> TravelOutcome {
    TravelOutcome::Blocked {
        at,
        leg,
        why: BlockedWhy::SlashableWebCannotBeCut {
            loc_id: edge.loc_id,
            reason,
        },
    }
}

/// The door's own tile: the edge's `at` — in the new edge model `at` IS
/// the loc tile (the interact target), so no midpoint derivation. The
/// door-troll read compares the loc's live id at this tile against the
/// edge's closed id.
pub(super) fn door_tile(edge: &TransportEdge) -> WorldTile {
    edge.at
}

/// Whether `here` is on the arrival side of the wall. A reverse straight
/// crossing lands on `at` itself, so its boundary is inclusive. Other
/// crossings retain the strict half-plane test; proximity alone must
/// never count a near-side approach as a completed hop.
pub(super) fn door_crossed(edge: &TransportEdge, here: WorldTile) -> bool {
    let on_loc_side = edge.to == edge.at;
    match edge.dir {
        Some(DoorDir::N) => here.z > edge.at.z || (on_loc_side && here.z == edge.at.z),
        Some(DoorDir::S) => here.z < edge.at.z || (on_loc_side && here.z == edge.at.z),
        Some(DoorDir::E) => here.x > edge.at.x || (on_loc_side && here.x == edge.at.x),
        Some(DoorDir::W) => here.x < edge.at.x || (on_loc_side && here.x == edge.at.x),
        None => true,
    }
}

/// Whether an Open left the player on the door's own tile `at` with `to`
/// one cardinal step away on the crossing side: the post-Open step that
/// finishes the crossing. `open_and_close_door2` doors (Tenzing's 3745)
/// teleport the entering player onto `at` and swap in an inviswall for
/// three ticks, so the loc never reads open; ordinary doors reach the same
/// state when the player opens from `at`.
pub(super) fn door_step_pending(edge: &TransportEdge, here: WorldTile) -> bool {
    here == edge.at
        && edge.to.level == here.level
        && here.x.abs_diff(edge.to.x) + here.z.abs_diff(edge.to.z) == 1
        && edge.dir.is_some()
        && door_crossed(edge, edge.to)
}

/// The first closed window after an unanswered Open; it doubles with each
/// further unanswered Open, capped at `MIN << MAX_SHIFT` (32 ticks).
const DOOR_REOPEN_MIN_CLOSED_TICKS: u32 = 2;
const DOOR_REOPEN_MAX_SHIFT: u32 = 4;

/// Re-Open pacing for door recovery. A leaf seen open since the last Open
/// was really toggled, so a closer is racing us: re-Open on the next closed
/// read. A leaf that never opened (a locked, held-item or requirement
/// refusal, or an Open still queued behind a walk) is re-Opened only after
/// it has read closed for a window that doubles per unanswered Open. With
/// the default 60-tick budget, a door that never opens gets Opens at ticks
/// 0, 2, 6, 14 and 30, not one per tick.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DoorRetry {
    /// The tick of the latest Open sent on this hop.
    sent: Option<u32>,
    /// The leaf has read open since `sent`.
    seen_open: bool,
    /// Consecutive earlier Opens that the leaf never answered by opening.
    unanswered: u32,
}

impl DoorRetry {
    /// Pacing for a hop whose arm sent the door's Open on `sent`, if any.
    pub(super) fn opened_at(sent: Option<u32>) -> Self {
        Self {
            sent,
            ..Self::default()
        }
    }

    /// Record an Open sent on `tick`.
    pub(super) fn sent(&mut self, tick: u32) {
        self.unanswered = if self.sent.is_some() && !self.seen_open {
            self.unanswered.saturating_add(1)
        } else {
            0
        };
        self.sent = Some(tick);
        self.seen_open = false;
    }

    /// Record this poll's read of the leaf.
    pub(super) fn observe(&mut self, open: bool) {
        self.seen_open |= open;
    }

    /// Whether a closed leaf may be re-Opened on `tick`.
    pub(super) fn may_reopen(&self, tick: u32) -> bool {
        match self.sent {
            None => true,
            Some(_) if self.seen_open => true,
            Some(sent) => {
                let window =
                    DOOR_REOPEN_MIN_CLOSED_TICKS << self.unanswered.min(DOOR_REOPEN_MAX_SHIFT);
                tick.saturating_sub(sent) >= window
            }
        }
    }
}

/// Door hops without a cardinal `dir` normally settle with
/// `arrived(to, close_enough)`. When the origin stand sits inside that
/// radius (`Cheb(at, to) <= close_enough` on the same level), the
/// tolerance is geometrically invalid: standing on `at` — including after
/// a script `~forcemove` and before `p_teleport` — looks like arrival.
/// Those short hops require the exact landing. Far dir=None doors
/// (Zanaris, levers, Shantay south) keep the runner's radius. Cardinal
/// `dir=Some` doors stay on [`door_crossed`].
pub(super) fn door_dir_none_arrived(
    edge: &TransportEdge,
    here: WorldTile,
    close_enough: i32,
) -> bool {
    if here.level != edge.to.level {
        return false;
    }
    let to_gap = (here.x - edge.to.x).abs().max((here.z - edge.to.z).abs());
    let hop_span = if edge.at.level == edge.to.level {
        (edge.at.x - edge.to.x)
            .abs()
            .max((edge.at.z - edge.to.z).abs())
    } else {
        i32::MAX
    };
    if hop_span <= close_enough {
        here == edge.to
    } else {
        to_gap <= close_enough
    }
}

pub(super) fn conditioned_landing(
    edge: &TransportEdge,
    here: WorldTile,
    close_enough: i32,
) -> bool {
    if edge.takeoff.is_some() {
        return here == edge.to;
    }
    if edge.kind == TransportKind::Door && edge.dir.is_some() {
        return here.level == edge.to.level
            && door_crossed(edge, here)
            && cheb(here, edge.to) <= close_enough;
    }
    if edge.kind == TransportKind::Door {
        return door_dir_none_arrived(edge, here, close_enough);
    }
    here.level == edge.to.level && cheb(here, edge.to) <= close_enough
}

/// The terminal outcome of a transport hop whose budget is spent: the player
/// never left the send tile (`Dropped`) or has not finished the crossing
/// (`Expired`). It carries the real send count and the last refusal.
fn hop_stalled(here: WorldTile, hop: &TransportHop) -> TravelOutcome {
    TravelOutcome::Stalled {
        at: here,
        aiming: hop.to,
        why: if hop.sent_tile == Some(here) {
            HopFailure::Dropped
        } else {
            HopFailure::Expired
        },
        tries: hop.tries.max(1),
        last_refusal: hop.occupied.last_refusal(),
    }
}

impl FollowRun {
    pub(super) fn observe_door_crossing(
        &self,
        snapshot: &GameSnapshot,
        tracker: &mut DoorCrossings,
    ) {
        if let Some(hop) = self.transport.as_ref() {
            let Leg::Transport { edge } = &hop.leg else {
                return;
            };
            let at = here(snapshot);
            if !hop.troll
                || edge.kind != TransportKind::Door
                || edge.dir.is_none()
                || at.level != edge.to.level
                || !door_crossed(edge, at)
            {
                return;
            }
            tracker.complete(edge.at, snapshot.tick());
        }
    }

    /// One transport-hop settle step: match the positional `arrived(edge.to)`
    /// arm (level + proximity, so a level-changing transport completes only
    /// within `close_enough` of `to` on the destination level), recover an
    /// NPC reach failure within its attempt/leg bounds, retry a web only on
    /// its content failure message, or lapse the budget. Door-kind edges with a
    /// packed open leaf or cardinal crossing direction recover within that
    /// original budget; dialogue doors and slashable webs keep their own proof.
    pub(super) fn poll_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let mut hop = self.transport.take().expect("transport hop present");
        let here = here(snapshot);

        if let Leg::Operate { .. } = &hop.leg {
            let poll = self.poll_operate(d, snapshot, &mut hop, here, options);
            if matches!(poll, Poll::Watching) {
                self.transport = Some(hop);
            }
            return poll;
        }
        if let Leg::Transport { edge } = &hop.leg {
            if edge
                .extra
                .as_ref()
                .is_some_and(|extra| !extra.conditions.is_empty())
                && conditioned_landing(edge, here, self.close_enough)
            {
                let entry_wizard = is_essence_entry_edge(edge).then_some(edge.loc_id);
                let poll = self.handle_hop_arrived(
                    snapshot,
                    &mut hop,
                    here,
                    entry_wizard,
                    options,
                    essence,
                );
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
            if edge.extra.as_ref().is_some_and(|extra| extra.walk_through) {
                let poll = self.poll_walk_through(snapshot, &mut hop, here, options, essence);
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
        }
        // Before an approach sends the interaction, its state condition must
        // still hold. A sent crossing is final; only the landing can settle it.
        if let (Some(_), Leg::Transport { edge }) = (&hop.approach, &hop.leg) {
            match observe_state_condition(edge, snapshot) {
                ConditionState::Ready => {}
                ConditionState::Waiting { var, observed } => {
                    if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                        fire_leg(options, &hop.leg, LegPhase::Failed);
                        return Poll::Terminal(TravelOutcome::Blocked {
                            at: here,
                            leg: self.leg_index,
                            why: BlockedWhy::StateConditionUnmet { var, observed },
                        });
                    }
                    self.transport = Some(hop);
                    return Poll::Watching;
                }
                ConditionState::Unmet { var, observed } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Blocked {
                        at: here,
                        leg: self.leg_index,
                        why: BlockedWhy::StateConditionUnmet { var, observed },
                    });
                }
            }
            if let Some(outcome) =
                self.check_transport_gate(edge, here, snapshot, options.quest_evidence)
            {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(outcome);
            }
        }
        self.emit_transport_state(snapshot, &hop, here, options);
        let npc_hop = matches!(&hop.leg, Leg::Transport { edge } if npc_backed(edge));
        if npc_hop {
            if let Some(poll) = self.poll_npc_hop_precheck(d, snapshot, &mut hop, options) {
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
        }
        if hop.approach.is_none() {
            if let Leg::Transport { edge } = &hop.leg {
                // Recover within the original hop budget. A packed open leaf
                // identifies swing doors; a cardinal direction also proves
                // the crossing side for scripted self-closing doors without
                // a leaf. Dialogue doors and webs keep their own settle/proof
                // behavior.
                hop.troll |= edge.kind == TransportKind::Door
                    && (edge.open_loc_id.is_some() || edge.dir.is_some())
                    && !is_slashable_web(edge)
                    && !drives_hop_dialogs(edge, options)
                    && !has_authored_crossing_metadata(edge, options);
            }
        }
        if hop.troll {
            if let Some(outcome) = self.troll_door(d, snapshot, &mut hop, options) {
                return Poll::Terminal(outcome);
            }
        } else if hop.approach.is_none() {
            if let Some(poll) = self.poll_open_leaf_hop(d, snapshot, &mut hop, here, options) {
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
        }
        if hop.approach.is_none() {
            if let Some(poll) = self.poll_slashable_web_retry(d, snapshot, &mut hop, here, options)
            {
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
            if let Some(poll) = self.recover_occupied(d, snapshot, &mut hop, options) {
                if matches!(poll, Poll::Watching) {
                    self.transport = Some(hop);
                }
                return poll;
            }
        } else {
            // Loc-backed pre-interact approach; NPC approaches are driven above.
            let poll = self.poll_loc_approach_and_send(d, snapshot, &mut hop, here, options);
            if matches!(poll, Poll::Watching) {
                self.transport = Some(hop);
            }
            return poll;
        }
        // The "I can't reach that!" watch: the client pathfind failed right
        // after the send, so the hop is refused immediately instead of sitting
        // out the settle budget. NPC-backed hops refresh `chat_seq` at
        // interaction send, so only genuinely new lines count.
        let hop_seq = hop.chat_seq;
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge.clone(),
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport hop holds a transport leg")
            }
        };
        // The latch target, read before the arrive-arm builder below moves
        // `edge` into the door closure: a completed essence entry hop records
        // the wizard the player entered through.
        let entry_wizard = is_essence_entry_edge(&edge).then_some(edge.loc_id);
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "transport here={here:?} to={:?} troll={} ticks_waited={} loc_id={} open={}",
                hop.to,
                hop.troll,
                hop.ticks_waited.get(),
                edge.loc_id,
                edge_loc_open(snapshot, &edge),
            );
        }
        if let Some(outcome) = self.drive_hop_dialogue(d, snapshot, &mut hop, &edge, options) {
            return Poll::Terminal(outcome);
        }
        let hop_dialog_started = hop.npc_recovery.dialog_started;
        let arrived_arm = build_arrived_arm(snapshot, &hop, edge, self.close_enough, options);
        let arms: [(&str, Evidence<'static>); 2] = [
            ("arrived", arrived_arm),
            (
                "unreachable",
                Box::new(move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
                    if npc_hop && hop_dialog_started {
                        return false;
                    }
                    Query::new(now.chat())
                        .since(hop_seq)
                        .text_contains(&["i can't reach that"])
                        .exists()
                }),
            ),
        ];
        let mut settle = Settle::new(
            SettleOptions {
                arms: &arms,
                budget_ticks: u32::MAX,
                budget_ms: None,
            },
            ReadContext::new(snapshot),
        );
        let poll = match settle.poll(ReadContext::new(snapshot)) {
            Some(Outcome::Matched {
                arm: "unreachable", ..
            }) => self.handle_hop_unreachable(d, snapshot, &mut hop, here, npc_hop, options),
            Some(Outcome::Matched { .. }) => {
                self.handle_hop_arrived(snapshot, &mut hop, here, entry_wizard, options, essence)
            }
            Some(Outcome::Expired { .. }) => {
                log_prereq_hop_timeout(snapshot, &mut hop, self.budget);
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(hop_stalled(here, &hop))
            }
            // `poll` never produces `Refused` (only `Interactions` does);
            // keep watching defensively.
            Some(Outcome::Refused { .. }) => Poll::Watching,
            None => {
                if let Some(poll) = self.click_again_after_dialogue(snapshot, &hop, options) {
                    return poll;
                }
                self.handle_hop_still_watching(snapshot, &mut hop, here, npc_hop, options)
            }
        };
        if matches!(poll, Poll::Watching) {
            self.transport = Some(hop);
        }
        poll
    }

    fn poll_operate<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let Leg::Operate { action } = &hop.leg else {
            unreachable!("operate polling holds an operate leg");
        };
        let elapsed = hop.ticks_waited.observe(snapshot.tick());
        match action.spec.observe(snapshot) {
            Observed::Value(value) if value == action.to => {
                fire_leg(options, &hop.leg, LegPhase::Done);
                self.leg_index += 1;
                return Poll::LegDone;
            }
            Observed::Value(value) if value != action.from => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::OperateStateUnexpected {
                        loc_id: action.loc_id,
                        at: action.at,
                        value,
                    },
                });
            }
            Observed::Value(_) => {}
            Observed::Unknown(why) => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::StateUnknown(why));
                return self.operate_wait_or_expire(hop, action, here, elapsed, options);
            }
        }
        if here != action.stand {
            hop.last_operate_reason = Some(OperateNotAllowedReason::WrongStand {
                expected: action.stand,
                observed: here,
            });
            return self.operate_wait_or_expire(hop, action, here, elapsed, options);
        }
        match (Probe {
            tile: action.at,
            layer: action.layer,
            content: SlotContent::Loc(action.loc_id),
        })
        .observe(snapshot)
        {
            ProbeSeen::Holds => {}
            ProbeSeen::Differs => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::LeverAbsent);
                return self.operate_wait_or_expire(hop, action, here, elapsed, options);
            }
            ProbeSeen::Unknown(why) => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::LeverUnknown(why));
                return self.operate_wait_or_expire(hop, action, here, elapsed, options);
            }
        }
        if elapsed > self.budget {
            return self.operate_wait_or_expire(hop, action, here, elapsed, options);
        }
        if !hop.door_retry.may_reopen(snapshot.tick()) {
            return Poll::Watching;
        }
        let loc = snapshot
            .locs()
            .iter()
            .find(|loc| {
                loc.id == action.loc_id && loc.tile == action.at && loc.layer == action.layer
            })
            .expect("a satisfied operation probe has its live loc");
        let result = Interactions::new(snapshot, d).interact(
            OpTarget::Loc(loc),
            ActionSpec::Operation(i32::from(action.option)),
        );
        if let Some(cb) = options.on_event.as_mut() {
            cb(TravelEvent::OperateAttempt {
                tick: snapshot.tick(),
                loc_id: action.loc_id,
                actual_id: loc.id,
                target: action.at,
                option: i32::from(action.option),
                refusal: match &result {
                    SendResult::Sent { .. } => None,
                    SendResult::Refused { reason, .. } => Some(*reason),
                },
            });
        }
        match result {
            SendResult::Sent { .. } => {
                hop.tries = hop.tries.saturating_add(1);
                hop.door_retry.sent(snapshot.tick());
                hop.last_operate_reason = None;
            }
            SendResult::Refused { reason, .. } => {
                hop.last_operate_reason = Some(OperateNotAllowedReason::SendRefused(reason));
            }
        }
        Poll::Watching
    }

    fn operate_wait_or_expire(
        &mut self,
        hop: &TransportHop,
        action: &OperateAction,
        here: WorldTile,
        elapsed: u32,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if elapsed <= self.budget {
            return Poll::Watching;
        }
        let why = if hop.tries == 0 {
            BlockedWhy::OperateNotAllowed {
                loc_id: action.loc_id,
                at: action.at,
                why: hop
                    .last_operate_reason
                    .expect("an operation without sends expires after an observed blocker"),
            }
        } else {
            BlockedWhy::OperateNoEffect {
                loc_id: action.loc_id,
                at: action.at,
                sends: hop.tries,
            }
        };
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Poll::Terminal(TravelOutcome::Blocked {
            at: here,
            leg: self.leg_index,
            why,
        })
    }

    fn poll_walk_through(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let Leg::Transport { edge } = &hop.leg else {
            unreachable!("walk-through polling holds a transport leg");
        };
        if conditioned_landing(edge, here, self.close_enough) {
            let entry_wizard = is_essence_entry_edge(edge).then_some(edge.loc_id);
            return self.handle_hop_arrived(snapshot, hop, here, entry_wizard, options, essence);
        }
        match observe_state_condition(edge, snapshot) {
            ConditionState::Ready => {
                if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(hop_stalled(here, hop));
                }
            }
            ConditionState::Waiting { var, observed } => {
                if hop.ticks_waited.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Blocked {
                        at: here,
                        leg: self.leg_index,
                        why: BlockedWhy::StateConditionUnmet { var, observed },
                    });
                }
            }
            ConditionState::Unmet { var, observed } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::StateConditionUnmet { var, observed },
                });
            }
        }
        Poll::Watching
    }

    /// Restart the loc once only when its selected content answer says the
    /// dialogue ended without crossing and the chat modal has closed.
    fn click_again_after_dialogue(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        options: &TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        let dialogue = crossing_dialogue(edge, options)?;
        let prefer = options
            .crossing_dialogue_prefer
            .as_deref()
            .map_or(&[][..], |prefer| &prefer[..]);
        let answer = dialogue.answer_for(prefer).ok()?;
        if hop.approach.is_some()
            || !self.dialogue.finished
            || snapshot.modals().chat != -1
            || self.dialogue.clicks >= answer.then.extra_clicks()
        {
            return None;
        }
        self.dialogue.clicks += 1;
        self.dialogue.finished = false;
        self.requeue_transport(Leg::Transport { edge: edge.clone() });
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "crossing dialogue for loc {} ended without the crossing; clicking again ({}/{})",
            edge.loc_id,
            self.dialogue.clicks,
            answer.then.extra_clicks()
        );
        Some(Poll::Watching)
    }

    fn emit_transport_state(
        &self,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) {
        if let (Some(cb), Leg::Transport { edge }) = (options.on_event.as_mut(), &hop.leg) {
            cb(TravelEvent::TransportState {
                tick: snapshot.tick(),
                at: here,
                kind: edge.kind,
                loc_id: edge.loc_id,
                from: edge.at,
                to: edge.to,
                open: edge_loc_open(snapshot, edge),
                approach: hop.approach.is_some(),
                troll: hop.troll,
                waited: if npc_backed(edge) {
                    hop.npc_recovery.waited
                } else {
                    hop.ticks_waited.get()
                },
                loc_wait: self.loc_wait.get(),
                budget: self.budget,
                live_loc: find_transport_loc(snapshot, edge).map(|l| (l.id, l.tile)),
            });
        }
    }

    fn poll_npc_hop_precheck<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        // One tick per `PLAYER_INFO` packet since the last read: a poll
        // that comes after several game ticks credits them all.
        let credit = hop
            .npc_recovery
            .last_tick
            .map_or(1, |last| TickCount::credit_since(last, snapshot.tick()));
        hop.npc_recovery.last_tick = Some(snapshot.tick());
        hop.npc_recovery.waited = hop.npc_recovery.waited.saturating_add(credit);
        hop.approach.as_ref()?;
        if hop.npc_recovery.waited > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Poll::Terminal(self.npc_expired(snapshot, hop)));
        }
        Some(self.poll_npc_approach(d, snapshot, hop, options))
    }

    fn poll_open_leaf_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        // Cheap hop: Open was sent; the live open leaf can sit a tile off `at`.
        // Walk through as soon as it reads open — do not sit until the troll
        // budget while the door is already open.
        if edge.kind == TransportKind::Door
            && edge_loc_open(snapshot, edge)
            && !door_crossed(edge, here)
        {
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.walk(hop.to);
            report_walk(options, snapshot, here, hop.to, &result);
            return match result {
                SendResult::Sent { .. } => {
                    api::host_log!(
                        Category::NavTrace,
                        Level::Debug,
                        "cheap hop walk-through to {:?}",
                        hop.to
                    );
                    Some(Poll::Watching)
                }
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    Some(Poll::Terminal(TravelOutcome::Refused { at: here, reason }))
                }
            };
        }
        if edge.open_loc_id.is_some()
            && edge.kind != TransportKind::Door
            && !npc_backed(edge)
            && edge_loc_open(snapshot, edge)
            && hop.tries == 0
        {
            return Some(
                match find_transport_target_instance(snapshot, edge, hop.npc_index) {
                    Some(target) => {
                        let arrival_footprint = target.footprint();
                        let mut ix = Interactions::new(snapshot, d);
                        match interact_transport(
                            snapshot,
                            &mut ix,
                            target,
                            edge,
                            &mut options.on_event,
                        ) {
                            SendResult::Sent { .. } => {
                                hop.tries = 1;
                                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
                                hop.sent_tile = Some(here);
                                hop.arrival_footprint = arrival_footprint;
                                hop.pass_watch = gate_pass_watch(snapshot, edge, options);
                                self.restart_loc_wait();
                                Poll::Watching
                            }
                            SendResult::Refused { reason, .. } => {
                                fire_leg(options, &hop.leg, LegPhase::Failed);
                                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
                            }
                        }
                    }
                    None => Poll::Watching,
                },
            );
        }
        None
    }

    fn poll_slashable_web_retry<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let edge = match &hop.leg {
            Leg::Transport { edge }
                if is_slashable_web(edge)
                    && !edge_loc_open(snapshot, edge)
                    && observed_web_cut_failure(snapshot, hop.chat_seq) =>
            {
                edge.clone()
            }
            _ => return None,
        };
        let Some(target) = find_transport_target_instance(snapshot, &edge, hop.npc_index) else {
            if self.loc_wait.observe(snapshot.tick()) > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::SlashableWebMissingOnRetry {
                        loc_id: edge.loc_id,
                    },
                }));
            }
            return Some(Poll::Watching);
        };
        let action =
            match current_web_action(snapshot, &edge, options.edges, options.quest_evidence) {
                Ok(action) => action,
                Err(reason) => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(Poll::Terminal(web_action_failure(
                        here,
                        self.leg_index,
                        &edge,
                        reason,
                    )));
                }
            };
        hop.open_sent_tick = Some(snapshot.tick());
        let poll = self.resend_transport(d, snapshot, hop, options, target, &action);
        if matches!(poll, Poll::Watching) {
            // A web cut is a fresh interaction: its clock restarts.
            hop.ticks_waited = TickCount::sent_at(snapshot.tick());
        }
        Some(poll)
    }

    fn poll_loc_approach_and_send<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        match self.poll_approach(d, snapshot, hop, options) {
            Poll::Watching => return Poll::Watching,
            Poll::Terminal(outcome) => return Poll::Terminal(outcome),
            Poll::LegDone => {}
        }
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge.clone(),
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport hop holds a transport leg")
            }
        };
        if edge.kind == TransportKind::Door && edge_loc_open(snapshot, &edge) {
            // The leaf opened (another player, or a slashed web) while the
            // player walked to this stand. OP_LOC1 on an open leaf is Close:
            // send nothing, and let the next poll's open-leaf walk (door
            // recovery, or the cheap hop's) cross it.
            return Poll::Watching;
        }
        let Some(target) = find_transport_target_instance(snapshot, &edge, hop.npc_index) else {
            if self.loc_wait.observe(snapshot.tick()) > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::TransportTargetOutOfRange {
                        kind: edge.kind,
                        loc_id: edge.loc_id,
                        at: edge.at,
                    },
                });
            }
            return Poll::Watching;
        };
        let action = if is_slashable_web(&edge) {
            match current_web_action(snapshot, &edge, options.edges, options.quest_evidence) {
                Ok(action) => std::borrow::Cow::Owned(action),
                Err(reason) => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(web_action_failure(here, self.leg_index, &edge, reason));
                }
            }
        } else {
            std::borrow::Cow::Borrowed(edge.as_ref())
        };
        let chat_seq_at_send = (npc_backed(&edge)
            || is_slashable_web(&edge)
            || edge.kind == TransportKind::AgilityShortcut
            || has_authored_crossing_metadata(&edge, options))
        .then(|| chat_seq(snapshot));
        let arrival_footprint = target.footprint();
        let target_name = target.name();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            target,
            action.as_ref(),
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                self.restart_loc_wait();
                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
                hop.sent_tile = Some(here);
                hop.arrival_footprint = arrival_footprint;
                if let Some(seq) = chat_seq_at_send {
                    hop.chat_seq = seq;
                }
                hop.refusal_watch = gate_refusal_watch(snapshot, &edge, options);
                hop.pass_watch = gate_pass_watch(snapshot, &edge, options);
                hop.approach = None;
                if edge.kind == TransportKind::Door {
                    hop.open_sent_tick = Some(snapshot.tick());
                    note_door_open_sent(&edge, snapshot.tick(), target_name, options);
                    if !is_slashable_web(&edge) {
                        hop.tries = hop.tries.saturating_add(1);
                        hop.door_retry.sent(snapshot.tick());
                    }
                }
                if edge.open_loc_id.is_some()
                    && edge.kind != TransportKind::Door
                    && edge_loc_open(snapshot, &edge)
                {
                    hop.tries = 1;
                }
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    fn drive_hop_dialogue<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let here = here(snapshot);
        let npc_hop = npc_backed(edge);
        if hop.refusal_watch.is_some() {
            if let Some(matched) = poll_gate_refusal_dialog(d, snapshot, hop, options, self.budget)
            {
                let watch = hop
                    .refusal_watch
                    .expect("a matched refusal has an active watch");
                let gates = edge
                    .quest_gates
                    .as_ref()
                    .expect("a refusal watch requires authored quest gates")
                    .shared_gates();
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::GateRefused {
                    at: here,
                    leg: self.leg_index,
                    crossing: watch.crossing,
                    gates,
                    matched,
                });
            }
        }
        if guidor_gate_search_page(edge, snapshot) {
            let _ = Interactions::new(snapshot, d).continue_dialog(None);
            return None;
        }
        // An Npc hop's first op can open a chat dialog instead of riding
        // immediately (the live cart drivers' `opnpc1` says "Hello!", then
        // asks "Is that Ok?" with a "Yes please…" choice), a jewellery rub
        // opens the destination choice (the glory's "Where would you like to
        // teleport to?" with each location named — the dueling ring's single
        // arena first and "Nowhere." last), a Shantay henge `oploc1` shows the
        // pass handover (and the first-crossing disclaimer choice), and the Al
        // Kharid toll `oploc1` opens the border-guard pay page. Content-derived
        // crossing rows are driven from their selected answer. Unknown Door
        // pages and an Al Kharid pay page without 10 coins refuse instead of
        // guessing.
        let dialogue = crossing_dialogue(edge, options);
        let chat_open =
            snapshot.chat_continue_component_id() != -1 || !snapshot.chat_options().is_empty();
        let chosen = dialogue
            .filter(|_| chat_open || self.dialogue.finished)
            .map(|row| {
                row.answer_for(
                    options
                        .crossing_dialogue_prefer
                        .as_deref()
                        .map_or(&[], |prefer| &prefer[..]),
                )
            });
        let answer = match &chosen {
            Some(Ok(answer)) => Some(*answer),
            _ => None,
        };
        if hop.refusal_watch.is_none() && drives_hop_dialogs(edge, options) {
            if let Some(Err(ambiguous)) = &chosen {
                let why = BlockedWhy::AmbiguousCrossingDialogue(ambiguous.clone());
                api::host_log!(Category::NavEvent, Level::Warn, "{why}");
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why,
                });
            }
            if answer.is_some_and(|answer| answer.shows_last_page(snapshot.chat_modal_texts())) {
                self.dialogue.finished = true;
            }
            if npc_hop
                && (snapshot.chat_continue_component_id() != -1
                    || !snapshot.chat_options().is_empty()
                    || snapshot.modals().main == GLIDER_MAP_ROOT)
            {
                // Once fare dialogue begins, a reach line cannot justify an
                // NPC/approach click that would cancel the pending journey.
                hop.npc_recovery.dialog_started = true;
            }
            let mut ix = Interactions::new(snapshot, d);
            if snapshot.chat_continue_component_id() != -1 {
                if matches!(ix.continue_dialog(None), SendResult::Sent { .. }) {
                    api::host_log!(
                        Category::NavEvent,
                        Level::Info,
                        "continued the npc {} dialog",
                        edge.loc_id
                    );
                }
            } else if !snapshot.chat_options().is_empty() {
                // A jewellery rub's destination choice is the edge's case index:
                // the script maps the answered option through `switch_int($choice)`,
                // so the choice of the edge being followed is the 1-based index of
                // its `to` among the packed same-`loc_id` rub edges (the dueling
                // ring — the only sibling — answers 1). NPC ride dialogs select
                // the content-defined affirmative or packed destination choice,
                // independent of the NPC operation index. Dragon Slayer puts
                // Crandor before the normal sailor fare.
                // Spirit trees are two pages: adult trees ask "Where can I go?"
                // before the dest list; answering the dest index on the first page
                // is "No thanks, old tree." and the hop returns. Answer each
                // distinct option-page once.
                let page = chat_page_key(snapshot);
                if hop.dialog_page.as_deref() != Some(page.as_str()) {
                    let choice = match (dialogue, answer) {
                        (Some(_), answer) => {
                            answer.and_then(|answer| answer.answer(snapshot.chat_options()))
                        }
                        (None, _) => hop_dialog_choice(
                            &hop.leg,
                            options.teleports,
                            options.edges,
                            snapshot.chat_options(),
                        ),
                    };
                    if let Some(choice) = choice {
                        if let Some(why) = door_hop_choice_blocked(edge, snapshot, choice) {
                            fire_leg(options, &hop.leg, LegPhase::Failed);
                            return Some(TravelOutcome::Blocked {
                                at: here,
                                leg: self.leg_index,
                                why,
                            });
                        }
                        if matches!(ix.answer_choice(choice), SendResult::Sent { .. }) {
                            hop.dialog_page = Some(page);
                            if answer.is_some_and(|answer| answer.ends_with_choice()) {
                                self.dialogue.finished = true;
                            }
                            api::host_log!(
                                Category::NavEvent,
                                Level::Info,
                                "answered choice {} for {} {}",
                                choice,
                                match edge.kind {
                                    _ if dialogue.is_some() => "crossing dialogue loc",
                                    TransportKind::SpiritTree => "spirit tree",
                                    TransportKind::Teleport => "jewellery",
                                    TransportKind::Door => "door",
                                    _ => "npc",
                                },
                                edge.loc_id
                            );
                        }
                    } else if edge.kind == TransportKind::Door || dialogue.is_some() {
                        fire_leg(options, &hop.leg, LegPhase::Failed);
                        return Some(TravelOutcome::Blocked {
                            at: here,
                            leg: self.leg_index,
                            why: BlockedWhy::UnrecognizedJourneyDialogue,
                        });
                    } else {
                        hop.npc_recovery.detail =
                            Some(NpcHopBlockReason::UnrecognizedJourneyDialogue);
                    }
                }
            } else if snapshot.modals().main == GLIDER_MAP_ROOT {
                // Gnome glider: after "Can you take me on the glider?" the script
                // `if_openmain(glidermap)` and dests are IF_BUTTON on com_21..=25,
                // not chat. Boat `ship_journey` has no dest buttons — the hop just
                // waits for the telejump.
                if let Some(com) = dest_map_component(edge) {
                    let page = format!("if:{com}");
                    if hop.dialog_page.as_deref() != Some(page.as_str()) {
                        if let Some(widget) =
                            snapshot.widgets().iter().find(|w| w.component_id == com)
                        {
                            if matches!(ix.press(widget), SendResult::Sent { .. }) {
                                hop.dialog_page = Some(page);
                                api::host_log!(
                                    Category::NavEvent,
                                    Level::Info,
                                    "pressed glidermap {} for dest ({}, {}, {})",
                                    com,
                                    edge.to.x,
                                    edge.to.z,
                                    edge.to.level
                                );
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn handle_hop_unreachable<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        npc_hop: bool,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if npc_hop {
            if hop.npc_recovery.waited > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Poll::Terminal(self.npc_expired(snapshot, hop));
            }
            return self.retry_npc_reach(d, snapshot, hop, options);
        }
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Poll::Terminal(TravelOutcome::Refused {
            at: here,
            reason: SendReason::Unreachable,
        })
    }

    fn handle_hop_arrived(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        entry_wizard: Option<i32>,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        if let Some(mut watch) = hop.pass_watch.take() {
            let count = watch.ticks.observe(snapshot.tick());
            PrereqHopWaitLog {
                wait: "pass",
                crossing: watch.crossing,
                since: watch.since,
                at: snapshot.tick(),
                count,
                bound: watch.bound,
                end: "pass",
                hop_budget: self.budget,
            }
            .emit();
        }
        // Agility forcemove holds the player after they land on `to`.
        // Completing on the first arrived poll sends the next walk into a
        // locked player (live Yanille ledge Dropped at 2580,9512). Packed
        // `edge.ticks` is the anim delay — stay on this hop until it elapses.
        if let Leg::Transport { edge } = &hop.leg {
            let delay = edge.ticks.max(0) as u32;
            if edge.kind == TransportKind::AgilityShortcut && delay > 0 {
                // Count packed ticks from the first landed poll, not from the
                // interact — the forcemove can land on `to` while the player is
                // still locked (live ledge Dropped the next walk). The hop clock
                // keeps running: the landing delay draws on the hop budget too.
                let tick = snapshot.tick();
                if hop.sent_tile.is_some() {
                    hop.sent_tile = None;
                    // The landing poll is the delay's first tick.
                    hop.occupied.mark = hop.ticks_waited.observe(tick).saturating_sub(1);
                }
                let landed = hop
                    .ticks_waited
                    .observe(tick)
                    .saturating_sub(hop.occupied.mark);
                if landed < delay {
                    // The landing delay is part of the hop: a crossing still
                    // settling when the hop budget is spent ends here, as an
                    // unlanded hop does.
                    if hop.ticks_waited.get() > self.budget {
                        log_prereq_hop_timeout(snapshot, hop, self.budget);
                        fire_leg(options, &hop.leg, LegPhase::Failed);
                        return Poll::Terminal(hop_stalled(here, hop));
                    }
                    return Poll::Watching;
                }
            }
        }
        // A completed essence entry hop latches the mine session: the exit
        // portal may only return to this wizard.
        if let Some(wizard) = entry_wizard {
            if let Some(session) = essence_session_for_wizard(wizard) {
                *essence = Some(session);
                api::host_log!(
                    Category::NavEvent,
                    Level::Info,
                    "essence entry latched wizard {} -> {:?}",
                    session.wizard_npc,
                    session.return_tile
                );
            }
        }
        self.dialogue = DialogueRun::default();
        fire_leg(options, &hop.leg, LegPhase::Done);
        self.leg_index += 1;
        Poll::LegDone
    }

    fn handle_hop_still_watching(
        &self,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        here: WorldTile,
        npc_hop: bool,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        if !npc_hop {
            hop.ticks_waited.observe(snapshot.tick());
        }
        if npc_hop && hop.npc_recovery.waited > self.budget {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Poll::Terminal(self.npc_expired(snapshot, hop));
        }
        if hop.ticks_waited.get() > self.budget {
            log_prereq_hop_timeout(snapshot, hop, self.budget);
            fire_leg(options, &hop.leg, LegPhase::Failed);
            Poll::Terminal(hop_stalled(here, hop))
        } else {
            Poll::Watching
        }
    }

    /// Send the hop's loc interaction again on `target`: the tail the
    /// web-cut and occupied-transport retries share. Each send counts as a
    /// try. The hop clock is the caller's: the web-cut retry restarts it,
    /// the occupied-transport retry keeps it running.
    fn resend_transport<'s, D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &'s GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
        target: TransportTarget<'s>,
        action: &TransportEdge,
    ) -> Poll {
        let here = here(snapshot);
        let chat_seq_at_send = chat_seq(snapshot);
        let arrival_footprint = target.footprint();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(snapshot, &mut ix, target, action, &mut options.on_event) {
            SendResult::Sent { .. } => {
                hop.chat_seq = chat_seq_at_send;
                hop.sent_tile = Some(here);
                hop.arrival_footprint = arrival_footprint;
                hop.tries = hop.tries.saturating_add(1);
                hop.pass_watch = gate_pass_watch(snapshot, action, options);
                self.restart_loc_wait();
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Recover an agility crossing the server refused because another
    /// player holds the obstacle. A refusal is the content's own line
    /// ([`OCCUPIED_MESSAGES`]) with the player still on its send tile, or no
    /// move at all within the edge's whole baked crossing time. A line waits
    /// out its content hold in observed ticks; a silent drop is sent again
    /// at once. Then the interaction goes out again. The hop clock runs from
    /// the first send and a retry does not restart it: the hold has to fit
    /// in what the budget has left, and a send is admitted only while the
    /// clock, including this poll's ticks, is within the budget, so the
    /// retries are finite and none goes out after the deadline. After the
    /// budget is spent the outcome is the terminal `Dropped` stall, whose
    /// `tries` is the real send count and whose `last_refusal` is the last
    /// refusal; the refusal also reaches `on_event` as
    /// [`TravelEvent::TransportBusy`]. `None`: nothing to recover on this
    /// poll.
    fn recover_occupied<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<Poll> {
        let (kind, loc_id, crossing_ticks) = match &hop.leg {
            Leg::Transport { edge } if edge.kind == TransportKind::AgilityShortcut => {
                (edge.kind, edge.loc_id, edge.ticks.max(1) as u32)
            }
            _ => return None,
        };
        let here = here(snapshot);
        let tick = snapshot.tick();
        // The silent-drop test reads the clock up to the previous poll. The
        // budget decisions also count this poll's packets: a poll that comes
        // after several game ticks must not send on the previous poll's clock.
        let counted = hop.ticks_waited.get();
        let spent = hop.ticks_waited.observe(tick);
        if hop.occupied.resume_tick.is_none() {
            // A refused crossing never moves the player.
            if hop.sent_tile != Some(here) {
                return None;
            }
            let refusal = observed_occupied_refusal(snapshot, hop.chat_seq);
            let message = refusal.and_then(|index| OCCUPIED_MESSAGES.get(index));
            let attempt = counted.saturating_sub(hop.occupied.mark);
            if message.is_none() && attempt <= crossing_ticks {
                return None;
            }
            let hold = message.map_or(0, |message| message.hold);
            hop.tries = hop.tries.max(1);
            hop.occupied.last = Some(match refusal {
                Some(index) => LastRefusal::Busy(index as u8),
                None => LastRefusal::NotStarted,
            });
            let retry = spent.saturating_add(hold) <= self.budget;
            let resume_tick = tick.saturating_add(hold);
            if let Some(cb) = options.on_event.as_mut() {
                cb(TravelEvent::TransportBusy {
                    tick,
                    kind,
                    loc_id,
                    at: here,
                    message: message.map(|message| message.text),
                    resume_tick: retry.then_some(resume_tick),
                    tries: hop.tries,
                });
            }
            if !retry {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(Poll::Terminal(hop_stalled(here, hop)));
            }
            hop.occupied.resume_tick = Some(resume_tick);
            if message.is_some_and(|message| message.boxed)
                && snapshot.chat_continue_component_id() != -1
            {
                // The page's continue button lets the refused script return.
                let mut ix = Interactions::new(snapshot, d);
                let _ = ix.continue_dialog(None);
            }
        }
        if tick < hop.occupied.resume_tick? {
            return None;
        }
        if spent > self.budget {
            // The hold ended after the deadline: no send is admitted.
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(Poll::Terminal(hop_stalled(here, hop)));
        }
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge.clone(),
            Leg::Walk { .. } | Leg::Operate { .. } => return None,
        };
        // A target out of the scene keeps the hop waiting; the hop clock
        // bounds that wait.
        let target = find_transport_target_instance(snapshot, &edge, hop.npc_index)?;
        hop.occupied.resume_tick = None;
        let poll = self.resend_transport(d, snapshot, hop, options, target, &edge);
        if matches!(poll, Poll::Watching) {
            // The new attempt starts at this tick; the clock goes on.
            hop.occupied.mark = spent;
        }
        Some(poll)
    }

    /// Loc-backed approach settle: adjacency or per-arm budget expiry.
    pub(super) fn poll_approach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Poll {
        let mut approach = hop.approach.take().expect("approach hop present");
        let here = here(snapshot);
        // NPC-backed approaches use poll_npc_approach and one leg clock.
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("transport approach holds a transport leg")
            }
        };
        let at = approach.at;
        let ready = if let Some(takeoff) = edge.takeoff {
            here == takeoff && loc_transport_ready(snapshot, edge, here) != Some(false)
        } else {
            loc_transport_ready(snapshot, edge, here)
                .unwrap_or(here.level == at.level && cheb(here, at) <= 1)
        };
        if approach.retry_pending && !ready {
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.walk(approach.tile);
            report_walk(options, snapshot, here, approach.tile, &result);
            match result {
                SendResult::Sent { .. } => {
                    approach.retry_pending = false;
                    approach.ticks_waited = TickCount::sent_at(snapshot.tick());
                    approach.sent_tick = snapshot.tick();
                    hop.sent_tile = Some(here);
                    hop.approach = Some(approach);
                    return Poll::Watching;
                }
                SendResult::Refused {
                    reason:
                        SendReason::OffScene | SendReason::Unreachable | SendReason::SceneUnavailable,
                    ..
                } => {}
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Refused { at: here, reason });
                }
            }
        }
        let arms: [(&str, Evidence<'static>); 1] = [(
            "arrived",
            Box::new(move |_now: &ReadContext<'_>, _before: &ReadContext<'_>| ready),
        )];
        let mut settle = Settle::new(
            SettleOptions {
                arms: &arms,
                // The run enforces the per-hop budget; the settle only
                // reports a disconnect (an arm read alone never lapses).
                budget_ticks: u32::MAX,
                budget_ms: None,
            },
            ReadContext::new(snapshot),
        );
        match settle.poll(ReadContext::new(snapshot)) {
            Some(Outcome::Matched { .. }) => Poll::LegDone,
            Some(Outcome::Expired { .. }) => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Stalled {
                    at: here,
                    aiming: approach.tile,
                    why: if hop.sent_tile == Some(here) {
                        HopFailure::Dropped
                    } else {
                        HopFailure::Expired
                    },
                    tries: hop.tries.max(1),
                    last_refusal: None,
                })
            }
            // `poll` never produces `Refused` (only `Interactions` does);
            // keep watching defensively.
            Some(Outcome::Refused { .. }) => {
                hop.approach = Some(approach);
                Poll::Watching
            }
            None => {
                if approach.ticks_waited.observe(snapshot.tick()) > self.budget {
                    let why = if hop.sent_tile == Some(here) {
                        HopFailure::Dropped
                    } else {
                        HopFailure::Expired
                    };
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    Poll::Terminal(TravelOutcome::Stalled {
                        at: here,
                        aiming: approach.tile,
                        why,
                        tries: hop.tries.max(1),
                        last_refusal: None,
                    })
                } else {
                    hop.approach = Some(approach);
                    Poll::Watching
                }
            }
        }
    }

    /// One door-troll poll: read the door's open/closed state from the
    /// snapshot's locs: Open a closed door, walk through an open door,
    /// and continue to the exit once crossed without reopening behind us. Returns a terminal
    /// outcome (a refused send, or a missing-loc block after the loc-wait
    /// budget) or `None` to keep polling.
    pub(super) fn troll_door<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let edge = match &hop.leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("troll hop holds a transport leg")
            }
        };
        let here = here(snapshot);
        let crossed = edge.dir.is_some() && here.level == edge.to.level && door_crossed(edge, here);
        if crossed {
            if let Some(tracker) = options.door_crossings.as_deref_mut() {
                tracker.complete(edge.at, snapshot.tick());
            }
        }
        // Arrival is still polled below, but a lapsed hop must not send an
        // Open that has no remaining observation window.
        if hop.ticks_waited.get() >= self.budget {
            return None;
        }
        let tile = door_tile(edge);
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "troll here={here:?} at={tile:?} cheb={} ticks_waited={} loc_wait={}",
                cheb(here, edge.at),
                hop.ticks_waited.get(),
                self.loc_wait.get()
            );
        }
        // Once on the destination side, a closer behind us must not pull
        // us back. Use the same directional/level evidence as arrival;
        // directionless edges cannot establish crossing from position.
        if crossed {
            self.restart_loc_wait();
            if cheb(here, hop.to) <= self.close_enough {
                return None; // Let the normal settle arm finish the leg.
            }
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.walk(hop.to);
            report_walk(options, snapshot, here, hop.to, &result);
            return match result {
                SendResult::Sent { .. } => None,
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    Some(TravelOutcome::Refused { at: here, reason })
                }
            };
        }
        // The live loc's tile can sit a tile or two off the derived `at`, so
        // match the edge's closed `loc_id`, or the open leaf's `open_loc_id`
        // when the door reads open, by footprint within chebyshev 3 of `at`,
        // nearest first ([`find_door_loc`]); shifted double-door leaves
        // (castle 1519 → 1520) included.
        let leaf = find_door_loc(snapshot, edge);
        let open = match leaf {
            Some(loc) => loc.id != edge.loc_id,
            None => edge_loc_open(snapshot, edge),
        };
        hop.door_retry.observe(open);
        if open {
            if let Some(progress) = options
                .door_crossings
                .as_deref_mut()
                .and_then(DoorCrossings::progress)
            {
                progress.observe_open(snapshot.tick(), leaf.and_then(|loc| loc.name.as_deref()));
            }
        }
        if let Some(sent_tick) = hop.open_sent_tick.take() {
            if snapshot.tick() == sent_tick {
                hop.open_sent_tick = Some(sent_tick);
                return None;
            }
            let step_pending = door_step_pending(edge, here);
            if step_pending
                && (open || SceneQuery::new(snapshot.scene(), None).can_step(here, edge.to))
            {
                let mut ix = Interactions::new(snapshot, d);
                let result = ix.pending_door_step(edge.to);
                report_walk(options, snapshot, here, edge.to, &result);
                return match result {
                    SendResult::Sent { .. } => {
                        if let Some(progress) = options
                            .door_crossings
                            .as_deref_mut()
                            .and_then(DoorCrossings::progress)
                        {
                            progress.step_sent(snapshot.tick());
                        }
                        None
                    }
                    SendResult::Refused { reason, .. } => {
                        fire_leg(options, &hop.leg, LegPhase::Failed);
                        Some(TravelOutcome::Refused { at: here, reason })
                    }
                };
            }
            if step_pending {
                // The player is on `at`, the leaf still reads closed and the
                // wall still blocks `at` → `to`, however the player got
                // there. A walk packet now would cancel the queued Open, so
                // keep the tick and probe again next poll.
                hop.open_sent_tick = Some(sent_tick);
            }
        }
        // Adjacency is needed to Open a closed door, not to walk through
        // an open one. Re-approaching an open door countermanded the exit
        // walk whenever its destination was several tiles beyond the door.
        if cheb(here, edge.at) > 1 && !open {
            let Some(approach) = approach_tile(snapshot, edge.at, here) else {
                // No standable tile adjacent to the door in the loaded
                // scene: keep waiting, bounded by the hop budget.
                if self.loc_wait.observe(snapshot.tick()) > self.budget {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(TravelOutcome::Blocked {
                        at: here,
                        leg: self.leg_index,
                        why: BlockedWhy::TrollDoorApproachUnavailable {
                            loc_id: edge.loc_id,
                            tile,
                        },
                    });
                }
                return None;
            };
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.walk(approach);
            report_walk(options, snapshot, here, approach, &result);
            match result {
                SendResult::Sent { .. } => {}
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(TravelOutcome::Refused { at: here, reason });
                }
            }
            return None;
        }
        let Some(loc) = leaf else {
            // The exact loc family is not in the loaded scene yet (stale,
            // out of view, or a scripted self-closing swap). For a door with
            // no open leaf, wait for `edge.loc_id` to return; its displaced
            // inactive leaf is not a walk-through target.
            if self.loc_wait.observe(snapshot.tick()) > self.budget {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::TrollDoorMissing {
                        loc_id: edge.loc_id,
                        tile,
                    },
                });
            }
            return None;
        };
        self.restart_loc_wait();
        let mut ix = Interactions::new(snapshot, d);
        if api::hostlog::debug_enabled() {
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "troll door loc={} at={:?} open={} closed_id={}",
                loc.id,
                loc.tile,
                open,
                edge.loc_id
            );
        }
        // OP_LOC1 on an open door is Close. Closed: Open, paced by
        // [`DoorRetry`]. Open: walk through this tick (do not click — that
        // slams it in the walker's face and they turn back to the door).
        if !open {
            if !hop.door_retry.may_reopen(snapshot.tick()) {
                return None;
            }
            match interact_transport(
                snapshot,
                &mut ix,
                TransportTarget::Loc(loc),
                edge,
                &mut options.on_event,
            ) {
                SendResult::Sent { .. } => {
                    hop.open_sent_tick = Some(snapshot.tick());
                    note_door_open_sent(edge, snapshot.tick(), loc.name.as_deref(), options);
                    hop.tries = hop.tries.saturating_add(1);
                    hop.door_retry.sent(snapshot.tick());
                    api::host_log!(Category::NavEvent, Level::Info, "door open sent");
                }
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg, LegPhase::Failed);
                    return Some(TravelOutcome::Refused { at: here, reason });
                }
            }
            return None;
        }
        let result = ix.walk(hop.to);
        report_walk(options, snapshot, here, hop.to, &result);
        match result {
            SendResult::Sent { .. } => {
                if let Some(progress) = options
                    .door_crossings
                    .as_deref_mut()
                    .and_then(DoorCrossings::progress)
                {
                    progress.step_sent(snapshot.tick());
                }
                api::host_log!(
                    Category::NavTrace,
                    Level::Debug,
                    "door walk-through sent to {:?}",
                    hop.to
                );
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Refused { at: here, reason });
            }
        }
        None
    }
}
