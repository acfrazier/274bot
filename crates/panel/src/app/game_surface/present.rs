//! Moving one presented actor frame into its displayed view: the retained
//! capture, the acceptance/refusal bookkeeping, and the sidecar builders the
//! capture gate calls.

use super::super::*;

/// The arguments [`present_actor_frame`] needs to move one frame, grouped so
/// the call site stays within the positional-argument limit.
pub(crate) struct ActorFrameDelivery<'a> {
    pub(crate) view: &'a mut GameView,
    pub(crate) shots: &'a Arc<Mutex<crate::window::ShotState>>,
    pub(crate) actor: &'a str,
    pub(crate) mailbox: &'a Arc<frontend_core::surface::FrameBuf>,
    pub(crate) frame: frontend_core::surface::PresentedFrame,
}

/// Record a refused capture against the actor. `error` is the refusal already
/// normalised to a [`crate::window::CaptureError`]; a failed refusal is logged.
fn report_capture_refusal(
    shots: &Arc<Mutex<crate::window::ShotState>>,
    actor: &str,
    error: crate::window::CaptureError,
) {
    let refused = shots
        .lock()
        .expect("shots lock is never poisoned")
        .fail_actor_frame(actor, error);
    if let Err(failure) = refused {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "capture {actor}: {error}; refusal failed: {failure}"
        );
    }
}

/// A retained consumer was captured: build the fence and hand the frame and its
/// sidecar to the shot state. Only a non-benign refusal is reported.
fn accept_consumer(
    shots: &Arc<Mutex<crate::window::ShotState>>,
    stamp: frontend_core::surface::FrameStamp,
    mailbox: &Arc<frontend_core::surface::FrameBuf>,
    actor: &str,
    consumer: Option<client_adapter::render::backend::ConsumerFrame>,
    sidecar: impl FnOnce(usize) -> Result<String, crate::window::CaptureError>,
) {
    let accepted = crate::window::ActorCaptureFence::new(stamp, Arc::downgrade(mailbox), consumer)
        .and_then(|fence| {
            shots
                .lock()
                .expect("shots lock is never poisoned")
                .accept_actor_frame(actor, sidecar, fence)
        });
    if let Err(error) = accepted {
        if !matches!(
            error,
            crate::window::CaptureError::Busy
                | crate::window::CaptureError::StaleHead
                | crate::window::CaptureError::InvalidScene
        ) {
            report_capture_refusal(shots, actor, error);
        }
    }
}
/// Move one mailbox envelope into its displayed view. Only a pending actor
/// proof asks for a retained consumer or serializes a scene sidecar.
pub(crate) fn present_actor_frame(
    gpu: &mut Gpu,
    delivery: ActorFrameDelivery<'_>,
    sidecar: impl FnOnce(usize) -> Result<String, crate::window::CaptureError>,
) -> u64 {
    let ActorFrameDelivery {
        view,
        shots,
        actor,
        mailbox,
        frame,
    } = delivery;
    let stamp = *frame.stamp();
    #[cfg(feature = "live-harness")]
    let backend = crate::qualify::GameBackend::of(frame.output());
    #[cfg(feature = "render-diagnostics")]
    let mut frame = frame;
    #[cfg(feature = "render-diagnostics")]
    present_diagnostics(&mut frame, actor, stamp);
    let pending = shots
        .lock()
        .expect("shots lock is never poisoned")
        .pending_actor_request()
        .and_then(|request| request.actor.as_deref())
        == Some(actor);
    let retained = pending.then(|| view.try_capture_frame(&frame));
    view.present_stamped(
        gpu,
        frame,
        retained
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(Option::as_ref),
    );
    #[cfg(feature = "live-harness")]
    if let Some(backend) = backend {
        crate::qualify::note_game_frame(backend);
    }
    match retained {
        Some(Ok(consumer)) => accept_consumer(shots, stamp, mailbox, actor, consumer, sidecar),
        Some(Err(error)) => {
            use client_adapter::render::backend::ReadbackError;
            if !matches!(
                error,
                ReadbackError::Busy
                    | ReadbackError::StalePresent
                    | ReadbackError::InvalidScene
                    | ReadbackError::Retired
            ) {
                report_capture_refusal(shots, actor, crate::window::CaptureError::Readback(error));
            }
        }
        _ => {
            view.release_capture_registration();
        }
    }
    stamp.mailbox_sequence()
}

/// render-diagnostics: arm the CPU-upload / GPU-present path and stage the ROI
/// for the frame about to be presented.
#[cfg(feature = "render-diagnostics")]
fn present_diagnostics(
    frame: &mut frontend_core::surface::PresentedFrame,
    actor: &str,
    stamp: frontend_core::surface::FrameStamp,
) {
    client_adapter::render::diagnostics::prepare_present_roi(
        frame
            .take_roi()
            .map(|roi| (roi, actor, stamp.mailbox_sequence())),
    );
    match frame.output() {
        client_adapter::render::backend::FrameOutput::PixMap(_) => {
            client_adapter::render::diagnostics::arm_game_image_cpu_upload();
        }
        client_adapter::render::backend::FrameOutput::Texture(_) => {
            client_adapter::render::diagnostics::arm_game_image_gpu_present();
        }
        client_adapter::render::backend::FrameOutput::Refused(_) => {}
    }
}

/// Whether a presented file frame still matches the pending file request it
/// was captured for.
#[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
fn file_frame_matches(
    frame: &FilePresentedFrame,
    request: &frontend_core::launch::FileShotRequest,
) -> bool {
    frame.request_id == request.id && frame.session == request.session && frame.tick > request.tick
}

/// The pending file shot request for `name`, if the shot state is waiting on
/// one. Lends nothing: the request is cloned out.
#[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
pub(crate) fn pending_file_request(
    shot_state: &Arc<Mutex<crate::window::ShotState>>,
    file_shots: &[frontend_core::launch::FileShotRequest],
    name: &str,
) -> Option<frontend_core::launch::FileShotRequest> {
    let pending_label = shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .pending_actor_request()
        .map(|request| request.label.clone());
    let pending_label = pending_label?;
    file_shots
        .iter()
        .find(|request| request.label == pending_label && request.account == name)
        .cloned()
}

/// The file frame matching `request`, if `file_frame` carries one.
#[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
fn matching_file_frame<'x>(
    file_frame: &'x Option<FilePresentedFrame>,
    request: &frontend_core::launch::FileShotRequest,
) -> Option<&'x FilePresentedFrame> {
    file_frame
        .as_ref()
        .filter(|frame| file_frame_matches(frame, request))
}

/// Build the capture sidecar a present call hands to the shot state. It first
/// confirms the focused slot is still `name` (refusing with `mismatch` if not),
/// then — under `scenario-luau` — serves the bounded file snapshot when a file
/// request is pending, else the bounded pair snapshot.
#[cfg(feature = "live-harness")]
pub(crate) fn build_actor_sidecar<'a>(
    session: &'a Session,
    name: &'a str,
    mismatch: crate::window::CaptureError,
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))] file_frame: &'a Option<
        FilePresentedFrame,
    >,
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))] pending_file: &'a Option<
        frontend_core::launch::FileShotRequest,
    >,
) -> impl FnOnce(usize) -> Result<String, crate::window::CaptureError> + 'a {
    move |maximum| {
        if session.focused_name().as_deref() != Some(name) {
            return Err(mismatch);
        }
        #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
        if let Some(request) = pending_file.as_ref() {
            let file_frame = matching_file_frame(file_frame, request)
                .ok_or(crate::window::CaptureError::InvalidScene)?;
            return bounded_file_actor_sidecar(session, request, file_frame, maximum);
        }
        bounded_pair_actor_sidecar(session, name, maximum)
    }
}

/// The operator build never captures a sidecar; the closure is only consumed
/// when a pending shot asks for one.
#[cfg(not(feature = "live-harness"))]
pub(crate) fn build_actor_sidecar(
    _session: &Session,
    _name: &str,
    _mismatch: crate::window::CaptureError,
) -> impl FnOnce(usize) -> Result<String, crate::window::CaptureError> {
    move |_| Err(crate::window::CaptureError::InvalidScene)
}

/// Record the generation of the last presented upload.
pub(crate) fn record_presented_upload(
    last_upload: &mut Option<(String, u64)>,
    name: String,
    gen: u64,
    took_frame: bool,
) {
    if took_frame {
        *last_upload = Some((name, gen));
    }
}
