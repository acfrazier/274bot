//! Nearest eligible bank selection and the radius test for banking routes.

use super::*;

pub(super) fn within_radius(a: WorldTile, b: WorldTile, radius: f64) -> bool {
    if radius < 0.0 {
        return false;
    }
    let dx = (i64::from(a.x) - i64::from(b.x)) as f64;
    let dz = (i64::from(a.z) - i64::from(b.z)) as f64;
    dx * dx + dz * dz <= radius * radius
}

pub(super) fn nearest_eligible_bank(
    facts: &Arc<NamedBankFacts>,
    preferences: BankPreferences,
    cx: &ActionContext<'_>,
    from: WorldTile,
) -> Option<NamedBank> {
    let snapshot = cx.snapshot();
    let stats = snapshot.stats().map_or(&[][..], |rows| rows.value);
    let quests = snapshot.quest_statuses().map_or(&[][..], |rows| rows.value);
    nearest_eligible_bank_from_rows(facts, preferences, stats, quests, from)
}

pub(super) fn nearest_eligible_bank_from_rows(
    facts: &Arc<NamedBankFacts>,
    preferences: BankPreferences,
    stats: &[api::snapshot::StatView],
    quests: &[api::snapshot::QuestStatusView],
    from: WorldTile,
) -> Option<NamedBank> {
    let selector = BankSelector::new(Arc::clone(facts), preferences);
    select_nearest_eligible_bank(facts.as_ref(), from, |bank| {
        selector.eligible(bank, stats, quests)
    })
}
