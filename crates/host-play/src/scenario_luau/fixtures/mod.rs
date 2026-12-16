use super::plan::seed_pack::{NameTable, ResolvedName};
use api::game_data::SelectedGameData;
use api::snapshot::{self, GameSnapshot};
use client_adapter::io::JagFile;
use client_adapter::scenario_observe::{
    AppliedEvent, DecodedDomainEvent, DecodedDomainSelection, InventoryForm, InventoryScope,
    ScenarioObserveWatermark,
};
use client_adapter::Client;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

pub(super) const DEFAULT_OBSERVED_TICK_BUDGET: u32 = 20;
const TELEPORT_OBSERVED_TICK_BUDGET: u32 = 120;
const BANK_UNCONFIRMED_OBSERVED_TICKS: u32 = 1;
const MAX_PACK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ENGINE_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CONFIG_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PROFILE_TEXT_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_REASON_BYTES: usize = 160;
pub(super) const MAX_COMMAND_BYTES: usize = 80;
const ACCESS_REFUSAL: &str = "Please finish what you are doing first.";
const INVENTORY_WIPED: &str = "Inventory wiped.";
const ENERGY_RESTORED: &str = "Run energy restored";

/// The fixed fixture commands that the scenario runtime may request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinSeed {
    Teleport,
    Give,
    GiveBank,
    ClearInventory,
    ClearBank,
    SetStat,
    ResetAndAdvanceStat,
    SetVar,
    EnergyFullRunOn,
}

pub const SEED_ENTRIES: &[(&str, BuiltinSeed)] = &[
    ("seed.teleport", BuiltinSeed::Teleport),
    ("seed.give", BuiltinSeed::Give),
    ("seed.give_bank", BuiltinSeed::GiveBank),
    ("seed.clear_inventory", BuiltinSeed::ClearInventory),
    ("seed.clear_bank", BuiltinSeed::ClearBank),
    ("seed.set_stat", BuiltinSeed::SetStat),
    (
        "seed.reset_and_advance_stat",
        BuiltinSeed::ResetAndAdvanceStat,
    ),
    ("seed.set_var", BuiltinSeed::SetVar),
    ("seed.energy_full_run_on", BuiltinSeed::EnergyFullRunOn),
];
impl BuiltinSeed {
    pub fn parse(name: &str) -> Option<Self> {
        SEED_ENTRIES
            .iter()
            .find_map(|(entry, seed)| (*entry == name).then_some(*seed))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Teleport => "seed.teleport",
            Self::Give => "seed.give",
            Self::GiveBank => "seed.give_bank",
            Self::ClearInventory => "seed.clear_inventory",
            Self::ClearBank => "seed.clear_bank",
            Self::SetStat => "seed.set_stat",
            Self::ResetAndAdvanceStat => "seed.reset_and_advance_stat",
            Self::SetVar => "seed.set_var",
            Self::EnergyFullRunOn => "seed.energy_full_run_on",
        }
    }
}

/// Controls the two explicitly unconfirmed bank commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedPolicy {
    ConfirmedOnly,
    AllowUnconfirmed,
}

pub(super) struct SeedRequest<'a> {
    pub operation: BuiltinSeed,
    pub args: &'a Map<String, Value>,
    pub why: &'a str,
    pub policy: SeedPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VariableKind {
    Integer,
    String,
    Unsupported(u8),
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct VarpDefinition {
    debug_name: String,
    kind: VariableKind,
    scope: u8,
    client_code: u16,
    protect: bool,
    transmit: bool,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct RawVarbitDefinition {
    debug_name: String,
    base_varp: i32,
    start_bit: u8,
    end_bit: u8,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct VariableDefinition {
    name: String,
    id: i32,
    kind: VariableKind,
    scope: u8,
    base_varp: i32,
    start_bit: Option<u8>,
    end_bit: Option<u8>,
    protect: bool,
    transmit: bool,
}

impl VariableDefinition {
    fn mask(&self) -> Option<u32> {
        let (start, end) = (self.start_bit?, self.end_bit?);
        let width = u32::from(end - start) + 1;
        Some(if width == 32 {
            u32::MAX
        } else {
            (1_u32 << width) - 1
        })
    }

    fn numeric_range(&self) -> (i64, i64) {
        match self.mask() {
            Some(mask) => (0, i64::from(mask.min(i32::MAX as u32))),
            None => (i64::from(i32::MIN), i64::from(i32::MAX)),
        }
    }

    fn decode_value(&self, base_value: i32) -> Option<i32> {
        let (start, _) = (self.start_bit?, self.end_bit?);
        let mask = self.mask()?;
        Some(((base_value as u32 >> u32::from(start)) & mask) as i32)
    }
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct SkillDefinition {
    id: i32,
    name: String,
}

#[derive(Debug)]
pub struct FixtureDefinitions {
    revision: i32,
    artifact_sha256: String,
    skills: BTreeMap<String, SkillDefinition>,
    xp_tenths_by_index: Vec<i32>,
    variables: BTreeMap<String, VariableDefinition>,
    objects: BTreeMap<String, i32>,
    option_run_id: i32,
    option_run_on: i32,
}

mod args;
mod checks;
mod engine_skills;
mod load;
mod packs;
mod pending;
mod pending_seed;
mod prepare;
mod receipts;
mod sources;
mod start;
mod varps;

pub(super) use args::*;
pub(super) use checks::*;
pub(super) use engine_skills::*;
pub(super) use packs::*;
pub(super) use pending::*;
pub(super) use receipts::*;
pub(super) use sources::*;
pub(super) use varps::*;
