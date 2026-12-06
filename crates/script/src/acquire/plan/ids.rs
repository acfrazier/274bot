//! Candidate ids a need tries, in fetch order, and the name each one reports.

use super::counts::present;
use super::planner::NeedObservation;
use super::*;

pub(crate) fn acceptable_ids(need: &Need) -> impl Iterator<Item = i32> + '_ {
    need.alternatives
        .iter()
        .copied()
        .chain((!need.alternatives.contains(&need.item)).then_some(need.item))
}

/// Alternatives that the selected method marks as giving no gain, in the
/// order they are fetched last.
fn marked_ids(need: &Need) -> impl Iterator<Item = i32> + '_ {
    let tried_last = need.fetch.tried_last;
    need.alternatives
        .iter()
        .copied()
        .enumerate()
        .filter_map(move |(index, id)| {
            (index < u16::BITS as usize && tried_last & (1u16 << index) != 0).then_some(id)
        })
}

/// Design §5.3: one host line says which marked tier the fetch leaves for
/// last. Runs once per planned fetch, never in the run's poll loop.
pub(super) fn note_deferred_marked_tier(
    need: &Need,
    data: Option<&api::game_data::SelectedGameData>,
    chosen: i32,
) {
    if marked_ids(need).any(|id| id == chosen) {
        return;
    }
    let Some(deferred) = marked_ids(need).next() else {
        return;
    };
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Info,
        "best tier {}; {} gives no gain with the current method and is tried last",
        item_name(data, need, chosen),
        item_name(data, need, deferred),
    );
}

pub(crate) fn fetch_ids(need: &Need) -> impl Iterator<Item = i32> + '_ {
    let tried_last = need.fetch.tried_last;
    let is_marked =
        move |index: usize| index < u16::BITS as usize && tried_last & (1u16 << index) != 0;
    let unmarked = need
        .alternatives
        .iter()
        .copied()
        .enumerate()
        .filter_map(move |(index, id)| (!is_marked(index)).then_some(id))
        .chain((!need.alternatives.contains(&need.item)).then_some(need.item));
    unmarked.chain(marked_ids(need))
}

pub(crate) fn tiered_shop_need(need: &Need) -> bool {
    need.sources.contains(SourceSet::SHOP) && !need.alternatives.is_empty()
}

pub(crate) fn item_name(
    data: Option<&api::game_data::SelectedGameData>,
    need: &Need,
    id: i32,
) -> Arc<str> {
    if id == need.item {
        return Arc::clone(&need.name);
    }
    data.and_then(|data| data.item_by_id(id))
        .and_then(|item| item.name.as_deref())
        .map(Arc::from)
        .unwrap_or_else(|| Arc::clone(&need.name))
}

pub(super) fn observation(
    counts: &dyn Counts,
    data: Option<&api::game_data::SelectedGameData>,
    need: &Need,
    index: u8,
    id: i32,
) -> NeedObservation {
    NeedObservation {
        id,
        item: item_name(data, need, id),
        need: need.target,
        pack: present(counts, need, id),
        bank: need
            .sources
            .contains(SourceSet::BANK)
            .then(|| counts.banked(id))
            .flatten(),
        index,
    }
}
