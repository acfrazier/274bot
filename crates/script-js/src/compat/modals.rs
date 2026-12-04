//! Rust-owned `Modals.close` / `closeIfOpen`, a [`crate::machine`] family.
//!
//! The close verb, the 3000ms identity wait, the pause/hold freeze and the
//! bool-vs-void result are all here; JavaScript starts one close and maps
//! the settled value onto its declared return. Capture, the identity wait
//! and the window read the isolate scene. A queued close is not accepted.

use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed::{self, Scene};
use script::interact::{InteractReq, ModalCloseCapability};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Frozen `Modals.close` wait for the captured main root to change.
pub const CLOSE_TIMEOUT_MS: u64 = 3_000;

/// The posted facts this module decides from, read from the isolate scene.
struct NativeObservation {
    ingame: bool,
    main_modal_id: i32,
}

impl NativeObservation {
    /// A logout forgets the session: only pages posted since login count.
    fn from_scene(scene: &Scene) -> Self {
        let session = scene.since_login();
        Self {
            ingame: session.ingame().unwrap_or(false),
            main_modal_id: session.main_modal_id().unwrap_or(-1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Close,
    CloseIfOpen,
}

#[derive(Deserialize)]
pub(crate) struct ModalsArgs {
    kind: Kind,
}

/// One settlement: `close` reports its boolean, `closeIfOpen` stays void.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct ModalsDone {
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<bool>,
}

impl ModalsDone {
    fn settled(kind: Kind, result: bool) -> Self {
        Self {
            result: matches!(kind, Kind::Close).then_some(result),
        }
    }
}

impl From<ModalsDone> for Value {
    fn from(done: ModalsDone) -> Self {
        serde_json::to_value(done).unwrap_or(Value::Null)
    }
}

/// One close of the main modal: the verb went out at [`Close::start`]; each
/// [`Close::step`] asks the shared capability. A machine that closes a box in
/// the middle of its own run embeds this, so the verb, the capability and the
/// 3000ms wait stay in one place.
pub(crate) struct Close {
    modal_close: ModalCloseCapability,
    target_root: i32,
}

impl Close {
    /// Send the close and arm [`CLOSE_TIMEOUT_MS`]. `Err(done)` settles with
    /// no wait: not in game is `false`, no open root to close is `true`.
    pub(crate) fn start(cx: &mut Cx<'_>) -> Result<Self, bool> {
        let obs = observed::with(NativeObservation::from_scene);
        if !obs.ingame {
            return Err(false);
        }
        let modal_close = ModalCloseCapability::any_open_root();
        if !modal_close.allows(obs.main_modal_id) {
            return Err(true);
        }
        cx.clock().arm(CLOSE_TIMEOUT_MS);
        cx.emit(InteractReq::CloseModal);
        Ok(Self {
            modal_close,
            target_root: obs.main_modal_id,
        })
    }

    /// `Some(closed)` once the close settled; `None` while it waits.
    pub(crate) fn step(&self, cx: &mut Cx<'_>) -> Option<bool> {
        let obs = observed::with(NativeObservation::from_scene);
        if !obs.ingame {
            return Some(false);
        }
        if self
            .modal_close
            .target_closed(self.target_root, obs.main_modal_id)
        {
            return Some(true);
        }
        cx.clock().bound_reached().then_some(false)
    }
}

/// One `Modals.close` / `closeIfOpen` call.
pub(crate) struct Modals {
    kind: Kind,
    close: Close,
}

impl Family for Modals {
    const NAME: &'static str = "modals";
    /// One close at a time: a newer start ends the older row `superseded`
    /// and its await settles false. The frozen surface has no guard.
    const EXCLUSIVE: bool = true;
    type Args = ModalsArgs;
    type Output = ModalsDone;

    fn begin(args: ModalsArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        match Close::start(cx) {
            Ok(close) => Begin::Run(Self {
                kind: args.kind,
                close,
            }),
            Err(closed) => Begin::Done(ModalsDone::settled(args.kind, closed)),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<ModalsDone> {
        match self.close.step(cx) {
            Some(closed) => Step::Done(ModalsDone::settled(self.kind, closed)),
            None => Step::Wait,
        }
    }
}
