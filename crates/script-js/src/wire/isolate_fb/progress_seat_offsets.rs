//! Progress page and seat page offset builders for the snapshot encoder.

use super::*;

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

struct ProgressTextOffs<'b> {
    quest: WIPOffset<&'b str>,
    display: WIPOffset<&'b str>,
    stage: WIPOffset<&'b str>,
    stage_gap: WIPOffset<&'b str>,
    rule: WIPOffset<&'b str>,
    rule_gap: WIPOffset<&'b str>,
    binding: WIPOffset<&'b str>,
    role: Option<WIPOffset<&'b str>>,
}

fn progress_text_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &script::api_progress::QuestProgressRow,
) -> ProgressTextOffs<'b> {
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
    ProgressTextOffs {
        quest,
        display,
        stage,
        stage_gap,
        rule,
        rule_gap,
        binding,
        role,
    }
}

fn progress_flag_row_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    flag: &api::quest_progress::ProgressFlag,
) -> WIPOffset<ProgressFlagRow<'b>> {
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
}

fn progress_flags_vector_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    flags: &[api::quest_progress::ProgressFlag],
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<ProgressFlagRow<'b>>>> {
    let rows: Vec<_> = flags
        .iter()
        .map(|flag| progress_flag_row_off(b, flag))
        .collect();
    b.create_vector(&rows)
}

fn progress_add_row_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut QuestProgressRowBuilder<'a, 'b, A>,
    row: &script::api_progress::QuestProgressRow,
    text: ProgressTextOffs<'b>,
    flags: WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<ProgressFlagRow<'b>>>>,
) {
    table.add_quest(text.quest);
    table.add_display(text.display);
    table.add_colour(progress_colour_code(row.colour));
    table.add_stage(text.stage);
    table.add_stage_gap(text.stage_gap);
    table.add_complete(progress_truth_code(row.complete));
    table.add_rule(text.rule);
    table.add_rule_gap(text.rule_gap);
    table.add_flags(flags);
    table.add_evidence_run(row.evidence.run.run);
    table.add_evidence_session(row.evidence.run.session);
    table.add_evidence_tick(row.evidence.tick);
    table.add_evidence_sequence(row.evidence.sequence);
    table.add_journal_read(row.journal_read);
    table.add_binding(text.binding);
    if let Some(role) = text.role {
        table.add_role(role);
    }
}

fn progress_row_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &script::api_progress::QuestProgressRow,
) -> WIPOffset<QuestProgressRow<'b>> {
    let text = progress_text_offs(b, row);
    let flags = progress_flags_vector_off(b, &row.flags);
    let mut table = QuestProgressRowBuilder::new(b);
    progress_add_row_fields(&mut table, row, text, flags);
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

pub(super) type SeatLiveVector<'b> =
    WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<SeatLive<'b>>>>;
pub(super) type SeatResultVector<'b> =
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
