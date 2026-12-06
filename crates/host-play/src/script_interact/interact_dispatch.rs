use super::*;
#[cfg(feature = "memory-profile")]
use crate::memory_diagnostics;
use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::Driver;
use api::snapshot::GameSnapshot;

pub(crate) fn dispatch_native_bank_deposit(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    trace: &script::native::BankDepositTrace,
) -> BankDepositDispatch {
    use api::interact::{ActionSpec, OpTarget, SendResult};

    let refuse = |reason: &str| BankDepositDispatch {
        accepted: false,
        refusal: Some(reason.to_owned()),
    };
    if snapshot.bank_component_id() < 0 {
        return refuse("bank-not-open");
    }
    if !snapshot.bank_loaded() {
        return refuse("bank-not-loaded");
    }
    if snapshot.bank_session_generation() != trace.generation {
        return refuse("generation-mismatch");
    }
    let Some(item) = snapshot.bank_side().iter().find(|item| {
        item.def.id == trace.id && item.slot == trace.slot && item.component_id == trace.component
    }) else {
        return refuse("row-missing");
    };
    let option = usize::try_from(trace.operation)
        .ok()
        .and_then(|operation| operation.checked_sub(1))
        .and_then(|index| item.actions.get(index))
        .and_then(Option::as_deref);
    if option != Some(trace.option.as_ref()) {
        return refuse("operation-mismatch");
    }
    match api::interact::Interactions::new(snapshot, driver)
        .interact(OpTarget::Item(item), ActionSpec::Operation(trace.operation))
    {
        SendResult::Sent { .. } => BankDepositDispatch {
            accepted: true,
            refusal: None,
        },
        SendResult::Refused { reason, .. } => refuse(&format!("{reason:?}")),
    }
}

/// Dispatch both sealed modes through the same API planner and encrypted sink.
pub(crate) fn dispatch_native_server_ordered(
    driver: &mut dyn Driver,
    context: OrderedDispatchContext<'_>,
    authority: &script::native::HostAuthority,
    envelope: &script::surface::ServerOrderedEnvelope,
) -> api::interact::server_ordered::ServerOrderedDispatch {
    use api::interact::server_ordered::{
        InputLineage, ServerOrderedDispatch, ServerOrderedDispatchContext, ServerOrderedError,
        ServerOrderedInputs,
    };
    use script::surface::ServerOrderedPayload;

    // Dispatch uses the raw Client PLAYER_INFO generation shared by the snapshot
    // and input observer. The session-relative snapshot tick and Play's native
    // completion tick are separate clocks, including after relogs.
    let dispatch_tick = context.snapshot.gens().player_info;
    let request_id = authority.request_id().get();
    let row_count = match envelope.payload() {
        ServerOrderedPayload::Content(request) => request.row_count(),
        ServerOrderedPayload::Advanced(operations) => operations.len() as u8,
    };
    let Some(input) = context.input else {
        return ServerOrderedDispatch::refused(
            request_id,
            dispatch_tick,
            row_count,
            0,
            ServerOrderedError::ObservationUnavailable,
        );
    };
    // A legacy encoder can leave its last variable-length packet open. Observe
    // it under its original lineage before capturing this request's input proof.
    driver.finish_pending_packet();
    let observed = input.with_server_ordered_input(|state| state.snapshot());
    let mut live = || {
        authority
            .live()
            .then_some(())
            .ok_or(ServerOrderedError::Cancelled)
    };
    match envelope.payload() {
        ServerOrderedPayload::Content(request) => {
            let row_count = request.row_count();
            let Some(selected) = context.selected else {
                return ServerOrderedDispatch::refused(
                    request_id,
                    dispatch_tick,
                    row_count,
                    0,
                    ServerOrderedError::ContractUnavailable,
                );
            };
            let Ok(catalog) = selected.server_ordered_catalog() else {
                return ServerOrderedDispatch::refused(
                    request_id,
                    dispatch_tick,
                    row_count,
                    0,
                    ServerOrderedError::ContractUnavailable,
                );
            };
            let _lineage = input.input_lineage(InputLineage::ContentRequest(request_id));
            let dispatch_context = ServerOrderedDispatchContext {
                request_id,
                dispatch_tick,
                input: observed,
                debug: None,
                authority: &mut live,
            };
            if context.builtin_gatherer_knife
                && matches!(
                    request,
                    api::interact::server_ordered::ServerOrderedRequest::KnifeArm { .. }
                )
            {
                ServerOrderedInputs::dispatch_builtin_gatherer_knife(
                    catalog,
                    driver.revision(),
                    context.snapshot,
                    driver,
                    request,
                    dispatch_context,
                )
            } else {
                ServerOrderedInputs::dispatch(
                    catalog,
                    driver.revision(),
                    context.snapshot,
                    driver,
                    request,
                    dispatch_context,
                )
            }
        }
        ServerOrderedPayload::Advanced(operations) => {
            let _lineage = input.input_lineage(InputLineage::AdvancedRequest(request_id));
            ServerOrderedInputs::dispatch_advanced(
                context.snapshot,
                driver,
                operations,
                ServerOrderedDispatchContext {
                    request_id,
                    dispatch_tick,
                    input: observed,
                    debug: envelope.debug_catalog(),
                    authority: &mut live,
                },
            )
        }
    }
}

impl InteractOutcome {
    /// Take the previous request's reach facts out of `ix`.
    pub(super) fn absorb(&mut self, ix: &mut api::interact::Interactions<'_>, slot: &str) {
        let Some(reach) = ix.last_reach() else {
            return;
        };
        self.reach = Some(reach);
        self.watch = ix.take_approach_watch();
        ix.clear_reach();
        if reach == api::interact::OpReach::Unreachable {
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                slot = slot,
                "world op refused: no route reaches the target and no approach script can serve it"
            );
        }
    }
}

pub(crate) fn dispatch_script_interact_cached_scoped<R>(
    driver: &mut dyn Driver,
    context: &InteractContext<'_>,
    owner_slot: Option<&mut script::SlotScript>,
    reqs: R,
) -> bool
where
    R: AsRef<[script::interact::InteractReq]> + IntoIterator<Item = script::interact::InteractReq>,
{
    dispatch_script_interact_outcome(driver, context, owner_slot, reqs).wrote
}

pub(crate) fn dispatch_script_interact_outcome<R>(
    driver: &mut dyn Driver,
    context: &InteractContext<'_>,
    mut owner_slot: Option<&mut script::SlotScript>,
    reqs: R,
) -> InteractOutcome
where
    R: AsRef<[script::interact::InteractReq]> + IntoIterator<Item = script::interact::InteractReq>,
{
    let mut outcome = InteractOutcome::default();
    use script::interact::InteractReq;
    let InteractContext {
        snapshot,
        navs,
        name,
        ..
    } = *context;
    #[cfg(feature = "memory-profile")]
    memory_diagnostics::requests(name, reqs.as_ref());
    let mut wrote = false;
    let camera_yaws: Vec<i32> = reqs
        .as_ref()
        .iter()
        .filter_map(|req| match req {
            InteractReq::SetCameraYaw { yaw } => Some(*yaw),
            _ => None,
        })
        .collect();
    // The slot's own session revision selects the duel controls it accepts.
    let revision = driver.revision();
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    if api::hostlog::enabled(Category::InteractTrace) {
        for req in reqs.as_ref() {
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                slot = name,
                "interact {req:?}"
            );
        }
    }
    for req in reqs.as_ref() {
        if let InteractReq::InspectAck { seq, generation } = req {
            if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
                bot.inspect.apply_ack(*seq, *generation);
            }
        }
    }
    for req in reqs {
        outcome.absorb(&mut ix, name);
        wrote |= dispatch_single_interact_req(
            &mut ix,
            context,
            owner_slot.as_deref_mut(),
            revision,
            req,
        );
    }
    outcome.absorb(&mut ix, name);
    for yaw in camera_yaws {
        wrote |= driver.set_orbit_camera_yaw(yaw);
    }
    #[cfg(feature = "memory-profile")]
    memory_diagnostics::sent(name, wrote);
    outcome.wrote = wrote;
    outcome
}
