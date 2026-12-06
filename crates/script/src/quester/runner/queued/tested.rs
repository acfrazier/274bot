//! The warning a Path's tested stats raise against the live stats.
use super::*;

/// The warning the Path's tested stats raise against the live stats: the
/// stats it was qualified at that are below their tested level, or unobserved.
pub(super) fn tested_stats_warning(path: &CompiledPath, tick: &NativeTick<'_>) -> Arc<str> {
    match path.tested_stats.as_deref() {
        None => Arc::from("No qualified stats recorded"),
        Some(tested) => {
            let live = tick
                .cx
                .snapshot()
                .stats()
                .map_or(&[][..], |stats| stats.value);
            tested
                .iter()
                .filter_map(|minimum| tested_stat_gap(live, minimum))
                .collect::<Vec<_>>()
                .join("; ")
                .into()
        }
    }
}

/// One tested stat's gap against its live stat, when it has one.
fn tested_stat_gap(
    live_rows: &[api::snapshot::StatView],
    minimum: &api::selected::SkillMinimum,
) -> Option<String> {
    let live = live_rows
        .iter()
        .find(|stat| stat.used && stat.index == i32::from(minimum.skill));
    match live {
        Some(stat) if stat.base >= i32::from(minimum.level) => None,
        Some(stat) => Some(format!(
            "{}: live {} below tested {}",
            stat.name, stat.base, minimum.level
        )),
        None => Some(format!(
            "skill {}: live unobserved, tested {}",
            minimum.skill, minimum.level
        )),
    }
}
