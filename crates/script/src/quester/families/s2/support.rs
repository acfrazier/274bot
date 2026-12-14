//! Item resolution, anchors and outcome helpers shared by the compiled s2 families.

use crate::native_bank::{BankItem, BankReceipt};
use crate::quester::compile::{
    CompileContext, CompileError, FamilyReceipt, StepContext, StepOutcome,
};
use api::snapshot::WorldTile;
use std::sync::Arc;
use std::time::Duration;

pub(super) const LOADOUT_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn loadout_observation_wait_detail() -> &'static Arc<str> {
    static DETAIL: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from("Waiting for inventory/equipment observation"));
    &DETAIL
}

impl FamilyReceipt for BankReceipt {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(super) fn item(cx: &CompileContext<'_>, alias: &str) -> Result<BankItem, CompileError> {
    let item = cx
        .selected
        .item_by_alias(alias)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    let name = item
        .name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-obj-name"))?;
    Ok(BankItem {
        id: item.id,
        name: Arc::from(name),
    })
}

/// The id of the item an alias names.
pub(super) fn item_id(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    item(cx, alias).map(|item| item.id)
}

pub(super) fn named_item(cx: &CompileContext<'_>, name: &str) -> Result<BankItem, CompileError> {
    named_item_with_stackable(cx, name).map(|(item, _)| item)
}

pub(super) fn named_item_with_stackable(
    cx: &CompileContext<'_>,
    name: &str,
) -> Result<(BankItem, bool), CompileError> {
    let item = cx
        .selected
        .resolve_item_name(name)
        .filter(|item| !item.is_certificate())
        .ok_or_else(|| CompileError::code("unresolved-loadout-item"))?;
    let display = item
        .name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-loadout-item"))?;
    Ok((
        BankItem {
            id: item.id,
            name: Arc::from(display),
        },
        item.stackable,
    ))
}

pub(super) fn anchor(tile: [i32; 3]) -> WorldTile {
    WorldTile {
        x: tile[0],
        z: tile[1],
        level: tile[2],
    }
}

pub(super) fn done(cx: &StepContext<'_, '_>) -> StepOutcome {
    StepOutcome {
        progress: None,
        evidence: cx.tick.cx.evidence(),
        receipt: None,
    }
}

/// Resolves an authored `at` selector (`"nearest"`, `"quest_bank"`, or omitted)
/// against the quest's compiled bank target.
pub(super) fn resolve_bank_target(
    at: Option<&str>,
    cx: &CompileContext<'_>,
) -> (Option<api::named_banks::NamedBank>, bool) {
    match at {
        Some("nearest") => (None, false),
        Some("quest_bank") => (cx.bank, cx.bank.is_some()),
        _ => (cx.bank, cx.bank_required),
    }
}
