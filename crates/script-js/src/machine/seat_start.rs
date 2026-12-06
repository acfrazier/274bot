//! Seat start payloads and pending bank mirrors.

use crate::wire as isolate_fb;
use api::identity::{ExecutionId, RequestId};
use api::script_contract::{CallbackCancelReason, DecisionSequence, RequestStamp};
use script::native;

use super::family::{Handle, Outcome};
use super::host::START_CONTEXT;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CapturedLineage {
    pub(crate) lineage: Option<RequestId>,
    pub(crate) mirror_owner: Option<RequestId>,
    pub(crate) dropped: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct StartContext {
    pub(super) parent_row: Option<Handle>,
    pub(super) seat_parent: Option<RequestId>,
    pub(super) local_parent: Option<RequestId>,
    pub(super) parent_revoked: bool,
    pub(super) history_expired: bool,
}
pub(super) struct StartContextGuard(Option<StartContext>);
impl Drop for StartContextGuard {
    fn drop(&mut self) {
        START_CONTEXT.with(|slot| slot.set(self.0));
    }
}

pub(super) fn with_start_context<T>(context: StartContext, f: impl FnOnce() -> T) -> T {
    let previous = START_CONTEXT.with(|slot| slot.replace(Some(context)));
    let _restore = StartContextGuard(previous);
    f()
}

#[derive(Clone)]
#[expect(
    clippy::large_enum_variant,
    reason = "the bounded pending-start carry owns its bank arguments inline rather than allocating a separate box per request"
)]
pub(crate) enum SeatStartPayload {
    Empty,
    QuestProgress {
        name: std::sync::Arc<str>,
        journal_only: bool,
    },
    Bank(script::bank::request::BankSeatArgs),
    CastNpc(script::combat::CastNpcRequest),
    Shop(script::native_shop::ShopBuyByIdArgs),
}

impl SeatStartPayload {
    pub(super) fn as_ref(&self) -> isolate_fb::SeatStartArgsRef<'_> {
        match self {
            Self::Empty => isolate_fb::SeatStartArgsRef::Empty,
            Self::QuestProgress { name, journal_only } => {
                isolate_fb::SeatStartArgsRef::QuestProgress {
                    name,
                    journal_only: *journal_only,
                }
            }
            Self::Bank(args) => isolate_fb::SeatStartArgsRef::Bank(args),
            Self::CastNpc(request) => isolate_fb::SeatStartArgsRef::CastNpc(request),
            Self::Shop(args) => isolate_fb::SeatStartArgsRef::Shop(args),
        }
    }
}

#[derive(Clone)]
pub(crate) struct PendingSeatStart {
    pub(super) id: RequestId,
    pub(super) parent: Option<RequestId>,
    pub(super) local_parent: Option<RequestId>,
    pub(super) kind: native::request::NativeKind,
    pub(super) args: SeatStartPayload,
}

impl PendingSeatStart {
    pub(crate) fn as_ref(
        &self,
        execution: ExecutionId,
    ) -> Result<isolate_fb::SeatStartRef<'_>, String> {
        let stamp = RequestStamp::new(self.id, self.parent, self.local_parent, execution)
            .map_err(|error| error.to_string())?;
        Ok(isolate_fb::SeatStartRef {
            stamp,
            kind: self.kind,
            args: self.args.as_ref(),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct PendingSeatCancel {
    pub(super) of: RequestId,
    pub(super) reason: CallbackCancelReason,
}

#[derive(Clone)]
pub(super) struct BankPrompt {
    pub(super) sequence: DecisionSequence,
    pub(super) point: String,
    pub(super) args: Vec<u8>,
}

#[derive(Clone)]
pub(super) struct PendingSeatDecision {
    pub(super) of: RequestId,
    pub(super) sequence: DecisionSequence,
    pub(super) answer: Vec<u8>,
}

pub(super) struct BankMirror {
    pub(super) id: RequestId,
    pub(super) family: &'static str,
    pub(super) transfer_busy: bool,
    pub(super) prompt: Option<BankPrompt>,
    pub(super) terminal: Option<Outcome>,
    pub(super) admitted: bool,
    pub(super) orphaned: bool,
    /// The row whose step reads this mirror (the bank row or an owning task); a seat page advances
    /// only that row.
    pub(super) owner: Handle,
    /// The newest prompt sequence a page has carried for this mirror.
    pub(super) prompt_seq_seen: u32,
    /// `sortBank`: settles as a whole `BankSortResult` (see `sort_outcome`).
    pub(super) sort: bool,
}
