use std::path::PathBuf;
use std::sync::Arc;

use crate::launch::BoundProfile;
use crate::session::OperatorSession;

pub(super) type ValidationBatch = Vec<(script_js::PreparedCard, script_js::CardValidation)>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ValidationContextStamp {
    profile_key: Option<usize>,
    game_data: Option<usize>,
    world: Option<usize>,
    named_banks: Option<usize>,
}

#[derive(Clone)]
pub(super) enum ValidationContext {
    Missing {
        stamp: ValidationContextStamp,
        reason: &'static str,
    },
    Ready {
        stamp: ValidationContextStamp,
        game_data: Arc<api::game_data::SelectedGameData>,
        _world: Arc<nav_planner::world::NavWorld>,
        named_banks: Arc<api::named_banks::NamedBankFacts>,
    },
}

impl ValidationContext {
    pub(super) fn resolve<Io>(core: &OperatorSession<Io>, profile: Option<&BoundProfile>) -> Self {
        let mut stamp = ValidationContextStamp {
            profile_key: profile.map(BoundProfile::key),
            game_data: None,
            world: None,
            named_banks: None,
        };
        let (selected_data, selected_world) = match profile {
            Some(profile) => (profile.game_data(), profile.world()),
            None => (core.game_data(), core.nav_world()),
        };
        let Some(game_data) = selected_data else {
            return Self::Missing {
                stamp,
                reason: "missing selected game data",
            };
        };
        stamp.game_data = Some(Arc::as_ptr(&game_data) as usize);
        let Some(world) = selected_world else {
            return Self::Missing {
                stamp,
                reason: "the map data for this profile is not prepared",
            };
        };
        stamp.world = Some(Arc::as_ptr(&world) as usize);
        if world.named_bank_facts().is_none() {
            let _ = world.bind_named_bank_facts(&game_data);
        }
        let Some(named_banks) = world.named_bank_facts().cloned() else {
            return Self::Missing {
                stamp,
                reason: "missing selected named-bank facts",
            };
        };
        stamp.named_banks = Some(Arc::as_ptr(&named_banks) as usize);
        Self::Ready {
            stamp,
            game_data,
            _world: world,
            named_banks,
        }
    }

    pub(super) fn stamp(&self) -> ValidationContextStamp {
        match self {
            Self::Missing { stamp, .. } | Self::Ready { stamp, .. } => *stamp,
        }
    }

    pub(super) fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Missing {
                    stamp: left,
                    reason: left_reason,
                },
                Self::Missing {
                    stamp: right,
                    reason: right_reason,
                },
            ) => left == right && left_reason == right_reason,
            (Self::Ready { stamp: left, .. }, Self::Ready { stamp: right, .. }) => left == right,
            _ => false,
        }
    }
}

pub(super) struct ValidationJob {
    pub(super) epoch: u64,
    pub(super) context: ValidationContextStamp,
    pub(super) receiver: script_js::ValidationBatch,
    pub(super) kind: ValidationKind,
}

pub(super) struct ReloadContextChange {
    pub(super) validation: Option<ValidationKind>,
    pub(super) dropped_pending_work: bool,
}

pub(super) struct ManualValidation {
    pub(super) source: script::ScriptSource,
    pub(super) lookup: String,
    pub(super) identity_key: String,
    pub(super) fingerprint: String,
    pub(super) running_before: Vec<String>,
    pub(super) paused_before: Vec<String>,
}

pub(super) struct CatalogImportValidation {
    pub(super) root: PathBuf,
    pub(super) diff: script_js::CatalogDiff,
    pub(super) prepared_count: usize,
    pub(super) prepare_failed: Vec<script_js::LoadFailure>,
    pub(super) remaining: Vec<script_js::PreparedCard>,
    pub(super) validated_count: usize,
    pub(super) prepared: Vec<script_js::PreparedCard>,
    pub(super) warmed: Vec<script_js::PreparedCard>,
    /// Cards loaded without validation because one card cannot fit a batch.
    pub(super) not_checked: Vec<String>,
}

pub(super) enum ValidationKind {
    Manual(ManualValidation),
    Catalog {
        root: PathBuf,
        diff: script_js::CatalogDiff,
        prepared_count: usize,
        prepare_failed: Vec<script_js::LoadFailure>,
    },
    CatalogImport(CatalogImportValidation),
}
pub(super) enum PreparationRequest {
    Manual {
        snapshot: Arc<script_js::CardPreparationSnapshot>,
        manual: ManualValidation,
        confirming: bool,
    },
    Catalog {
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
        root: PathBuf,
    },
    CatalogConfirmation {
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
        root: PathBuf,
    },
}

pub(super) enum PreparationJob {
    Pending(PreparationRequest),
    Manual {
        epoch: u64,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
        manual: ManualValidation,
        confirming: bool,
    },
    Catalog {
        epoch: u64,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogPreparationResult, script_js::CatalogWorkerError>,
        >,
        root: PathBuf,
    },
    CatalogConfirmation {
        epoch: u64,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogDiff, script_js::CatalogWorkerError>,
        >,
        root: PathBuf,
    },
}
