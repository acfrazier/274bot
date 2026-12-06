//! Lazy per-activation Path compiler and the `(revision, digest, ABI)` weak cache.
mod bundled;
mod entry;
#[path = "incoming.rs"]
pub(crate) mod incoming;
#[path = "inventory.rs"]
pub(super) mod inventory;
mod items;
mod pipeline;
mod recipes;
mod steps;
mod types;
mod validation;

// Names the sibling `inventory` module reaches through `super::`.
use self::recipes::MAX_RECIPE_NESTING_DEPTH;
use self::validation::nested_step_parts;
use crate::native_bank::BankItem;

pub use super::progress::CompiledProgress;
pub(crate) use inventory::{stage_inventory, StageInventory};

#[macro_export]
macro_rules! step {
    ($kind:literal, $version:literal, $advance:ident, $args:ty, $compile:path) => {{
        $crate::quester::compile::StepHandler {
            kind: $kind,
            version: $version,
            advance: $crate::quester::compile::AdvanceClass::$advance,
            args_schema: $crate::quester::schema::args_schema::<$args>(),
            compile: |value, cx| {
                $compile($crate::quester::compile::decode_args::<$args>(value)?, cx)
            },
        }
    }};
}

#[macro_export]
macro_rules! fact {
    ($kind:literal, $version:literal, $progress:path, $args:ty, $compile:path) => {{
        $crate::quester::compile::PredicateHandler {
            kind: $kind,
            version: $version,
            progress: $progress,
            args_schema: $crate::quester::schema::args_schema::<$args>(),
            compile: |value, cx| {
                $compile($crate::quester::compile::decode_args::<$args>(value)?, cx)
            },
        }
    }};
}

pub(crate) use crate::{fact, step};

pub use self::bundled::{
    cook_bytes, decode_cook, path_bytes, CLOCK_TOWER_JSON, COOK_JSON, DEATH_JSON, DEMON_JSON,
    DESERT_RESCUE_JSON, DORIC_JSON, DRUID_JSON, FLUFFS_JSON, GOBLIN_DIPLOMACY_JSON,
    HAZEEL_CULT_JSON, HETTY_JSON, HUNT_JSON, IMP_JSON, INDEX_JSON, JUNGLE_POTION_JSON,
    MONKS_FRIEND_JSON, PLAGUE_CITY_JSON, PRIEST_PERIL_JSON, PRINCE_JSON, ROMEO_AND_JULIET_JSON,
    RUNE_MYSTERIES_JSON, SEA_SLUG_JSON, SHEEP_JSON, SQUIRE_JSON, TRIBAL_TOTEM_JSON, VAMPIRE_JSON,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use self::entry::prepare_for_test;
pub use self::entry::{
    abi_set, compile_path, compile_path_for_gang, compile_uncached_for_test,
    compile_uncached_for_test_as, compile_uncached_for_test_as_with_zones,
    compile_uncached_for_test_with_loadouts, compile_uncached_for_test_with_zones, digest_bytes,
    predicate_handlers, step_handlers, CompileSources,
};
pub(super) use self::entry::{compile_uncached, prepare_gathering, CompileInputs};
pub(crate) use self::types::StepAttemptReceipt;
pub use self::types::{
    decode_args, AcquisitionTraceOutcome, AdvanceClass, CompileContext, CompileError,
    CompilePredicate, CompileStep, CompiledAcquireRecipe, CompiledCarry, CompiledEligibility,
    CompiledGatherToolNeed, CompiledItemKind, CompiledPath, CompiledProvisioning,
    CompiledQuestItem, CompiledRecipeItem, CompiledRequirement, CompiledSequence, CompiledStep,
    FamilyReceipt, PairCompileContext, PredicateContext, PredicateHandler, PredicatePlan,
    ProgressRead, StepAttemptBudget, StepContext, StepGoal, StepHandler, StepOutcome, StepPlan,
    StepRun, StepTraceEvent,
};
