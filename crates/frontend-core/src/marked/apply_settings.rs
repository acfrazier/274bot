//! Freezing *Apply focused bot's settings* and the no-marks fleet copy:
//! prepare the parameters one focused bot holds for a card, narrow them to the
//! marked (or shown) rows, and refuse a scope with no target to copy to.

use super::{resolve, Resolved};
use crate::scripts::{CompiledCardId, ScriptChoice, Scripts, SyncScope};
use crate::selection::MarkedSelection;
use crate::session::OperatorSession;

/// Freeze *Apply focused bot's settings to marked* for `card`: the parameters
/// `source` (the focused bot) holds for the card, and the marked bots that
/// would take them (already on the card, or unassigned — Apply assigns the
/// card, and the confirmation names that assignment). Unmarked bots are never
/// targets and are only counted; every marked row that cannot take the copy
/// is named with its reason. Read-only (`core` is borrowed shared): nothing
/// is written or migrated until [`Scripts::apply_settings_sync`]; a scope
/// with no marked target to copy to is refused instead of prepared.
pub fn prepare_apply_settings_marked<'a, Io>(
    selection: &MarkedSelection,
    core: &OperatorSession<Io>,
    scripts: &'a mut Scripts,
    source: &str,
    choice: &ScriptChoice,
) -> Result<&'a SyncScope, String> {
    let card = choice.as_script();
    const LABEL: &str = "Apply to marked";
    scripts.clear_prepared_settings_sync();
    if selection.is_empty() {
        return Err(format!("{LABEL}: mark fleet rows first"));
    }
    match card {
        script::ScriptSel::Compiled(id) => {
            scripts.prepare_compiled_settings_sync(
                core,
                source,
                CompiledCardId::from_script(*id),
                None,
            )?;
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        script::ScriptSel::Loaded(card_source, lookup) => {
            let (name, path) = loaded_card_target(scripts, choice, lookup, LABEL)?;
            scripts.prepare_settings_sync(
                core,
                source,
                crate::scripts::CardSource::from_script(*card_source),
                &name,
                &path,
            );
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        script::ScriptSel::Loaded(..) => {
            return Err(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            );
        }
    }
    let Resolved { names, gone } = resolve(selection, core);
    scripts.restrict_prepared_settings_sync(&names, gone);
    let refusal = scripts
        .prepared_settings_sync()
        .and_then(|scope| no_marked_target_refusal(scope, source, LABEL));
    if let Some(refusal) = refusal {
        scripts.clear_prepared_settings_sync();
        return Err(refusal);
    }
    scripts
        .prepared_settings_sync()
        .ok_or_else(|| format!("{LABEL}: nothing prepared"))
}

/// The settings name and path of the loaded card `choice` picks: a JS card,
/// an imported Luau file or a shipped Luau script, as the fleet lists them.
#[cfg(any(feature = "js", feature = "luau"))]
fn loaded_card_target(
    scripts: &Scripts,
    choice: &ScriptChoice,
    lookup: &str,
    label: &str,
) -> Result<(String, std::path::PathBuf), String> {
    let card = scripts
        .browse_card(choice)
        .ok_or_else(|| format!("{label}: unavailable: {lookup}"))?;
    let name = if card.kind() == crate::scripts::CardRuntime::Luau {
        lookup
    } else {
        card.name()
    }
    .to_owned();
    let path = card
        .settings_path()
        .ok_or_else(|| format!("{label}: unavailable: {lookup}"))?
        .to_path_buf();
    Ok((name, path))
}

/// The refusal for a prepared scope with no marked bot to copy to: why every
/// marked row was skipped, named one by one. `None` when the scope has a target.
fn no_marked_target_refusal(scope: &SyncScope, source: &str, label: &str) -> Option<String> {
    if !scope.targets.is_empty() {
        return None;
    }
    let why = if scope.skipped.is_empty() {
        "the only marked bot is the source".to_string()
    } else {
        scope
            .skipped
            .iter()
            .map(|(name, reason)| format!("{name}: {reason}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(format!(
        "{label}: no marked bot on {} to copy {source}'s settings to ({why})",
        scope.card_name
    ))
}

/// Prepare copying `source`'s settings for `card` to the frozen loaded
/// shown rows of a no-marks fleet copy (`shown`). As the wall-wide copy, an
/// unassigned bot is skipped, never assigned.
pub fn prepare_apply_settings_shown<'a, Io>(
    shown: &MarkedSelection,
    core: &OperatorSession<Io>,
    scripts: &'a mut Scripts,
    source: &str,
    choice: &ScriptChoice,
) -> Result<&'a SyncScope, String> {
    let card = choice.as_script();
    const LABEL: &str = "Copy settings";
    scripts.clear_prepared_settings_sync();
    match card {
        script::ScriptSel::Compiled(id) => {
            scripts.prepare_compiled_settings_sync(
                core,
                source,
                CompiledCardId::from_script(*id),
                None,
            )?;
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        script::ScriptSel::Loaded(card_source, lookup) => {
            let (name, path) = loaded_card_target(scripts, choice, lookup, LABEL)?;
            scripts.prepare_settings_sync(
                core,
                source,
                crate::scripts::CardSource::from_script(*card_source),
                &name,
                &path,
            );
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        script::ScriptSel::Loaded(..) => {
            return Err(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            );
        }
    }
    let Resolved { names, .. } = resolve(shown, core);
    scripts.restrict_prepared_settings_sync_to_shown(&names);
    let empty = scripts
        .prepared_settings_sync()
        .is_some_and(|scope| scope.targets.is_empty());
    if empty {
        scripts.clear_prepared_settings_sync();
        return Err(format!(
            "{LABEL}: no shown bot on this card to copy {source}'s settings to"
        ));
    }
    scripts
        .prepared_settings_sync()
        .ok_or_else(|| format!("{LABEL}: nothing prepared"))
}
