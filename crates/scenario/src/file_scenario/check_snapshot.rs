//! The snapshot-only checks: proof predicates and marks read against the
//! current game state.

use api::game_data::SelectedGameData;
use api::snapshot::GameSnapshot;

use crate::file_journal::{FileJournal, MarkData};
use crate::PredicateContext;

use super::check::FileCheck;
use super::container::{Amount, Container, Item};
use super::journal_check::{mark_slots, JournalRead};

impl FileCheck {
    pub(super) fn check_snapshot(
        &self,
        snapshot: &GameSnapshot,
        selected: &SelectedGameData,
        journal: &FileJournal,
        session: u64,
    ) -> Result<bool, String> {
        let mark = |id| journal.get_mark(id, session);
        let result = match self {
            Self::Native(proof) => proof.check(snapshot, None),
            Self::Named(gate) => gate.check(PredicateContext::snapshot_only(snapshot)),
            Self::ActionSent(id) => journal.action_sent(*id, session)?,
            Self::ExactTile {
                x,
                z,
                level,
                radius,
            } => snapshot.tile().is_some_and(|(a, b, c)| {
                c == *level && (a - x).abs().max((b - z).abs()) <= *radius
            }),
            Self::TileUnchanged(id) => mark(*id)?
                .tile
                .is_some_and(|tile| snapshot.tile() == Some(tile)),
            Self::Stat {
                skill,
                base,
                effective,
                xp,
            } => stat_matches(
                snapshot,
                *skill,
                base.as_ref(),
                effective.as_ref(),
                xp.as_ref(),
            ),
            Self::XpSince {
                skill,
                mark: id,
                amount,
            } => xp_since_matches(snapshot, journal, *id, session, *skill, amount)?,
            Self::Item {
                item,
                container,
                since,
                amount,
            } => item_matches(
                JournalRead {
                    snapshot,
                    journal,
                    session,
                },
                selected,
                item,
                *container,
                *since,
                amount,
            )?,
            Self::ContainerUnchanged { container, since } => {
                let before = mark_slots(mark(*since)?, *container)?;
                container.slots(snapshot).is_some_and(|now| now == *before)
            }
            _ => false,
        };
        Ok(result)
    }
}

fn stat_matches(
    snapshot: &GameSnapshot,
    skill: i32,
    base: Option<&Amount>,
    effective: Option<&Amount>,
    xp: Option<&Amount>,
) -> bool {
    let Some(stat) = stat_row(snapshot, skill) else {
        return false;
    };
    base.is_none_or(|amount| amount.matches(i64::from(stat.base)))
        && effective.is_none_or(|amount| amount.matches(i64::from(stat.effective)))
        && xp.is_none_or(|amount| amount.matches(i64::from(stat.xp)))
}

fn stat_row(snapshot: &GameSnapshot, index: i32) -> Option<&api::snapshot::StatView> {
    snapshot.stats().iter().find(|stat| stat.index == index)
}

fn xp_since_matches(
    snapshot: &GameSnapshot,
    journal: &FileJournal,
    mark_id: u64,
    session: u64,
    skill: i32,
    amount: &Amount,
) -> Result<bool, String> {
    let before = journal
        .get_mark(mark_id, session)?
        .xp
        .iter()
        .find(|(index, _)| index == &skill)
        .ok_or("mark has no observed skill")?
        .1;
    Ok(stat_row(snapshot, skill)
        .is_some_and(|stat| amount.matches(i64::from(stat.xp) - i64::from(before))))
}

fn item_matches(
    read: JournalRead<'_>,
    selected: &SelectedGameData,
    item: &Item,
    container: Container,
    since: Option<u64>,
    amount: &Amount,
) -> Result<bool, String> {
    let id = item_id(item, selected)?;
    let before = if let Some(handle) = since {
        mark_count(read.journal.get_mark(handle, read.session)?, container, id)?
    } else {
        0
    };
    Ok(container
        .total(read.snapshot, id)
        .is_some_and(|count| amount.matches(count - before)))
}

fn item_id(item: &Item, selected: &SelectedGameData) -> Result<i32, String> {
    match item {
        Item::Id(id) => Ok(*id),
        Item::Alias(alias) => selected
            .item_by_alias(alias)
            .ok_or_else(|| format!("unknown item {alias:?}"))
            .map(|item| item.id),
    }
}

fn mark_count(mark: &MarkData, container: Container, id: i32) -> Result<i64, String> {
    Ok(mark_slots(mark, container)?
        .iter()
        .filter(|(_, object, _)| *object == id)
        .map(|(_, _, count)| i64::from(*count))
        .sum())
}
