//! FlatBuffers wire format for isolate IPC — schema: `crates/script/
//! schema/isolate.fbs`. Table codecs are generated from that schema into
//! `schema/generated/` (checked in; operators never need `flatc` at
//! `cargo test` time). Domain types, delta masking and [`IsolateBuf`]
//! (`reset`, not a fresh builder) stay here. The PLAYER_INFO snapshot
//! posted into each JS isolate and the shim interact batches forwarded
//! back are FlatBuffers, not JSON: a 50+ isolate wall never stringifies
//! or parses a JSON document per tick. Recorded paint frames cross that
//! channel as typed `ScriptPaint` values (both ends are this crate in
//! this process) and are capped by [`cap_paint`] before they are shared.
//!
//! Both thread-boundary messages are fully verified once on decode with the
//! bounded [`VerifierOptions`], so truncated or malicious buffers fail closed
//! instead of panicking or reading out of bounds. Nested reads then borrow the
//! already verified buffer without another pass.
//!
//! Posts are deltas (schema: `Snapshot`): `tick` is always carried, other
//! fields only when they changed vs the last post — an omitted vector is
//! absent, never empty, and the isolate keeps its last JS value for it.
//! The per-slot last-post [`SnapshotFingerprint`] is compared by value
//! (equality, not a hash) once per slot per tick.

use api::identity::RequestId;
use api::script_contract::{
    AbortReason, CallbackCancelReason, DecisionSequence, Refusal, RequestStamp,
    MAX_INTERACT_REQS as CONTRACT_MAX_INTERACT_REQS, MAX_RESULTS, MAX_START_CHARGE,
    MAX_WALK_RELEASES,
};
use api::snapshot::{ActorKind, ProjectileView, MAX_PROJECTILES_PER_SNAPSHOT};
use flatbuffers::{
    root_with_opts, FlatBufferBuilder, InvalidFlatbuffer, VerifierOptions, WIPOffset,
};
use script::native::request::NativeKind;
use script::native::seat::{SeatEntry, SeatResult as NativeSeatResult, SeatTerminal};
use script::native::seat_rows::*;
use script::native::snapshot_source::*;
use script::native::NativePhase;
use std::sync::Arc;

#[path = "../../schema/generated/isolate_generated.rs"]
#[rustfmt::skip]
#[expect(
    clippy::all,
    clippy::unwrap_used,
    clippy::undocumented_unsafe_blocks,
    clippy::allow_attributes,
    clippy::allow_attributes_without_reason,
    reason = "flatc output; regenerated and byte-diffed by xtask ci"
)]
#[expect(rustdoc::all, reason = "flatc output carries no docs; rustdoc lints on generated code are upstream")]
pub(crate) mod generated;
use generated::rs_2b_0t::isolate::*;
pub use generated::rs_2b_0t::isolate::{
    ApiProgress, AvoidRect, BankApproach, BankStand, Booth, Carry, ChatLine, ChatModalTexts,
    ChatOption, ClientAdapterFacts, Collision, CombatProjectile, CombatStyle, DoorCrossing,
    InspectHop, Interact, InteractBatch, JournalEvidence, MainModalTexts, MakeButton, MakeProduct,
    MirrorRevoke, NativeRequest, NearestBooth, NpcBox, ProgressFlagRow, ProjectionLoc,
    ProjectionScene, PuzzleBoard, QuestProgressRow, QuestStatus, Reach, Row, SceneEntity,
    SeatAbortReason, SeatCancel, SeatCancelReason, SeatDecide, SeatKind, SeatLive, SeatOutcome,
    SeatOutcomeKind, SeatPhase, SeatPrompt, SeatRefusal, SeatResult, SideTabIface, Snapshot, Stat,
    Tile, Varp, WalkCancelReason, WidgetFact, WidgetText,
};

impl From<script::native::WalkCancelReason> for WalkCancelReason {
    fn from(reason: script::native::WalkCancelReason) -> Self {
        match reason {
            script::native::WalkCancelReason::None => Self::None,
            script::native::WalkCancelReason::UserInput => Self::UserInput,
        }
    }
}

pub(crate) const LOCAL_PLAYER_MOTION_UNKNOWN: u8 = 0;
pub(crate) const LOCAL_PLAYER_MOTION_STATIONARY: u8 = 1;
pub(crate) const LOCAL_PLAYER_MOTION_MOVING: u8 = 2;
const fn local_player_motion_code(moving: Option<bool>) -> u8 {
    match moving {
        Some(false) => LOCAL_PLAYER_MOTION_STATIONARY,
        Some(true) => LOCAL_PLAYER_MOTION_MOVING,
        None => LOCAL_PLAYER_MOTION_UNKNOWN,
    }
}

fn isolate_verify_opts() -> VerifierOptions {
    VerifierOptions {
        max_depth: 64,
        max_tables: 10_000,
        max_apparent_size: 16 * 1024 * 1024,
        ignore_missing_null_terminator: false,
    }
}

macro_rules! presence_methods {
    ($($method:ident => $slot:ident),+ $(,)?) => {
        $(
            #[inline]
            pub fn $method(&self) -> bool {
                self._tab.vtable().get(Self::$slot) != 0
            }
        )+
    };
}

/// Max shim interact rows per tick (isolate→host).
const MAX_INTERACT_REQS: usize = CONTRACT_MAX_INTERACT_REQS;

/// Max paint lines per frame (isolate→host).
const MAX_PAINT_LINES: usize = 512;
/// Max advertised paint buttons per frame (isolate→host).
const MAX_PAINT_BUTTONS: usize = 32;
/// Max advertised tabs bands per paint frame (isolate→host).
const MAX_PAINT_TABS: usize = 16;
/// Max names on one strip/rail/tabs band.
const MAX_CHROME_NAMES: usize = 32;

/// Logical applet posted as `canvasRect`. Bound to `api::native_input::APPLET_*`.
pub const SNAPSHOT_CANVAS_W: i32 = api::native_input::APPLET_W;
pub const SNAPSHOT_CANVAS_H: i32 = api::native_input::APPLET_H;

const RUN_OPTION_ABSENT: u8 = 0;
const RUN_OPTION_FALSE_OR_FLOOR: u8 = 1;
const RUN_OPTION_TRUE_OR_NAN: u8 = 2;

fn seat_refusal_wire(refusal: Refusal) -> Result<SeatRefusal, String> {
    match refusal {
        Refusal::Busy => Ok(SeatRefusal::Busy),
        Refusal::ParentBusy => Ok(SeatRefusal::ParentBusy),
        Refusal::ParentNotLive => Ok(SeatRefusal::ParentNotLive),
        Refusal::LineageDepth => Ok(SeatRefusal::LineageDepth),
        Refusal::ArgsTooLarge => {
            Err("local ArgsTooLarge refusal cannot be published on the seat wire".into())
        }
        Refusal::HistoryExpired => Ok(SeatRefusal::HistoryExpired),
        Refusal::Unknown => Ok(SeatRefusal::Unknown),
        Refusal::AwaitingDecision => Ok(SeatRefusal::AwaitingDecision),
    }
}

fn seat_abort_wire(reason: AbortReason) -> Result<SeatAbortReason, String> {
    match reason {
        AbortReason::Reset => Err("Reset is not a seat-published terminal".into()),
        AbortReason::Superseded => Ok(SeatAbortReason::Superseded),
        AbortReason::Terminated => Err("Terminated is not a seat-published terminal".into()),
        AbortReason::UserInput => Ok(SeatAbortReason::UserInput),
        AbortReason::ParentAborted => Ok(SeatAbortReason::ParentAborted),
    }
}
fn seat_phase_wire(phase: NativePhase) -> SeatPhase {
    match phase {
        NativePhase::Preparing => SeatPhase::Preparing,
        NativePhase::Working => SeatPhase::Working,
        NativePhase::Waiting => SeatPhase::Waiting,
        NativePhase::Blocked => SeatPhase::Blocked,
        NativePhase::Complete => SeatPhase::Complete,
    }
}

fn native_phase_from_wire(phase: SeatPhase) -> Result<NativePhase, String> {
    match phase {
        SeatPhase::Preparing => Ok(NativePhase::Preparing),
        SeatPhase::Working => Ok(NativePhase::Working),
        SeatPhase::Waiting => Ok(NativePhase::Waiting),
        SeatPhase::Blocked => Ok(NativePhase::Blocked),
        SeatPhase::Complete => Ok(NativePhase::Complete),
        SeatPhase::None => Err("seat live row has no phase".into()),
        _ => Err("seat live row has unknown phase enum".into()),
    }
}

fn seat_terminal_wire(
    terminal: SeatTerminal,
) -> Result<(SeatOutcomeKind, SeatRefusal, SeatAbortReason), String> {
    match terminal {
        SeatTerminal::Done => Ok((
            SeatOutcomeKind::Done,
            SeatRefusal::None,
            SeatAbortReason::None,
        )),
        SeatTerminal::Failed => Ok((
            SeatOutcomeKind::Failed,
            SeatRefusal::None,
            SeatAbortReason::None,
        )),
        SeatTerminal::Refused(refusal) => Ok((
            SeatOutcomeKind::Refused,
            seat_refusal_wire(refusal)?,
            SeatAbortReason::None,
        )),
        SeatTerminal::Aborted(reason) => Ok((
            SeatOutcomeKind::Aborted,
            SeatRefusal::None,
            seat_abort_wire(reason)?,
        )),
    }
}

/// Typed family arguments for a native start being encoded.
pub enum SeatStartArgsRef<'a> {
    /// This family has no typed I-wire payload yet.
    Empty,
    /// Typed quest-progress name and journal-only mode.
    QuestProgress { name: &'a str, journal_only: bool },
    /// Typed banking operation.
    Bank(&'a script::bank::request::BankSeatArgs),
    /// Typed cast on one selected NPC index.
    CastNpc(&'a script::combat::CastNpcRequest),
    /// Typed Shop.buyById request.
    Shop(&'a script::native_shop::ShopBuyByIdArgs),
}

/// One start with its push-time request stamp and typed family payload.
pub struct SeatStartRef<'a> {
    /// Push-time request identity, parent, and RunKey stamp.
    pub stamp: RequestStamp,
    /// Semantic family of this start.
    pub kind: NativeKind,
    /// Family arguments; QuestProgress, bank, CastNpc, and Shop starts have typed I-wire fields.
    pub args: SeatStartArgsRef<'a>,
}

/// One typed decision answer carried until terminal receipt.
pub struct SeatDecisionRef<'a> {
    /// Request this decision answers.
    pub of: RequestId,
    /// Nonzero per-request prompt sequence.
    pub sequence: DecisionSequence,
    /// Bounded binary structured-clone answer.
    pub answer: &'a [u8],
}

/// One typed cancellation carried until terminal receipt.
#[derive(Clone, Copy)]
pub struct SeatCancelInput {
    /// Request whose callback or subtree is cancelled.
    pub of: RequestId,
    /// Typed cancellation reason.
    pub reason: CallbackCancelReason,
}

/// A gameplay/control row with push-time seat lineage and local mirror owner.
pub struct SeatInteractRequest<'a> {
    /// `None` is a proven root; the containing field itself is required.
    pub lineage: Option<RequestId>,
    /// In-isolate machine mirror that owned this emission, if any.
    /// Must not collide with `lineage` when both are present.
    pub mirror_owner: Option<RequestId>,
    /// Interaction payload to encode after reserved rows.
    pub request: &'a script::interact::InteractReq,
}

/// Borrowed producer input for the complete isolate-to-host seat batch.
pub struct SeatInteractBatchInput<'a> {
    /// Highest retained terminal consumed by the isolate.
    pub consumed_terminal_seq: u64,
    /// Pending starts in adapter carry order.
    pub starts: &'a [SeatStartRef<'a>],
    /// Carried typed decisions.
    pub decisions: &'a [SeatDecisionRef<'a>],
    /// Carried typed cancellations.
    pub cancels: &'a [SeatCancelInput],
    /// Mirror revocations carried in contiguous sequence order.
    pub mirror_revokes: &'a [SeatMirrorRevoke],
    /// Interactions with captured push-time lineage.
    pub reqs: &'a [SeatInteractRequest<'a>],
}

mod bank_wire_decode;
mod bank_wire_encode;
mod batch_encode;
mod client_adapter_offsets;
mod delta_mask;
mod fingerprint;
mod interact_decode;
mod interact_row_dispatch;
mod interact_row_encode;
mod interact_row_families;
mod interact_row_offsets;
mod interact_wire_ops;
mod progress_seat_offsets;
mod seat_decode;
mod seat_kind_map;
mod seat_page_validate;
mod snapshot_children;
mod snapshot_decode;
mod snapshot_encode;
mod snapshot_fingerprint;
mod snapshot_offsets;
mod snapshot_phases;
mod snapshot_table;

use self::bank_wire_decode::*;
use self::bank_wire_encode::*;
pub use self::batch_encode::*;
use self::client_adapter_offsets::*;
pub use self::delta_mask::*;
pub use self::fingerprint::*;
pub use self::interact_decode::*;
use self::interact_row_dispatch::*;
use self::interact_row_encode::*;
use self::interact_row_offsets::*;
use self::interact_wire_ops::*;
pub(crate) use self::progress_seat_offsets::*;
pub use self::seat_decode::*;
use self::seat_kind_map::*;
pub use self::snapshot_decode::*;
pub use self::snapshot_encode::*;
pub use self::snapshot_fingerprint::*;
use self::snapshot_offsets::*;
