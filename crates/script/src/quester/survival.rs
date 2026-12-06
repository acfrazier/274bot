//! Shared Path-stage obligations and risk-selected bank targets.
use crate::combat::risk::{SupplyExposure, UnknownWhy};
use crate::combat::tables::CombatTables;
use crate::combat::CompiledKit;
use crate::native_bank::BankItem;
use nav_planner::contract::{BoundZoneKey, PackId};
use std::sync::Arc;

mod build;
mod food;
mod food_route;
mod food_size;
mod gear;
mod plan;
mod stage;

/// Food-only geometry. Admission keeps its own conservative exposures.
#[derive(Debug)]
pub struct FoodRoute {
    pack: PackId,
    zones: Box<[FoodZoneTime]>,
}

#[derive(Debug)]
struct FoodZoneTime {
    zone: BoundZoneKey,
    walk: FoodTime,
    run: FoodTime,
}

#[derive(Debug, Default, Clone, Copy)]
struct FoodTime {
    ticks: u32,
    first: u32,
    last: u32,
    at_anchor: bool,
}

#[derive(Default)]
struct FoodTrack {
    time: FoodTime,
    clock: u32,
    engaged: Option<u32>,
}

struct FoodZone {
    exposure: usize,
    zone: BoundZoneKey,
    crossing: usize,
    walking_ticks: u16,
}

pub struct StageSurvival {
    exposures: Arc<[SupplyExposure]>,
    /// One poison clock for the stage, including concurrent zone attackers.
    duration_ticks: u64,
    food_zones: Arc<[FoodZone]>,
    /// Every combat machine may put on its opening kit during this stage.
    kits: Arc<[Arc<CompiledKit>]>,
    inventory: super::compile::StageInventory,
}

pub struct CompiledSurvival {
    tables: Arc<CombatTables>,
    stages: Box<[StageSurvival]>,
    choices: Box<[Arc<CompiledKit>]>,
    /// Automatic gear never takes a slot claimed anywhere in the Path.
    equipment_slots: u16,
}

pub struct SurvivalNeed {
    pub food: Option<(BankItem, i32)>,
    pub gear: Vec<BankItem>,
    /// Bound using the supplies the account can actually provide, before room caps.
    pub bound: f64,
    pub unknown: Option<UnknownWhy>,
}

const _: () = assert!(std::mem::size_of::<StageSurvival>() == 80);
const _: () = assert!(std::mem::size_of::<CompiledSurvival>() <= 48);
const _: () = assert!(std::mem::size_of::<SurvivalNeed>() <= 88);
