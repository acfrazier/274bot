use super::*;

const PREREQ_DIALOGUE_WAIT_BOUND: u32 = 3;

/// The chat ring's latest sequence. NPC-backed hops refresh this watermark
/// when the interaction is actually sent, so the reachability watch cannot
/// attribute an older line to a delayed or re-armed interaction.
pub(crate) fn chat_seq(snapshot: &GameSnapshot) -> i32 {
    Query::new(snapshot.chat_lines()).latest_sequence()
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
pub(crate) fn crossing_dialogue<'a>(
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
        .find(|row| is_for(row, edge.loc_id, edge.option))
}

/// Whether this transport hop drives chat itself: established dialog flows,
/// authored quest-gate refusal pages, and content-derived crossing dialogues.
pub(crate) fn drives_hop_dialogs(edge: &TransportEdge, options: &TravelOptions<'_>) -> bool {
    kind_drives_hop_dialogs(edge)
        || has_refusal_texts(edge, options)
        || crossing_dialogue(edge, options).is_some()
}

pub(crate) fn guidor_gate_search_page(edge: &TransportEdge, snapshot: &GameSnapshot) -> bool {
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

pub(crate) fn crossing_pass<'a>(
    edge: &TransportEdge,
    options: &'a TravelOptions<'_>,
) -> Option<&'a CrossingPass> {
    let crossing = edge.quest_gates.as_ref().and_then(|_| edge.crossing_id())?;
    options
        .crossing_passes
        .iter()
        .find(|pass| pass.crossing == crossing)
}

pub(crate) fn has_authored_crossing_metadata(
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> bool {
    has_refusal_texts(edge, options) || crossing_pass(edge, options).is_some()
}

fn gate_pass_bound(delay_ticks: u16) -> u32 {
    1 + u32::from(delay_ticks) + 2
}

pub(crate) fn gate_pass_watch(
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

pub(crate) fn gate_refusal_watch(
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

pub(crate) fn log_prereq_hop_timeout(
    snapshot: &GameSnapshot,
    hop: &mut TransportHop,
    hop_budget: u32,
) {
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

pub(crate) fn poll_gate_refusal_dialog<D: Driver>(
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
