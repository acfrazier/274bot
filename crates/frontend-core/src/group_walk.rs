//! Group walk: one WalkTo destination for every marked bot.
//!
//! The panel picker and the TUI map both call [`walk_marked`], so the marked
//! set, the per-bot origin, eligibility and the bulk report are the same
//! whichever front end asked. The host routes each eligible bot from its own
//! observed tile ([`host_play::Play::map_walk_group`]); a bot that is not
//! logged in, has no position yet or is running a script is skipped with
//! that reason, and a bot the router refuses is reported as failed. A bot
//! that is marked more than once, or whose profile is gone, is still counted
//! once.

use std::collections::HashMap;

use crate::bulk::{BulkOutcome, BulkReport, BulkRow};
use crate::frames::SlotSnapshot;
use crate::selection::{profile_rows, MarkedSelection};
use crate::session::OperatorSession;

use crate::walk_map::{WalkActionError, WalkMap, WalkMapContext};
use host_play::walk_map::{
    ActionError, GroupWalkReport, MapContext, MapWalkPlan, WalkRequest, WalkSlotOutcome,
    WalkSlotOutcomeKind, WalkSlotRequest,
};
use host_play::{WalkArms, WorldMembersFact};

use nav_planner::router::FindOptions;
use nav_planner::tile::Tile;
use nav_planner::WorldState;

const LABEL: &str = "Walk marked";
const DONE: &str = "walking";

/// One bot's inputs to the router, supplied by the front end that owns the
/// per-bot world snapshot.
pub struct WalkInputs {
    state: WorldState,
    /// The bot's bank memory rows ([`host_play::Play::bank_rows`]).
    bank: nav_planner::bank_fetch::BankRows,
    risk_input: host_play::admission::RiskInput,
}

impl WalkInputs {
    /// One bot's router inputs.
    pub fn new(
        state: WorldState,
        bank: nav_planner::bank_fetch::BankRows,
        risk_input: host_play::admission::RiskInput,
    ) -> Self {
        Self {
            state,
            bank,
            risk_input,
        }
    }

    /// The bot's world snapshot.
    pub fn state(&self) -> &WorldState {
        &self.state
    }

    /// The bot's bank memory rows.
    pub fn bank(&self) -> &nav_planner::bank_fetch::BankRows {
        &self.bank
    }

    /// Risk admission input for this bot.
    #[cfg(any(test, feature = "test-support"))]
    pub fn risk_input(&self) -> &host_play::admission::RiskInput {
        &self.risk_input
    }
}

/// The consumed destination plus routing facts staged by the UI.
pub(crate) struct StagedMarkedWalk {
    prepared: Result<(MapContext, MapWalkPlan), ActionError>,
    destination: Option<Tile>,
    options: FindOptions,
}

impl StagedMarkedWalk {
    pub(crate) fn new(
        map: &mut WalkMap,
        context: WalkMapContext,
        options: FindOptions,
        danger_override: bool,
    ) -> Self {
        let destination = map
            .pending()
            .map(|selection| selection.reported_destination());
        let prepared = map
            .confirm_walk_plan(context, options)
            .map(|plan| {
                (
                    context.to_host(),
                    plan.with_danger_override(danger_override),
                )
            })
            .map_err(WalkActionError::into_host);
        Self {
            prepared,
            destination,
            options,
        }
    }

    /// The pending destination as read before it was consumed.
    pub(crate) fn destination(&self) -> Option<Tile> {
        self.destination
    }

    fn with_arms<'a>(self, arms: &'a WalkArms) -> MarkedWalk<'a> {
        MarkedWalk {
            prepared: self.prepared,
            destination: self.destination,
            options: self.options,
            arms,
        }
    }
}

/// The consumed destination plus the routing options that produced it.
pub struct MarkedWalk<'a> {
    /// The consumed map selection with its binding, or why none could be
    /// built (the confirmation was stale, nothing was selected, ...).
    prepared: Result<(MapContext, MapWalkPlan), ActionError>,
    /// The pending destination as read before it was consumed, for the
    /// per-bot receipts of a refused request.
    destination: Option<Tile>,
    options: FindOptions,
    arms: &'a WalkArms,
}

impl<'a> MarkedWalk<'a> {
    /// The consumed map selection with its binding, or why none could be built.
    pub fn prepared(&self) -> Result<&(MapContext, MapWalkPlan), &ActionError> {
        self.prepared.as_ref()
    }

    /// The pending destination as read before it was consumed.
    pub fn destination(&self) -> Option<Tile> {
        self.destination
    }

    /// Routing options that produced the destination.
    pub fn options(&self) -> &FindOptions {
        &self.options
    }

    /// Live walk arms for the marked bots.
    pub fn arms(&self) -> &'a WalkArms {
        self.arms
    }
}

/// A report for a click with nothing marked.
pub fn none_marked() -> BulkReport {
    BulkReport::none_marked(LABEL, DONE)
}

/// Walk every marked bot to one destination. `inputs` supplies each bot's
/// own world state and bank list. Front ends check
/// [`MarkedSelection::is_empty`] before they consume the map selection.
///
/// "Done" in the report means the route is armed, not that the bot arrived.
pub(crate) fn walk_marked<Io>(
    selection: &MarkedSelection,
    core: &OperatorSession<Io>,
    walk: MarkedWalk<'_>,
    inputs: impl FnMut(&str) -> WalkInputs,
) -> BulkReport {
    let mut rows = Vec::with_capacity(selection.len());
    let names = marked_walk_names(selection, core, &mut rows);

    let play = core.play();
    let profile = play.and_then(|play| play.server_profile());
    let members = profile
        .as_ref()
        .map_or(&WorldMembersFact::Unknown, |p| p.world_members());
    let refuse = |error: ActionError, mut rows: Vec<BulkRow>| {
        WalkRequest::refuse_group(
            play,
            &names,
            walk.destination,
            walk.options,
            members,
            error.clone(),
        );
        rows.extend(refused_rows(&names, &error));
        // `refuse_group` wrote each bot's detail once; the report carries
        // the summary.
        BulkReport::new(LABEL, DONE, rows, Some(error.summary().into_owned())).with_detail_logged()
    };
    let (context, plan) = match walk.prepared {
        Ok(prepared) => prepared,
        Err(error) => return refuse(error, rows),
    };
    let Some(play) = play else {
        return refuse(ActionError::NoFocus, rows);
    };

    let bots = collect_walk_bots(&names, inputs);
    let report = core.frames().with_snapshots(|snapshots| {
        let requests = slot_requests(&names, &bots, snapshots);
        play.map_walk_group(plan, &context, &requests, walk.arms)
    });
    settle_walk_latches(core, &report);
    extend_walk_rows(report, &mut rows);
    BulkReport::new(LABEL, DONE, rows, None).with_detail_logged()
}

/// One failed row per marked name, carrying the refusal's short reason.
fn refused_rows(names: &[String], error: &ActionError) -> Vec<BulkRow> {
    names
        .iter()
        .map(|name| BulkRow::new(name, BulkOutcome::failed(error.short())))
        .collect()
}

/// Each marked name's world inputs, in name order.
fn collect_walk_bots(
    names: &[String],
    mut inputs: impl FnMut(&str) -> WalkInputs,
) -> Vec<WalkInputs> {
    names.iter().map(|name| inputs(name)).collect()
}

/// Fold the router's per-bot outcomes into the report rows.
fn extend_walk_rows(report: GroupWalkReport, rows: &mut Vec<BulkRow>) {
    let legacy_zones_unavailable = report.legacy_zones_unavailable;
    rows.extend(
        report
            .outcomes
            .into_iter()
            .enumerate()
            .map(|(index, outcome)| walk_outcome_row(outcome, index, legacy_zones_unavailable)),
    );
}

/// The marked profiles' names in sort order; a marked profile the vault
/// lacks becomes a skipped row instead of a name.
fn marked_walk_names<Io>(
    selection: &MarkedSelection,
    core: &OperatorSession<Io>,
    rows: &mut Vec<BulkRow>,
) -> Vec<String> {
    let profiles = profile_rows(core);
    let mut names: Vec<String> = Vec::with_capacity(selection.len());
    for identity in selection.iter() {
        match profiles.iter().find(|(_, id)| *id == identity) {
            Some((name, _)) if !names.contains(name) => names.push(name.clone()),
            Some(_) => {}
            None => rows.push(BulkRow::new(
                format!("profile#{}", identity.raw()),
                BulkOutcome::skipped("profile unavailable"),
            )),
        }
    }
    names.sort();
    names
}

/// One router request per marked bot, borrowing each bot's published
/// snapshot when it has one.
fn slot_requests<'a>(
    names: &'a [String],
    bots: &'a [WalkInputs],
    snapshots: &'a HashMap<String, SlotSnapshot>,
) -> Vec<WalkSlotRequest<'a>> {
    names
        .iter()
        .zip(bots)
        .map(|(name, bot)| slot_request(name, bot, snapshots))
        .collect()
}

/// One bot's router request, borrowing its published snapshot when it has
/// one.
fn slot_request<'a>(
    name: &'a str,
    bot: &'a WalkInputs,
    snapshots: &'a HashMap<String, SlotSnapshot>,
) -> WalkSlotRequest<'a> {
    WalkSlotRequest {
        name,
        snapshot: snapshots.get(name).map(|slot| &slot.snapshot),
        state: &bot.state,
        bank: &bot.bank,
        risk_input: bot.risk_input,
    }
}

/// Clear the step latch of every bot whose route is armed, and take the
/// walk-clear once when any bot is walking.
fn settle_walk_latches<Io>(core: &OperatorSession<Io>, report: &GroupWalkReport) {
    let mut walking = false;
    for outcome in &report.outcomes {
        if matches!(
            &outcome.kind,
            WalkSlotOutcomeKind::Walking | WalkSlotOutcomeKind::PrerequisiteStarted
        ) {
            core.frames().clear_step_latch(&outcome.name);
            walking = true;
        }
    }
    if walking {
        let _ = core.frames().take_walk_clear();
    }
}

/// One marked bot's row: its outcome, the host's whole refusal text when
/// the host did not log it, and the legacy-grid zone note on the first row.
fn walk_outcome_row(
    outcome: WalkSlotOutcome,
    index: usize,
    legacy_zones_unavailable: bool,
) -> BulkRow {
    let reason = outcome.kind.reason().unwrap_or("not eligible");
    let (result, detail) = match outcome.kind {
        WalkSlotOutcomeKind::Walking | WalkSlotOutcomeKind::PrerequisiteStarted => {
            (BulkOutcome::DONE, None)
        }
        WalkSlotOutcomeKind::Excluded(_) => (BulkOutcome::skipped(reason), None),
        // The host logged the whole refusal once for this bot
        // (`WalkRequest::run`); the row keeps the summary.
        WalkSlotOutcomeKind::Failed(
            error @ (ActionError::BlockedByZones { .. } | ActionError::RiskRefused { .. }),
        ) => (
            BulkOutcome::failed(reason),
            Some(error.summary().into_owned()),
        ),
        WalkSlotOutcomeKind::Failed(_) => (BulkOutcome::failed(reason), None),
    };
    let row = BulkRow::new(outcome.name, result);
    match detail {
        Some(detail) => row.with_detail(detail),
        None if legacy_zones_unavailable && index == 0 => {
            row.with_detail("zones: unavailable (legacy grid pack)")
        }
        None => row,
    }
}

impl<Io> OperatorSession<Io> {
    /// Consume one map destination and walk every marked profile using its
    /// own observed world state, bank rows, and risk inputs.
    pub(crate) fn confirm_marked_walk(
        &self,
        selection: &MarkedSelection,
        walk: StagedMarkedWalk,
    ) -> BulkReport {
        walk_marked(selection, self, walk.with_arms(self.walk_arms()), |name| {
            WalkInputs::new(
                self.walk_state(Some(name)),
                self.bank_rows(name),
                self.walk_risk_input(Some(name)),
            )
        })
    }
}
