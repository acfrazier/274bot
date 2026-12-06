//! Typed operator seed packs: parse, admission, resolution, and the observed
//! pending seed that completes once its declared confirmation is seen.

mod model;
mod parse;
mod read;
mod state;
mod template;
mod toml;
mod validate;

use std::{collections::BTreeMap, path::Path};

use api::game_data::SelectedGameData;
use api::scenario_observe::{AppliedEvent, DecodedDomainSelection, ScenarioObserveWatermark};
use api::snapshot::GameSnapshot;
use client::client::Client;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use toml_edit::TableLike;

use super::super::fixtures::{self, FixtureDefinitions, SeedPolicy, MAX_REASON_BYTES};
use model::{
    Confirmation, PackOperation, ParamKind, Precondition, ResolvedOperation, Scope, Template,
};
use parse::insert_operation;
use read::read_pack;
use state::{resolve_state_match, ResolvedStateMatch};
use toml::ensure_fields;
use validate::{
    integer_value, tile_command_arguments, tile_value, validate_grant_identity,
    validate_resolved_name,
};

const MAX_PACK_BYTES: u64 = 64 * 1024;
const MAX_OPERATIONS: usize = 64;
const MAX_GRANT_BYTES: usize = MAX_REASON_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameTable {
    Item,
    Varp,
    Varbit,
    Skill,
    Npc,
    Loc,
}

impl NameTable {
    pub(in crate::scenario_luau) const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Varp => "varp",
            Self::Varbit => "varbit",
            Self::Skill => "skill",
            Self::Npc => "npc",
            Self::Loc => "loc",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedName {
    pub name: String,
    pub id: i32,
}

pub trait PackNameLookup {
    fn resolve(&self, table: NameTable, name: &str) -> Result<ResolvedName, String>;
}

/// Name lookup bound to the selected engine definitions and content tables.
pub struct SelectedPackNames<'a> {
    fixtures: &'a FixtureDefinitions,
    selected: &'a SelectedGameData,
}

impl<'a> SelectedPackNames<'a> {
    pub fn new(fixtures: &'a FixtureDefinitions, selected: &'a SelectedGameData) -> Self {
        Self { fixtures, selected }
    }
}

impl PackNameLookup for SelectedPackNames<'_> {
    fn resolve(&self, table: NameTable, name: &str) -> Result<ResolvedName, String> {
        self.fixtures.resolve_pack_name(self.selected, table, name)
    }
}

#[derive(Debug, Clone)]
pub struct SeedPack {
    sha256: String,
    operations: BTreeMap<String, PackOperation>,
}

pub struct PackSeedRequest<'a> {
    pub operation_name: &'a str,
    pub args: &'a Map<String, Value>,
    pub why: &'a str,
    pub policy: SeedPolicy,
    pub watermark: ScenarioObserveWatermark,
    pub grant_identity: Option<&'a str>,
}

impl SeedPack {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_pack(path)?;
        Self::from_bytes(&bytes)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_PACK_BYTES {
            return Err("seed pack exceeds the 64 KiB size limit".into());
        }
        let document = parse_document(bytes)?;
        let root = document.as_table();
        ensure_fields(
            root,
            &["version", "operations"],
            &["operations"],
            "seed pack",
        )?;
        check_version(root)?;
        let operation_item = root
            .get("operations")
            .ok_or("seed pack is missing operations")?;
        let operation_count = count_operations(operation_item)?;
        if operation_count == 0 || operation_count > MAX_OPERATIONS {
            return Err("seed pack must declare 1 through 64 operations".into());
        }

        let operations = collect_operations(operation_item)?;
        Ok(Self {
            sha256: format!("{:x}", Sha256::digest(bytes)),
            operations,
        })
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn validate_admission(
        &self,
        confirmed_only: bool,
        grant_identity: Option<&str>,
    ) -> Result<(), String> {
        if let Some(grant) = grant_identity {
            validate_grant_identity(grant)?;
        }
        for operation in self.operations.values() {
            if operation.scope == Scope::World && grant_identity.is_none() {
                return Err(format!(
                    "world-scope seed pack operation {:?} requires a shell grant identity",
                    operation.name
                ));
            }
            if confirmed_only && operation.confirmation.rejects_confirmed_only() {
                return Err(format!(
                    "confirmed-only scenario refuses seed pack operation {:?} with {} confirmation",
                    operation.name,
                    operation.confirmation.label()
                ));
            }
        }
        Ok(())
    }

    /// Resolve an operation before arming the observer. The returned selection
    /// includes only typed varp state checks, which need a decoded source witness.
    pub fn selection(
        &self,
        operation_name: &str,
        args: &Map<String, Value>,
        names: &dyn PackNameLookup,
    ) -> Result<DecodedDomainSelection, String> {
        let operation = self
            .operations
            .get(operation_name)
            .ok_or_else(|| format!("unknown seed pack operation {operation_name:?}"))?;
        let resolved = Self::resolve_operation(operation, args, names)?;
        let mut selection = DecodedDomainSelection::new();
        for matcher in resolved.state {
            if let ResolvedStateMatch::Var { varp_id, .. } = matcher {
                selection = selection.varp(varp_id);
            }
        }
        Ok(selection)
    }

    pub fn start(
        &self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        names: &dyn PackNameLookup,
        request: PackSeedRequest<'_>,
    ) -> Result<PendingPackSeed, String> {
        let PackSeedRequest {
            operation_name,
            args,
            why,
            policy,
            watermark,
            grant_identity,
        } = request;
        fixtures::validate_reason(why)?;
        fixtures::require_ingame_snapshot(snapshot)?;
        let operation = self
            .operations
            .get(operation_name)
            .ok_or_else(|| format!("unknown seed pack operation {operation_name:?}"))?;
        if policy == SeedPolicy::ConfirmedOnly && operation.confirmation.rejects_confirmed_only() {
            return Err(format!(
                "confirmed-only scenario refuses seed pack operation {:?} with {} confirmation",
                operation.name,
                operation.confirmation.label()
            ));
        }
        if operation.scope == Scope::World && grant_identity.is_none() {
            return Err(format!(
                "world-scope seed pack operation {:?} requires a shell grant identity",
                operation.name
            ));
        }
        if let Some(grant) = grant_identity {
            validate_grant_identity(grant)?;
        }
        if matches!(operation.precondition, Precondition::FixtureIdle) {
            fixtures::require_fixture_idle(snapshot)?;
        }
        let resolved = Self::resolve_operation(operation, args, names)?;
        let chat_sequence = fixtures::chat_head_sequence(snapshot);
        fixtures::send_cheat_once(client, &resolved.command)?;

        Ok(PendingPackSeed {
            operation: operation.clone(),
            why: why.to_owned().into_boxed_str(),
            pack_sha256: self.sha256.clone().into_boxed_str(),
            command: resolved.command,
            resolved_arguments: resolved.resolved_arguments,
            resolved_state: resolved.state,
            grant_identity: grant_identity.map(str::to_owned),
            baseline: watermark,
            start_tick: snapshot.tick(),
            chat_sequence,
            tick_budget: fixtures::DEFAULT_OBSERVED_TICK_BUDGET,
            reply: None,
        })
    }

    fn resolve_operation(
        operation: &PackOperation,
        args: &Map<String, Value>,
        names: &dyn PackNameLookup,
    ) -> Result<ResolvedOperation, String> {
        check_argument_names(operation, args)?;

        let mut command_values = BTreeMap::new();
        let mut argument_values = Map::new();
        for (name, kind) in &operation.params {
            let value = args
                .get(name)
                .ok_or_else(|| format!("missing seed pack argument {name:?}"))?;
            let (rendered, evidence) = render_argument(name, kind, value, names)?;
            command_values.insert(name.clone(), rendered);
            argument_values.insert(name.clone(), evidence);
        }

        let state = operation
            .confirmation
            .state
            .iter()
            .map(|matcher| resolve_state_match(matcher, names))
            .collect::<Result<Vec<_>, _>>()?;
        let command = operation.compiled_template.expand(&command_values)?;
        Ok(ResolvedOperation {
            command,
            resolved_arguments: Value::Object(argument_values),
            state,
        })
    }
}

fn check_version(root: &dyn TableLike) -> Result<(), String> {
    if let Some(version) = root.get("version") {
        let version = version
            .as_integer()
            .ok_or("seed pack version must be an integer")?;
        if version != 1 {
            return Err("seed pack version is not supported".into());
        }
    }
    Ok(())
}

fn parse_document(bytes: &[u8]) -> Result<toml_edit::DocumentMut, String> {
    let source =
        std::str::from_utf8(bytes).map_err(|_| "seed pack is not valid UTF-8".to_string())?;
    source
        .parse()
        .map_err(|error| format!("seed pack TOML is invalid: {error}"))
}

fn collect_operations(
    operation_item: &toml_edit::Item,
) -> Result<BTreeMap<String, PackOperation>, String> {
    let mut operations = BTreeMap::new();
    if let Some(tables) = operation_item.as_array_of_tables() {
        for table in tables.iter() {
            insert_operation(&mut operations, table)?;
        }
    } else if let Some(array) = operation_item.as_array() {
        for value in array.iter() {
            let table = value
                .as_inline_table()
                .ok_or("seed pack operations must contain only tables")?;
            insert_operation(&mut operations, table)?;
        }
    }
    Ok(operations)
}

fn count_operations(operation_item: &toml_edit::Item) -> Result<usize, String> {
    if let Some(tables) = operation_item.as_array_of_tables() {
        return Ok(tables.len());
    }
    operation_item
        .as_array()
        .map(|array| array.len())
        .ok_or_else(|| "seed pack operations must be an array of tables".to_string())
}

pub struct PendingPackSeed {
    operation: PackOperation,
    why: Box<str>,
    pack_sha256: Box<str>,
    command: String,
    resolved_arguments: Value,
    resolved_state: Vec<ResolvedStateMatch>,
    grant_identity: Option<String>,
    baseline: ScenarioObserveWatermark,
    start_tick: u32,
    chat_sequence: Option<i32>,
    tick_budget: u32,
    reply: Option<fixtures::ChatObservation>,
}

impl PendingPackSeed {
    pub fn poll(
        &mut self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        watermark: ScenarioObserveWatermark,
        _events: &[Option<AppliedEvent>],
    ) -> Result<Option<Value>, String> {
        fixtures::check_watermark(&self.baseline, &watermark)?;
        if fixtures::has_fresh_access_refusal(snapshot, self.chat_sequence) {
            return Err("seed pack command was refused by the selected engine".into());
        }
        if self.reply.is_none() {
            if let Some(expected) = self.operation.confirmation.reply.as_deref() {
                self.reply =
                    fixtures::find_fresh_exact_chat(snapshot, self.chat_sequence, expected)?;
            }
        }

        let elapsed = snapshot.tick().wrapping_sub(self.start_tick);
        let state_matches = self.state_matches(client, snapshot, elapsed)?;
        if self.confirmation_met(elapsed, state_matches) {
            return Ok(Some(self.completed_output(elapsed, state_matches)));
        }
        if elapsed >= self.tick_budget {
            return Err(format!(
                "seed pack operation {:?} did not meet its declared confirmation within {} observed ticks",
                self.operation.name, self.tick_budget
            ));
        }
        Ok(None)
    }

    /// True when every declared state matcher holds, observed after at least
    /// one tick has elapsed. Stops at the first mismatch, as before.
    fn state_matches(
        &self,
        client: &Client,
        snapshot: &GameSnapshot,
        elapsed: u32,
    ) -> Result<bool, String> {
        if elapsed == 0 || self.resolved_state.is_empty() {
            return Ok(false);
        }
        for matcher in &self.resolved_state {
            if !matcher.matches(client, snapshot, &self.baseline)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn confirmation_met(&self, elapsed: u32, state_matches: bool) -> bool {
        match (
            self.operation.confirmation.reply.is_some(),
            !self.resolved_state.is_empty(),
        ) {
            (false, false) => elapsed >= 1,
            (true, false) => self.reply.is_some(),
            (false, true) => state_matches,
            (true, true) => self.reply.is_some() && state_matches,
        }
    }

    fn completed_output(&self, elapsed: u32, state_matches: bool) -> Value {
        let label = self.operation.confirmation.label();
        let reply = self.reply.as_ref().map(|reply| {
            json!({
                "text": reply.line,
                "chat_sequence": reply.sequence,
                "type": 0,
            })
        });
        let state = self
            .resolved_state
            .iter()
            .map(ResolvedStateMatch::json)
            .collect::<Vec<_>>();
        json!({
            "operation": self.operation.name,
            "status": label,
            "confirmation": label,
            "why": self.why.as_ref(),
            "pack_sha256": self.pack_sha256.as_ref(),
            "template": self.operation.template,
            "command": self.command,
            "send": "sent",
            "resolved_arguments": self.resolved_arguments,
            "effects": self.operation.effects,
            "precondition": self.operation.precondition.as_str(),
            "scope": self.operation.scope.as_str(),
            "grant_identity": self.grant_identity,
            "confirmation_spec": {
                "reply_exact": self.operation.confirmation.reply,
                "state": state,
            },
            "reply": reply,
            "state_matches": state_matches,
            "observed_ticks": elapsed,
        })
    }
}

fn check_argument_names(
    operation: &PackOperation,
    args: &Map<String, Value>,
) -> Result<(), String> {
    for name in operation.params.keys() {
        if !args.contains_key(name) {
            return Err(format!("missing seed pack argument {name:?}"));
        }
    }
    if let Some(name) = args
        .keys()
        .find(|name| !operation.params.contains_key(*name))
    {
        return Err(format!("unexpected seed pack argument {name:?}"));
    }
    Ok(())
}

/// Renders one declared argument into its command text and its resolved
/// evidence. The rendering rules are the engine-facing forms for each kind.
fn render_argument(
    name: &str,
    kind: &ParamKind,
    value: &Value,
    names: &dyn PackNameLookup,
) -> Result<(String, Value), String> {
    match kind {
        ParamKind::Name(table) => {
            let input = value
                .as_str()
                .ok_or_else(|| format!("seed pack argument {name:?} must be a name string"))?;
            fixtures::validate_name(input, table.as_str())?;
            let resolved = names.resolve(*table, input)?;
            validate_resolved_name(&resolved, *table)?;
            Ok((
                resolved.name.clone(),
                json!({
                    "kind": "name",
                    "table": table.as_str(),
                    "name": resolved.name,
                    "id": resolved.id,
                }),
            ))
        }
        ParamKind::Int { min, max } => {
            let number = integer_value(value, *min, *max, name)?;
            Ok((number.to_string(), json!({"kind": "int", "value": number})))
        }
        ParamKind::Skill => {
            let input = value.as_str().ok_or_else(|| {
                format!("seed pack argument {name:?} must be a skill name string")
            })?;
            fixtures::validate_name(input, "skill")?;
            let resolved = names.resolve(NameTable::Skill, input)?;
            validate_resolved_name(&resolved, NameTable::Skill)?;
            Ok((
                resolved.name.clone(),
                json!({
                    "kind": "skill",
                    "name": resolved.name,
                    "id": resolved.id,
                }),
            ))
        }
        ParamKind::Tile => {
            let tile = tile_value(value, name)?;
            Ok((
                tile_command_arguments(&tile),
                json!({"kind": "tile", "x": tile.x, "z": tile.z, "level": tile.level}),
            ))
        }
    }
}
