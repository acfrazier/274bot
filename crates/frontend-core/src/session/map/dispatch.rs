//! The map command boundary: how one [`MapRow`] reaches the host and how every
//! admitted member is settled from the result. The row dispatch lives here; the
//! [`super::desk::MapDesk`] custody and the host-facing walk actions it commits live in
//! [`super::desk`].

use api::identity::RequestId;
use nav_planner::tile::Tile;

use crate::command::{FailureKind, OperatorCommand, Rejection, SkipReason};
use crate::models::Models;
use crate::walk_map::{WalkActionError, WalkActionErrorKind, WalkExclude};
use crate::OperatorSession;

use super::super::commands::{Applied, Submitted, Targets};
use super::desk::{MapRow, StagedDebugCommand, StagedMapAction};

impl<Io> OperatorSession<Io> {
    pub(in crate::session) fn map_row<S: crate::surface::SlotSurface<Io = Io>>(
        &mut self,
        row: MapRow,
        targets: Targets<'_>,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        if matches!(targets, Targets::Application) {
            if self.app_admitted(request) {
                self.map_row_for(row, targets, request, &[], surface, submitted);
            }
            return;
        }
        let names = self.admitted_names(request);
        if !names.is_empty() {
            self.map_row_for(row, targets, request, &names, surface, submitted);
        }
        self.release_names(names);
    }

    /// `row` for the admitted `names` (none for an application target).
    fn map_row_for<S: crate::surface::SlotSurface<Io = Io>>(
        &mut self,
        row: MapRow,
        targets: Targets<'_>,
        request: RequestId,
        names: &[String],
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        let application = matches!(targets, Targets::Application);
        let mut models = surface.models();
        if models.map.is_none() {
            let refused =
                Applied::Rejected(Rejection::NoModel, Some("map desk unavailable".into()));
            self.settle_deskless(application, request, command, names, refused, submitted);
            return;
        }
        if application {
            let applied = self.apply_row_application(row, &mut models, names, targets, request);
            self.settle_app(request, command, applied, submitted);
            return;
        }
        self.apply_row_members(row, &mut models, names, targets, request, submitted);
    }

    /// One row's settlement when no map desk is bound: the application settles
    /// once, every admitted member settles with the same refusal.
    fn settle_deskless(
        &mut self,
        application: bool,
        request: RequestId,
        command: OperatorCommand,
        names: &[String],
        refused: Applied,
        submitted: &mut Submitted,
    ) {
        if application {
            self.settle_app(request, command, refused, submitted);
        } else {
            self.settle_all_members(names, request, command, refused, submitted);
        }
    }

    /// Settle every admitted member with the same applied result.
    pub(super) fn settle_all_members(
        &mut self,
        names: &[String],
        request: RequestId,
        command: OperatorCommand,
        applied: Applied,
        submitted: &mut Submitted,
    ) {
        for name in names {
            self.settle_member(request, command, name, applied.clone(), submitted);
        }
    }

    /// One row's per-member settlement across the admitted `names`.
    fn apply_row_members(
        &mut self,
        row: MapRow,
        models: &mut Models<'_>,
        names: &[String],
        targets: Targets<'_>,
        request: RequestId,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        match row {
            MapRow::WalkTo => {
                let Some(desk) = models.map.as_deref_mut() else {
                    return;
                };
                let applied = self.walk_to(desk, names, targets);
                self.settle_all_members(names, request, command, applied, submitted);
            }
            MapRow::GroupWalk => {
                let Some(desk) = models.map.as_deref_mut() else {
                    return;
                };
                let Some(selection) = models.fleet.as_deref().map(crate::FleetModel::marks) else {
                    let refused = Applied::Rejected(
                        Rejection::NoModel,
                        Some("marked rows unavailable".into()),
                    );
                    self.settle_all_members(names, request, command, refused, submitted);
                    return;
                };
                self.group_walk(desk, selection, names, targets, request, submitted);
            }
            MapRow::Teleport => {
                let Some(desk) = models.map.as_deref_mut() else {
                    return;
                };
                let applied = self.teleport(desk, names, targets);
                self.settle_all_members(names, request, command, applied, submitted);
            }
            MapRow::DebugCommand => {
                self.apply_debug_command(models, names, targets, request, command, submitted);
            }
            MapRow::GameInput => {
                let Some(desk) = models.map.as_deref_mut() else {
                    return;
                };
                let applied = self.game_input(desk, names, targets);
                self.settle_all_members(names, request, command, applied, submitted);
            }
            MapRow::OpenDemand | MapRow::ReleaseDemand | MapRow::BakeNow | MapRow::DeclineBake => {
                self.settle_all_members(
                    names,
                    request,
                    command,
                    Applied::Rejected(Rejection::NotApplicable, None),
                    submitted,
                );
            }
        }
    }

    /// A marked DebugCommand send: run the command over every marked profile,
    /// then settle each admitted name from its own result.
    pub(super) fn settle_marked_debug(
        &mut self,
        models: &mut Models<'_>,
        staged: StagedDebugCommand,
        names: &[String],
        request: RequestId,
        command: OperatorCommand,
        submitted: &mut Submitted,
    ) {
        let Some(selection) = models.fleet.as_deref().map(crate::FleetModel::marks) else {
            let refused =
                Applied::Rejected(Rejection::NoModel, Some("marked rows unavailable".into()));
            self.settle_all_members(names, request, command, refused, submitted);
            return;
        };
        let Some(snapshot) = staged.snapshot else {
            self.settle_all_members(
                names,
                request,
                command,
                Applied::Rejected(Rejection::NotStaged, None),
                submitted,
            );
            return;
        };
        let mut results = Vec::new();
        let report = crate::run_marked_command(selection, snapshot, |name| {
            let result = self.debug_command(name, &staged.command);
            results.push((name.to_owned(), result.clone()));
            result
        });
        submitted.set_marked(report);
        for name in names {
            let applied = match results.iter().find(|(row, _)| row == name) {
                Some((_, Ok(()))) => Applied::Done,
                Some((_, Err(error))) => {
                    Applied::Rejected(Rejection::NotApplicable, Some(error.clone()))
                }
                None => Applied::Rejected(Rejection::NotApplicable, None),
            };
            self.settle_member(request, command, name, applied, submitted);
        }
    }

    pub(super) fn confirm_walk(
        &self,
        staged: StagedMapAction,
        name: Option<&str>,
    ) -> Result<Tile, WalkActionError> {
        use host_play::walk_map::{WalkActionOutcome, WalkRequest};

        let play = self.play.as_ref();
        let members = play
            .and_then(|play| play.server_profile())
            .map_or(&host_play::WorldMembersFact::Unknown, |profile| {
                profile.world_members()
            });
        let origin = name.and_then(|name| self.walk_origin(name));
        let state = self.walk_state(name);
        let map_members = state.map_members;
        let bank = name.map_or_else(nav_planner::bank_fetch::BankRows::default, |name| {
            self.bank_rows(name)
        });
        let input = self.walk_risk_input(name);
        let mut command_destination = None;
        let result = WalkRequest {
            slot: name,
            origin,
            destination: staged.destination,
            options: staged.options,
            map_members,
            members,
        }
        .run(|| {
            let command = staged.command.map_err(WalkActionError::into_host)?;
            command_destination = Some(command.destination());
            let play = play.ok_or(host_play::walk_map::ActionError::NoFocus)?;
            let name = name.ok_or(host_play::walk_map::ActionError::NoFocus)?;
            let context = staged.context.to_host();
            self.dispatch_walk(
                play,
                name,
                command,
                &context,
                WalkFacts {
                    state: &state,
                    bank: &bank,
                    input,
                },
            )
        });
        match result {
            Ok(WalkActionOutcome::Walking(_) | WalkActionOutcome::PrerequisiteStarted) => {
                let destination =
                    command_destination.expect("successful map walk consumed a map command");
                if let Some(name) = name {
                    self.frames.clear_step_latch(name);
                }
                let _ = self.frames.take_walk_clear();
                Ok(destination)
            }
            Err(error) => Err(WalkActionError::from_host(error)),
        }
    }

    pub(super) fn confirm_teleport(
        &self,
        staged: StagedMapAction,
        _name: &str,
    ) -> Result<Tile, WalkActionError> {
        let command = staged.command?;
        let destination = command.destination();
        let play = self
            .play
            .as_ref()
            .ok_or_else(|| WalkActionError::from_host(host_play::walk_map::ActionError::NoFocus))?;
        play.map_teleport(command, &staged.context.to_host())
            .map(|()| destination)
            .map_err(WalkActionError::from_host)
    }

    /// Run one staged walk command against the focused slot's snapshot, falling
    /// back to the no-snapshot path when the slot publishes no frame.
    fn dispatch_walk(
        &self,
        play: &host_play::Play,
        name: &str,
        command: host_play::walk_map::MapCommand,
        context: &host_play::walk_map::MapContext,
        facts: WalkFacts<'_>,
    ) -> Result<host_play::walk_map::WalkActionOutcome, host_play::walk_map::ActionError> {
        // Keep status-origin routing when no frame is published; the host
        // still fails closed on gated routes without snapshot context.
        let arms = self.walk_arms();
        let mut command = Some(command);
        self.frames
            .with_snapshot(name, |snapshot| {
                play.map_walk_with_snapshot(
                    command
                        .take()
                        .expect("snapshot dispatch retains its map command"),
                    context,
                    Some(snapshot),
                    host_play::walk_map::MapWalkFacts {
                        state: facts.state,
                        bank: facts.bank,
                        input: facts.input,
                        arms,
                    },
                )
            })
            .unwrap_or_else(|| {
                play.map_walk_with_snapshot(
                    command.expect("missing snapshot leaves the map command available"),
                    context,
                    None,
                    host_play::walk_map::MapWalkFacts {
                        state: facts.state,
                        bank: facts.bank,
                        input: facts.input,
                        arms,
                    },
                )
            })
    }
}

/// The world facts the host reads to run one walk command: the focused slot's
/// world state, its bank rows and the admission risk input.
#[derive(Clone, Copy)]
struct WalkFacts<'a> {
    state: &'a nav_planner::world_state::WorldState,
    bank: &'a nav_planner::bank_fetch::BankRows,
    input: host_play::admission::RiskInput,
}

pub(super) fn preserves_walk_destination(kind: WalkActionErrorKind) -> bool {
    matches!(
        kind,
        WalkActionErrorKind::NoPath | WalkActionErrorKind::SearchIncomplete
    )
}

/// A refused map action's settlement. `no_origin` is the host's reason for a
/// slot with no observed tile (see `OperatorSession::walk_slot_status`).
pub(super) fn walk_action_applied(error: WalkActionError, no_origin: WalkExclude) -> Applied {
    // The host wrote the refusal's detail once (`WalkRequest::run`); the
    // command book keeps the short line the front ends show.
    let shown = || error.brief().publish(&crate::LogTarget::walk(None));
    match error.kind() {
        crate::walk_map::WalkActionErrorKind::NoSelection => {
            Applied::Rejected(Rejection::NotStaged, Some(shown()))
        }
        // A running script stays a skip.
        crate::walk_map::WalkActionErrorKind::RunningScript => {
            Applied::Skipped(SkipReason::WalkExcluded)
        }
        // No observed tile. The host's own reason: `not logged in` when the
        // slot is logged out, `no position yet` when it is in the game
        // without a tile. The command boundary logs its one line.
        crate::walk_map::WalkActionErrorKind::NoOrigin => Applied::Rejected(
            Rejection::NotApplicable,
            Some(no_origin.as_str().to_owned()),
        ),
        crate::walk_map::WalkActionErrorKind::NoFocus
        | crate::walk_map::WalkActionErrorKind::Unauthorized
        | crate::walk_map::WalkActionErrorKind::WrongAction => {
            Applied::Rejected(Rejection::NotApplicable, Some(shown()))
        }
        _ => Applied::Failed(FailureKind::JobFailed, Some(shown())),
    }
}
