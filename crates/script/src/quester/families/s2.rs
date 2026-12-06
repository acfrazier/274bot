//! Bank, shop, production, equipment and loadout compiled families.

mod bank;
mod equip;
mod loadout;
mod loadout_run;
mod make;
mod predicates;
mod quantity;
mod shop;

pub(super) use loadout::*;
pub(super) use quantity::*;

pub(in crate::quester::families) use bank::{compile_bank, BankArgs};
pub(in crate::quester::families) use equip::{
    compile_equip, compile_equipment_only, compile_unequip, EquipArgs, EquipmentOnlyArgs,
};
pub(crate) use loadout::{begin_survival_loadout, SurvivalLoadoutRequest};
pub(in crate::quester::families) use loadout::{
    compile_loadout, compile_loadout_carry, LoadoutArgs,
};
pub(in crate::quester::families) use make::{compile_make, MakeArgs};
pub(in crate::quester::families) use predicates::{
    compile_bank_has, compile_bank_known, compile_loadout_ready, compile_pack_only, BankHasArgs,
    PackOnlyArgs,
};
pub(crate) use quantity::{compile_quantity, QuantityDocument, QuantityPlan};
pub(in crate::quester::families) use shop::{compile_buy, BuyArgs};

use super::{
    begin_approach_walk, loc_needs_approach, reach, settle_approach_walk, ApproachRecovery, NoArgs,
};
use crate::acquire::buy::{BuyMachine, BuyRequest, PurchaseRefusal};
use crate::acquire::run::AcquireRun;
use crate::acquire::{AcquireOutcome, AcquirePlan, AcquireRequest, DepositSpec, OpenGate};
use crate::combat::RaisedPrayers;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions};
use crate::native_bank::{BankAction, BankItem, BankReceipt};
use crate::native_equipment::{EquipmentMachine, EquipmentRequest};
use crate::native_production::{MakeMachine, MakeRequest};
use crate::quester::compile::{
    CompileContext, CompileError, CompiledCarry, FamilyReceipt, PredicateContext, PredicatePlan,
    StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::prereq::{reach::PrereqReach, walk::PrereqWalk};
use crate::reach_rules::{Serve, Target};
use api::bank_memory::Origin;
use api::quest_progress::{EvidenceStamp, QuestProgress};
use api::selected::{FactKey, Knowledge, Truth};
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

const LOADOUT_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(30);

fn loadout_observation_wait_detail() -> &'static Arc<str> {
    static DETAIL: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from("Waiting for inventory/equipment observation"));
    &DETAIL
}

impl FamilyReceipt for BankReceipt {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn item(cx: &CompileContext<'_>, alias: &str) -> Result<BankItem, CompileError> {
    let item = cx
        .selected
        .item_by_alias(alias)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    let name = item
        .name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-obj-name"))?;
    Ok(BankItem {
        id: item.id,
        name: Arc::from(name),
    })
}

fn named_item(cx: &CompileContext<'_>, name: &str) -> Result<BankItem, CompileError> {
    named_item_with_stackable(cx, name).map(|(item, _)| item)
}

fn named_item_with_stackable(
    cx: &CompileContext<'_>,
    name: &str,
) -> Result<(BankItem, bool), CompileError> {
    let item = cx
        .selected
        .resolve_item_name(name)
        .filter(|item| !item.is_certificate())
        .ok_or_else(|| CompileError::code("unresolved-loadout-item"))?;
    let display = item
        .name
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-loadout-item"))?;
    Ok((
        BankItem {
            id: item.id,
            name: Arc::from(display),
        },
        item.stackable,
    ))
}

fn anchor(tile: [i32; 3]) -> WorldTile {
    WorldTile {
        x: tile[0],
        z: tile[1],
        level: tile[2],
    }
}

fn done(cx: &StepContext<'_, '_>) -> StepOutcome {
    StepOutcome {
        progress: None,
        evidence: cx.tick.cx.evidence(),
        receipt: None,
    }
}
