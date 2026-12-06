//! The journal-backed checks: `received`, `silent`, `count`, `order` and
//! `var`, read against the bounded role-local journal.

use crate::file_journal::{
    CheckContext, FileJournal, JournalData, JournalRecord, MarkData, RecordKind, RecordSource,
};

use super::container::{
    Amount, Container, CountEnd, Exactness, InventoryMatcher, MessageMatcher, RecordMatcher,
    SilentMessageFilter, StatMatcher, VarMatcher,
};

#[derive(Clone, Copy)]
enum MatcherRef<'a> {
    Stat(&'a StatMatcher),
    Inventory(&'a InventoryMatcher),
    Message(&'a MessageMatcher),
    Var(&'a VarMatcher),
}

impl MatcherRef<'_> {
    fn kind(self) -> RecordKind {
        match self {
            Self::Stat(_) => RecordKind::Stat,
            Self::Inventory(_) => RecordKind::Inventory,
            Self::Message(_) => RecordKind::Message,
            Self::Var(_) => RecordKind::Varp,
        }
    }
}

impl<'a> From<&'a RecordMatcher> for MatcherRef<'a> {
    fn from(matcher: &'a RecordMatcher) -> Self {
        match matcher {
            RecordMatcher::Stat(matcher) => Self::Stat(matcher),
            RecordMatcher::Inventory(matcher) => Self::Inventory(matcher),
            RecordMatcher::Message(matcher) => Self::Message(matcher),
            RecordMatcher::Var(matcher) => Self::Var(matcher),
        }
    }
}

/// Stat, inventory and var selectors of one `received` or `silent` check.
#[derive(Clone, Copy)]
pub(super) struct Selection<'a> {
    pub(super) stats: &'a [StatMatcher],
    pub(super) inventories: &'a [InventoryMatcher],
    pub(super) vars: &'a [VarMatcher],
}

/// The run state one journal check reads.
#[derive(Clone, Copy)]
pub(super) struct JournalRead<'a> {
    pub(super) snapshot: &'a api::snapshot::GameSnapshot,
    pub(super) journal: &'a FileJournal,
    pub(super) session: u64,
}

pub(super) fn received_check(
    after: u64,
    exact: Exactness,
    selection: Selection<'_>,
    messages: &[MessageMatcher],
    read: JournalRead<'_>,
) -> Result<Option<Vec<u64>>, String> {
    let Selection {
        stats,
        inventories,
        vars,
    } = selection;
    let JournalRead {
        journal, session, ..
    } = read;
    let mark = journal.get_mark(after, session)?;
    let matchers = build_matchers(stats, inventories, messages, vars);
    check_journal_windows(journal, &matchers, mark, exact, "received", after)?;
    let mut records: Vec<_> = journal
        .records()
        .filter(|record| record_in_window(record, &matchers, mark.at.serial, session))
        .collect();
    records.sort_unstable_by_key(|record| record.serial);

    let mut assigned = vec![None; records.len()];
    for matcher_index in 0..matchers.len() {
        let mut visited = vec![false; records.len()];
        if !augment_record_match(
            matcher_index,
            &matchers,
            &records,
            exact,
            &mut visited,
            &mut assigned,
        ) {
            return Ok(None);
        }
    }
    let mut serials: Vec<_> = assigned
        .iter()
        .enumerate()
        .filter(|(_, matcher)| matcher.is_some())
        .map(|(index, _)| records[index].serial)
        .collect();
    serials.sort_unstable();
    Ok(Some(serials))
}

/// The record matchers one `received` check watches, across all four kinds.
fn build_matchers<'a>(
    stats: &'a [StatMatcher],
    inventories: &'a [InventoryMatcher],
    messages: &'a [MessageMatcher],
    vars: &'a [VarMatcher],
) -> Vec<MatcherRef<'a>> {
    stats
        .iter()
        .map(MatcherRef::Stat)
        .chain(inventories.iter().map(MatcherRef::Inventory))
        .chain(messages.iter().map(MatcherRef::Message))
        .chain(vars.iter().map(MatcherRef::Var))
        .collect()
}

fn record_in_window(
    record: &JournalRecord,
    matchers: &[MatcherRef<'_>],
    mark_serial: u64,
    session: u64,
) -> bool {
    record.serial > mark_serial
        && record.session == session
        && matchers
            .iter()
            .any(|matcher| matcher.kind() == record.kind())
}

/// The eviction and packet-gap windows one `received` or `silent` check
/// opens at its mark; a gap in either ends the check with an error.
fn check_journal_windows(
    journal: &FileJournal,
    matchers: &[MatcherRef<'_>],
    mark: &MarkData,
    exact: Exactness,
    label: &str,
    after: u64,
) -> Result<(), String> {
    for matcher in matchers {
        if journal.history_evicted(matcher.kind(), mark.at.serial) {
            return Err(format!(
                "journal-evicted: {label} {:?} history",
                matcher.kind()
            ));
        }
        if exact == Exactness::Packet && journal.has_packet_gap_since(mark, matcher.kind()) {
            return Err(format!(
                "{label}: packet history gap for {:?} after mark {after}",
                matcher.kind()
            ));
        }
    }
    Ok(())
}

fn augment_record_match(
    matcher_index: usize,
    matchers: &[MatcherRef<'_>],
    records: &[&JournalRecord],
    exact: Exactness,
    visited: &mut [bool],
    assigned: &mut [Option<usize>],
) -> bool {
    for (record_index, record) in records.iter().enumerate() {
        if visited[record_index] || !record_matches(record, matchers[matcher_index], exact) {
            continue;
        }
        visited[record_index] = true;
        if assigned[record_index].is_none()
            || augment_record_match(
                assigned[record_index].expect("record has a matching matcher"),
                matchers,
                records,
                exact,
                visited,
                assigned,
            )
        {
            assigned[record_index] = Some(matcher_index);
            return true;
        }
    }
    false
}

fn record_matches(record: &JournalRecord, matcher: MatcherRef<'_>, exact: Exactness) -> bool {
    if record.source
        != match exact {
            Exactness::Value => RecordSource::Value,
            Exactness::Packet => RecordSource::Packet,
        }
    {
        return false;
    }
    match (matcher, &record.data) {
        (MatcherRef::Stat(matcher), JournalData::Stat { skill, after, .. }) => {
            *skill == matcher.skill
                && stat_field_matches(matcher.base.as_ref(), after.base)
                && stat_field_matches(matcher.effective.as_ref(), after.effective)
                && stat_field_matches(matcher.xp.as_ref(), after.xp)
        }
        (
            MatcherRef::Inventory(matcher),
            JournalData::Inventory {
                container,
                slot,
                baseline,
                before,
                after,
                ..
            },
        ) => {
            matcher.container.is_none_or(|value| value == *container)
                && matcher.slot.is_none_or(|value| value == *slot)
                && item_id_present(
                    matcher.item,
                    before.map(|item| item.id),
                    after.map(|item| item.id),
                )
                // A delta needs an observed prior state; an unknown packet
                // baseline is never read as an empty slot.
                && inventory_delta_matches(
                    matcher.delta.as_ref(),
                    *baseline,
                    before.map(|item| item.count),
                    after.map(|item| item.count),
                )
        }
        (MatcherRef::Inventory(matcher), JournalData::InventoryReset { carried, .. }) => {
            matcher.container.is_none_or(|container| {
                matches!(
                    (container, carried),
                    (Container::Inventory, true) | (Container::Equipment, false)
                )
            }) && matcher.slot.is_none()
                && matcher.item.is_none()
                && matcher.delta.is_none()
        }
        (MatcherRef::Message(matcher), JournalData::Message { type_, text, .. }) => {
            matcher.type_.is_none_or(|value| value == *type_)
                && matcher
                    .text
                    .as_ref()
                    .is_none_or(|value| value.matches(text))
        }
        (MatcherRef::Var(matcher), JournalData::Varp { id, value }) => {
            *id == matcher.id
                && matcher
                    .value
                    .as_ref()
                    .is_none_or(|amount| amount.matches(i64::from(*value)))
        }
        _ => false,
    }
}

/// One stat field against its optional matcher amount: an absent matcher
/// constrains nothing; a present amount needs an observed value in range.
fn stat_field_matches(expected: Option<&Amount>, actual: Option<i32>) -> bool {
    match (expected, actual) {
        (None, _) => true,
        (Some(amount), Some(value)) => amount.matches(i64::from(value)),
        (Some(_), None) => false,
    }
}

/// Whether the matcher item id is present among the observed stack ids.
fn item_id_present(expected: Option<i32>, before_id: Option<i32>, after_id: Option<i32>) -> bool {
    match expected {
        None => true,
        Some(id) => {
            before_id.is_some_and(|item_id| item_id == id)
                || after_id.is_some_and(|item_id| item_id == id)
        }
    }
}

/// Whether an inventory delta amount covers the observed change; a delta
/// needs an observed prior state and an unknown packet baseline is never
/// read as an empty slot.
fn inventory_delta_matches(
    expected: Option<&Amount>,
    baseline: bool,
    before_count: Option<i32>,
    after_count: Option<i32>,
) -> bool {
    let before = i64::from(before_count.unwrap_or(0));
    let after = i64::from(after_count.unwrap_or(0));
    expected.is_none_or(|amount| baseline && amount.matches(after - before))
}

/// The query one `silent` check reads: the observation window, exactness,
/// the selectors and the journal state they run against.
#[derive(Clone, Copy)]
pub(super) struct SilentQuery<'a> {
    pub(super) after: u64,
    pub(super) ticks: u64,
    pub(super) exact: Exactness,
    pub(super) selection: Selection<'a>,
    pub(super) messages: Option<&'a SilentMessageFilter>,
    pub(super) dialogue: bool,
    pub(super) read: JournalRead<'a>,
}

pub(super) fn silent_check(query: SilentQuery<'_>) -> Result<Option<Vec<u64>>, String> {
    let SilentQuery {
        after,
        ticks,
        exact,
        selection,
        messages,
        dialogue,
        read,
    } = query;
    let mark = read.journal.mark_any(after)?;
    silent_window_open(read.journal, read.session, mark)?;
    let end_tick = mark
        .at
        .tick
        .checked_add(ticks)
        .ok_or("silent: tick window overflow")?;
    let current_tick = u64::from(read.snapshot.tick());
    if current_tick < mark.at.tick {
        return Err("silent: session tick moved backwards".into());
    }
    let matchers: Vec<_> = selection
        .stats
        .iter()
        .map(MatcherRef::Stat)
        .chain(selection.inventories.iter().map(MatcherRef::Inventory))
        .chain(selection.vars.iter().map(MatcherRef::Var))
        .collect();
    check_journal_windows(read.journal, &matchers, mark, exact, "silent", after)?;
    silent_eviction_guards(read.journal, mark, dialogue, messages)?;
    silent_scan(SilentScanCtx {
        journal: read.journal,
        mark,
        end_tick,
        exact,
        dialogue,
        messages,
        matchers: &matchers,
    })?;
    if current_tick < end_tick {
        Ok(None)
    } else {
        Ok(Some(Vec::new()))
    }
}

/// Walk every journal record after the mark; the first forbidden observation
/// ends the silent window with an error.
///
/// The observation session is the mark's own: `silent_window_open` has
/// already refused any mark whose session differs from the run's.
struct SilentScanCtx<'a, 'b> {
    journal: &'a FileJournal,
    mark: &'b MarkData,
    end_tick: u64,
    exact: Exactness,
    dialogue: bool,
    messages: Option<&'a SilentMessageFilter>,
    matchers: &'b [MatcherRef<'b>],
}

fn silent_scan(ctx: SilentScanCtx<'_, '_>) -> Result<(), String> {
    let session = ctx.mark.at.session;
    for record in ctx
        .journal
        .records()
        .filter(|record| record.serial > ctx.mark.at.serial)
    {
        if record.session != session {
            return Err("silent: session changed inside the observation window".into());
        }
        if record.source
            != match ctx.exact {
                Exactness::Value => RecordSource::Value,
                Exactness::Packet => RecordSource::Packet,
            }
        {
            continue;
        }
        if let Some(tick) = record.tick {
            if tick < ctx.mark.at.tick || tick > ctx.end_tick {
                continue;
            }
        } else if ctx.exact != Exactness::Packet {
            continue;
        }
        if silent_forbidden(record, ctx.dialogue, ctx.messages, ctx.matchers, ctx.exact) {
            let detail = match &record.data {
                JournalData::Message { type_, text, .. } => format!(": type {type_} {text:?}"),
                _ => String::new(),
            };
            return Err(format!(
                "silent: forbidden {:?} observation at record {}{detail}",
                record.kind(),
                record.serial
            ));
        }
    }
    Ok(())
}

fn silent_window_open(journal: &FileJournal, session: u64, mark: &MarkData) -> Result<(), String> {
    if mark.at.session != session
        || journal.has_session_change_after(mark.at.serial, mark.at.session)
        || journal
            .records()
            .any(|record| record.serial > mark.at.serial && record.session != mark.at.session)
    {
        return Err("silent: session changed inside the observation window".into());
    }
    Ok(())
}

fn silent_eviction_guards(
    journal: &FileJournal,
    mark: &MarkData,
    dialogue: bool,
    messages: Option<&SilentMessageFilter>,
) -> Result<(), String> {
    if dialogue && journal.history_evicted(RecordKind::Dialogue, mark.at.serial) {
        return Err("journal-evicted: silent dialogue history".into());
    }
    if messages.is_some() && journal.history_evicted(RecordKind::Message, mark.at.serial) {
        return Err("journal-evicted: silent message history".into());
    }
    Ok(())
}

fn silent_forbidden(
    record: &JournalRecord,
    dialogue: bool,
    messages: Option<&SilentMessageFilter>,
    matchers: &[MatcherRef<'_>],
    exact: Exactness,
) -> bool {
    match &record.data {
        JournalData::Dialogue { .. } => dialogue,
        JournalData::Message { type_, text, .. } => {
            messages.is_some_and(|filter| message_forbidden(filter, *type_, text))
        }
        _ => matchers.iter().any(|matcher| {
            matcher.kind() == record.kind() && record_matches(record, *matcher, exact)
        }),
    }
}

/// A silent message filter forbids a chat line whose type matches the
/// filter and whose text no allowed pattern covers.
fn message_forbidden(filter: &SilentMessageFilter, type_: i32, text: &str) -> bool {
    filter.type_.is_none_or(|wanted| wanted == type_)
        && !filter.allow.iter().any(|allow| allow.matches(text))
}

/// The query one `count` check reads: the record matcher, the interval,
/// the amount and exactness it compares, and the journal state.
#[derive(Clone, Copy)]
pub(super) struct CountQuery<'a> {
    pub(super) matcher: &'a RecordMatcher,
    pub(super) from: u64,
    pub(super) to: Option<&'a CountEnd>,
    pub(super) amount: &'a Amount,
    pub(super) exact: Exactness,
    pub(super) read: JournalRead<'a>,
    pub(super) context: &'a CheckContext,
}

pub(super) fn count_check(query: CountQuery<'_>) -> Result<Option<Vec<u64>>, String> {
    let CountQuery {
        matcher,
        from,
        to,
        amount,
        exact,
        read,
        context,
    } = query;
    let JournalRead {
        journal, session, ..
    } = read;
    let start = journal.get_mark(from, session)?;
    let Some((end_serial, complete)) = count_endpoint(journal, context, to, session)? else {
        return Ok(None);
    };
    count_guards(CountGuardState {
        journal,
        matcher,
        start,
        end_serial,
        exact,
        from,
        session,
    })?;
    let mut serials: Vec<_> = journal
        .records_after(matcher.kind(), start.at.serial)
        .filter(|record| count_record_in(record, end_serial, session, matcher, exact))
        .map(|record| record.serial)
        .collect();
    serials.sort_unstable();
    let count = serials.len() as i64;
    if amount.matches(count) {
        return Ok(Some(serials));
    }
    if count > amount.max || complete {
        return Err(format!(
            "count: observed {count} records outside {}..={}",
            amount.min, amount.max
        ));
    }
    Ok(None)
}

/// The count interval's end watermark: `None` when the check is still
/// waiting on a mark or an empty label.
fn count_endpoint(
    journal: &FileJournal,
    context: &CheckContext,
    to: Option<&CountEnd>,
    session: u64,
) -> Result<Option<(u64, bool)>, String> {
    match to {
        Some(CountEnd::Mark(handle)) => {
            let end = journal.get_mark(*handle, session)?;
            Ok(Some((end.at.serial, true)))
        }
        Some(CountEnd::Label(label)) => {
            let Some(end) = context.label(label) else {
                return Ok(None);
            };
            if end.actor != journal.actor_id() || end.session != session {
                return Err("count: incomparable actor or session label".into());
            }
            let Some(serial) = end.serials.iter().copied().max() else {
                return Ok(None);
            };
            Ok(Some((serial, true)))
        }
        None => Ok(Some((journal.last_serial(), false))),
    }
}

/// The watermark and matcher state one `count` check's guards inspect.
struct CountGuardState<'a> {
    journal: &'a FileJournal,
    matcher: &'a RecordMatcher,
    start: &'a MarkData,
    end_serial: u64,
    exact: Exactness,
    from: u64,
    session: u64,
}

fn count_guards(state: CountGuardState<'_>) -> Result<(), String> {
    if state.end_serial < state.start.at.serial {
        return Err("count: end precedes start watermark".into());
    }
    if state
        .journal
        .history_evicted(state.matcher.kind(), state.start.at.serial)
    {
        return Err(format!(
            "journal-evicted: count {:?} history",
            state.matcher.kind()
        ));
    }
    if state.exact == Exactness::Packet
        && state
            .journal
            .has_packet_gap_since(state.start, state.matcher.kind())
    {
        return Err(format!(
            "count: packet history gap for {:?} after mark {}",
            state.matcher.kind(),
            state.from
        ));
    }
    if state
        .journal
        .has_session_change_after(state.start.at.serial, state.session)
    {
        return Err("count: session changed inside the interval".into());
    }
    Ok(())
}

fn count_record_in(
    record: &JournalRecord,
    end_serial: u64,
    session: u64,
    matcher: &RecordMatcher,
    exact: Exactness,
) -> bool {
    record.serial <= end_serial
        && record.session == session
        && record_matches(record, matcher.into(), exact)
}

pub(super) fn order_check(
    first_name: &str,
    then_name: &str,
    gap: Option<&Amount>,
    journal: &FileJournal,
    session: u64,
    context: &CheckContext,
) -> Result<Option<Vec<u64>>, String> {
    let (Some(first), Some(then)) = (context.label(first_name), context.label(then_name)) else {
        return Ok(None);
    };
    if first.actor != journal.actor_id()
        || then.actor != journal.actor_id()
        || first.session != session
        || then.session != session
        || first.actor != then.actor
        || first.session != then.session
    {
        return Err("order: incomparable actor or session labels".into());
    }
    let first_last = first.serials.iter().copied().max();
    let then_first = then.serials.iter().copied().min();
    if let (Some(first_last), Some(then_first)) = (first_last, then_first) {
        if first_last >= then_first {
            return Ok(None);
        }
    } else if first.tick >= then.tick {
        return Ok(None);
    }
    let tick_gap = then.tick.saturating_sub(first.tick);
    if gap.is_some_and(|amount| !amount.matches(tick_gap as i64)) {
        return Ok(None);
    }
    let mut serials = first.serials.clone();
    serials.extend_from_slice(&then.serials);
    serials.sort_unstable();
    serials.dedup();
    Ok(Some(serials))
}

pub(super) fn var_check(
    id: i32,
    value: &Amount,
    journal: &FileJournal,
    session: u64,
) -> Result<Option<Vec<u64>>, String> {
    // A seed, server_var or relog releases the provider; varp packets it did
    // not observe may have changed the value, so only a record after the
    // newest gap is a current witness.
    let floor = journal.packet_gap_serial(RecordKind::Varp).unwrap_or(0);
    let latest = journal
        .records_after(RecordKind::Varp, floor)
        .filter(|record| record.session == session)
        .filter_map(|record| match record.data {
            JournalData::Varp {
                id: observed,
                value,
            } if observed == id => Some((record.serial, value)),
            _ => None,
        })
        .max_by_key(|(serial, _)| *serial);
    let Some((serial, observed)) = latest else {
        if journal.history_evicted(RecordKind::Varp, floor) {
            return Err("journal-evicted: varp history".into());
        }
        return Ok(None);
    };
    Ok(value.matches(i64::from(observed)).then(|| vec![serial]))
}

pub(super) fn mark_slots(mark: &MarkData, container: Container) -> Result<&super::Slots, String> {
    match container {
        Container::Inventory => mark.inventory.as_ref(),
        Container::Equipment => mark.equipment.as_ref(),
        Container::Bank => mark.bank.as_ref(),
        Container::Component(_) => None,
    }
    .ok_or_else(|| "mark has no observed container".into())
}

pub(super) fn require_packet_provider(
    journal: &FileJournal,
    kind: RecordKind,
    required: bool,
) -> Result<(), String> {
    if required && !journal.has_packet_provider(kind) {
        return Err(format!("{kind:?} packet provider is not armed"));
    }
    Ok(())
}
