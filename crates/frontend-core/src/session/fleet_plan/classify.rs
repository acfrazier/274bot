//! Whether a fleet row is admitted to a planned action, and the settings
//! copy a plan prepares over its frozen targets.

use crate::bot_projection::{BotProjection, LogoutEligibility, StopEligibility};
use crate::fleet_plan::{FleetAction, PlanScope};
use crate::scripts::{ScriptChoice, Scripts};
use crate::selection::MarkedSelection;
use crate::views::{FleetRow, Phase};
use crate::OperatorSession;

/// Whether `row` is admitted to `action` (`Ok(true)` when the action
/// would interrupt its running script), or the skip reason.
pub(super) fn classify<Io>(
    action: FleetAction,
    row: &FleetRow,
    has_card: bool,
    scripts: Option<&Scripts>,
    core: &OperatorSession<Io>,
) -> Result<bool, &'static str> {
    let bot = BotProjection::new(row, scripts, core);
    let active = row.script().is_live();
    match action {
        FleetAction::Start => classify_start(core, row, has_card),
        FleetAction::Stop => classify_stop(&bot),
        FleetAction::Assign | FleetAction::CopySettings => Ok(false),
        FleetAction::AssignRestart => Ok(active),
        FleetAction::Login => classify_login(&bot, row),
        FleetAction::Logout => classify_logout(&bot, active),
        // The relog keeps a running script's run: nothing is interrupted.
        FleetAction::SwitchWorld(world) => classify_switch_world(row, world),
    }
}

/// Whether `row` may Start, and why not.
fn classify_start<Io>(
    core: &OperatorSession<Io>,
    row: &FleetRow,
    has_card: bool,
) -> Result<bool, &'static str> {
    if row.script().is_live() {
        return Err("already active");
    }
    if !has_card && Scripts::assignment_name(core, row.name()).is_none() {
        return Err("no assignment");
    }
    Ok(false)
}

/// Whether `row` may be stopped, and whether stopping interrupts it.
fn classify_stop(bot: &BotProjection<'_>) -> Result<bool, &'static str> {
    match bot.stop_eligibility() {
        StopEligibility::Running => Ok(true),
        StopEligibility::StartQueued => Ok(false),
        StopEligibility::NoScript => Err(StopEligibility::REFUSAL),
    }
}

/// Whether `row` may log in, and why not.
fn classify_login(bot: &BotProjection<'_>, row: &FleetRow) -> Result<bool, &'static str> {
    if bot.in_game() {
        return Err("already logged in");
    }
    let logging_in = row.loaded()
        && matches!(
            row.phase(),
            Phase::Preparing | Phase::Waiting | Phase::Queued | Phase::Connecting | Phase::Loading
        );
    if logging_in {
        return Err("already logging in");
    }
    Ok(false)
}

/// Whether `row` may log out, and why not.
fn classify_logout(bot: &BotProjection<'_>, active: bool) -> Result<bool, &'static str> {
    if bot.logout_eligibility().eligible() {
        Ok(active)
    } else {
        Err(LogoutEligibility::REFUSAL)
    }
}

/// Whether `row` may relog to `world`, and why not.
fn classify_switch_world(row: &FleetRow, world: u16) -> Result<bool, &'static str> {
    match super::super::world_switch::refusal(Some(row), world) {
        Some((_, why)) => Err(why),
        None => Ok(false),
    }
}

/// Prepare the settings copy for the frozen targets: marked copies may
/// assign the card to unassigned targets (named in the prompt); the
/// no-marks scope copies to the shown bots already on the card.
pub(super) fn prepare_copy<Io>(
    core: &OperatorSession<Io>,
    scripts: &mut Scripts,
    source: &str,
    card: &ScriptChoice,
    frozen: &MarkedSelection,
    scope: PlanScope,
) -> Result<(), String> {
    match scope {
        PlanScope::Marked { .. } | PlanScope::One => {
            crate::marked::prepare_apply_settings_marked(frozen, core, scripts, source, card)
                .map(|_| ())
        }
        PlanScope::AllShown => {
            crate::marked::prepare_apply_settings_shown(frozen, core, scripts, source, card)
                .map(|_| ())
        }
    }
}
