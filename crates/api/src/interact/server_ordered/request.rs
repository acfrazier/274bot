//! Server-ordered content request dispatch: the [`ServerOrderedInputs`] entry
//! points plus the row-plan types shared with the plan builder.

mod plan;
mod types;

use plan::{
    build_content_plan, dispatch_advanced_rows, dispatch_plan, validate_advanced_rows,
    validate_dispatch_context, PlanEnv,
};
pub use types::*;

use super::ServerOrderedCatalog;
use crate::domain::ClientRevision;
use crate::prot::ClientProt;
use crate::{interact::Driver, prot::Send, snapshot::GameSnapshot};

pub struct ServerOrderedInputs;

/// Bundled covariant references for a named native-content dispatch.
pub(crate) struct ContentRefs<'a> {
    catalog: &'a ServerOrderedCatalog,
    snapshot: &'a GameSnapshot,
    request: &'a ServerOrderedRequest,
}

impl ServerOrderedInputs {
    /// Preflight and dispatch one named native-content request.
    pub fn dispatch(
        catalog: &ServerOrderedCatalog,
        revision: ClientRevision,
        snapshot: &GameSnapshot,
        driver: &mut dyn Driver,
        request: &ServerOrderedRequest,
        context: ServerOrderedDispatchContext<'_>,
    ) -> ServerOrderedDispatch {
        Self::dispatch_content(
            ContentRefs {
                catalog,
                snapshot,
                request,
            },
            revision,
            driver,
            context,
            NpcOperationAdmission::CompleteTransformClosure,
        )
    }

    /// Preflight and dispatch a built-in Gatherer knife-arm request.
    ///
    /// Its exact NPC click may use the selected-content fishing row for the
    /// snapshot's current ordinary type; all generic requests still require
    /// complete transform closure.
    pub fn dispatch_builtin_gatherer_knife(
        catalog: &ServerOrderedCatalog,
        revision: ClientRevision,
        snapshot: &GameSnapshot,
        driver: &mut dyn Driver,
        request: &ServerOrderedRequest,
        context: ServerOrderedDispatchContext<'_>,
    ) -> ServerOrderedDispatch {
        Self::dispatch_content(
            ContentRefs {
                catalog,
                snapshot,
                request,
            },
            revision,
            driver,
            context,
            NpcOperationAdmission::BuiltinGathererFishing,
        )
    }

    fn dispatch_content(
        refs: ContentRefs<'_>,
        revision: ClientRevision,
        driver: &mut dyn Driver,
        mut context: ServerOrderedDispatchContext<'_>,
        npc_admission: NpcOperationAdmission,
    ) -> ServerOrderedDispatch {
        let row_count = refs.request.row_count();
        if let Err(error) = preflight_content(
            refs.catalog,
            revision,
            refs.snapshot,
            driver,
            refs.request,
            &mut context,
        ) {
            return ServerOrderedDispatch::refused_at(
                context.request_id,
                context.dispatch_tick,
                row_count,
                0,
                error,
            );
        }
        let plan = match build_content_plan(
            PlanEnv {
                catalog: refs.catalog,
                revision,
                snapshot: refs.snapshot,
                driver,
                context: &context,
            },
            refs.request,
            npc_admission,
        ) {
            Ok(plan) => plan,
            Err((row, error)) => {
                return ServerOrderedDispatch::refused_at(
                    context.request_id,
                    context.dispatch_tick,
                    row_count,
                    row,
                    error,
                )
            }
        };
        dispatch_plan(plan, revision, driver, context)
    }

    /// Preflight and dispatch a sealed surface's typed packet operations.
    pub fn dispatch_advanced(
        snapshot: &GameSnapshot,
        driver: &mut dyn Driver,
        operations: &[Send],
        context: ServerOrderedDispatchContext<'_>,
    ) -> ServerOrderedDispatch {
        let row_count = operations.len().min(MAX_ROWS) as u8;
        if let Err(error) =
            validate_dispatch_context(snapshot, driver, context.input, context.dispatch_tick)
        {
            return ServerOrderedDispatch::refused(
                context.request_id,
                context.dispatch_tick,
                row_count,
                0,
                error,
            );
        }
        if let Err(error) = (context.authority)() {
            return ServerOrderedDispatch::refused(
                context.request_id,
                context.dispatch_tick,
                row_count,
                0,
                error,
            );
        }
        let revision = driver.revision();
        if let Err((row, error)) = validate_advanced_rows(revision, operations) {
            return ServerOrderedDispatch::refused_at(
                context.request_id,
                context.dispatch_tick,
                row_count,
                row,
                error,
            );
        }
        for (row, packet) in operations.iter().enumerate() {
            if packet.named_packet() == ClientProt::CLIENT_CHEAT {
                if let Err(error) = validate_cheat_packet(packet, &context, revision, driver) {
                    return ServerOrderedDispatch::refused_at(
                        context.request_id,
                        context.dispatch_tick,
                        row_count,
                        row as u8,
                        error,
                    );
                }
            }
        }

        dispatch_advanced_rows(operations, revision, driver, context)
    }
}

fn preflight_content(
    catalog: &ServerOrderedCatalog,
    revision: ClientRevision,
    snapshot: &GameSnapshot,
    driver: &dyn Driver,
    request: &ServerOrderedRequest,
    context: &mut ServerOrderedDispatchContext<'_>,
) -> Result<(), ServerOrderedError> {
    validate_dispatch_context(snapshot, driver, context.input, context.dispatch_tick)?;
    (context.authority)()?;
    catalog
        .facts
        .validate(revision)
        .map_err(ServerOrderedError::from)?;
    if catalog.revision() != revision.as_i32() || driver.revision() != revision {
        return Err(ServerOrderedError::RevisionMismatch);
    }
    request.validate_shape(revision)?;
    Ok(())
}

fn validate_cheat_packet(
    packet: &Send,
    context: &ServerOrderedDispatchContext<'_>,
    revision: ClientRevision,
    driver: &dyn Driver,
) -> Result<(), ServerOrderedError> {
    let debug = context.debug.ok_or(ServerOrderedError::PermissionDenied)?;
    if debug.revision() != revision {
        return Err(ServerOrderedError::RevisionMismatch);
    }
    if driver.cheat_admission() != crate::domain::CheatAdmission::Granted {
        return Err(ServerOrderedError::PermissionDenied);
    }
    let body = packet
        .body()
        .strip_suffix(&[10])
        .ok_or(ServerOrderedError::EncodingFailed)?;
    let command = std::str::from_utf8(body).map_err(|_| ServerOrderedError::EncodingFailed)?;
    let command_name = command.split(' ').next().unwrap_or_default();
    let command = debug
        .commands()
        .iter()
        .find(|entry| entry.name == command_name)
        .ok_or(ServerOrderedError::PermissionDenied)?;
    if command.destructive {
        return Err(ServerOrderedError::DestructiveCheatConfirmationUnavailable);
    }
    Ok(())
}

#[derive(Debug)]
struct DispatchPlan {
    rows: [Option<PlannedRow>; MAX_ROWS],
    row_count: u8,
}

impl DispatchPlan {
    fn new(row_count: u8) -> Self {
        Self {
            rows: std::array::from_fn(|_| None),
            row_count,
        }
    }

    fn set(&mut self, row: usize, plan: PlannedRow) {
        self.rows[row] = Some(plan);
    }
}

#[derive(Debug)]
enum PlannedRow {
    Packet(Send),
    KnifeClick { movement: MoveArgs, packet: Send },
}

#[derive(Debug, Clone, Copy)]
struct MoveArgs {
    src_x: i32,
    src_z: i32,
    target_x: i32,
    target_z: i32,
    width: i32,
    length: i32,
    angle: i32,
    shape: i32,
    force_approach: i32,
}
