//! Compiled-card registration, validated configuration and shared output.
//! The action-machine facility is installed separately from card registration.
use std::any::Any;
use std::cell::RefCell;
use std::num::NonZeroU64;
use std::sync::{Arc, LazyLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use crate::interact::InteractReq;
use crate::paint::ScriptPaint;
use crate::quester::pair::QuestPairPort;
use crate::{CompiledId, SettingDef};
use api::game_data::SelectedGameData;
use api::quest_progress::{EvidenceProvider, EvidenceStamp, QuestProgress};
use api::selected::{ClientRevision, FactError, FamilyPreparation, QuestGate, RunKey, Truth};
use api::snapshot::SnapshotView;
use api::{DetectedRandom, RandomClaim, WorldTile};

#[cfg(any(test, feature = "test-hooks"))]
mod test_support;
#[cfg(any(test, feature = "test-hooks"))]
pub use test_support::{has_local_game_data_for_test, minimal_selected_data_for_test};
mod walk_options;
pub use walk_options::*;
mod card;
pub use card::*;
mod start_error;
pub use start_error::*;
mod retained;
pub use retained::*;
mod script_trait;
pub use script_trait::*;
mod tick_frame;
pub use tick_frame::*;
mod status;
pub use status::*;
mod action_ctx;
pub use action_ctx::*;
mod walk_goals;
pub use walk_goals::*;
mod walk_request;
pub use walk_request::*;
mod walk_retry;
pub(crate) use walk_retry::*;
mod walk_receipt;
pub use walk_receipt::*;
mod interaction;
pub use interaction::*;
mod action_handle;
pub use action_handle::*;
mod action_error;
pub use action_error::*;
mod walk_recovery;
pub mod abi;
mod actions;
pub mod custody;
pub mod divergence;
pub mod recovery_hints;
pub mod request;
pub(crate) mod run_policy;
pub mod seat;
pub mod seat_rows;
pub mod services;
pub mod snapshot_source;
pub use request::NativeRequest;
pub use run_policy::RunPolicyLease;
pub use services::{
    LocalStateCapability, PromptPoint, ScriptServices, SeatPromptPort, ServiceAuthority,
    ServiceError,
};
pub mod death;
pub mod ledger;
mod owner;
mod prereq;
mod server_ordered;
pub mod thieve;
pub use prereq::{
    HandoverEntry, OuterIdentity, OuterWalk, PrereqAllow, PrereqFailure, PrereqMissing,
    PrereqRefusal, PrereqStepIdentity, PrereqSwitch, PrereqWaitName, TalkReachCause, WalkHandover,
};
pub mod thieving_core;
pub use server_ordered::ServerOrderedCompletion;
pub mod tickcycle;
pub mod walk;
pub use walk_recovery::{WalkAttempt, WalkRecovery, WalkRecoveryFailure, WalkRecoveryFrame};
pub mod walk_wait;
pub use ledger::{
    AfterHold, BankDepositTrace, HostAction, HostAuthority, HostEffect, QuietReadOwner,
};
/// Static avoid-catalog identities shared with external runtime adapters.
pub use nav_planner::contract::AVOID_CATALOG_IDS;

pub type SettingsBag = serde_json::Map<String, serde_json::Value>;

