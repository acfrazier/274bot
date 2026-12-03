//! Per-table `*_off` builders used by the snapshot encoder.

use super::*;

pub(super) fn tile_off<'b>(b: &mut FlatBufferBuilder<'b>, t: TileInput) -> WIPOffset<Tile<'b>> {
    let mut table = TileBuilder::new(b);
    table.add_x(t.x);
    table.add_z(t.z);
    table.add_level(t.level);
    table.finish()
}
pub(super) fn door_crossing_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: DoorCrossingInput<'_>,
) -> WIPOffset<DoorCrossing<'b>> {
    let name = b.create_string(input.name);
    let tile = tile_off(b, input.tile);
    let mut table = DoorCrossingBuilder::new(b);
    table.add_request_id(input.request_id);
    table.add_tile(tile);
    table.add_name(name);
    table.add_open_sent(input.open_sent);
    table.add_opened(input.opened);
    table.add_stepped(input.stepped);
    table.add_crossed(input.crossed);
    table.finish()
}

pub(super) fn combat_projectile_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    projectile: &ProjectileView,
) -> WIPOffset<CombatProjectile<'b>> {
    let mut table = CombatProjectileBuilder::new(b);
    table.add_spotanim(projectile.spotanim);
    if let Some(target) = projectile
        .target
        .filter(|target| target.kind == ActorKind::Player)
    {
        if let Ok(index) = i32::try_from(target.index) {
            table.add_target_player_index(index);
        }
    }
    table.finish()
}
pub(crate) const MAX_PROGRESS_FLAG_COUNT: u32 = 999_999_999;

fn progress_truth_code(truth: api::selected::Truth) -> u8 {
    match truth {
        api::selected::Truth::True => 1,
        api::selected::Truth::False => 2,
        api::selected::Truth::Unknown => 3,
    }
}

fn progress_colour_code(colour: api::snapshot::QuestListStatus) -> u8 {
    match colour {
        api::snapshot::QuestListStatus::NotStarted => 1,
        api::snapshot::QuestListStatus::InProgress => 2,
        api::snapshot::QuestListStatus::Complete => 3,
        api::snapshot::QuestListStatus::Unknown => 4,
    }
}

fn knowledge_parts(value: &api::selected::Knowledge<Arc<str>>) -> (&str, &str) {
    match value {
        api::selected::Knowledge::Known(value) => (value, ""),
        api::selected::Knowledge::Partial { known, gaps } => {
            (known, gaps.first().map_or("", |gap| gap.code.as_ref()))
        }
        api::selected::Knowledge::Unknown(gap) => ("", gap.code.as_ref()),
    }
}

fn progress_row_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &script::api_progress::QuestProgressRow,
) -> WIPOffset<QuestProgressRow<'b>> {
    let quest = b.create_string(&row.quest);
    let display = b.create_string(&row.display);
    let (stage_value, stage_gap) = knowledge_parts(&row.stage);
    let stage = b.create_string(stage_value);
    let stage_gap = b.create_string(stage_gap);
    let (rule_value, rule_gap) = knowledge_parts(&row.rule);
    let rule = b.create_string(rule_value);
    let rule_gap = b.create_string(rule_gap);
    let binding = b.create_string(&row.binding);
    let role = row.role.as_deref().map(|value| b.create_string(value));
    let flags = row
        .flags
        .iter()
        .map(|flag| {
            let name = b.create_string(flag.flag.0.as_ref());
            let count = flag.count.map_or(-1, |count| {
                assert!(
                    count <= MAX_PROGRESS_FLAG_COUNT,
                    "quest progress flag count exceeds the nine-digit wire bound"
                );
                count as i32
            });
            let mut table = ProgressFlagRowBuilder::new(b);
            table.add_flag(name);
            table.add_truth(progress_truth_code(flag.truth));
            table.add_count(count);
            table.finish()
        })
        .collect::<Vec<_>>();
    let flags = b.create_vector(&flags);

    let mut table = QuestProgressRowBuilder::new(b);
    table.add_quest(quest);
    table.add_display(display);
    table.add_colour(progress_colour_code(row.colour));
    table.add_stage(stage);
    table.add_stage_gap(stage_gap);
    table.add_complete(progress_truth_code(row.complete));
    table.add_rule(rule);
    table.add_rule_gap(rule_gap);
    table.add_flags(flags);
    table.add_evidence_run(row.evidence.run.run);
    table.add_evidence_session(row.evidence.run.session);
    table.add_evidence_tick(row.evidence.tick);
    table.add_evidence_sequence(row.evidence.sequence);
    table.add_journal_read(row.journal_read);
    table.add_binding(binding);
    if let Some(role) = role {
        table.add_role(role);
    }
    table.finish()
}
fn journal_evidence_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    journal: &script::api_progress::JournalEvidence,
) -> WIPOffset<JournalEvidence<'b>> {
    let quest = b.create_string(&journal.quest);
    let lines = journal
        .lines
        .iter()
        .map(|line| b.create_string(line))
        .collect::<Vec<_>>();
    let lines = b.create_vector(&lines);
    let mut table = JournalEvidenceBuilder::new(b);
    table.add_quest(quest);
    table.add_root(journal.root);
    table.add_lines(lines);
    table.add_has_colour(journal.colour.is_some());
    table.add_colour(journal.colour.unwrap_or_default());
    table.add_acquired_slot(journal.acquired.run.slot);
    table.add_acquired_run(journal.acquired.run.run);
    table.add_acquired_session(journal.acquired.run.session);
    table.add_acquired_tick(journal.acquired.tick);
    table.add_acquired_sequence(journal.acquired.sequence);
    table.add_closed_slot(journal.closed.run.slot);
    table.add_closed_run(journal.closed.run.run);
    table.add_closed_session(journal.closed.run.session);
    table.add_closed_tick(journal.closed.tick);
    table.add_closed_sequence(journal.closed.sequence);
    table.finish()
}

pub(super) fn api_progress_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    page: &script::api_progress::ProgressPage,
) -> WIPOffset<ApiProgress<'b>> {
    use script::api_progress::ProgressPage;
    let (reason, row, journal) = match page {
        ProgressPage::Reading { .. } => (None, None, None),
        ProgressPage::Done { row, .. } => (None, Some(progress_row_off(b, row)), None),
        ProgressPage::Refused { reason, .. } => (Some(b.create_string(reason)), None, None),
        ProgressPage::JournalDone { result, .. } => (
            None,
            None,
            result
                .as_deref()
                .map(|journal| journal_evidence_off(b, journal)),
        ),
    };
    let mut table = ApiProgressBuilder::new(b);
    table.add_request_id(page.token());
    table.add_kind(page.kind());
    if let Some(reason) = reason {
        table.add_reason(reason);
    }
    if let Some(row) = row {
        table.add_row(row);
    }
    if let Some(journal) = journal {
        table.add_journal(journal);
    }
    table.finish()
}

fn seat_prompt_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    prompt: SeatPromptInput<'_>,
) -> WIPOffset<SeatPrompt<'b>> {
    let point = b.create_string(prompt.point);
    let args = b.create_vector(prompt.args);
    let mut table = SeatPromptBuilder::new(b);
    table.add_seq(prompt.sequence.get());
    table.add_point(point);
    table.add_args(args);
    table.finish()
}

fn seat_live_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    entry: &SeatEntry,
    details: SeatLiveDetails<'_>,
) -> WIPOffset<SeatLive<'b>> {
    let prompt = details.prompt.map(|prompt| seat_prompt_off(b, prompt));
    let mut table = SeatLiveBuilder::new(b);
    table.add_id(entry.id.get());
    table.add_parent(entry.parent.map_or(0, RequestId::get));
    table.add_phase(seat_phase_wire(details.phase));
    table.add_decisions_consumed(entry.decisions_consumed);
    if let Some(prompt) = prompt {
        table.add_prompt(prompt);
    }
    table.finish()
}

fn seat_outcome_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    terminal: SeatTerminal,
    value: Option<&[u8]>,
) -> Result<WIPOffset<SeatOutcome<'b>>, String> {
    let (kind, refusal, abort_reason) = seat_terminal_wire(terminal)?;
    let value = value.map(|bytes| b.create_vector(bytes));
    let mut table = SeatOutcomeBuilder::new(b);
    table.add_kind(kind);
    if let Some(value) = value {
        table.add_value(value);
    }
    table.add_refusal(refusal);
    table.add_abort_reason(abort_reason);
    Ok(table.finish())
}

fn seat_result_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    result: &NativeSeatResult,
    value: Option<&[u8]>,
) -> Result<WIPOffset<SeatResult<'b>>, String> {
    let outcome = seat_outcome_off(b, result.outcome, value)?;
    let mut table = SeatResultBuilder::new(b);
    table.add_id(result.id.get());
    table.add_terminal_seq(result.seq);
    table.add_outcome(outcome);
    Ok(table.finish())
}

type SeatLiveVector<'b> =
    WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<SeatLive<'b>>>>;
type SeatResultVector<'b> =
    WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<SeatResult<'b>>>>;

pub(super) fn seat_page_vectors_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    page: SeatPageInput<'_>,
) -> Result<(SeatLiveVector<'b>, SeatResultVector<'b>), String> {
    page.validate().map_err(|error| error.to_string())?;
    let mut live_offsets = [WIPOffset::new(0); MAX_SEAT_LIVE];
    for (index, (entry, details)) in page.live().iter().zip(page.live_details()).enumerate() {
        live_offsets[index] = seat_live_off(b, entry, *details);
    }
    let live = b.create_vector(&live_offsets[..page.live().len()]);
    let mut result_offsets = [WIPOffset::new(0); MAX_SEAT_RESULTS];
    for (index, result) in page.results().iter().enumerate() {
        let value = page
            .result_values()
            .iter()
            .find(|value| value.id == result.id)
            .map(|value| value.value);
        result_offsets[index] = seat_result_off(b, result, value)?;
    }
    let results = b.create_vector(&result_offsets[..page.results().len()]);
    Ok((live, results))
}

pub(super) fn booth_off<'b>(b: &mut FlatBufferBuilder<'b>, t: TileInput) -> WIPOffset<Booth<'b>> {
    let mut table = BoothBuilder::new(b);
    table.add_x(t.x);
    table.add_z(t.z);
    table.add_level(t.level);
    table.finish()
}

pub(super) fn avoid_rect_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    level: Option<i32>,
) -> WIPOffset<AvoidRect<'b>> {
    let mut table = AvoidRectBuilder::new(b);
    table.add_min_x(min_x);
    table.add_max_x(max_x);
    table.add_min_z(min_z);
    table.add_max_z(max_z);
    table.add_level(level.unwrap_or(-1));
    table.finish()
}
pub(super) fn avoid_catalog_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    catalog_id: &str,
) -> WIPOffset<AvoidRect<'b>> {
    let catalog_id = b.create_string(catalog_id);
    let mut table = AvoidRectBuilder::new(b);
    table.add_catalog_id(catalog_id);
    table.finish()
}

pub(super) fn avoid_invalid_off<'b>(b: &mut FlatBufferBuilder<'b>) -> WIPOffset<AvoidRect<'b>> {
    avoid_catalog_off(b, "")
}

pub(super) fn inspect_hop_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    hop: &InspectHopInput<'_>,
) -> WIPOffset<InspectHop<'b>> {
    let kind = b.create_string(hop.kind);
    let loc_name = b.create_string(hop.loc_name);
    let action = b.create_string(hop.action);
    let mut table = InspectHopBuilder::new(b);
    table.add_kind(kind);
    table.add_loc_id(hop.loc_id);
    table.add_loc_name(loc_name);
    table.add_action(action);
    table.add_option(hop.option);
    table.add_from_x(hop.from_x);
    table.add_from_z(hop.from_z);
    table.add_from_level(hop.from_level);
    table.add_to_x(hop.to_x);
    table.add_to_z(hop.to_z);
    table.add_to_level(hop.to_level);
    table.add_ticks(hop.ticks);
    table.finish()
}

pub(super) fn bank_approach_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &BankApproachInput,
) -> WIPOffset<BankApproach<'b>> {
    let mut table = BankApproachBuilder::new(b);
    table.add_loc_id(row.loc_id);
    table.add_x(row.x);
    table.add_z(row.z);
    table.add_level(row.level);
    table.add_can_operate(row.can_operate);
    table.add_dest_ok(row.dest_ok);
    table.add_dest_x(row.dest_x);
    table.add_dest_z(row.dest_z);
    table.add_dest_level(row.dest_level);
    table.finish()
}

pub(super) fn collision_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    c: &CollisionViewInput<'_>,
) -> WIPOffset<Collision<'b>> {
    let flags = b.create_vector(c.flags);
    let mut table = CollisionBuilder::new(b);
    table.add_available(c.available);
    table.add_base_x(c.base_x);
    table.add_base_z(c.base_z);
    table.add_level(c.level);
    table.add_width(c.width);
    table.add_height(c.height);
    table.add_flags(flags);
    table.finish()
}

pub(super) fn reach_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    r: &ReachViewInput<'_>,
) -> WIPOffset<Reach<'b>> {
    let walkable = b.create_vector(r.walkable);
    let reachable = b.create_vector(r.reachable);
    let reachable_adj = b.create_vector(r.reachable_adj);
    let step = b.create_vector(r.step);
    let exact_rank = b.create_vector(r.exact_rank);
    let adjacent_rank = b.create_vector(r.adjacent_rank);
    let canlight = b.create_vector(r.canlight);
    let mut table = ReachBuilder::new(b);
    table.add_available(r.available);
    table.add_base_x(r.base_x);
    table.add_base_z(r.base_z);
    table.add_level(r.level);
    table.add_width(r.width);
    table.add_height(r.height);
    table.add_walkable(walkable);
    table.add_reachable(reachable);
    table.add_reachable_adj(reachable_adj);
    table.add_step(step);
    table.add_exact_rank(exact_rank);
    table.add_adjacent_rank(adjacent_rank);
    table.add_canlight(canlight);
    table.finish()
}

pub(super) fn row_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    r: &ItemRowInput<'_>,
) -> WIPOffset<Row<'b>> {
    let name_off = r.name.map(|n| b.create_string(n));
    let ops_offs: Vec<_> = r.ops.iter().map(|a| b.create_string(a)).collect();
    let ops_off = b.create_vector(&ops_offs);
    let mut table = RowBuilder::new(b);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.add_count(r.count);
    table.add_id(r.id);
    table.add_ops(ops_off);
    table.add_noted(r.noted);
    table.add_cert(r.cert);
    table.add_component_id(r.component_id);
    if r.slot >= 0 {
        table.add_slot(r.slot);
    }
    table.finish()
}

fn widget_fact_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    widget: &WidgetFactInput<'_>,
) -> WIPOffset<WidgetFact<'b>> {
    let text = widget.text.map(|value| b.create_string(value));
    let alternate_text = widget.alternate_text.map(|value| b.create_string(value));
    let button_text = widget.button_text.map(|value| b.create_string(value));
    let target_base = widget.target_base.map(|value| b.create_string(value));
    let items = widget
        .items
        .iter()
        .map(|item| row_off(b, item))
        .collect::<Vec<_>>();
    let items = b.create_vector(&items);
    let mut table = WidgetFactBuilder::new(b);
    table.add_component_id(widget.component_id);
    table.add_root_component_id(widget.root_component_id);
    table.add_parent_id(widget.parent_id);
    table.add_component_type(widget.type_);
    table.add_button_type(widget.button_type);
    table.add_client_code(widget.client_code);
    table.add_x(widget.x);
    table.add_y(widget.y);
    table.add_width(widget.width);
    table.add_height(widget.height);
    table.add_hidden(widget.hidden);
    if let Some(value) = text {
        table.add_text(value);
    }
    if let Some(value) = alternate_text {
        table.add_alternate_text(value);
    }
    if let Some(value) = button_text {
        table.add_button_text(value);
    }
    if let Some(value) = target_base {
        table.add_target_base(value);
    }
    table.add_model_type(widget.model_type);
    table.add_model_id(widget.model_id);
    table.add_script_opcode(widget.script_opcode);
    table.add_script_varp(widget.script_varp);
    table.add_script_value(widget.script_value);
    table.add_colour(widget.colour);
    table.add_inventory_ready(widget.inventory_ready);
    table.add_items(items);
    table.finish()
}

fn chat_modal_texts_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    pair: &ChatModalTextsInput<'_>,
) -> WIPOffset<ChatModalTexts<'b>> {
    let texts = pair
        .texts
        .iter()
        .map(|text| b.create_string(text))
        .collect::<Vec<_>>();
    let texts = b.create_vector(&texts);
    let mut table = ChatModalTextsBuilder::new(b);
    table.add_root(pair.root);
    table.add_texts(texts);
    table.finish()
}
fn projection_loc_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    loc: &api::snapshot::ProjectionLocView,
) -> WIPOffset<ProjectionLoc<'b>> {
    let name = loc.name.as_deref().map(|name| b.create_string(name));
    let mut table = ProjectionLocBuilder::new(b);
    table.add_id(loc.id);
    if let Some(name) = name {
        table.add_name(name);
    }
    table.add_rank(loc.rank);
    table.add_level(loc.level);
    table.add_min_tile_x(loc.min_tile_x);
    table.add_max_tile_x(loc.max_tile_x);
    table.add_min_tile_z(loc.min_tile_z);
    table.add_max_tile_z(loc.max_tile_z);
    table.add_scene_x(loc.scene_x);
    table.add_scene_z(loc.scene_z);
    table.add_half_width(loc.half_width);
    table.add_half_length(loc.half_length);
    table.add_top_height(loc.top_height);
    table.finish()
}

fn projection_scene_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    view: &api::snapshot::ProjectionSceneView,
) -> WIPOffset<ProjectionScene<'b>> {
    let heights = b.create_vector(view.heights.as_ref());
    let heights_above = b.create_vector(view.heights_above.as_ref());
    let link_below = b.create_vector(view.link_below.as_ref());
    let locs = view
        .locs
        .iter()
        .map(|loc| projection_loc_off(b, loc))
        .collect::<Vec<_>>();
    let locs = b.create_vector(&locs);
    let mut table = ProjectionSceneBuilder::new(b);
    table.add_level(view.level);
    table.add_camera_x(view.camera_x);
    table.add_camera_y(view.camera_y);
    table.add_camera_z(view.camera_z);
    table.add_sin_pitch(view.sin_pitch);
    table.add_cos_pitch(view.cos_pitch);
    table.add_sin_yaw(view.sin_yaw);
    table.add_cos_yaw(view.cos_yaw);
    table.add_heights(heights);
    table.add_heights_above(heights_above);
    table.add_link_below(link_below);
    table.add_locs(locs);
    table.finish()
}

pub(super) fn client_adapter_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    facts: &ClientAdapterFactsInput<'_>,
) -> WIPOffset<ClientAdapterFacts<'b>> {
    let server_tile = facts.server_tile.map(|tile| tile_off(b, tile));
    let projection_scene = facts
        .projection_scene
        .map(|projection| projection_scene_off(b, projection.view));
    let chat_modal_texts = chat_modal_texts_off(b, &facts.chat_modal_texts);
    let widgets = facts
        .widget_facts
        .iter()
        .map(|widget| widget_fact_off(b, widget))
        .collect::<Vec<_>>();
    let widgets = b.create_vector(&widgets);
    let login_message = b.create_string(facts.login_message);
    let menu_entries = facts
        .menu_entries
        .iter()
        .map(|entry| b.create_string(entry))
        .collect::<Vec<_>>();
    let menu_entries = b.create_vector(&menu_entries);
    let mut last_walk_path = Vec::with_capacity(facts.last_walk_path_local.len() * 2);
    for &(x, z) in facts.last_walk_path_local {
        last_walk_path.extend([x, z]);
    }
    let last_walk_path = b.create_vector(&last_walk_path);
    let (run_on, run_off) = facts.run_controls.unwrap_or((-1, -1));
    let mut table = ClientAdapterFactsBuilder::new(b);
    table.add_attached(facts.attached);
    table.add_map_build_base_x(facts.map_build_base.0);
    table.add_map_build_base_z(facts.map_build_base.1);
    if let Some(tile) = server_tile {
        table.add_server_tile(tile);
    }
    table.add_hint_tile_level(facts.hint_tile_level.unwrap_or(-1));
    table.add_bank_com_id(facts.bank_com_id);
    table.add_chat_continue_component_id(facts.chat_continue_component_id);
    table.add_chat_modal_texts(chat_modal_texts);
    table.add_widgets(widgets);
    table.add_player_count(facts.player_count);
    table.add_npc_count(facts.npc_count);
    table.add_run_on_com_id(run_on);
    table.add_run_off_com_id(run_off);
    table.add_login_message(login_message);
    table.add_menu_entries(menu_entries);
    table.add_last_walk_path_local(last_walk_path);
    table.add_session_generation(facts.session_generation);
    table.add_modal_close_generation(facts.modal_close_generation);
    if let Some(scene) = projection_scene {
        table.add_projection_scene(scene);
    }
    table.finish()
}

pub(super) fn stat_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &StatInput<'_>,
) -> WIPOffset<Stat<'b>> {
    let name_off = b.create_string(s.name);
    let mut table = StatBuilder::new(b);
    table.add_index(s.index);
    table.add_name(name_off);
    table.add_xp(s.xp);
    table.add_base(s.base);
    table.add_effective(s.effective);
    table.finish()
}

pub(super) fn scene_entity_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    e: &SceneEntityInput<'_>,
    ground_count: Option<i32>,
) -> WIPOffset<SceneEntity<'b>> {
    let name_off = e.name.map(|n| b.create_string(n));
    let action_offs: Vec<_> = e.actions.iter().map(|a| b.create_string(a)).collect();
    let actions_off = b.create_vector(&action_offs);
    let mut table = SceneEntityBuilder::new(b);
    table.add_index(e.index);
    table.add_id(e.id);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.add_x(e.x);
    table.add_z(e.z);
    table.add_level(e.level);
    table.add_distance(e.distance);
    table.add_health(e.health);
    table.add_max_health(e.max_health);
    table.add_in_combat(e.in_combat);
    table.add_animating(e.animating);
    table.add_animation(e.animation);
    table.add_actions(actions_off);
    table.add_reachable(e.reachable);
    table.add_reachable_adj(e.reachable_adj);
    table.add_combat_level(e.combat_level);
    table.add_target_kind(e.target_kind);
    table.add_target_index(e.target_index);
    if e.size >= 1 {
        table.add_size(e.size);
        table.add_nx(e.nx);
        table.add_nz(e.nz);
    }
    if e.shape != 0 {
        table.add_shape(e.shape);
    }
    if e.angle != 0 {
        table.add_angle(e.angle);
    }
    if let Some(count) = ground_count {
        table.add_ground_count(count);
    }
    table.finish()
}

pub(super) fn chat_option_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    o: &ChatOptionInput<'_>,
) -> WIPOffset<ChatOption<'b>> {
    let text_off = b.create_string(o.text);
    let mut table = ChatOptionBuilder::new(b);
    table.add_text(text_off);
    table.add_com_id(o.com_id);
    table.finish()
}

pub(super) fn chat_line_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    l: &ChatLineInput<'_>,
) -> WIPOffset<ChatLine<'b>> {
    let text_off = b.create_string(l.text);
    let username_off = l.username.map(|name| b.create_string(name));
    let mut table = ChatLineBuilder::new(b);
    table.add_seq(l.seq);
    table.add_text(text_off);
    table.add_type_(l.type_);
    if let Some(off) = username_off {
        table.add_username(off);
    }
    table.finish()
}

pub(super) fn widget_text_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    w: &WidgetTextInput<'_>,
) -> WIPOffset<WidgetText<'b>> {
    let text_off = b.create_string(w.text);
    let mut table = WidgetTextBuilder::new(b);
    table.add_component_id(w.component_id);
    table.add_text(text_off);
    table.add_item_count(w.item_count);
    table.finish()
}

pub(super) fn main_modal_texts_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    pair: &MainModalTextsInput<'_>,
) -> WIPOffset<MainModalTexts<'b>> {
    let text_offs = pair
        .texts
        .iter()
        .map(|line| b.create_string(line))
        .collect::<Vec<_>>();
    let texts_off = b.create_vector(&text_offs);
    let mut table = MainModalTextsBuilder::new(b);
    table.add_root(pair.root);
    table.add_texts(texts_off);
    table.finish()
}

/// The puzzle board table. All three inner slots are written unconditionally
/// (including a closed `{ -1, 0, [] }`): the table's presence is the
/// observation, and a half-written board would let the page read rows under
/// a stale identity.
pub(super) fn puzzle_board_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    board: &PuzzleBoardInput<'_>,
) -> WIPOffset<PuzzleBoard<'b>> {
    let item_offs = board
        .items
        .iter()
        .map(|row| row_off(b, row))
        .collect::<Vec<_>>();
    let items_off = b.create_vector(&item_offs);
    let mut table = PuzzleBoardBuilder::new(b);
    table.add_component_id(board.component_id);
    table.add_size(board.size);
    table.add_items(items_off);
    table.finish()
}

/// One navigator-named gate short. `id` and `count` are always written — the
/// row's identity is the id — and the name only when the host obj table
/// resolved one, so a nameless short is never dropped and never invented.
pub(super) fn carry_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &CarryInput<'_>,
) -> WIPOffset<Carry<'b>> {
    let name_off = row.name.map(|name| b.create_string(name));
    let mut table = CarryBuilder::new(b);
    table.add_id(row.id);
    table.add_count(row.count);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.finish()
}

pub(super) fn quest_status_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    q: &QuestStatusInput<'_>,
) -> WIPOffset<QuestStatus<'b>> {
    let name_off = b.create_string(q.name);
    let status_off = b.create_string(q.status);
    let mut table = QuestStatusBuilder::new(b);
    table.add_name(name_off);
    table.add_status(status_off);
    // Only a supplied id is written. An absent id omits the slot so the
    // page can tell "no click target" from a real component `0`; never
    // write a sentinel for it.
    if let Some(component_id) = q.component_id {
        table.add_component_id(component_id);
    }
    table.finish()
}

pub(super) fn npc_box_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &NpcBoxInput,
) -> WIPOffset<NpcBox<'b>> {
    let points = row
        .points
        .iter()
        .flat_map(|&(x, y)| [x, y])
        .collect::<Vec<_>>();
    let points_off = b.create_vector(&points);
    let mut table = NpcBoxBuilder::new(b);
    table.add_index(row.index);
    table.add_points(points_off);
    table.finish()
}

pub(super) fn side_tab_iface_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    t: SideTabIfaceInput,
) -> WIPOffset<SideTabIface<'b>> {
    let mut table = SideTabIfaceBuilder::new(b);
    table.add_index(t.index);
    table.add_id(t.id);
    table.finish()
}

fn make_button_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    btn: &MakeButtonInput,
) -> WIPOffset<MakeButton<'b>> {
    let mut table = MakeButtonBuilder::new(b);
    table.add_qty(btn.qty);
    table.add_com_id(btn.com_id);
    table.finish()
}

pub(super) fn make_product_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    p: &MakeProductInput<'_>,
) -> WIPOffset<MakeProduct<'b>> {
    let name_off = b.create_string(p.name);
    let btn_offs = p
        .buttons
        .iter()
        .map(|btn| make_button_off(b, btn))
        .collect::<Vec<_>>();
    let buttons_off = b.create_vector(&btn_offs);
    let mut table = MakeProductBuilder::new(b);
    table.add_object_id(p.object_id);
    table.add_name(name_off);
    table.add_buttons(buttons_off);
    table.finish()
}

pub(super) fn combat_style_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    c: &CombatStyleInput<'_>,
) -> WIPOffset<CombatStyle<'b>> {
    let label_off = b.create_string(c.label);
    let mut table = CombatStyleBuilder::new(b);
    table.add_mode(c.mode);
    table.add_label(label_off);
    table.add_component_id(c.component_id);
    table.finish()
}

pub(super) fn varp_off<'b>(b: &mut FlatBufferBuilder<'b>, v: &VarpInput) -> WIPOffset<Varp<'b>> {
    let mut table = VarpBuilder::new(b);
    table.add_index(v.index);
    table.add_value(v.value);
    table.finish()
}

pub(super) fn bank_stand_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &BankStandInput<'_>,
) -> WIPOffset<BankStand<'b>> {
    let name_off = b.create_string(s.name);
    let kind_off = b.create_string(s.kind);
    let choose_off = s.choose.map(|c| b.create_string(c));
    let mut table = BankStandBuilder::new(b);
    table.add_name(name_off);
    table.add_x(s.x);
    table.add_z(s.z);
    table.add_level(s.level);
    table.add_kind(kind_off);
    table.add_op(s.op);
    if let Some(off) = choose_off {
        table.add_choose(off);
    }
    table.finish()
}

pub(super) fn nearest_booth_table_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &NearestBoothInput<'_>,
) -> WIPOffset<NearestBooth<'b>> {
    let name_off = b.create_string(s.name);
    let op_off = b.create_string(s.op);
    let mut table = NearestBoothBuilder::new(b);
    table.add_x(s.x);
    table.add_z(s.z);
    table.add_level(s.level);
    table.add_name(name_off);
    table.add_op(op_off);
    table.add_id(s.id);
    table.finish()
}
