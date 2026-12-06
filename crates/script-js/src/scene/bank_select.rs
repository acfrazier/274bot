//! Local selected-bank catalog queries. Reachable selection runs in the native
//! seat and delegates its route costs to the bounded host bank-pick service.
use crate::scene::observed;
use api::named_banks::{BankPreferences, NamedBank, NamedBankFacts};
use api::snapshot::WorldTile;
use script::native_bank::bank_value;
use script::native_bank::{air_distance_squared, nearest_eligible_bank};
use serde::Deserialize;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

thread_local! {
    static BANKS: RefCell<Arc<NamedBankFacts>> = RefCell::new(Arc::new(NamedBankFacts::empty()));
    static PREFERENCES: Cell<BankPreferences> = Cell::default();
}

pub(crate) fn install(facts: Arc<NamedBankFacts>) {
    BANKS.with(|banks| *banks.borrow_mut() = facts);
}

pub(crate) fn settings(bag: &serde_json::Map<String, Value>) {
    PREFERENCES.set(BankPreferences {
        use_mage_bank: bag
            .get("useMageBank")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        use_zanaris_bank: bag
            .get("useZanarisBank")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    });
}

pub(crate) fn banks() -> Vec<NamedBank> {
    BANKS.with(|banks| banks.borrow().banks().to_vec())
}
/// Resolve one selected catalog bank without allocating the full bank list.
pub(crate) fn bank_tile(name: &str) -> Option<WorldTile> {
    BANKS.with(|banks| tile_of(&banks.borrow(), name))
}

fn tile_of(facts: &NamedBankFacts, name: &str) -> Option<WorldTile> {
    facts
        .banks()
        .iter()
        .find(|bank| bank.name == name)
        .map(|bank| bank.tile)
}

fn eligible(bank: &NamedBank, preferences: BankPreferences) -> bool {
    observed::with(|scene| eligible_in(bank, scene, preferences))
}

fn eligible_in(bank: &NamedBank, scene: &observed::Scene, preferences: BankPreferences) -> bool {
    let view = scene.since_login();
    bank.eligible(
        |id| fishing_base(view, id),
        |name| quest_complete(view, name),
        preferences,
    )
}

/// The posted fishing base level, the one skill the bank rules read.
fn fishing_base(view: observed::Lens<'_>, id: i32) -> Option<i32> {
    if id != 10 {
        return None;
    }
    view.stats()?.fishing.map(|skill| skill.base)
}

fn quest_complete(view: observed::Lens<'_>, name: &str) -> bool {
    matches!(view.quest_statuses(), Some(observed::QuestTab::Bound(rows))
        if rows.iter().any(|row| row.name.as_ref() == name && row.status.as_ref() == "complete"))
}

pub(crate) fn unlocked(name: &str, tile: WorldTile) -> bool {
    BANKS.with(|banks| unlocked_in(&banks.borrow(), name, tile))
}

fn unlocked_in(facts: &NamedBankFacts, name: &str, tile: WorldTile) -> bool {
    facts
        .banks()
        .iter()
        .any(|bank| bank.name == name && bank.tile == tile && eligible(bank, PREFERENCES.get()))
}

/// Frozen `bankUnlocked(bank)` (`api/bank/BankLocations.ts:145-164`) for a
/// roster bank, under the account facts and preferences Rust holds.
pub(crate) fn bank_unlocked(bank: &NamedBank) -> bool {
    eligible(bank, PREFERENCES.get())
}

/// Frozen `lockedBankAt`: the first same-plane bank within Chebyshev radius
/// 14 whose account requirements are not met.
pub(crate) fn locked_bank_at(tile: WorldTile) -> Value {
    BANKS.with(|banks| locked_bank_in(&banks.borrow(), tile))
}

fn locked_bank_in(facts: &NamedBankFacts, tile: WorldTile) -> Value {
    facts
        .banks()
        .iter()
        .find(|bank| {
            within_locked_bank_radius(bank.tile, tile) && !eligible(bank, PREFERENCES.get())
        })
        .map(bank_value)
        .unwrap_or(Value::Null)
}

fn within_locked_bank_radius(bank: WorldTile, tile: WorldTile) -> bool {
    let dx = (i64::from(bank.x) - i64::from(tile.x)).abs();
    let dz = (i64::from(bank.z) - i64::from(tile.z)).abs();
    bank.level == tile.level && dx.max(dz) <= 14
}

pub(crate) fn selected_bank(index: i32) -> Option<NamedBank> {
    BANKS.with(|banks| selected_in(&banks.borrow(), index))
}

fn selected_in(facts: &NamedBankFacts, index: i32) -> Option<NamedBank> {
    usize::try_from(index)
        .ok()
        .and_then(|index| facts.banks().get(index).copied())
}

pub(crate) fn selected(index: i32) -> Value {
    selected_bank(index)
        .as_ref()
        .map(bank_value)
        .unwrap_or(Value::Null)
}

pub(crate) fn nearest_bank(from: WorldTile) -> Option<NamedBank> {
    BANKS.with(|banks| nearest_in(&banks.borrow(), from, PREFERENCES.get()))
}

fn nearest_in(
    facts: &NamedBankFacts,
    from: WorldTile,
    preferences: BankPreferences,
) -> Option<NamedBank> {
    nearest_eligible_bank(facts, from, |bank| eligible(bank, preferences))
}

pub(crate) fn nearest(from: WorldTile) -> Value {
    nearest_bank(from)
        .as_ref()
        .map(bank_value)
        .unwrap_or(Value::Null)
}

pub(crate) fn ranked(from: WorldTile) -> Vec<NamedBank> {
    let mut banks = banks();
    banks.retain(|bank| eligible(bank, PREFERENCES.get()));
    banks.sort_by_key(|bank| air_distance_squared(from, bank.air_tile()));
    banks
}

#[derive(Deserialize)]
pub(crate) struct FromTile {
    pub x: i32,
    pub z: i32,
    #[serde(default)]
    pub level: i32,
}
