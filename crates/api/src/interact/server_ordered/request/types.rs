//! Request types, error variants, and the dispatch receipt for the
//! server-ordered content pipeline.

use super::super::{
    BankWithdrawMode, ContractError, ContractKey, ServerOrderedInputError,
    ServerOrderedInputSnapshot,
};
use super::plan::{loc_packet, npc_packet, validate_advanced_rows};
use crate::domain::ClientRevision;
use crate::{
    debug_commands::DebugCatalog,
    prot::{PacketError, Send},
    snapshot::{GameSnapshot, ItemContainer, ItemView, LocView, NpcView, WorldTile},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NpcOperationAdmission {
    CompleteTransformClosure,
    BuiltinGathererFishing,
}

pub(crate) const MAX_ROWS: usize = 5;
pub(crate) const MAX_ADVANCED_BYTES: usize = 8 * 1024;
/// The fixed expectation phase used for bank count-dialog resumes.
pub const BANK_COUNT_PHASE: u8 = 1;

/// One exact inventory row selected by a native content request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryItemReference {
    pub(crate) item_id: i32,
    pub(crate) slot: i32,
    pub(crate) component_id: i32,
    pub(crate) inventory_generation: u64,
}

impl InventoryItemReference {
    /// Bind one item identity to the received inventory packet generation.
    pub fn new(
        item_id: i32,
        slot: i32,
        component_id: i32,
        inventory_generation: u64,
    ) -> Result<Self, ServerOrderedError> {
        if item_id < 0 || slot < 0 || component_id < 0 {
            return Err(ServerOrderedError::InvalidShape);
        }
        Ok(Self {
            item_id,
            slot,
            component_id,
            inventory_generation,
        })
    }

    /// Build a reference from one received inventory row and its packet stamp.
    pub fn from_snapshot(snapshot: &GameSnapshot, item: &ItemView) -> Option<Self> {
        if item.container != ItemContainer::Inventory {
            return None;
        }
        Some(Self {
            item_id: item.def.id,
            slot: item.slot,
            component_id: item.component_id,
            inventory_generation: snapshot.inventory_packet_generation()?,
        })
    }

    /// Return the selected object identity.
    pub fn item_id(self) -> i32 {
        self.item_id
    }

    /// Return the exact inventory slot.
    pub fn slot(self) -> i32 {
        self.slot
    }

    /// Return the selected inventory component identity.
    pub fn component_id(self) -> i32 {
        self.component_id
    }

    /// Return the received inventory packet generation.
    pub fn inventory_generation(self) -> u64 {
        self.inventory_generation
    }
}

/// An exact location row, including its packed typecode and loc generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactLocReference {
    pub(crate) id: i32,
    pub(crate) typecode: i32,
    pub(crate) tile: WorldTile,
    pub(crate) scene_generation: u64,
    pub(crate) loc_static_generation: u64,
    pub(crate) operation: u8,
}

impl ExactLocReference {
    /// Bind one selected loc, scene position and one-based operation slot.
    pub fn new(
        id: i32,
        typecode: i32,
        tile: WorldTile,
        scene_generation: u64,
        loc_static_generation: u64,
        operation: u8,
    ) -> Result<Self, ServerOrderedError> {
        if id < 0 || typecode < 0 || !(1..=5).contains(&operation) {
            return Err(ServerOrderedError::InvalidShape);
        }
        Ok(Self {
            id,
            typecode,
            tile,
            scene_generation,
            loc_static_generation,
            operation,
        })
    }

    /// Build a reference from one observed loc and its current scene stamps.
    pub fn from_snapshot(
        snapshot: &GameSnapshot,
        loc: &LocView,
        operation: u8,
    ) -> Result<Self, ServerOrderedError> {
        Self::new(
            loc.id,
            loc.typecode,
            loc.tile,
            snapshot.scene_generation(),
            snapshot.loc_static_generation(),
            operation,
        )
    }
}

/// An exact NPC slot and definition, tied to the received NPC packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactNpcReference {
    pub(crate) index: usize,
    pub(crate) type_id: i32,
    pub(crate) tile: WorldTile,
    pub(crate) npc_info_generation: u64,
    pub(crate) operation: u8,
}

impl ExactNpcReference {
    /// Bind one observed NPC slot and one-based operation slot.
    pub fn new(
        index: usize,
        type_id: i32,
        tile: WorldTile,
        npc_info_generation: u64,
        operation: u8,
    ) -> Result<Self, ServerOrderedError> {
        if type_id < 0 || !(1..=5).contains(&operation) {
            return Err(ServerOrderedError::InvalidShape);
        }
        Ok(Self {
            index,
            type_id,
            tile,
            npc_info_generation,
            operation,
        })
    }

    /// Build a reference from one observed NPC and its current packet stamp.
    pub fn from_snapshot(
        snapshot: &GameSnapshot,
        npc: &NpcView,
        operation: u8,
    ) -> Result<Self, ServerOrderedError> {
        let type_id = npc
            .r#type
            .and_then(|type_id| i32::try_from(type_id).ok())
            .ok_or(ServerOrderedError::StaleTarget)?;
        Self::new(
            npc.index,
            type_id,
            npc.network,
            snapshot.gens().npc_info,
            operation,
        )
    }
}

/// An exact resource target for the KnifeArm's terminal operation row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExactLocOrNpcRef {
    /// One exact location operation.
    Loc(ExactLocReference),
    /// One exact NPC operation. Current unavailable transform proofs refuse it.
    Npc(ExactNpcReference),
}

/// The closed shape for a KnifeArm request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnifeArmShape {
    /// Use the selected Make control, then click one exact resource target.
    Continuing {
        /// The resource target and its exact operation.
        click: ExactLocOrNpcRef,
    },
    /// Open the Make menu only; the native machine owns its later click.
    Ending,
}

/// A bank operation whose count phase can resume only from its owned expectation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountResumeContract {
    /// Withdraw X requires the exact posted item/note mode.
    BankWithdrawX {
        /// The mode observed by the bank phase that created the expectation.
        expected_mode: BankWithdrawMode,
    },
    /// Deposit X requires the exact bank listener generation.
    BankDepositX,
}

impl CountResumeContract {
    pub(crate) fn key(self) -> ContractKey {
        match self {
            Self::BankWithdrawX { .. } => ContractKey::BankWithdrawX,
            Self::BankDepositX => ContractKey::BankDepositX,
        }
    }
}

/// The selected modal that a terminal close is allowed to affect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedModalRoot {
    /// The bank root and its selected side interface.
    Bank,
}

/// The named cleanup effect authorizing a terminal close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseModalReason {
    /// Finish a bank-owned terminal exit, including weak-queue effects.
    TerminalBankExit,
}

/// Closed native-content requests. Advanced packet operations are surface-only.
#[derive(Debug)]
pub enum ServerOrderedRequest {
    /// Open the Make menu and optionally perform one exact resource click.
    KnifeArm {
        /// The knife row selected for use.
        knife: InventoryItemReference,
        /// The normal-log row used on the knife.
        logs: InventoryItemReference,
        /// Ending or continuing recipe shape.
        shape: KnifeArmShape,
    },
    /// Resume an exact, still-owned bank count phase.
    CountResume {
        /// The content contract that created the expectation.
        contract: CountResumeContract,
        /// The request whose observed phase owns this count.
        predecessor_request_id: u64,
        /// The run that owns the bank phase.
        run_generation: u64,
        /// The bank open-session generation captured by the owner.
        bank_session_generation: u64,
        /// The positive requested bank delta.
        value: i32,
    },
    /// Close only for the selected bank's terminal cleanup reason.
    CloseModal {
        /// The selected modal root expected by the cleanup contract.
        expected_root: ExpectedModalRoot,
        /// The named owner cleanup reason.
        reason: CloseModalReason,
    },
}

impl ServerOrderedRequest {
    /// Return the number of logical rows in this closed request shape.
    pub fn row_count(&self) -> u8 {
        match self {
            Self::KnifeArm {
                shape: KnifeArmShape::Continuing { .. },
                ..
            } => 3,
            Self::KnifeArm {
                shape: KnifeArmShape::Ending,
                ..
            } => 2,
            Self::CountResume { .. } | Self::CloseModal { .. } => 1,
        }
    }
    /// Validate the static shape and its typed packets for one protocol revision.
    ///
    /// This check does not inspect a snapshot, selected catalog, or live authority.
    pub fn validate_shape(&self, revision: ClientRevision) -> Result<(), ServerOrderedError> {
        if self.row_count() == 0 || usize::from(self.row_count()) > MAX_ROWS {
            return Err(ServerOrderedError::InvalidShape);
        }
        match self {
            Self::KnifeArm { knife, logs, shape } => {
                if [knife, logs]
                    .into_iter()
                    .any(|item| item.item_id < 0 || item.slot < 0 || item.component_id < 0)
                {
                    return Err(ServerOrderedError::InvalidShape);
                }
                Send::opheldu(
                    logs.item_id,
                    logs.slot,
                    logs.component_id,
                    knife.item_id,
                    knife.slot,
                    knife.component_id,
                )?
                .validate_for_revision(revision)?;
                Send::if_button(0)?.validate_for_revision(revision)?;
                if let KnifeArmShape::Continuing { click } = shape {
                    match click {
                        ExactLocOrNpcRef::Loc(reference) => {
                            loc_packet(
                                reference.operation,
                                reference.tile.x,
                                reference.tile.z,
                                reference.id,
                            )?
                            .validate_for_revision(revision)?;
                        }
                        ExactLocOrNpcRef::Npc(reference) => {
                            let index = i32::try_from(reference.index)
                                .map_err(|_| ServerOrderedError::InvalidShape)?;
                            npc_packet(reference.operation, index)?
                                .validate_for_revision(revision)?;
                        }
                    }
                }
            }
            Self::CountResume { value, .. } => {
                if *value <= 0 {
                    return Err(ServerOrderedError::InvalidShape);
                }
                Send::count_dialog(*value).validate_for_revision(revision)?;
            }
            Self::CloseModal {
                expected_root,
                reason,
            } => {
                if *expected_root != ExpectedModalRoot::Bank
                    || *reason != CloseModalReason::TerminalBankExit
                {
                    return Err(ServerOrderedError::InvalidShape);
                }
                Send::close_modal().validate_for_revision(revision)?;
            }
        }
        Ok(())
    }

    /// Validate a bounded advanced batch without checking its surface authority.
    pub fn validate_advanced_shape(
        revision: ClientRevision,
        operations: &[Send],
    ) -> Result<(), ServerOrderedError> {
        validate_advanced_rows(revision, operations).map_err(|(_, error)| error)
    }
}

/// A row's dispatch result, in original request order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowDispatch {
    /// The row was not reached.
    NotAttempted,
    /// Every packet in the row was committed to the encrypted sink.
    HostQueued {
        /// Actual encrypted packets committed for this row.
        wire_events: u8,
    },
    /// The row was refused, with any committed prefix retained.
    Refused {
        /// The typed refusal cause.
        reason: ServerOrderedError,
    },
    /// A preceding row failed, so this dependent row was not attempted.
    SkippedDependency,
}

/// A typed dispatch failure. It contains no host rate-limit outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ServerOrderedError {
    /// The selected catalog or recipe is unavailable.
    #[error("server-ordered contract is unavailable")]
    ContractUnavailable,
    /// The packet, catalog, and live session revisions differ.
    #[error("server-ordered revision does not match")]
    RevisionMismatch,
    /// The request shape or one of its typed fields is invalid.
    #[error("server-ordered request shape is invalid")]
    InvalidShape,
    /// A packet cannot be represented by the selected named protocol table.
    #[error("server-ordered packet is unsupported")]
    UnsupportedPacket,
    /// An exact target or selected inventory row is stale.
    #[error("server-ordered target is stale")]
    StaleTarget,
    /// An observed modal conflicts with the requested action.
    #[error("server-ordered modal is stale")]
    StaleModal,
    /// A competing local prompt makes the request ambiguous.
    #[error("server-ordered request conflicts with a local prompt")]
    ConflictingPrompt,
    /// No owned phase exists for a dependent request.
    #[error("server-ordered expectation is missing")]
    MissingExpectation,
    /// The observed-tick deadline has passed.
    #[error("server-ordered expectation has expired")]
    ExpiredExpectation,
    /// The predecessor, epoch, session, or request lineage no longer matches.
    #[error("server-ordered expectation was invalidated")]
    InvalidatedExpectation,
    /// The live authority predicate denied a packet.
    #[error("server-ordered authority was revoked")]
    AuthorityDenied,
    /// The external script lacks the advanced packet declaration.
    #[error("advanced packet operations are not declared")]
    PermissionDenied,
    /// The existing emission-frame scheduler did not admit this request.
    #[error("server-ordered emission budget is exhausted")]
    BudgetExhausted,
    /// The normal encrypted sink cannot expose exact packet commits.
    #[error("server-ordered packet observation is unavailable")]
    ObservationUnavailable,
    /// The driver cannot commit through its normal encrypted sink.
    #[error("server-ordered transport is unavailable")]
    TransportUnavailable,
    /// A typed packet failed validation or encoding.
    #[error("server-ordered packet encoding failed")]
    EncodingFailed,
    /// Dispatch was cancelled before the next packet.
    #[error("server-ordered dispatch was cancelled")]
    Cancelled,
    /// The owner or run no longer matches the pending request.
    #[error("server-ordered owner is stale")]
    StaleOwner,
    /// Advanced operations exceed the bounded request storage limit.
    #[error("advanced packet batch exceeds its bounded shape")]
    RequestTooLarge,
    /// Destructive debug commands have no confirmation channel on this surface.
    #[error("destructive cheat confirmation is unavailable")]
    DestructiveCheatConfirmationUnavailable,
}

impl From<ContractError> for ServerOrderedError {
    fn from(_: ContractError) -> Self {
        Self::ContractUnavailable
    }
}

impl From<ServerOrderedInputError> for ServerOrderedError {
    fn from(error: ServerOrderedInputError) -> Self {
        match error {
            ServerOrderedInputError::MissingObservation => Self::StaleOwner,
            ServerOrderedInputError::MissingExpectation => Self::MissingExpectation,
            ServerOrderedInputError::ExpiredExpectation => Self::ExpiredExpectation,
            ServerOrderedInputError::InvalidatedExpectation
            | ServerOrderedInputError::ContinueFenceActive
            | ServerOrderedInputError::ContinueFenceMissing => Self::InvalidatedExpectation,
        }
    }
}

impl From<PacketError> for ServerOrderedError {
    fn from(error: PacketError) -> Self {
        match error {
            PacketError::RevisionMismatch => Self::RevisionMismatch,
            PacketError::InvalidShape(_) | PacketError::BodyTooLong { .. } => {
                Self::UnsupportedPacket
            }
            PacketError::IntegerOutOfRange { .. }
            | PacketError::InvalidName(_)
            | PacketError::InvalidAbuseReason(_)
            | PacketError::InvalidText
            | PacketError::InvalidCheat(_) => Self::EncodingFailed,
        }
    }
}

/// One exact receipt for a server-ordered content or advanced request.
///
/// Receipt contract: `tick-manipulation-spec-r4.md`, section 3.1.
/// Run and session identity stay in the completion envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerOrderedDispatch {
    /// The one request identity used by the owner and completion envelope.
    pub request_id: u64,
    /// Raw Client `PLAYER_INFO` generation at dispatch, not a session-relative
    /// snapshot tick or the native completion-evidence tick.
    pub dispatch_tick: u64,
    /// Logical row results in request order; unused entries remain `NotAttempted`.
    pub rows: [RowDispatch; MAX_ROWS],
    /// Number of logical rows in this request.
    pub row_count: u8,
    /// Fully queued logical-row prefix.
    pub dispatched_prefix: u8,
    /// Every encrypted packet committed, including a partly queued row.
    pub wire_events: u8,
    /// Terminal refusal, if one stopped dispatch.
    pub terminal: Option<ServerOrderedError>,
}

impl ServerOrderedDispatch {
    /// Build a zero-wire preflight refusal for a request not yet dispatched.
    pub fn refused(
        request_id: u64,
        dispatch_tick: u64,
        row_count: u8,
        dispatched_prefix: u8,
        reason: ServerOrderedError,
    ) -> Self {
        let row_count = row_count.min(MAX_ROWS as u8);
        let mut rows = [RowDispatch::NotAttempted; MAX_ROWS];
        if row_count > 0 {
            rows[0] = RowDispatch::Refused { reason };
            for row in rows.iter_mut().take(usize::from(row_count)).skip(1) {
                *row = RowDispatch::SkippedDependency;
            }
        }
        Self {
            request_id,
            dispatch_tick,
            rows,
            row_count,
            dispatched_prefix,
            wire_events: 0,
            terminal: Some(reason),
        }
    }
}

/// Host-owned dispatch inputs. The authority predicate is checked before each packet.
///
/// `dispatch_tick` is the raw Client `PLAYER_INFO` generation. The first clock
/// guard requires equality with `snapshot.gens().player_info`; the second
/// requires equality with the input observer's raw generation.
/// Raw generations outside the input observer's `u32` range are refused.
/// Neither uses the session-relative `GameSnapshot::tick()` nor the native
/// `EvidenceStamp::tick`. The authority callback separately fences the owning
/// run, session and request, including immediately before each packet.
pub struct ServerOrderedDispatchContext<'a> {
    /// The sole request identity for this dispatch.
    pub request_id: u64,
    /// The snapshot's raw Client `PLAYER_INFO` generation for this drain.
    pub dispatch_tick: u64,
    /// Detached slot input accounting and expectation state.
    pub input: ServerOrderedInputSnapshot,
    /// Selected debug-command facts for advanced cheat validation, if admitted.
    pub debug: Option<&'a DebugCatalog>,
    /// Live authority callback, checked immediately before each actual packet.
    pub authority: &'a mut dyn FnMut() -> Result<(), ServerOrderedError>,
}

impl ServerOrderedDispatch {
    pub(crate) fn refused_at(
        request_id: u64,
        dispatch_tick: u64,
        row_count: u8,
        row: u8,
        reason: ServerOrderedError,
    ) -> Self {
        let row_count = row_count.min(MAX_ROWS as u8);
        let row = row.min(row_count.saturating_sub(1));
        let mut rows = [RowDispatch::NotAttempted; MAX_ROWS];
        if row_count > 0 {
            rows[usize::from(row)] = RowDispatch::Refused { reason };
            for dependent in rows
                .iter_mut()
                .take(usize::from(row_count))
                .skip(usize::from(row.saturating_add(1)))
            {
                *dependent = RowDispatch::SkippedDependency;
            }
        }
        Self {
            request_id,
            dispatch_tick,
            rows,
            row_count,
            dispatched_prefix: 0,
            wire_events: 0,
            terminal: Some(reason),
        }
    }
}
