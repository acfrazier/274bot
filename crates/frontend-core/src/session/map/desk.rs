//! Map, demand and game-input custody lent to one command dispatch: the
//! [`MapRow`] seam, the staged actions a UI prepares, the [`MapDesk`] that
//! holds them, and the command-boundary methods that commit a row to the host
//! and settle every admitted member.

use crate::command::MapCommand;
use api::identity::{RequestId, Settlement};
use nav_planner::router::FindOptions;
use nav_planner::tile::Tile;

use crate::command::{
    CommandFailure, Completion, FailureKind, OperatorCommand, Rejection, SkipReason, Subject,
};
use crate::launch::BoundProfile;
use crate::map_bake::MapBakeGate;
use crate::models::Models;
use crate::surface::{InputEv, InputSender};
use crate::walk_map::{
    WalkActionError, WalkActionKind, WalkMap, WalkMapContext, WalkMapDemand, WalkMapDemandHandle,
    WalkMapJobState,
};
use crate::OperatorSession;

use super::super::commands::{Applied, Submitted, Targets};
use super::dispatch::{preserves_walk_destination, walk_action_applied};
use super::game_input::{GameInputEvent, GameInputQueue};

/// One map, movement or game-input row of the command seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MapRow {
    WalkTo,
    GroupWalk,
    Teleport,
    DebugCommand,
    GameInput,
    OpenDemand,
    ReleaseDemand,
    BakeNow,
    DeclineBake,
}

impl MapRow {
    pub(crate) fn command(self) -> OperatorCommand {
        use OperatorCommand as C;
        match self {
            Self::WalkTo => C::Map(MapCommand::WalkTo),
            Self::GroupWalk => C::Map(MapCommand::GroupWalk),
            Self::Teleport => C::Map(MapCommand::Teleport),
            Self::DebugCommand => C::Map(MapCommand::DebugCommand),
            Self::GameInput => C::Map(MapCommand::GameInput),
            Self::OpenDemand => C::Map(MapCommand::OpenMapDemand),
            Self::ReleaseDemand => C::Map(MapCommand::ReleaseMapDemand),
            Self::BakeNow => C::Map(MapCommand::BakeMapNow),
            Self::DeclineBake => C::Map(MapCommand::DeclineMapBake),
        }
    }
}

pub(super) struct StagedMapAction {
    pub(super) context: WalkMapContext,
    pub(super) command: Result<host::walk_map::MapCommand, WalkActionError>,
    pub(super) destination: Option<Tile>,
    pub(super) options: FindOptions,
}

pub(super) struct StagedDebugCommand {
    pub(super) command: String,
    pub(super) snapshot: Option<Vec<(crate::selection::ProfileIdentity, String)>>,
    /// A command the front end's own controls issue (the rail cheat
    /// buttons), sent as the host's internal cheat rather than as typed
    /// operator text.
    pub(super) internal: bool,
}

pub(super) struct StagedMapDemand {
    pub(super) profile: BoundProfile,
    pub(super) demand: WalkMapDemand,
}

/// Map, demand and game-input custody lent to one command dispatch.
///
/// The UI may stage inputs through the public staging methods; only this
/// module commits them to the host.
#[derive(Default)]
pub struct MapDesk {
    walk_dest: Option<Tile>,
    map_demand: Option<WalkMapDemandHandle>,
    demand_kind: Option<WalkMapDemand>,
    bake_gate: MapBakeGate,
    walk: Option<StagedMapAction>,
    group_walk: Option<crate::group_walk::StagedMarkedWalk>,
    teleport: Option<StagedMapAction>,
    debug_command: Option<StagedDebugCommand>,
    staged_demand: Option<StagedMapDemand>,
    staged_bake_profile: Option<BoundProfile>,
    pending_demand: Vec<RequestId>,
    input_sender: Option<InputSender>,
    game_input: GameInputQueue,
}

impl MapDesk {
    /// An empty map desk with the remembered terrain-bake choice.
    pub fn new(choice: crate::MapBakeChoice) -> Self {
        Self {
            bake_gate: MapBakeGate::new(choice),
            ..Self::default()
        }
    }
    /// The accepted WalkTo destination, when a route is armed.
    pub fn walk_dest(&self) -> Option<Tile> {
        self.walk_dest
    }

    /// Seed the route projection in front-end tests without running a WalkTo command.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_walk_dest_for_test(&mut self, destination: Option<Tile>) {
        self.walk_dest = destination;
    }

    /// Clear the route projection when its owning slot lifetime ends.
    pub fn clear_walk_dest(&mut self) {
        self.walk_dest = None;
    }

    /// The held map-cache demand, if one is open.
    pub fn map_demand(&self) -> Option<&WalkMapDemandHandle> {
        self.map_demand.as_ref()
    }

    /// The kind of the held map-cache demand.
    pub fn demand_kind(&self) -> Option<WalkMapDemand> {
        self.demand_kind
    }

    /// Whether a map demand or its owner settlement still needs releasing.
    pub fn needs_release(&self) -> bool {
        self.map_demand.is_some() || !self.pending_demand.is_empty()
    }

    /// The per-process terrain-bake consent gate.
    pub fn bake_gate(&self) -> &MapBakeGate {
        &self.bake_gate
    }

    pub(crate) fn bake_gate_mut(&mut self) -> &mut MapBakeGate {
        &mut self.bake_gate
    }

    /// Adopt the initial saved bake choice without submitting another write.
    pub fn adopt_bake_choice(&mut self, choice: crate::MapBakeChoice) {
        self.bake_gate.set_choice(choice);
    }

    /// Note that an adopt-only image demand settled without terrain.
    pub fn note_ready_without_terrain(&mut self, demand: WalkMapDemand) {
        self.bake_gate.note_ready_without_terrain(demand);
    }

    /// Stage one focused routed walk. This consumes only the UI's pending
    /// selection; host routing remains inside the command dispatch.
    pub fn stage_walk_to(
        &mut self,
        map: &mut WalkMap,
        context: WalkMapContext,
        origin: Option<Tile>,
        options: FindOptions,
        danger_override: bool,
    ) {
        self.clear_map_confirmation();
        let destination = map
            .pending()
            .map(|selection| selection.reported_destination());
        self.walk = Some(StagedMapAction {
            context,
            command: map
                .confirm(WalkActionKind::Walk, context, origin, options)
                .map(|command| command.with_danger_override(danger_override)),
            destination,
            options,
        });
    }

    /// Stage one marked routed walk without asking the host to route yet.
    pub fn stage_group_walk(
        &mut self,
        map: &mut WalkMap,
        context: WalkMapContext,
        options: FindOptions,
        danger_override: bool,
    ) {
        self.clear_map_confirmation();
        self.group_walk = Some(crate::group_walk::StagedMarkedWalk::new(
            map,
            context,
            options,
            danger_override,
        ));
    }

    /// Stage one focused debug teleport.
    pub fn stage_teleport(
        &mut self,
        map: &mut WalkMap,
        context: WalkMapContext,
        origin: Option<Tile>,
        options: FindOptions,
    ) {
        self.clear_map_confirmation();
        let destination = map
            .pending()
            .map(|selection| selection.reported_destination());
        self.teleport = Some(StagedMapAction {
            context,
            command: map.confirm(WalkActionKind::Teleport, context, origin, options),
            destination,
            options,
        });
    }

    /// Stage the profile and demand kind for OpenMapDemand.
    pub fn stage_open_demand(&mut self, profile: BoundProfile, demand: WalkMapDemand) {
        self.staged_demand = Some(StagedMapDemand { profile, demand });
    }

    /// Stage the bound profile for BakeMapNow.
    pub fn stage_bake_now(&mut self, profile: BoundProfile) {
        self.staged_bake_profile = Some(profile);
    }

    /// Stage command text and, for marked sends, the frozen identity/name
    /// snapshot used to account for rows that disappear during admission.
    pub fn stage_debug_command(
        &mut self,
        command: &str,
        snapshot: Option<Vec<(crate::ProfileIdentity, String)>>,
    ) {
        self.debug_command = Some(StagedDebugCommand {
            command: command.to_owned(),
            snapshot,
            internal: false,
        });
    }

    /// Stage a command a front-end control issues (the panel's rail cheat
    /// buttons) for the next DebugCommand on one profile.
    pub fn stage_internal_debug_command(&mut self, command: &str) {
        self.debug_command = Some(StagedDebugCommand {
            command: command.to_owned(),
            snapshot: None,
            internal: true,
        });
    }

    /// Begin one panel capture frame; input is submitted once after capture.
    pub fn begin_game_input_frame(&mut self) {
        self.game_input.clear();
    }

    /// Stage one input event for dispatch in the current frame.
    pub fn stage_game_input(&mut self, event: GameInputEvent) -> bool {
        self.game_input.push(event)
    }

    /// Stage one captured event for the sender that received its press.
    ///
    /// The selected input sender can change before the frame is submitted.
    /// This method keeps the event bound to the original recipient.
    pub fn stage_captured_input_to(&mut self, sender: &InputSender, event: InputEv) -> bool {
        self.game_input
            .push_to(GameInputEvent::Captured(event), sender)
    }

    /// Whether the current frame has input or overflow state to submit.
    pub fn has_staged_game_input(&self) -> bool {
        !self.game_input.is_empty()
    }

    /// Connect the panel capture channel, or detach it when capture ends.
    pub fn set_input_sender(&mut self, sender: Option<InputSender>) {
        self.input_sender = sender;
    }

    /// Whether the panel's focused-slot capture channel is attached.
    pub fn input_connected(&self) -> bool {
        self.input_sender.is_some()
    }

    /// Duplicate the current capture sender for a press-time recipient.
    pub fn duplicate_input_sender(&self) -> Option<InputSender> {
        self.input_sender.as_ref().map(InputSender::duplicate)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn staged_game_input_for_test(&self) -> Vec<(GameInputEvent, Option<&InputSender>)> {
        self.game_input
            .iter()
            .map(|staged| (staged.event, staged.sender.as_ref()))
            .collect()
    }

    fn clear_map_confirmation(&mut self) {
        self.walk = None;
        self.group_walk = None;
        self.teleport = None;
    }
}

impl<Io> OperatorSession<Io> {
    /// The one settlement an application-scoped row produces.
    pub(super) fn apply_row_application(
        &mut self,
        row: MapRow,
        models: &mut Models<'_>,
        names: &[String],
        targets: Targets<'_>,
        request: RequestId,
    ) -> Applied {
        let Some(desk) = models.map.as_deref_mut() else {
            return Applied::Rejected(Rejection::NoModel, None);
        };
        match row {
            MapRow::OpenDemand => self.open_map_demand(desk, request),
            MapRow::ReleaseDemand => {
                if desk.needs_release() {
                    self.release_map_demand(desk);
                    Applied::Done
                } else {
                    Applied::Skipped(SkipReason::NotReady)
                }
            }
            MapRow::BakeNow => self.bake_map_now(desk, request),
            MapRow::DeclineBake => {
                if desk.bake_gate.prompt() == crate::MapBakePrompt::Asking {
                    desk.bake_gate.decline();
                    Applied::Done
                } else {
                    Applied::Rejected(
                        Rejection::NotApplicable,
                        Some("map bake prompt is not asking".into()),
                    )
                }
            }
            MapRow::WalkTo => self.walk_to(desk, names, targets),
            MapRow::GroupWalk | MapRow::Teleport | MapRow::DebugCommand | MapRow::GameInput => {
                Applied::Rejected(
                    Rejection::NotApplicable,
                    Some("profile row has application scope".into()),
                )
            }
        }
    }

    /// A DebugCommand row: a marked send runs the command over every marked
    /// profile, a single profile or selection send runs it once, anything else
    /// is not applicable.
    pub(super) fn apply_debug_command(
        &mut self,
        models: &mut Models<'_>,
        names: &[String],
        targets: Targets<'_>,
        request: RequestId,
        command: OperatorCommand,
        submitted: &mut Submitted,
    ) {
        let Some(staged) = models
            .map
            .as_deref_mut()
            .and_then(|desk| desk.debug_command.take())
        else {
            self.settle_all_members(
                names,
                request,
                command,
                Applied::Rejected(Rejection::NotStaged, None),
                submitted,
            );
            return;
        };
        if matches!(targets, Targets::Marked) {
            self.settle_marked_debug(models, staged, names, request, command, submitted);
        } else if matches!(targets, Targets::Profile(_) | Targets::Selected) && names.len() == 1 {
            let sent = if staged.internal {
                self.debug_command_internal(&names[0], &staged.command)
            } else {
                self.debug_command(&names[0], &staged.command)
            };
            let applied = sent.map_or_else(
                |error| Applied::Rejected(Rejection::NotApplicable, Some(error)),
                |_| Applied::Done,
            );
            self.settle_all_members(names, request, command, applied, submitted);
        } else {
            self.settle_all_members(
                names,
                request,
                command,
                Applied::Rejected(Rejection::NotApplicable, None),
                submitted,
            );
        }
    }

    pub(super) fn walk_to(
        &self,
        desk: &mut MapDesk,
        names: &[String],
        targets: Targets<'_>,
    ) -> Applied {
        let name = match (targets, names) {
            (Targets::Profile(_) | Targets::Selected, [name]) => Some(name.as_str()),
            (Targets::Application, []) => None,
            _ => return Applied::Rejected(Rejection::NotApplicable, None),
        };
        let Some(staged) = desk.walk.take() else {
            return Applied::Rejected(Rejection::NotStaged, None);
        };
        let planned = staged.destination;
        match self.confirm_walk(staged, name) {
            Ok(destination) => {
                desk.walk_dest = Some(destination);
                Applied::Done
            }
            Err(error) => {
                if preserves_walk_destination(error.kind()) {
                    desk.walk_dest = planned;
                }
                if name.is_none() {
                    Applied::Rejected(Rejection::NotApplicable, Some(error.to_string()))
                } else {
                    walk_action_applied(error, self.no_origin_reason(name))
                }
            }
        }
    }

    pub(super) fn group_walk(
        &mut self,
        desk: &mut MapDesk,
        selection: &crate::MarkedSelection,
        names: &[String],
        targets: Targets<'_>,
        request: RequestId,
        submitted: &mut Submitted,
    ) {
        let command = OperatorCommand::Map(MapCommand::GroupWalk);
        if !matches!(targets, Targets::Marked) {
            self.settle_all_members(
                names,
                request,
                command,
                Applied::Rejected(Rejection::NotApplicable, None),
                submitted,
            );
            return;
        }
        let Some(staged) = desk.group_walk.take() else {
            self.settle_all_members(
                names,
                request,
                command,
                Applied::Rejected(Rejection::NotStaged, None),
                submitted,
            );
            return;
        };
        let planned = staged.destination();
        let report = self.confirm_marked_walk(selection, staged);
        if report.done_count() != 0 {
            desk.walk_dest = planned;
        }
        for name in names {
            let applied = match report.rows().iter().find(|row| row.profile() == name) {
                Some(row) if row.outcome().is_done() => Applied::Done,
                Some(row) if row.outcome().is_skipped() => {
                    Applied::Skipped(SkipReason::WalkExcluded)
                }
                Some(row) if row.outcome().is_failed() => Applied::Failed(
                    FailureKind::JobFailed,
                    row.detail()
                        .or_else(|| row.outcome().reason())
                        .map(str::to_owned),
                ),
                _ => Applied::Rejected(Rejection::NotApplicable, None),
            };
            self.settle_member(request, command, name, applied, submitted);
        }
        submitted.set_bulk(report);
    }

    pub(super) fn teleport(
        &self,
        desk: &mut MapDesk,
        names: &[String],
        targets: Targets<'_>,
    ) -> Applied {
        if !matches!(targets, Targets::Profile(_) | Targets::Selected) || names.len() != 1 {
            return Applied::Rejected(Rejection::NotApplicable, None);
        }
        let Some(staged) = desk.teleport.take() else {
            return Applied::Rejected(Rejection::NotStaged, None);
        };
        self.confirm_teleport(staged, &names[0]).map_or_else(
            |error| walk_action_applied(error, self.no_origin_reason(Some(&names[0]))),
            |_| Applied::Done,
        )
    }

    pub(super) fn game_input(
        &self,
        desk: &mut MapDesk,
        names: &[String],
        targets: Targets<'_>,
    ) -> Applied {
        if !matches!(targets, Targets::Profile(_) | Targets::Selected) || names.len() != 1 {
            desk.game_input.clear();
            return Applied::Rejected(Rejection::NotApplicable, None);
        }
        if desk.game_input.is_empty() {
            return Applied::Rejected(Rejection::NotStaged, None);
        }
        let name = &names[0];
        let mut failure = desk
            .game_input
            .is_overflowed()
            .then(|| "game input frame is full".to_owned());
        for staged in desk.game_input.iter() {
            match staged.event {
                GameInputEvent::Captured(event) => {
                    match staged.sender(desk.input_sender.as_ref()) {
                        Some(sender) if sender.send(event) => {}
                        Some(_) => {
                            failure = Some("capture input channel is disconnected".to_owned());
                            break;
                        }
                        None => {
                            failure = Some("capture input channel is unavailable".to_owned());
                            break;
                        }
                    }
                }
                GameInputEvent::Wire(command) => match self.play.as_ref() {
                    Some(play) => play.queue_wire(name, command),
                    None => {
                        failure = Some("no active play session".to_owned());
                        break;
                    }
                },
            }
        }
        desk.game_input.clear();
        failure.map_or(Applied::Done, |detail| {
            Applied::Rejected(Rejection::NotApplicable, Some(detail))
        })
    }

    fn open_map_demand(&mut self, desk: &mut MapDesk, request: RequestId) -> Applied {
        let Some(staged) = desk.staged_demand.take() else {
            return Applied::Rejected(Rejection::NotStaged, None);
        };
        let demand = staged.demand;
        let handle = match desk.bake_gate.open_profile(&staged.profile, demand) {
            Ok(handle) => handle,
            Err(error) => {
                return Applied::Rejected(Rejection::NotApplicable, Some(error.to_string()));
            }
        };
        desk.map_demand = Some(handle);
        desk.demand_kind = Some(demand);
        demand_applied(desk, request)
    }

    fn bake_map_now(&mut self, desk: &mut MapDesk, request: RequestId) -> Applied {
        let Some(profile) = desk.staged_bake_profile.take() else {
            return Applied::Rejected(Rejection::NotStaged, None);
        };
        desk.bake_gate.accept();
        let handle = match desk.bake_gate.open_profile(&profile, WalkMapDemand::Images) {
            Ok(handle) => handle,
            Err(error) => {
                return Applied::Rejected(Rejection::NotApplicable, Some(error.to_string()));
            }
        };
        desk.map_demand = Some(handle);
        desk.demand_kind = Some(WalkMapDemand::Images);
        demand_applied(desk, request)
    }

    fn release_map_demand(&mut self, desk: &mut MapDesk) {
        desk.map_demand = None;
        desk.demand_kind = None;
        for request in std::mem::take(&mut desk.pending_demand) {
            self.settle_later(
                request,
                Subject::Application,
                Settlement::Completed(Completion::Skipped(SkipReason::NotReady)),
                Some("map demand released before it became ready"),
            );
        }
        crate::walk_map::reap_walk_map_demand();
    }

    /// Settle owner-held OpenMapDemand/BakeMapNow rows after their map worker
    /// reaches a terminal state.
    pub fn poll_map_demand(&mut self, desk: &mut MapDesk) {
        let Some(status) = desk.map_demand.as_ref().map(WalkMapDemandHandle::status) else {
            return;
        };
        let state = status.state();
        if matches!(state, WalkMapJobState::Queued | WalkMapJobState::Running) {
            return;
        }
        let requests = std::mem::take(&mut desk.pending_demand);
        match state {
            WalkMapJobState::Ready => {
                for request in requests {
                    self.settle_later(
                        request,
                        Subject::Application,
                        Settlement::Completed(Completion::Done),
                        None,
                    );
                }
            }
            WalkMapJobState::Paused | WalkMapJobState::Cancelled => {
                for request in requests {
                    self.settle_later(
                        request,
                        Subject::Application,
                        Settlement::Completed(Completion::Skipped(SkipReason::NotReady)),
                        Some("map demand did not become ready"),
                    );
                }
            }
            WalkMapJobState::Failed => {
                let detail = status.failure().map(str::to_owned);
                for request in requests {
                    self.settle_later(
                        request,
                        Subject::Application,
                        Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                        detail.as_deref(),
                    );
                }
            }
            WalkMapJobState::Queued | WalkMapJobState::Running => {}
        }
    }
}

fn demand_applied(desk: &mut MapDesk, request: RequestId) -> Applied {
    let Some(handle) = desk.map_demand.as_ref() else {
        return Applied::Rejected(Rejection::NotApplicable, None);
    };
    let status = handle.status();
    match status.state() {
        WalkMapJobState::Ready => Applied::Done,
        WalkMapJobState::Queued | WalkMapJobState::Running => {
            desk.pending_demand.push(request);
            Applied::Later
        }
        WalkMapJobState::Paused | WalkMapJobState::Cancelled => {
            Applied::Skipped(SkipReason::NotReady)
        }
        WalkMapJobState::Failed => {
            Applied::Failed(FailureKind::JobFailed, status.failure().map(str::to_owned))
        }
    }
}
